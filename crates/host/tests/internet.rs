//! Connecting from outside the network, against a real relay on localhost:
//! pairing, media, input permission rules and switching access off again.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use iroh_relay::server::{RelayConfig, RelayUrls, Server, ServerConfig};
use streambeam_core::{
    ClientSession, connect_as_identity, connect_known_via, fallback_video_caps, send_input,
};
use streambeam_host::{HostConfig, HostControls, InternetStatus, PairApproval, server};
use streambeam_net::{InternetConfig, Route};
use streambeam_proto::input::InputEvent;
use streambeam_proto::pair::PairInfo;

/// An address nothing answers on, standing in for "the host's LAN, seen from
/// somewhere else" (TEST-NET-1, RFC 5737).
const ELSEWHERE: &str = "192.0.2.1:47989";

struct Host {
    controls: Arc<HostControls>,
    links: Receiver<String>,
    approvals: Receiver<PairApproval>,
    dir: PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.controls.request_shutdown();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn start_relay() -> (Server, String) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let url = format!("http://{addr}");
    let mut relay = RelayConfig::new(addr);
    relay.relay_urls = Some(RelayUrls::new([url.parse().unwrap()]).unwrap());
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    (Server::spawn(config).await.unwrap(), url)
}

fn start_host(name: &str, relays: &[&str], relay_only: bool) -> Host {
    // SAFETY: every test in this binary wants the same values, set before any
    // host runs.
    unsafe {
        std::env::set_var("STREAMBEAM_NO_MDNS", "1");
        std::env::set_var("STREAMBEAM_MOCK", "1");
    }
    let dir = std::env::temp_dir().join(format!("streambeam-wan-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (link_tx, links) = channel();
    let (approval_tx, approvals) = channel();
    let controls = Arc::new(HostControls::new());
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        host_name: format!("test-{name}"),
        fps: 30,
        max_encode_dim: 640,
        token_ttl_secs: 600,
        identity_path: dir.join("host_identity.pkcs8"),
        paired_store: Some(dir.join("paired.json")),
        pairing_payload_tx: Some(link_tx),
        pairing_request_tx: Some(approval_tx),
        controls: controls.clone(),
        audio_tone_fallback: false,
        internet: InternetConfig {
            relays: relays.iter().map(|r| r.to_string()).collect(),
            relay_only,
        },
    };
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(server::run(config)).unwrap();
    });
    Host {
        controls,
        links,
        approvals,
        dir,
        thread: Some(thread),
    }
}

impl Host {
    /// The next link the host shows, as someone elsewhere would use it.
    fn next_link(&self) -> PairInfo {
        let link = self
            .links
            .recv_timeout(Duration::from_secs(15))
            .expect("pairing link");
        let mut info = PairInfo::decode_payload(&link).unwrap();
        info.addrs = vec![ELSEWHERE.parse().unwrap()];
        info
    }

    fn identity(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.pkcs8"))
    }

    /// Turn internet access on and pair a viewer through the link.
    async fn pair(&self) -> (PairInfo, ClientSession) {
        let lan_only = self.next_link();
        assert_eq!(lan_only.relay, None, "internet access starts off");
        self.controls.set_internet_access(true);
        let info = self.next_link();
        assert!(info.relay.is_some());
        assert_eq!(
            info.token, lan_only.token,
            "a link that was already copied must keep working"
        );

        let payload = info.encode_payload().unwrap();
        let id = self.identity("helper");
        let connecting = tokio::spawn(async move {
            connect_as_identity(&payload, "helper", Some(&id), fallback_video_caps())
                .await
                .map_err(|e| e.to_string())
        });
        let prompt = tokio::task::block_in_place(|| {
            self.approvals
                .recv_timeout(Duration::from_secs(20))
                .expect("the owner is asked")
        });
        assert!(prompt.proof_verified);
        assert!(streambeam_net::is_internet_addr(&prompt.client_addr));
        prompt.respond.send(true).unwrap();
        let session = connecting.await.unwrap().expect("paired over the relay");
        (info, session)
    }
}

