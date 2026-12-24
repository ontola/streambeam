//! Spreading one frame's datagrams over part of its frame interval.
//!
//! Sent back to back, a frame's datagrams overflow a Wi-Fi access point's
//! transmit queue and the tail is lost even on a good link: bursts of only
//! 30 to 80 datagrams did this in July 2026 (see docs/PROGRESS.md). So two
//! things matter, and they pull against each other: no burst may get large,
//! and pacing must not eat the time the next frame needs.
//!
//! Tokio's timer cannot help with sub-millisecond gaps: `sleep(200 µs)` takes
//! about 1.3 ms (measured 2026-12-23). A fixed 8 datagrams per sleep therefore
//! capped video at about 60 Mbit/s. An absolute schedule with catch-up avoids
//! that, but releases 40 to 125 datagrams at once after each sleep. Instead,
//! count sleeps at their real cost and size the chunks to fit the budget.

use std::time::Duration;

/// Requested pause between chunks. The timer rounds it up; see [`REAL_PAUSE`].
pub const PAUSE: Duration = Duration::from_micros(200);

/// What a [`PAUSE`] really costs with tokio's millisecond timer.
const REAL_PAUSE: Duration = Duration::from_micros(1_300);

/// Smallest chunk worth pausing for; small frames keep the original pacing.
const MIN_CHUNK: usize = 8;

/// Largest burst ever released at once. A frame too big for its budget at this
/// size (a large keyframe) takes longer rather than bursting harder.
const MAX_CHUNK: usize = 32;

/// How many datagrams to send between pauses for a frame of `datagrams`,
/// aiming to use at most half of `frame_interval` for pacing. The other half
/// is left for capture, encode and FEC, which share the same loop.
pub fn chunk_size(datagrams: usize, frame_interval: Duration) -> usize {
    let pauses = (frame_interval / 2).as_micros() / REAL_PAUSE.as_micros();
    let chunks = usize::try_from(pauses).unwrap_or(usize::MAX - 1) + 1;
    datagrams.div_ceil(chunks).clamp(MIN_CHUNK, MAX_CHUNK)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FPS_60: Duration = Duration::from_micros(16_667);
    const FPS_120: Duration = Duration::from_micros(8_333);

    fn pacing_time(datagrams: usize, interval: Duration) -> Duration {
        let pauses = datagrams.div_ceil(chunk_size(datagrams, interval)) - 1;
        REAL_PAUSE * pauses as u32
    }

    #[test]
    fn small_frames_keep_the_gentle_pacing() {
        assert_eq!(chunk_size(1, FPS_120), 8);
        assert_eq!(chunk_size(30, FPS_120), 8);
        assert_eq!(chunk_size(48, FPS_60), 8);
    }

    #[test]
    fn full_bitrate_frames_fit_in_half_the_interval() {
        // 60 Mbit/s including parity: ~61 datagrams at 120 fps, ~122 at 60.
        assert!(pacing_time(61, FPS_120) <= FPS_120 / 2);
        assert!(pacing_time(122, FPS_60) <= FPS_60 / 2);
    }

    #[test]
    fn no_frame_is_released_as_a_large_burst() {
        for interval in [FPS_60, FPS_120, Duration::from_millis(33), Duration::ZERO] {
            for datagrams in 1..2_000 {
                assert!(chunk_size(datagrams, interval) <= MAX_CHUNK);
            }
        }
        // The keyframes that caused the July 2026 losses stay well split up.
        assert!(chunk_size(80, FPS_60) <= 12);
    }
}
