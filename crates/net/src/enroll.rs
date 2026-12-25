use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use streambeam_proto::pair::{PAIR_EXPORTER_LEN, compute_pair_proof, verify_pair_proof};

use crate::error::{NetError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedClient {
    pub pubkey: [u8; 32],
    pub name: String,
    /// `false` makes the device view-only: it may watch, but the host drops
    /// its input, clipboard and power requests. Pairings stored before this
    /// field existed keep full control.
    #[serde(default = "default_can_control")]
    pub can_control: bool,
    /// When the person approved this device (Unix seconds). `None` for
    /// pairings stored before this was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paired_unix: Option<u64>,
    /// When this device last connected (Unix seconds), for the "who can
    /// connect" screen. `None` until its first connection on this build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_unix: Option<u64>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn default_can_control() -> bool {
    true
}

impl PairedClient {
    /// A device the person approved just now, with full control.
    fn approved_now(pubkey: [u8; 32], name: &str) -> Self {
        let now = now_unix();
        Self {
            pubkey,
            name: name.to_owned(),
            can_control: true,
            paired_unix: Some(now),
            last_seen_unix: Some(now),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedPairing {
    paired: Vec<PairedClient>,
}

#[derive(Debug, Clone)]
struct ActiveToken {
    token: [u8; 16],
    expires_unix: u64,
}

/// Host-side pairing state: one-time QR token + enrolled clients.
#[derive(Debug, Default)]
pub struct PairingStore {
    active: Option<ActiveToken>,
    paired: Vec<PairedClient>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloDecision {
    AcceptedNewPair,
    AcceptedKnown,
    Rejected(String),
}

/// Outcome of validating a Hello *before* the pairing is committed.
///
/// [`PairingStore::evaluate_hello`] performs only the cryptographic checks and
/// leaves the store unchanged, so the caller can prompt the user for approval
/// before calling [`PairingStore::commit_new_pair`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelloVerdict {
    /// Client is already enrolled — connect immediately, no approval needed.
    AcceptedKnown,
    /// New client — ask the user to approve.
    ///
    /// `proof_verified` distinguishes a client that presented a valid pairing
    /// proof (cryptographically tied to the QR token) from one that presented
    /// none at all. Both still require an *interactive* human approval to
    /// enroll: a headless host (no approval UI) must never auto-approve a
    /// `proof_verified: false` verdict, or any LAN device could self-enroll
    /// by omitting the proof.
    NeedsApproval { proof_verified: bool },
    /// Proof missing/invalid or token expired — refuse.
    Rejected(String),
}

impl PairingStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Load enrolled clients from `paired.json` (token is always minted fresh per session).
    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let data = std::fs::read_to_string(path)
            .map_err(|e| NetError::Other(format!("read paired store: {e}")))?;
        let file: PersistedPairing = serde_json::from_str(&data)
            .map_err(|e| NetError::Other(format!("parse paired store: {e}")))?;
        Ok(Self {
            active: None,
            paired: file.paired,
        })
    }

    /// Take over the paired list from `path` when another process changed it
    /// (the app editing pairings while the Windows service runs the host).
    /// Keeps the current pairing code. Returns `true` when the list changed;
    /// a missing file means nobody is paired.
    pub fn reload_from(&mut self, path: &Path) -> Result<bool> {
        let fresh = Self::load_from(path)?;
        if fresh.paired == self.paired {
            return Ok(false);
        }
        self.paired = fresh.paired;
        Ok(true)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let file = PersistedPairing {
            paired: self.paired.clone(),
        };
        let data = serde_json::to_string_pretty(&file)
            .map_err(|e| NetError::Other(format!("serialize paired store: {e}")))?;
        crate::private_file::write_private(path, data.as_bytes())
            .map_err(|e| NetError::Other(format!("write paired store: {e}")))?;
        Ok(())
    }

    pub fn paired_clients(&self) -> &[PairedClient] {
        &self.paired
    }

    pub fn is_paired(&self, pubkey: &[u8; 32]) -> bool {
        self.paired.iter().any(|c| &c.pubkey == pubkey)
    }

    /// Whether a paired device may control the host (`false` if unknown).
    pub fn can_control(&self, pubkey: &[u8; 32]) -> bool {
        self.paired
            .iter()
            .any(|c| &c.pubkey == pubkey && c.can_control)
    }

    /// Make a paired device view-only (`false`) or give control back.
    /// Returns `false` when the device isn't paired.
    pub fn set_can_control(&mut self, pubkey: &[u8; 32], allow: bool) -> bool {
        match self.paired.iter_mut().find(|c| &c.pubkey == pubkey) {
            Some(c) => {
                c.can_control = allow;
                true
            }
            None => false,
        }
    }

    /// Record that a paired device just connected, and refresh its name if
    /// it now calls itself something else. Returns `false` for an unknown key.
    pub fn touch(&mut self, pubkey: &[u8; 32], name: &str) -> bool {
        match self.paired.iter_mut().find(|c| &c.pubkey == pubkey) {
            Some(c) => {
                c.last_seen_unix = Some(now_unix());
                if !name.is_empty() && c.name != name {
                    c.name = name.to_owned();
                }
                true
            }
            None => false,
        }
    }

    /// Remove a previously paired client (host-initiated "remove device").
    /// Returns `true` if it was found. The client must send a fresh pairing
    /// proof and be re-approved to reconnect afterwards.
    pub fn forget(&mut self, pubkey: &[u8; 32]) -> bool {
        let len = self.paired.len();
        self.paired.retain(|c| &c.pubkey != pubkey);
        self.paired.len() != len
    }

    /// Mint a fresh one-time token valid for `ttl_secs`.
    pub fn mint_token(&mut self, ttl_secs: u64) -> [u8; 16] {
        let mut token = [0u8; 16];
        rand::rng().fill_bytes(&mut token);
        let expires_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs()
            + ttl_secs;
        self.active = Some(ActiveToken {
            token,
            expires_unix,
        });
        token
    }

    pub fn active_token(&self) -> Option<[u8; 16]> {
        self.active.as_ref().and_then(|t| {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_secs();
            if now <= t.expires_unix {
                Some(t.token)
            } else {
                None
            }
        })
    }

    pub fn burn_token(&mut self) {
        self.active = None;
    }

    /// Validate a Hello without mutating the store.
    ///
    /// Returns [`HelloVerdict::NeedsApproval`] when the client is new, so the
    /// host can gate enrollment on a user prompt before calling
    /// [`commit_new_pair`](Self::commit_new_pair). The `proof_verified` flag
    /// tells the caller whether that prompt is backed by a cryptographic
    /// proof (QR token) or is bare trust-on-first-use — callers without an
    /// interactive approval UI must reject the latter (see
    /// [`Self::handle_hello`]).
    pub fn evaluate_hello(
        &self,
        client_pubkey: [u8; 32],
        pair_proof: Option<[u8; 32]>,
        exporter: &[u8; PAIR_EXPORTER_LEN],
    ) -> HelloVerdict {
        if self.is_paired(&client_pubkey) {
            return HelloVerdict::AcceptedKnown;
        }

        let Some(proof) = pair_proof else {
            return HelloVerdict::NeedsApproval {
                proof_verified: false,
            };
        };

        let Some(token) = self.active_token() else {
            return HelloVerdict::Rejected("pairing token expired".into());
        };

        if !verify_pair_proof(&token, &client_pubkey, exporter, &proof) {
            return HelloVerdict::Rejected("invalid pair proof".into());
        }

        HelloVerdict::NeedsApproval {
            proof_verified: true,
        }
    }

    /// Enroll a client the user has approved, consuming the one-time token.
    ///
    /// A repeated pubkey is ignored so a double-approval can't duplicate an
    /// entry.
    pub fn commit_new_pair(&mut self, client_pubkey: [u8; 32], client_name: &str) {
        self.burn_token();
        if self.is_paired(&client_pubkey) {
            return;
        }
        self.paired
            .push(PairedClient::approved_now(client_pubkey, client_name));
    }

    /// Enroll a device the person approved interactively *without* a QR
    /// proof. Unlike [`commit_new_pair`](Self::commit_new_pair) this leaves
    /// the current pairing code valid: it was never used.
    pub fn enroll_approved(&mut self, client_pubkey: [u8; 32], client_name: &str) {
        if self.is_paired(&client_pubkey) {
            return;
        }
        self.paired
            .push(PairedClient::approved_now(client_pubkey, client_name));
    }

    /// Validate and (if the proof is cryptographically verified) enroll in
    /// one step. Used by headless hosts with no interactive approval UI.
    ///
    /// A `NeedsApproval { proof_verified: false }` verdict (no pairing proof
    /// presented) is *rejected* here, never auto-enrolled: without a human to
    /// eyeball the device and click Allow, a bare Hello with no proof is
    /// indistinguishable from any other LAN device trying to self-enroll.
    /// Only a client that proves knowledge of the current QR token is
    /// trusted enough to be enrolled without interactive approval.
    pub fn handle_hello(
        &mut self,
        client_pubkey: [u8; 32],
        client_name: &str,
        pair_proof: Option<[u8; 32]>,
        exporter: &[u8; PAIR_EXPORTER_LEN],
    ) -> HelloDecision {
        match self.evaluate_hello(client_pubkey, pair_proof, exporter) {
            HelloVerdict::AcceptedKnown => HelloDecision::AcceptedKnown,
            HelloVerdict::Rejected(reason) => HelloDecision::Rejected(reason),
            HelloVerdict::NeedsApproval {
                proof_verified: true,
            } => {
                self.commit_new_pair(client_pubkey, client_name);
                HelloDecision::AcceptedNewPair
            }
            HelloVerdict::NeedsApproval {
                proof_verified: false,
            } => HelloDecision::Rejected(
                "pairing requires a valid proof or interactive approval".into(),
            ),
        }
    }
}

pub fn export_pairing_secret(conn: &quinn::Connection) -> Result<[u8; PAIR_EXPORTER_LEN]> {
    let mut out = [0u8; PAIR_EXPORTER_LEN];
    conn.export_keying_material(&mut out, streambeam_proto::pair::PAIR_EXPORTER_LABEL, b"")
        .map_err(|e| NetError::Other(format!("tls exporter failed: {e:?}")))?;
    Ok(out)
}

pub fn build_pair_proof(
    token: &[u8; 16],
    client_pubkey: &[u8; 32],
    exporter: &[u8; PAIR_EXPORTER_LEN],
) -> [u8; 32] {
    compute_pair_proof(token, client_pubkey, exporter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_store_roundtrip() {
        let dir = std::env::temp_dir().join("streambeam-test-paired");
        let path = dir.join("paired.json");
        let _ = std::fs::remove_file(&path);

        let mut store = PairingStore::new();
        store.paired.push(PairedClient {
            pubkey: [7u8; 32],
            name: "phone".into(),
            can_control: false,
            paired_unix: Some(1_700_000_000),
            last_seen_unix: None,
        });
        store.save_to(&path).unwrap();

        let loaded = PairingStore::load_from(&path).unwrap();
        assert_eq!(loaded.paired_clients().len(), 1);
        assert_eq!(loaded.paired_clients()[0].name, "phone");
        assert!(!loaded.can_control(&[7u8; 32]));
        assert_eq!(loaded.paired_clients()[0].paired_unix, Some(1_700_000_000));
        assert_eq!(loaded.paired_clients()[0].last_seen_unix, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pairings_from_older_builds_keep_control() {
        let json = r#"{"paired":[{"pubkey":[1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1,1],"name":"old"}]}"#;
        let file: PersistedPairing = serde_json::from_str(json).unwrap();
        assert!(file.paired[0].can_control);
        assert_eq!(file.paired[0].paired_unix, None);
    }

    #[test]
    fn touch_records_last_seen_and_new_name() {
        let mut store = PairingStore::new();
        store.enroll_approved([3u8; 32], "Pixel");
        assert!(store.paired_clients()[0].paired_unix.is_some());
        store.paired[0].last_seen_unix = None;
        assert!(store.touch(&[3u8; 32], "Pixel 9"));
        assert!(store.paired_clients()[0].last_seen_unix.is_some());
        assert_eq!(store.paired_clients()[0].name, "Pixel 9");
        assert!(!store.touch(&[4u8; 32], "other"));
    }

    #[test]
    fn reload_picks_up_outside_edits_and_keeps_the_code() {
        let dir = std::env::temp_dir().join("streambeam-test-reload");
        let path = dir.join("paired.json");
        let _ = std::fs::remove_dir_all(&dir);

        let mut host = PairingStore::new();
        host.enroll_approved([5u8; 32], "phone");
        host.enroll_approved([6u8; 32], "tablet");
        host.save_to(&path).unwrap();
        let token = host.mint_token(600);
        assert!(!host.reload_from(&path).unwrap(), "unchanged file");

        // Another process removes the tablet and makes the phone view-only.
        let mut other = PairingStore::load_from(&path).unwrap();
        other.forget(&[6u8; 32]);
        other.set_can_control(&[5u8; 32], false);
        other.save_to(&path).unwrap();

        assert!(host.reload_from(&path).unwrap());
        assert!(!host.is_paired(&[6u8; 32]));
        assert!(!host.can_control(&[5u8; 32]));
        assert_eq!(host.active_token(), Some(token));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
