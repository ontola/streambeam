//! One connection type over two QUIC stacks.
//!
//! On the LAN, StreamBeam speaks plain `quinn` to a known address. Over the
//! internet it goes through iroh, which dials by Ed25519 key, punches through
//! NATs and falls back to an encrypted relay (see [`crate::internet`] and
//! docs/WAN.md). iroh ships its own QUIC implementation, so the two stacks
//! have distinct Rust types; these enums are the only place that knows it.
//! Everything above (pairing, control, media, input) is transport-agnostic.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::Duration;

use bytes::Bytes;
use iroh::endpoint as wan;

use crate::error::{NetError, Result};

/// An authenticated QUIC connection to the other device.
#[derive(Debug, Clone)]
pub enum Connection {
    Lan(quinn::Connection),
    Internet(InternetConnection),
}

#[derive(Debug, Clone)]
pub struct InternetConnection {
    inner: wan::Connection,
    /// See [`virtual_addr`].
    addr: SocketAddr,
}

/// How the media currently travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Dialled directly on the local network.
    Lan,
    /// Over the internet, peer to peer.
    Direct,
    /// Over the internet through a relay, which only sees ciphertext.
    Relayed,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum SendDatagramError {
    #[error("datagram too large")]
    TooLarge,
    #[error("{0}")]
    Other(String),
}

/// The counters the bitrate controller and diagnostics read.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub rtt: Duration,
    pub cwnd: u64,
    pub lost_packets: u64,
    pub congestion_events: u64,
    pub udp_rx_datagrams: u64,
    pub datagram_frames_rx: u64,
}

/// `fd5b:` is a unique-local prefix no real interface here uses.
const VIRTUAL_PREFIX: u16 = 0xfd5b;

/// Internet peers have no stable IP address: the path moves between relay and
/// direct routes mid-session. The host keys clients by `SocketAddr`, so give
/// each such connection a made-up one: the IP is derived from the device key
/// (so per-address limits follow the device) and the port tells successive
/// connections of one device apart.
fn virtual_addr(peer: &[u8; 32]) -> SocketAddr {
    static NEXT: AtomicU16 = AtomicU16::new(1);
    let mut seg = [VIRTUAL_PREFIX, 0, 0, 0, 0, 0, 0, 0];
    for (s, pair) in seg[1..].iter_mut().zip(peer.chunks(2)) {
        *s = u16::from_be_bytes([pair[0], pair[1]]);
    }
    let port = NEXT.fetch_add(1, Ordering::Relaxed);
    SocketAddr::new(IpAddr::V6(Ipv6Addr::from(seg)), port)
}

/// Whether `addr` stands for an internet peer rather than a LAN address.
pub fn is_internet_addr(addr: &SocketAddr) -> bool {
    matches!(addr.ip(), IpAddr::V6(ip) if ip.segments()[0] == VIRTUAL_PREFIX)
}

impl From<quinn::Connection> for Connection {
    fn from(conn: quinn::Connection) -> Self {
        Self::Lan(conn)
    }
}

impl From<wan::Connection> for Connection {
    fn from(inner: wan::Connection) -> Self {
        let addr = virtual_addr(inner.remote_id().as_bytes());
        Self::Internet(InternetConnection { inner, addr })
    }
}

impl Connection {
    pub fn is_internet(&self) -> bool {
        matches!(self, Self::Internet(_))
    }

    /// The peer's address; a stand-in for internet peers (see
    /// [`is_internet_addr`]), so it is an identifier there, not dialable.
    pub fn remote_address(&self) -> SocketAddr {
        match self {
            Self::Lan(c) => c.remote_address(),
            Self::Internet(c) => c.addr,
        }
    }

    /// The local IP the peer reached us on; unknown for internet peers.
    pub fn local_ip(&self) -> Option<IpAddr> {
        match self {
            Self::Lan(c) => c.local_ip(),
            Self::Internet(_) => None,
        }
    }

    pub fn route(&self) -> Route {
        match self {
            Self::Lan(_) => Route::Lan,
            Self::Internet(c) => {
                let direct = c
                    .inner
                    .paths()
                    .iter()
                    .any(|p| p.is_selected() && !p.is_relay());
                if direct {
                    Route::Direct
                } else {
                    Route::Relayed
                }
            }
        }
    }

