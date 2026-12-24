//! Rough timings for the media plane's CPU work: FEC sharding on the host,
//! reassembly and recovery on the viewer.
//!
//! `cargo run --release -p streambeam-core --example media_bench`
//!
//! Sizes: a typical 1080p P-frame, a 1080p keyframe and a 4K keyframe.

use std::time::{Duration, Instant};

use streambeam_core::FrameReassembler;
use streambeam_proto::fec::{MediaShard, decode_frame, encode_video_frame};

const MTU: usize = 1300;
const ROUNDS: u32 = 200;

fn time(mut f: impl FnMut()) -> Duration {
    f(); // warm up (the RS engine builds its tables on first use)
    let start = Instant::now();
    for _ in 0..ROUNDS {
        f();
    }
    start.elapsed() / ROUNDS
}

fn main() {
    println!(
        "{:>10} {:>6} {:>10} {:>10} {:>12} {:>12}",
        "frame", "shards", "shard", "reassemble", "decode", "decode 10%"
    );
    for size in [20_000usize, 300_000, 1_500_000] {
        let frame: Vec<u8> = (0..size).map(|i| (i * 7 % 251) as u8).collect();
        let shards = encode_video_frame(1, &frame, false, 0, MTU).unwrap();
        let k = usize::from(shards[0].header.k);
        let datagrams: Vec<Vec<u8>> = shards.iter().map(MediaShard::to_datagram).collect();
        let data_only: Vec<MediaShard> = shards[..k].to_vec();
        // Lose 10% of the data shards and make up for them with parity.
        let lost = (k / 10).max(1);
        let lossy: Vec<MediaShard> = shards[lost..lost + k].to_vec();

        let shard = time(|| {
            std::hint::black_box(encode_video_frame(1, &frame, false, 0, MTU).unwrap());
        });
        let reassemble = time(|| {
            let mut asm = FrameReassembler::default();
            for dg in &datagrams {
                if asm.push_datagram(dg).unwrap().is_some() {
                    break;
                }
            }
        });
        let decode = time(|| {
            std::hint::black_box(decode_frame(&data_only).unwrap());
        });
        let decode_lossy = time(|| {
            std::hint::black_box(decode_frame(&lossy).unwrap());
        });
        println!(
            "{:>8}kB {:>6} {:>10.1?} {:>10.1?} {:>12.1?} {:>12.1?}",
            size / 1000,
            shards.len(),
            shard,
            reassemble,
            decode,
            decode_lossy
        );
    }
}