async fn expect_video(session: &ClientSession) {
    for _ in 0..30 {
        tokio::time::timeout(Duration::from_secs(5), session.conn.read_datagram())
            .await
            .expect("video keeps flowing")
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pairs_streams_and_reconnects_through_a_relay() {
    let (_relay, url) = start_relay().await;
    let host = start_host("relayed", &[&url], true);
    let (info, mut session) = host.pair().await;
    assert_eq!(session.conn.route(), Route::Relayed);
    assert_eq!(host.controls.internet_status(), InternetStatus::Online);
    expect_video(&session).await;
    send_input(&mut session, InputEvent::MouseMove { dx: 1, dy: 1 })
        .await
        .unwrap();
    assert!(host.controls.clients()[0].can_control());
    drop(session);

    // A paired device gets back in without a link or another prompt.
    let session = connect_known_via(
        info.host_pubkey,
        info.addrs[0],
        info.relay.as_deref(),
        "helper",
        &host.identity("helper"),
        fallback_video_caps(),
    )
    .await
    .expect("reconnect through the relay");
    expect_video(&session).await;

    // Switching access off ends the session and takes the relay out of the link.
    host.controls.set_internet_access(false);
    tokio::time::timeout(Duration::from_secs(10), session.conn.closed())
        .await
        .expect("the session ends with internet access");
    let last = std::iter::from_fn(|| host.links.recv_timeout(Duration::from_secs(4)).ok())
        .last()
        .expect("a new link");
    assert_eq!(PairInfo::decode_payload(&last).unwrap().relay, None);
    assert_eq!(host.controls.internet_status(), InternetStatus::Off);
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_without_the_link_never_reach_the_owner() {
    let (_relay, url) = start_relay().await;
    let host = start_host("stranger", &[&url], true);
    host.next_link();
    host.controls.set_internet_access(true);
    let info = host.next_link();
    let err = connect_known_via(
        info.host_pubkey,
        info.addrs[0],
        info.relay.as_deref(),
        "stranger",
        &host.identity("stranger"),
        fallback_video_caps(),
    )
    .await
    .expect_err("no link, no entry");
    assert!(err.to_string().contains("requires a current link"), "{err}");
    assert!(host.approvals.try_recv().is_err(), "no prompt was shown");
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_to_a_direct_path_when_there_is_one() {
    let (_relay, url) = start_relay().await;
    let host = start_host("direct", &[&url], false);
    let (_, session) = host.pair().await;
    tokio::time::timeout(Duration::from_secs(20), async {
        while session.conn.route() != Route::Direct {
            session.conn.read_datagram().await.unwrap();
        }
    })
    .await
    .expect("upgraded from the relay to a direct path");
    expect_video(&session).await;
}

/// Saved devices look for the host on the relay from their link, so it must
/// not wander to another one.
#[tokio::test(flavor = "multi_thread")]
async fn keeps_using_the_same_relay() {
    let (_relay_a, a) = start_relay().await;
    let (_relay_b, b) = start_relay().await;
    let host = start_host("pinned", &[&a, &b], true);
    host.next_link();
    let saved = host.dir.join("internet_relay");
    for expected in [&a, &b] {
        std::fs::write(&saved, expected).unwrap();
        host.controls.set_internet_access(true);
        let relay = host.next_link().relay.expect("a relay in the link");
        assert_eq!(relay.trim_end_matches('/'), expected);
        host.controls.set_internet_access(false);
        assert_eq!(host.next_link().relay, None);
    }

    // Without a saved relay it picks one, and remembers it.
    std::fs::remove_file(&saved).unwrap();
    host.controls.set_internet_access(true);
    let relay = host.next_link().relay;
    assert_eq!(relay, std::fs::read_to_string(&saved).ok());
}
