//! Pure wire types and framing for the StreamBeam protocol.
//!
//! No I/O in this crate: everything here is deterministic bytes-in/bytes-out,
//! so it builds and tests on any platform. The wire format is documented in
//! `docs/PROTOCOL.md`, which must be kept in lockstep with this crate.

pub mod control;
pub mod fec;
pub mod frame;
pub mod input;
pub mod media;
pub mod pair;

/// Newest protocol version this build speaks.
pub const PROTO_VERSION: u8 = 7;

/// Oldest peer version this build still talks to. Everything from this
/// version up to [`PROTO_VERSION`] is *append-only*: new message variants go
/// at the end of their enum and are only sent to a peer that negotiated a
/// version that has them, so an older peer never sees bytes it can't decode.
pub const MIN_PROTO_VERSION: u8 = 6;

/// Format version of the `sbm1:` pairing payload. Separate from
/// [`PROTO_VERSION`] so a protocol bump doesn't stop older apps from scanning
/// a newer host's QR code (the payload layout hasn't changed since v6).
pub const PAIR_PAYLOAD_VERSION: u8 = 6;

/// The version both sides use with a peer that announced `peer`, or `None`
/// when that peer is too old (or claims a future version we can't verify
/// is append-compatible, which [`negotiate`] treats as "speak ours").
pub fn negotiate(peer: u8) -> Option<u8> {
    (peer >= MIN_PROTO_VERSION).then(|| peer.min(PROTO_VERSION))
}

/// ALPN identifier for the QUIC connection.
pub const ALPN: &[u8] = b"streambeam/1";

#[derive(Debug, thiserror::Error)]
pub enum ProtoError {
    #[error("buffer too short: need {need} bytes, got {got}")]
    TooShort { need: usize, got: usize },
    #[error("invalid value for {field}: {value}")]
    Invalid { field: &'static str, value: u64 },
    #[error("frame exceeds {max} shards (frame_len {frame_len}, shard_len {shard_len})")]
    FrameTooLarge {
        max: usize,
        frame_len: usize,
        shard_len: usize,
    },
    #[error("not enough shards to recover frame: have {have}, need {need}")]
    NotEnoughShards { have: usize, need: usize },
    #[error("reed-solomon: {0}")]
    ReedSolomon(#[from] reed_solomon_simd::Error),
    #[error("postcard: {0}")]
    Postcard(#[from] postcard::Error),
    #[error("{0}")]
    BadPairPayload(&'static str),
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn negotiates_the_lower_of_two_supported_versions() {
        assert_eq!(negotiate(PROTO_VERSION), Some(PROTO_VERSION));
        assert_eq!(negotiate(MIN_PROTO_VERSION), Some(MIN_PROTO_VERSION));
        assert_eq!(negotiate(PROTO_VERSION + 1), Some(PROTO_VERSION));
        assert_eq!(negotiate(MIN_PROTO_VERSION - 1), None);
    }
}
