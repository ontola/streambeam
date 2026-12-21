//! Limits on the interactive "Pair with this device?" prompt.
//!
//! A host with an approval UI also accepts pairing requests that carry no QR
//! proof (a viewer that found the host via mDNS). Without limits any device
//! on the LAN could flood the user with prompts until one is clicked, or swap
//! its own request in right before the user answers a legitimate one. So:
//!
//! - only **one** prompt is open at a time; a second request is refused
//!   instead of replacing the first,
//! - after a denial, the same IP address may not ask again for
//!   [`DENIAL_COOLDOWN`],
//! - prompts without a QR proof are spaced at least [`PROOFLESS_SPACING`]
//!   apart host-wide, so rotating addresses doesn't help much either,
//! - an unanswered prompt expires after [`APPROVAL_TIMEOUT`].
//!
//! Requests with a verified QR proof skip the spacing rule (the person
//! scanned the code moments ago) but still respect the one-at-a-time rule.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DENIAL_COOLDOWN: Duration = Duration::from_secs(30);
pub const PROOFLESS_SPACING: Duration = Duration::from_secs(5);
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Default)]
struct State {
    pending: bool,
    denied: HashMap<IpAddr, Instant>,
    last_proofless: Option<Instant>,
}

#[derive(Default, Clone)]
pub struct ApprovalGate {
    state: Arc<Mutex<State>>,
}

/// Holds the single prompt slot; dropping it frees the slot.
pub struct ApprovalTicket {
    state: Arc<Mutex<State>>,
    ip: IpAddr,
}

impl ApprovalTicket {
    /// The user said no (or the prompt timed out): make this address wait.
    pub fn denied(self, now: Instant) {
        self.state.lock().unwrap().denied.insert(self.ip, now);
    }
}

impl Drop for ApprovalTicket {
    fn drop(&mut self) {
        self.state.lock().unwrap().pending = false;
    }
}

impl ApprovalGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Claim the prompt slot, or say why the request is refused.
    pub fn try_begin(
        &self,
        ip: IpAddr,
        proof_verified: bool,
        now: Instant,
    ) -> Result<ApprovalTicket, &'static str> {
        let mut state = self.state.lock().unwrap();
        state
            .denied
            .retain(|_, at| now.saturating_duration_since(*at) < DENIAL_COOLDOWN);
        if state.pending {
            return Err(
                "another device is already waiting for approval on the host; try again shortly",
            );
        }
        if state.denied.contains_key(&ip) {
            return Err("pairing was declined on the host; wait a moment before asking again");
        }
        if !proof_verified {
            if let Some(last) = state.last_proofless
                && now.saturating_duration_since(last) < PROOFLESS_SPACING
            {
                return Err("too many pairing requests; scan the QR code on the host instead");
            }
            state.last_proofless = Some(now);
        }
        state.pending = true;
        Ok(ApprovalTicket {
            state: self.state.clone(),
            ip,
        })
    }
}

/// Short, human-comparable form of a device key (`ab12-cd34-ef56`), shown in
/// the approval prompt so two devices with the same name can be told apart.
pub fn fingerprint(pubkey: &[u8; 32]) -> String {
    pubkey[..6]
        .chunks(2)
        .map(|c| format!("{:02x}{:02x}", c[0], c[1]))
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(last: u8) -> IpAddr {
        IpAddr::from([192, 168, 1, last])
    }

    #[test]
    fn only_one_prompt_at_a_time() {
        let gate = ApprovalGate::new();
        let now = Instant::now();
        let first = gate.try_begin(ip(2), true, now).unwrap();
        assert!(gate.try_begin(ip(3), true, now).is_err());
        drop(first);
        assert!(gate.try_begin(ip(3), true, now).is_ok());
    }

    #[test]
    fn a_denied_address_waits_for_the_cooldown() {
        let gate = ApprovalGate::new();
        let now = Instant::now();
        gate.try_begin(ip(2), true, now).unwrap().denied(now);
        assert!(
            gate.try_begin(ip(2), true, now + Duration::from_secs(1))
                .is_err()
        );
        assert!(
            gate.try_begin(ip(4), true, now + Duration::from_secs(1))
                .is_ok()
        );
        assert!(
            gate.try_begin(ip(2), true, now + DENIAL_COOLDOWN + Duration::from_secs(1))
                .is_ok()
        );
    }

    #[test]
    fn proofless_prompts_are_spaced_host_wide() {
        let gate = ApprovalGate::new();
        let now = Instant::now();
        drop(gate.try_begin(ip(2), false, now).unwrap());
        // A different address right away is still refused...
        assert!(
            gate.try_begin(ip(5), false, now + Duration::from_secs(1))
                .is_err()
        );
        // ...but a QR-verified request is not held back by the spacing.
        drop(
            gate.try_begin(ip(6), true, now + Duration::from_secs(1))
                .unwrap(),
        );
        assert!(
            gate.try_begin(
                ip(5),
                false,
                now + PROOFLESS_SPACING + Duration::from_secs(1)
            )
            .is_ok()
        );
    }

    #[test]
    fn fingerprint_is_short_and_stable() {
        let mut key = [0u8; 32];
        key[..6].copy_from_slice(&[0xab, 0x12, 0xcd, 0x34, 0xef, 0x56]);
        assert_eq!(fingerprint(&key), "ab12-cd34-ef56");
    }
}
