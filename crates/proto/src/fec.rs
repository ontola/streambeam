//! Reed-Solomon frame sharding and recovery.

use reed_solomon_simd::ReedSolomonEncoder;

use crate::ProtoError;
use crate::media::{self, DEFAULT_FEC_RATIO, FLAG_KEYFRAME, FLAG_PARITY, MediaHeader};

/// Maximum data shards per frame. `k`/`r` are `u16` wire fields (max 65535),
/// but we cap well below that: reed-solomon-simd's supported recovery ratio
/// shrinks as shard counts approach the tens of thousands, and no realistic
/// single access unit needs anywhere near this many 1200-byte shards anyway
/// (16,384 covers a ~19 MB frame).
pub const MAX_DATA_SHARDS: usize = 16_384;

/// Whether Reed-Solomon can encode/decode this `(k, r)` pair.
pub fn fec_params_supported(k: usize, r: usize) -> bool {
    if k == 0 {
        return false;
    }
    ReedSolomonEncoder::supports(k, r)
}

/// Largest data-shard count that fits within [`MAX_DATA_SHARDS`] and the RS codec.
pub fn max_supported_data_shards() -> usize {
    let mut lo = 1usize;
    let mut hi = MAX_DATA_SHARDS;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        let r = media::parity_count(mid, DEFAULT_FEC_RATIO);
        if fec_params_supported(mid, r) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    lo
}

/// One encoded shard: header + payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaShard {
    pub header: MediaHeader,
    pub payload: Vec<u8>,
}

impl MediaShard {
    /// The wire datagram: encoded header followed by the payload, in one
    /// exactly-sized allocation.
    pub fn to_datagram(&self) -> Vec<u8> {
        let mut dg = Vec::with_capacity(media::MEDIA_HEADER_LEN + self.payload.len());
        dg.extend_from_slice(&self.header.encode());
        dg.extend_from_slice(&self.payload);
        dg
    }
}

/// Split `frame` into K data + R parity shards, each wrapped in a [`MediaShard`].
pub fn encode_frame(
    channel: u8,
    frame_id: u16,
    frame: &[u8],
    keyframe: bool,
    capture_ts_us: u32,
    max_datagram_size: usize,
    fec_ratio: f64,
) -> Result<Vec<MediaShard>, ProtoError> {
    let shard_len = media::shard_payload_len(max_datagram_size);
    if shard_len == 0 {
        return Err(ProtoError::Invalid {
            field: "max_datagram_size",
            value: max_datagram_size as u64,
        });
    }

    let k = frame.len().div_ceil(shard_len);
    if k == 0 {
        return Err(ProtoError::Invalid {
            field: "frame_len",
            value: 0,
        });
    }
    if k > MAX_DATA_SHARDS {
        return Err(ProtoError::FrameTooLarge {
            max: MAX_DATA_SHARDS,
            frame_len: frame.len(),
            shard_len,
        });
    }

    let r = media::parity_count(k, fec_ratio);
    let total = k + r;
    if total > u16::MAX as usize {
        return Err(ProtoError::FrameTooLarge {
            max: u16::MAX as usize,
            frame_len: frame.len(),
            shard_len,
        });
    }
    if !fec_params_supported(k, r) {
        return Err(ProtoError::FrameTooLarge {
            max: max_supported_data_shards(),
            frame_len: frame.len(),
            shard_len,
        });
    }

    let mut data_shards = vec![vec![0u8; shard_len]; k];
    for (i, chunk) in frame.chunks(shard_len).enumerate() {
        data_shards[i][..chunk.len()].copy_from_slice(chunk);
    }

    let parity = if r > 0 {
        reed_solomon_simd::encode(k, r, data_shards.iter())?
    } else {
        Vec::new()
    };

    let flags_base = if keyframe { FLAG_KEYFRAME } else { 0 };
    let frame_len = frame.len() as u32;
    let k_u16 = k as u16;
    let r_u16 = r as u16;

    let mut out = Vec::with_capacity(total);
    for (idx, payload) in data_shards.into_iter().enumerate() {
        out.push(MediaShard {
            header: MediaHeader {
                channel,
                flags: flags_base,
                frame_id,
                shard_index: idx as u16,
                k: k_u16,
                r: r_u16,
                frame_len,
                capture_ts_us,
            },
            payload,
        });
    }
    for (i, payload) in parity.into_iter().enumerate() {
        out.push(MediaShard {
            header: MediaHeader {
                channel,
                flags: flags_base | FLAG_PARITY,
                frame_id,
                shard_index: (k + i) as u16,
                k: k_u16,
                r: r_u16,
                frame_len,
                capture_ts_us,
            },
            payload,
        });
    }
    Ok(out)
}