    /// The peer's Ed25519 identity, proven by the TLS handshake.
    pub fn peer_pubkey(&self) -> Result<[u8; 32]> {
        match self {
            Self::Lan(c) => crate::config::peer_pubkey(c),
            Self::Internet(c) => Ok(*c.inner.remote_id().as_bytes()),
        }
    }

    pub fn export_keying_material(
        &self,
        out: &mut [u8],
        label: &[u8],
        context: &[u8],
    ) -> Result<()> {
        match self {
            Self::Lan(c) => c
                .export_keying_material(out, label, context)
                .map_err(|e| NetError::Other(format!("tls exporter failed: {e:?}"))),
            Self::Internet(c) => c
                .inner
                .export_keying_material(out, label, context)
                .map_err(|e| NetError::Other(format!("tls exporter failed: {e:?}"))),
        }
    }

    pub async fn open_bi(&self) -> Result<(SendStream, RecvStream)> {
        match self {
            Self::Lan(c) => {
                let (s, r) = c.open_bi().await.map_err(closed)?;
                Ok((SendStream::Lan(s), RecvStream::Lan(r)))
            }
            Self::Internet(c) => {
                let (s, r) = c.inner.open_bi().await.map_err(closed)?;
                Ok((SendStream::Internet(s), RecvStream::Internet(r)))
            }
        }
    }

    pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream)> {
        match self {
            Self::Lan(c) => {
                let (s, r) = c.accept_bi().await.map_err(closed)?;
                Ok((SendStream::Lan(s), RecvStream::Lan(r)))
            }
            Self::Internet(c) => {
                let (s, r) = c.inner.accept_bi().await.map_err(closed)?;
                Ok((SendStream::Internet(s), RecvStream::Internet(r)))
            }
        }
    }

    pub async fn open_uni(&self) -> Result<SendStream> {
        match self {
            Self::Lan(c) => c.open_uni().await.map(SendStream::Lan).map_err(closed),
            Self::Internet(c) => c
                .inner
                .open_uni()
                .await
                .map(SendStream::Internet)
                .map_err(closed),
        }
    }

    pub async fn accept_uni(&self) -> Result<RecvStream> {
        match self {
            Self::Lan(c) => c.accept_uni().await.map(RecvStream::Lan).map_err(closed),
            Self::Internet(c) => c
                .inner
                .accept_uni()
                .await
                .map(RecvStream::Internet)
                .map_err(closed),
        }
    }

    pub async fn read_datagram(&self) -> Result<Bytes> {
        match self {
            Self::Lan(c) => c.read_datagram().await.map_err(closed),
            Self::Internet(c) => c.inner.read_datagram().await.map_err(closed),
        }
    }

    pub async fn send_datagram_wait(
        &self,
        data: Bytes,
    ) -> std::result::Result<(), SendDatagramError> {
        match self {
            Self::Lan(c) => c.send_datagram_wait(data).await.map_err(|e| match e {
                quinn::SendDatagramError::TooLarge => SendDatagramError::TooLarge,
                e => SendDatagramError::Other(e.to_string()),
            }),
            Self::Internet(c) => c.inner.send_datagram_wait(data).await.map_err(|e| match e {
                wan::SendDatagramError::TooLarge => SendDatagramError::TooLarge,
                e => SendDatagramError::Other(e.to_string()),
            }),
        }
    }

    pub fn max_datagram_size(&self) -> Option<usize> {
        match self {
            Self::Lan(c) => c.max_datagram_size(),
            Self::Internet(c) => c.inner.max_datagram_size(),
        }
    }

    /// Resolves once the connection is gone, with the reason.
    pub async fn closed(&self) -> String {
        match self {
            Self::Lan(c) => c.closed().await.to_string(),
            Self::Internet(c) => c.inner.closed().await.to_string(),
        }
    }

    /// Why the connection ended, or `None` while it is alive.
    pub fn close_reason(&self) -> Option<String> {
        match self {
            Self::Lan(c) => c.close_reason().map(|e| e.to_string()),
            Self::Internet(c) => c.inner.close_reason().map(|e| e.to_string()),
        }
    }

    pub fn close(&self, code: u32, reason: &[u8]) {
        match self {
            Self::Lan(c) => c.close(code.into(), reason),
            Self::Internet(c) => c.inner.close(code.into(), reason),
        }
    }

    pub fn stable_id(&self) -> usize {
        match self {
            Self::Lan(c) => c.stable_id(),
            Self::Internet(c) => c.inner.stable_id(),
        }
    }

    pub fn stats(&self) -> Stats {
        match self {
            Self::Lan(c) => {
                let s = c.stats();
                Stats {
                    rtt: s.path.rtt,
                    cwnd: s.path.cwnd,
                    lost_packets: s.path.lost_packets,
                    congestion_events: s.path.congestion_events,
                    udp_rx_datagrams: s.udp_rx.datagrams,
                    datagram_frames_rx: s.frame_rx.datagram,
                }
            }
            Self::Internet(c) => {
                // Loss is only meaningful on the path carrying the media: a
                // hole-punching probe that got nowhere is not congestion.
                let s = c.inner.stats();
                let path = c
                    .inner
                    .paths()
                    .iter()
                    .find(|p| p.is_selected())
                    .map(|p| p.stats());
                Stats {
                    rtt: path.as_ref().map(|p| p.rtt).unwrap_or_default(),
                    cwnd: path.as_ref().map(|p| p.cwnd).unwrap_or_default(),
                    lost_packets: path.as_ref().map_or(0, |p| p.lost_packets),
                    congestion_events: path.as_ref().map_or(0, |p| p.congestion_events),
                    udp_rx_datagrams: s.udp_rx.datagrams,
                    datagram_frames_rx: s.frame_rx.datagram,
                }
            }
        }
    }
}

