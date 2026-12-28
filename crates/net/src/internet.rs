//! Reaching a host over the internet through iroh.
//!
//! The iroh endpoint uses the *same* Ed25519 key as the LAN identity, so the
//! `host_pubkey` in a pairing link is also the address to dial, and the key
//! iroh's TLS handshake proves is the one the pairing store knows. Pairing
//! proof, approval and `Hello` authorization are unchanged on top.
//!
//! Nothing is published to a lookup service: a host only keeps a connection
//! to its relay, and only someone holding a pairing link (or an earlier
//! pairing) knows which key and relay to dial.

use std::time::Duration;

use iroh::endpoint::{IncomingAddr, QuicTransportConfig, presets};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey, TransportAddr,
    Watcher,
};
use streambeam_proto::ALPN;

use crate::error::{NetError, Result};
use crate::identity::Identity;
use crate::transport::Connection;

/// Dialling covers DNS, TLS to the relay and the QUIC handshake.
const DIAL_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Default)]
pub struct InternetConfig {
    /// Relays to use. Empty means n0's public relays, which are rate-limited
    /// and meant for development only.
    pub relays: Vec<String>,
    /// Never try a direct path. For measuring what a relayed session is like.
    pub relay_only: bool,
}

impl InternetConfig {
    /// `STREAMBEAM_RELAYS` (comma-separated URLs) and `STREAMBEAM_RELAY_ONLY=1`.
    pub fn from_env() -> Self {
        Self {
            relays: std::env::var("STREAMBEAM_RELAYS")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
            relay_only: relay_only_from_env(),
        }
    }
}

/// Whether to use the relay even where a faster route exists.
pub fn relay_only_from_env() -> bool {
    std::env::var("STREAMBEAM_RELAY_ONLY").is_ok_and(|v| v == "1")
}

fn parse_relay(url: &str) -> Result<RelayUrl> {
    url.parse()
        .map_err(|e| NetError::Other(format!("invalid relay address {url}: {e}")))
}

async fn bind(
    identity: &Identity,
    relays: RelayMode,
    relay_only: bool,
    accept: bool,
) -> Result<Endpoint> {
    let mut transport = QuicTransportConfig::builder()
        // Far smaller than on the LAN: on a slow uplink a large buffer turns
        // into seconds of delay. One big keyframe fits; beyond that the
        // sender waits, and the host lowers its bitrate.
        .datagram_send_buffer_size(256 * 1024)
        .datagram_receive_buffer_size(Some(4 * 1024 * 1024))
        .keep_alive_interval(Duration::from_secs(5))
        .max_idle_timeout(Some(
            Duration::from_secs(30)
                .try_into()
                .expect("30s idle timeout"),
        ));
    if accept {
        transport = transport.max_concurrent_bidi_streams(4_u8.into());
    }
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(&identity.secret_seed()?))
        .transport_config(transport.build())
        .relay_mode(relays);
    if accept {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    if relay_only {
        builder = builder.clear_ip_transports();
    }
    builder
        .bind()
        .await
        .map_err(|e| NetError::Other(format!("could not start the internet connection: {e:#}")))
}

/// The host side: reachable through a relay until dropped or closed.
#[derive(Debug, Clone)]
pub struct InternetListener {
    endpoint: Endpoint,
    relays: RelayMap,
}

impl InternetListener {
    /// `pinned` is the relay this host used before; it is ignored when the
    /// configuration no longer allows it.
    pub async fn bind(
        identity: &Identity,
        config: &InternetConfig,
        pinned: Option<&str>,
    ) -> Result<Self> {
        let mut relays = if config.relays.is_empty() {
            RelayMode::Default
        } else {
            let urls: Result<Vec<_>> = config.relays.iter().map(|r| parse_relay(r)).collect();
            RelayMode::custom(urls?)
        };
        if let Some(pinned) = pinned.and_then(|url| parse_relay(url).ok())
            && relays.relay_map().contains(&pinned)
        {
            relays = RelayMode::custom([pinned]);
        }
        let candidates = relays.relay_map();
        let endpoint = bind(identity, relays, config.relay_only, true).await?;
        Ok(Self {
            endpoint,
            relays: candidates,
        })
    }

