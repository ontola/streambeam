//! Spreading one frame's datagrams over a few milliseconds.
//!
//! A large frame is a burst of hundreds of datagrams. Sent back to back, the
//! tail of that burst overflows a Wi-Fi access point's transmit queue and is
//! lost even on a good link (see `stream_video`). The host therefore spreads
//! a frame out at [`PACE_RATE_PER_SHARD`] per datagram.
//!
//! The schedule is absolute: datagram `i` is due at `start + i * per_shard`,
//! and the sender only sleeps when it is at least [`MIN_SLEEP`] ahead of
//! that. The previous scheme slept a fixed 200 µs after every 8 datagrams,
//! but tokio's timer has millisecond resolution, so each of those sleeps
//! really took 1 to 2 ms. That capped the video sender at roughly
//! 8 × 1.2 KB per 1.3 ms ≈ 60 Mbit/s, the same as the highest bitrate the
//! host asks for, so a 4K or 120 fps stream spent most of each frame
//! interval asleep (measured 2026-12-23: `sleep(200 µs)` averages 1.29 ms).
//! With an absolute schedule the timer's rounding is absorbed by the next
//! deadline instead of adding up.

use std::time::Duration;

/// Intended spacing between datagrams: 8 shards per 200 µs, the rate the
/// old fixed sleeps aimed for (≈ 380 Mbit/s at 1.2 KB a shard).
pub const PACE_RATE_PER_SHARD: Duration = Duration::from_micros(25);

/// Below this lead it is cheaper to send now than to sleep: tokio's timer
/// cannot wait for less than about a millisecond anyway.
pub const MIN_SLEEP: Duration = Duration::from_millis(1);

/// How long to wait before sending datagram `index` of a frame whose first
/// datagram went out `elapsed` ago, or `None` to send it right away.
pub fn delay_before(index: usize, elapsed: Duration) -> Option<Duration> {
    let due = PACE_RATE_PER_SHARD.saturating_mul(u32::try_from(index).unwrap_or(u32::MAX));
    let lead = due.checked_sub(elapsed)?;
    (lead >= MIN_SLEEP).then_some(lead)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_frames_go_out_without_sleeping() {
        // A typical P-frame (a few dozen shards) never waits: its whole
        // schedule fits inside the minimum sleep.
        for i in 0..40 {
            assert_eq!(delay_before(i, Duration::ZERO), None, "shard {i}");
        }
    }

    #[test]
    fn large_frames_are_spread_at_the_pace_rate() {
        // Shard 400 is due 10 ms after the first one.
        assert_eq!(
            delay_before(400, Duration::from_millis(4)),
            Some(Duration::from_millis(6))
        );
    }

    #[test]
    fn a_late_sender_catches_up_instead_of_sleeping_more() {
        // Oversleeping (timer rounding) pushes `elapsed` past the schedule;
        // the next shards then go out at once rather than accumulating delay.
        assert_eq!(delay_before(80, Duration::from_millis(3)), None);
    }

    #[test]
    fn total_spread_does_not_grow_with_timer_rounding() {
        // Simulate a timer that oversleeps every wait by a full millisecond
        // and check a 1,250-shard 4K keyframe still leaves within its
        // scheduled 31 ms plus one rounding step.
        let mut now = Duration::ZERO;
        for i in 0..1250 {
            if let Some(wait) = delay_before(i, now) {
                now += wait + Duration::from_millis(1);
            }
            now += Duration::from_micros(2); // send cost
        }
        let scheduled = PACE_RATE_PER_SHARD * 1250;
        assert!(
            now <= scheduled + Duration::from_millis(4),
            "took {now:?}, scheduled {scheduled:?}"
        );
    }

    #[test]
    fn huge_indices_do_not_overflow() {
        assert!(delay_before(usize::MAX, Duration::ZERO).is_some());
    }
}