/// Recover the original frame bytes from any K of K+R received shards.
pub fn decode_frame(shards: &[MediaShard]) -> Result<Vec<u8>, ProtoError> {
    if shards.is_empty() {
        return Err(ProtoError::NotEnoughShards { have: 0, need: 1 });
    }

    let h0 = &shards[0].header;
    let k = usize::from(h0.k);
    let r = usize::from(h0.r);
    let frame_len = h0.frame_len as usize;
    let shard_len = shards[0].payload.len();

    if k == 0 || k > MAX_DATA_SHARDS {
        return Err(ProtoError::Invalid {
            field: "k",
            value: k as u64,
        });
    }
    let expected_r = media::parity_count(k, DEFAULT_FEC_RATIO);
    if r > expected_r.saturating_add(1) {
        return Err(ProtoError::Invalid {
            field: "r",
            value: r as u64,
        });
    }
    if !fec_params_supported(k, r) {
        return Err(ProtoError::Invalid {
            field: "shard_count",
            value: ((k as u64) << 32) | r as u64,
        });
    }
    if frame_len == 0 || frame_len > k.saturating_mul(shard_len) {
        return Err(ProtoError::Invalid {
            field: "frame_len",
            value: frame_len as u64,
        });
    }

    if shard_len == 0 || !shard_len.is_multiple_of(2) {
        return Err(ProtoError::Invalid {
            field: "shard_len",
            value: shard_len as u64,
        });
    }

    for s in shards {
        if s.header.frame_id != h0.frame_id
            || s.header.k != h0.k
            || s.header.r != h0.r
            || s.header.frame_len != h0.frame_len
            || s.payload.len() != shard_len
        {
            return Err(ProtoError::Invalid {
                field: "shard_header_mismatch",
                value: 0,
            });
        }
    }

    if shards.len() < k {
        return Err(ProtoError::NotEnoughShards {
            have: shards.len(),
            need: k,
        });
    }

    // One pass: index every shard by position, skipping duplicates. A
    // reassembler normally dedups already, but a duplicate must not be able
    // to stand in for a missing shard (or trip the RS codec's own
    // duplicate-index error) on the way here.
    let mut by_idx: Vec<Option<&[u8]>> = vec![None; k + r];
    let mut have_data = 0usize;
    let mut have_total = 0usize;
    for s in shards {
        let idx = usize::from(s.header.shard_index);
        if s.header.is_parity() != (idx >= k) {
            return Err(ProtoError::Invalid {
                field: if s.header.is_parity() {
                    "parity_index"
                } else {
                    "data_index"
                },
                value: idx as u64,
            });
        }
        let Some(slot) = by_idx.get_mut(idx) else {
            return Err(ProtoError::Invalid {
                field: "parity_index",
                value: idx as u64,
            });
        };
        if slot.is_none() {
            *slot = Some(&s.payload);
            have_total += 1;
            if idx < k {
                have_data += 1;
            }
        }
    }
    if have_total < k {
        return Err(ProtoError::NotEnoughShards {
            have: have_total,
            need: k,
        });
    }

    let mut frame = Vec::with_capacity(k * shard_len);
    if have_data == k {
        // Lossless fast path: the frame is just the data shards in order.
        for data in by_idx[..k].iter().flatten() {
            frame.extend_from_slice(data);
        }
    } else {
        let originals = by_idx[..k]
            .iter()
            .enumerate()
            .filter_map(|(i, d)| d.map(|d| (i, d)));
        let recoveries = by_idx[k..]
            .iter()
            .enumerate()
            .filter_map(|(i, d)| d.map(|d| (i, d)));
        let mut restored = reed_solomon_simd::decode(k, r, originals, recoveries)?;
        for (idx, data) in by_idx[..k].iter().enumerate() {
            match data {
                Some(d) => frame.extend_from_slice(d),
                None => frame.extend_from_slice(&restored.remove(&idx).ok_or(
                    ProtoError::NotEnoughShards {
                        have: have_total,
                        need: k,
                    },
                )?),
            }
        }
    }

    frame.truncate(frame_len);
    Ok(frame)
}

/// Convenience wrapper using the default FEC ratio.
pub fn encode_video_frame(
    frame_id: u16,
    frame: &[u8],
    keyframe: bool,
    capture_ts_us: u32,
    max_datagram_size: usize,
) -> Result<Vec<MediaShard>, ProtoError> {
    encode_frame(
        media::CHANNEL_VIDEO,
        frame_id,
        frame,
        keyframe,
        capture_ts_us,
        max_datagram_size,
        DEFAULT_FEC_RATIO,
    )
}