    /// Whether a relay is connected, so that others can reach this host.
    pub fn is_online(&self) -> bool {
        self.endpoint
            .home_relay_status()
            .get()
            .iter()
            .any(|relay| relay.is_connected())
    }

    /// The relay this host can be dialled through right now.
    pub fn relay(&self) -> Option<String> {
        self.endpoint
            .addr()
            .relay_urls()
            .next()
            .map(|u| u.to_string())
    }

    /// Stay on one relay from now on. iroh otherwise moves to whichever is
    /// fastest at the moment, and paired devices only know the relay from
    /// their link: they could no longer find this host.
    pub async fn pin(&self, relay: &str) {
        let Ok(keep) = parse_relay(relay) else { return };
        for other in self.relays.urls::<Vec<_>>() {
            if other != keep {
                self.endpoint.remove_relay(&other).await;
            }
        }
    }

    /// Next connection attempt, or `None` once closed. The handshake is left
    /// to the caller's task so a slow peer can't hold up others.
    pub async fn accept(&self) -> Option<InternetIncoming> {
        self.endpoint.accept().await.map(InternetIncoming)
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }
}

pub struct InternetIncoming(iroh::endpoint::Incoming);

impl InternetIncoming {
    /// Where the attempt comes from, for logs.
    pub fn source(&self) -> String {
        match self.0.remote_addr() {
            IncomingAddr::Ip(addr) => addr.to_string(),
            IncomingAddr::Relay { url, .. } => format!("relay {url}"),
            other => format!("{other:?}"),
        }
    }

    pub fn refuse(self) {
        self.0.refuse();
    }

    pub async fn connect(self) -> Result<Connection> {
        self.0
            .await
            .map(Connection::from)
            .map_err(|e| NetError::ConnectionLost(format!("{e:#}")))
    }
}

/// The viewer side. Must stay alive as long as the connection it dialled.
#[derive(Debug, Clone)]
pub struct InternetDialer {
    endpoint: Endpoint,
}

impl InternetDialer {
    /// `relay` is the host's relay from its link. It is also the only relay
    /// this device talks to, so the host's choice of relay needs no matching
    /// configuration here.
    pub async fn bind(identity: &Identity, relay: &str) -> Result<Self> {
        let relays = RelayMode::custom([parse_relay(relay)?]);
        let endpoint = bind(identity, relays, relay_only_from_env(), false).await?;
        Ok(Self { endpoint })
    }

    pub async fn dial(&self, host_pubkey: [u8; 32], relay: &str) -> Result<Connection> {
        let id = EndpointId::from_bytes(&host_pubkey)
            .map_err(|e| NetError::Other(format!("invalid host key: {e}")))?;
        let addr = EndpointAddr::from_parts(id, [TransportAddr::Relay(parse_relay(relay)?)]);
        match tokio::time::timeout(DIAL_TIMEOUT, self.endpoint.connect(addr, ALPN)).await {
            Ok(Ok(conn)) => Ok(conn.into()),
            Ok(Err(e)) => Err(NetError::ConnectionLost(format!("{e:#}"))),
            Err(_) => Err(NetError::ConnectionLost(
                "no answer through the relay".into(),
            )),
        }
    }

    pub async fn close(&self) {
        self.endpoint.close().await;
    }

    /// Say goodbye in the background, so the host drops this viewer at once
    /// instead of waiting for its idle timeout. Needs a running tokio runtime.
    pub fn close_in_background(&self) {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let endpoint = self.endpoint.clone();
            rt.spawn(async move { endpoint.close().await });
        }
    }
}
