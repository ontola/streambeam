//! Control messages on stream S0 (client ↔ host).

use std::net::SocketAddr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoCaps {
    pub h264: bool,
    pub hevc: bool,
    pub av1: bool,
    pub max_width: u16,
    pub max_height: u16,
    pub max_fps: u8,
    /// Stable platform display identifier, or `None` for the host's primary
    /// display. Applied when the session starts.
    pub display_id: Option<u32>,
    /// The client can decode **and display** HDR10 (10-bit PQ / BT.2020).
    ///
    /// Both halves matter: decoding 10-bit into an SDR compositor gets you a
    /// tone-mapped-by-accident picture, which is what this whole feature
    /// exists to avoid. A host that sees this false tone-maps to SDR itself
    /// (docs/HDR.md).
    pub hdr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioCaps {
    pub opus: bool,
    pub max_channels: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioParams {
    pub sample_rate: u32,
    pub channels: u8,
    pub frame_ms: u8,
}

/// Host power transition a client may request (v4+).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerAction {
    Sleep,
    Hibernate,
}

/// Input semantics exposed by the host OS for this session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostInputMode {
    /// Desktop-style pointer, wheel and keyboard injection.
    Mouse,
    /// Native absolute touch contacts, including multi-touch.
    Touch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello {
        proto_version: u8,
        client_name: String,
        pair_proof: Option<[u8; 32]>,
    },
    SessionRequest {
        video: VideoCaps,
        audio: AudioCaps,
        bitrate_kbps: u32,
    },
    RequestIdr,
    /// Reference-Frame-Invalidation (RFI) recovery: the client lost video
    /// frame_ids `[first_frame, last_frame]` (inclusive, wrapping) but still
    /// holds a recent-enough known-good frame to reference instead — cheaper
    /// than `RequestIdr` since the host can encode a plain P-frame that skips
    /// these as references rather than a full keyframe. See
    /// `streambeam_core::reassemble::LossReport` for how the client decides
    /// between this and `RequestIdr`.
    InvalidateRefFrames {
        first_frame: u16,
        last_frame: u16,
    },
    SetBitrate {
        kbps: u32,
    },
    Ping {
        t_us: u64,
    },
    Bye,
    /// Ask the host to suspend (v4+). Only honored on an authenticated
    /// session, like every other control message; the host sends
    /// [`HostMsg::PowerAck`] best-effort before the box goes down (the QUIC
    /// connection dies the moment it suspends — don't wait for more).
    RequestPower {
        action: PowerAction,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    PairAck,
    PairReject {
        reason: String,
    },
    DisplayList {
        displays: Vec<DisplayInfo>,
        selected_id: u32,
    },
    SessionAccept {
        session_id: u64,
        codec: String,
        width: u16,
        height: u16,
        fps: u8,
        audio: AudioParams,
        input_mode: HostInputMode,
    },
    CodecConfig {
        data: Vec<u8>,
    },
    Rumble {
        pad: u8,
        low: u16,
        high: u16,
    },
    HostStats {
        capture_us: u32,
        encode_us: u32,
        send_queue: u16,
    },
    /// UTF-8 text clipboard update from the host. Only sent to an
    /// authenticated viewer; clients de-duplicate echoes locally.
    ClipboardText {
        text: String,
    },
    Pong {
        t_us: u64,
    },
    Bye,
    /// Best-effort acknowledgement of [`ClientMsg::RequestPower`] (v4+).
    PowerAck,
    /// Wake-on-LAN facts (v4+), sent once after session accept so the client
    /// can cache them (`SavedHost`) and wake this host later while it is
    /// unreachable. Inside the authenticated post-`Hello` channel, same
    /// trust level as everything else here. `broadcast` is the subnet
    /// broadcast for the interface the host serves on (falls back to
    /// 255.255.255.255:9 client-side when `None`).
    WakeInfo {
        mac: [u8; 6],
        broadcast: Option<SocketAddr>,
    },
    /// v7 replacement for [`HostMsg::PairAck`], sent only to a client whose
    /// `Hello` announced v7 or later. `proto_version` is the negotiated
    /// version (the lower of both sides'); `can_control` is `false` when the
    /// host owner made this device view-only, in which case the host ignores
    /// its input, clipboard and power requests.
    PairAccepted {
        proto_version: u8,
        can_control: bool,
    },
    /// v7: the host owner changed whether this device may control the host
    /// during the session.
    ControlChanged {
        can_control: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame;

    #[test]
    fn client_msg_roundtrip() {
        let msg = ClientMsg::Hello {
            proto_version: 1,
            client_name: "devclient".into(),
            pair_proof: Some([7u8; 32]),
        };
        let bytes = frame::encode_frame(&msg).unwrap();
        let (decoded, _) = frame::decode_frame::<ClientMsg>(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn invalidate_ref_frames_roundtrip() {
        let msg = ClientMsg::InvalidateRefFrames {
            first_frame: 65_534,
            last_frame: 3,
        };
        let bytes = frame::encode_frame(&msg).unwrap();
        let (decoded, _) = frame::decode_frame::<ClientMsg>(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn host_msg_roundtrip() {
        let msg = HostMsg::PairReject {
            reason: "bad token".into(),
        };
        let bytes = frame::encode_frame(&msg).unwrap();
        let (decoded, _) = frame::decode_frame::<HostMsg>(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn display_list_roundtrip() {
        let msg = HostMsg::DisplayList {
            displays: vec![DisplayInfo {
                id: 42,
                name: "Built-in display".into(),
                width: 3024,
                height: 1964,
                primary: true,
            }],
            selected_id: 42,
        };
        let bytes = frame::encode_frame(&msg).unwrap();
        let (decoded, _) = frame::decode_frame::<HostMsg>(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn v7_messages_append_after_v6_variants() {
        // A v6 peer decodes by variant index: the v6 variants must keep their
        // positions, and the v7 ones must come after them.
        let ack = postcard::to_allocvec(&HostMsg::PairAck).unwrap();
        assert_eq!(ack[0], 0);
        let wake = postcard::to_allocvec(&HostMsg::WakeInfo {
            mac: [0; 6],
            broadcast: None,
        })
        .unwrap();
        let accepted = postcard::to_allocvec(&HostMsg::PairAccepted {
            proto_version: 7,
            can_control: true,
        })
        .unwrap();
        assert!(accepted[0] > wake[0]);
        for msg in [
            HostMsg::PairAccepted {
                proto_version: 7,
                can_control: false,
            },
            HostMsg::ControlChanged { can_control: true },
        ] {
            let bytes = frame::encode_frame(&msg).unwrap();
            let (decoded, _) = frame::decode_frame::<HostMsg>(&bytes).unwrap();
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn clipboard_roundtrip() {
        let msg = HostMsg::ClipboardText {
            text: "hello from host".into(),
        };
        let bytes = frame::encode_frame(&msg).unwrap();
        let (decoded, _) = frame::decode_frame::<HostMsg>(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }
}