/// One 10 ms Opus packet on the audio channel (K=1, R=0, no RS framing).
pub fn encode_audio_packet(packet_id: u16, opus_frame: &[u8], capture_ts_us: u32) -> MediaShard {
    MediaShard {
        header: MediaHeader {
            channel: media::CHANNEL_AUDIO,
            flags: 0,
            frame_id: packet_id,
            shard_index: 0,
            k: 1,
            r: 0,
            frame_len: opus_frame.len() as u32,
            capture_ts_us,
        },
        payload: opus_frame.to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::Rng;

    const MTU: usize = 1300;

    #[test]
    fn datagram_is_header_then_payload() {
        let shards = encode_video_frame(3, &[1, 2, 3, 4], true, 5, MTU).unwrap();
        let dg = shards[0].to_datagram();
        assert_eq!(dg.len(), media::MEDIA_HEADER_LEN + shards[0].payload.len());
        assert_eq!(MediaHeader::decode(&dg).unwrap(), shards[0].header);
        assert_eq!(&dg[media::MEDIA_HEADER_LEN..], &shards[0].payload[..]);
    }

    #[test]
    fn duplicate_shards_cannot_stand_in_for_missing_ones() {
        let frame: Vec<u8> = (0..8_000).map(|i| (i % 251) as u8).collect();
        let shards = encode_video_frame(1, &frame, false, 0, MTU).unwrap();
        let k = usize::from(shards[0].header.k);
        // k entries, but shard 0 twice and shard 1 missing.
        let mut kept: Vec<_> = shards[..k].to_vec();
        kept[1] = shards[0].clone();
        assert!(matches!(
            decode_frame(&kept),
            Err(ProtoError::NotEnoughShards { .. })
        ));
        // A duplicate next to a full set is harmless.
        kept[1] = shards[1].clone();
        kept.push(shards[0].clone());
        assert_eq!(decode_frame(&kept).unwrap(), frame);
    }

    #[test]
    fn shuffled_shards_with_loss_still_decode() {
        // The first r data shards lost and recovered from parity, with the
        // input in reverse order: decode must index by shard_index, not by
        // position in the slice.
        let frame: Vec<u8> = (0..6_000).map(|i| (i * 7 % 251) as u8).collect();
        let shards = encode_video_frame(9, &frame, false, 0, MTU).unwrap();
        let k = usize::from(shards[0].header.k);
        let r = usize::from(shards[0].header.r);
        let mut kept: Vec<_> = shards[r..].to_vec();
        kept.reverse();
        assert_eq!(kept.len(), k);
        assert_eq!(decode_frame(&kept).unwrap(), frame);
    }

    #[test]
    fn roundtrip_no_loss() {
        let frame: Vec<u8> = (0..5_000).map(|i| (i % 251) as u8).collect();
        let shards = encode_video_frame(7, &frame, true, 99, MTU).unwrap();
        let recovered = decode_frame(&shards).unwrap();
        assert_eq!(recovered, frame);
    }

    #[test]
    fn recover_with_data_loss() {
        let frame: Vec<u8> = (0..8_000).map(|i| (i % 251) as u8).collect();
        let shards = encode_video_frame(1, &frame, false, 0, MTU).unwrap();
        let k = usize::from(shards[0].header.k);
        // Drop first data shard; fill with parity until we have k shards.
        let kept: Vec<_> = shards
            .iter()
            .filter(|s| !s.header.is_parity() && s.header.shard_index != 0)
            .chain(shards.iter().filter(|s| s.header.is_parity()))
            .take(k)
            .cloned()
            .collect();
        assert_eq!(kept.len(), k);
        let recovered = decode_frame(&kept).unwrap();
        assert_eq!(recovered, frame);
    }

    #[test]
    fn max_supported_data_shards_within_rs_limits() {
        let max_k = max_supported_data_shards();
        assert!(max_k >= 256, "expected at least 256 data shards supported");
        let r = media::parity_count(max_k, DEFAULT_FEC_RATIO);
        assert!(fec_params_supported(max_k, r));
        assert!(max_k <= MAX_DATA_SHARDS);
    }

    #[test]
    fn random_loss_property() {
        let mut rng = rand::rng();
        for _ in 0..20 {
            let len = rng.random_range(100..20_000);
            let frame: Vec<u8> = (0..len).map(|_| rng.random()).collect();
            let shards = encode_video_frame(rng.random(), &frame, false, 0, MTU).unwrap();
            let k = usize::from(shards[0].header.k);
            let mut indices: Vec<usize> = (0..shards.len()).collect();
            // Keep exactly k random shards.
            for i in 0..shards.len() - k {
                let j = rng.random_range(i..shards.len());
                indices.swap(i, j);
            }
            let kept: Vec<_> = indices[..k].iter().map(|&i| shards[i].clone()).collect();
            let recovered = decode_frame(&kept).unwrap();
            assert_eq!(recovered, frame);
        }
    }
}