fn closed(e: impl std::fmt::Display) -> NetError {
    NetError::ConnectionLost(e.to_string())
}

#[derive(Debug)]
pub enum SendStream {
    Lan(quinn::SendStream),
    Internet(wan::SendStream),
}

impl SendStream {
    pub async fn write_all(&mut self, data: &[u8]) -> Result<()> {
        match self {
            Self::Lan(s) => s.write_all(data).await.map_err(|_| NetError::StreamClosed),
            Self::Internet(s) => s.write_all(data).await.map_err(|_| NetError::StreamClosed),
        }
    }

    pub fn finish(&mut self) -> Result<()> {
        match self {
            Self::Lan(s) => s.finish().map_err(|_| NetError::StreamClosed),
            Self::Internet(s) => s.finish().map_err(|_| NetError::StreamClosed),
        }
    }

    /// Resolves when the peer has read everything, or stopped the stream.
    pub async fn stopped(&self) -> Result<()> {
        match self {
            Self::Lan(s) => s.stopped().await.map(drop).map_err(closed),
            Self::Internet(s) => s.stopped().await.map(drop).map_err(closed),
        }
    }
}

#[derive(Debug)]
pub enum RecvStream {
    Lan(quinn::RecvStream),
    Internet(wan::RecvStream),
}

impl RecvStream {
    pub async fn read_exact(&mut self, buf: &mut [u8]) -> Result<()> {
        match self {
            Self::Lan(s) => s.read_exact(buf).await.map_err(|_| NetError::StreamClosed),
            Self::Internet(s) => s.read_exact(buf).await.map_err(|_| NetError::StreamClosed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_addresses_follow_the_device_and_differ_per_connection() {
        let a1 = virtual_addr(&[7; 32]);
        let a2 = virtual_addr(&[7; 32]);
        let b = virtual_addr(&[8; 32]);
        assert_eq!(a1.ip(), a2.ip());
        assert_ne!(a1, a2);
        assert_ne!(a1.ip(), b.ip());
        assert!(is_internet_addr(&a1));
        assert!(!is_internet_addr(&"192.168.1.4:47989".parse().unwrap()));
        assert!(!is_internet_addr(&"[fe80::1]:47989".parse().unwrap()));
    }
}
