//! Robustness: every parser that sees bytes from the network must reject
//! garbage without panicking or hanging. A cheap, deterministic stand-in for
//! a fuzzer (no extra tooling, runs in CI): random bytes, plus valid inputs
//! that are truncated, bit-flipped and reordered.

use streambeam_core::FrameReassembler;
use streambeam_proto::control::{ClientMsg, HostMsg};
use streambeam_proto::fec::{decode_frame, encode_video_frame};
use streambeam_proto::frame;
use streambeam_proto::input::InputEvent;
use streambeam_proto::media::MediaHeader;

/// xorshift64*: deterministic, so a failure reproduces exactly.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

fn mutate(rng: &mut Rng, mut data: Vec<u8>) -> Vec<u8> {
    match rng.below(4) {
        0 if !data.is_empty() => {
            let cut = rng.below(data.len());
            data.truncate(cut);
        }
        1 if !data.is_empty() => {
            for _ in 0..1 + rng.below(4) {
                let i = rng.below(data.len());
                data[i] ^= 1 << rng.below(8);
            }
        }
        2 => {
            let extra = rng.below(64);
            data.extend(rng.bytes(extra));
        }
        _ if !data.is_empty() => {
            let i = rng.below(data.len());
            data[i] = rng.next() as u8;
        }
        _ => {}
    }
    data
}

#[test]
fn reassembler_survives_random_and_mangled_datagrams() {
    let mut rng = Rng(0x5eed_1234_5678_9abc);
    let mut asm = FrameReassembler::default();
    for _ in 0..20_000 {
        let len = rng.below(1500);
        let _ = asm.push_datagram(&rng.bytes(len));
        let _ = asm.take_loss_report();
    }

    // Valid frames, then the same shards mangled and shuffled.
    let mut asm = FrameReassembler::default();
    for frame_id in 0..400u16 {
        let len = 1 + rng.below(20_000);
        let payload = rng.bytes(len);
        let shards =
            encode_video_frame(frame_id, &payload, frame_id % 60 == 0, 0, 1200).expect("encode");
        let mut datagrams: Vec<Vec<u8>> = shards
            .iter()
            .map(|s| {
                let mut d = s.header.encode().to_vec();
                d.extend_from_slice(&s.payload);
                d
            })
            .collect();
        for d in datagrams.iter_mut() {
            if rng.below(5) == 0 {
                *d = mutate(&mut rng, std::mem::take(d));
            }
        }
        for i in (1..datagrams.len()).rev() {
            datagrams.swap(i, rng.below(i + 1));
        }
        for d in &datagrams {
            let _ = asm.push_datagram(d);
        }
        let _ = asm.take_loss_report();
    }
}

#[test]
fn fec_decoder_rejects_inconsistent_shard_sets() {
    let mut rng = Rng(0xfec0_fec0_fec0_fec0);
    for _ in 0..2_000 {
        let len = 1 + rng.below(8_000);
        let payload = rng.bytes(len);
        let mut shards = encode_video_frame(7, &payload, true, 0, 1200).expect("encode");
        for shard in shards.iter_mut() {
            if rng.below(4) == 0 {
                shard.payload = mutate(&mut rng, std::mem::take(&mut shard.payload));
            }
            if rng.below(8) == 0 {
                let mut header = shard.header.encode().to_vec();
                header = mutate(&mut rng, header);
                if let Ok(h) = MediaHeader::decode(&header) {
                    shard.header = h;
                }
            }
        }
        shards.retain(|_| rng.below(6) != 0);
        let _ = decode_frame(&shards);
    }
}

#[test]
fn control_and_input_decoders_reject_garbage() {
    let mut rng = Rng(0xc0de_c0de_c0de_c0de);
    let samples = [
        frame::encode_frame(&ClientMsg::Hello {
            proto_version: 7,
            client_name: "phone".into(),
            pair_proof: Some([1; 32]),
        })
        .unwrap(),
        frame::encode_frame(&HostMsg::PairAccepted {
            proto_version: 7,
            can_control: true,
        })
        .unwrap(),
        frame::encode_frame(&InputEvent::ClipboardText {
            text: "hello".into(),
        })
        .unwrap(),
    ];
    for _ in 0..30_000 {
        let bytes = if rng.below(2) == 0 {
            let len = rng.below(300);
            rng.bytes(len)
        } else {
            let base = samples[rng.below(samples.len())].clone();
            mutate(&mut rng, base)
        };
        let _ = frame::decode_frame::<ClientMsg>(&bytes);
        let _ = frame::decode_frame::<HostMsg>(&bytes);
        let _ = frame::decode_frame::<InputEvent>(&bytes);
        let _ = MediaHeader::decode(&bytes);
    }
}

#[test]
fn bitstream_parsers_survive_garbage() {
    let mut rng = Rng(0xb175_b175_b175_b175);
    for _ in 0..5_000 {
        let len = rng.below(4_000);
        let mut data = rng.bytes(len);
        // Sprinkle start codes so the Annex-B splitter actually splits.
        for _ in 0..rng.below(8) {
            if data.len() > 4 {
                let i = rng.below(data.len() - 4);
                data[i..i + 4].copy_from_slice(&[0, 0, 0, 1]);
            }
        }
        let _ = streambeam_core::annex_b::split_access_units(&data);
        let _ = streambeam_core::annex_b::extract_avc_decoder_config(&data);
        let _ = streambeam_core::annex_b::access_unit_to_avcc_sample(&data);
        let _ = streambeam_core::annex_b::idr_sample_avcc(&data);
        let _ = streambeam_core::annex_b::access_unit_without_sei(&data);
        let _ = streambeam_core::annex_b::access_unit_is_keyframe(&data);
        let _ = streambeam_core::obu::access_unit_is_keyframe(&data);
        let _ = streambeam_core::obu::obu_type_summary(&data);
        if let Some(seq) = streambeam_core::obu::extract_sequence_header(&data) {
            let _ = streambeam_core::obu::parse_sequence_header(&seq);
            let _ = streambeam_core::obu::av1c_from_sequence_header(&seq);
        }
        let _ = streambeam_core::obu::parse_sequence_header(&data);
        let _ = streambeam_core::obu::av1c_from_sequence_header(&data);
        let _ = streambeam_core::obu::access_unit_without_redundant_headers(&data);
    }
}
