//! Persist known hosts for reconnect without a fresh QR token.
//!
//! Two files side by side: `saved_host.json` is the host used last (reconnect,
//! the Android widget and older code paths read it), and `known_hosts.json`
//! lists every host this device has paired with or connected to, most recent
//! first. Every [`save`] updates both, so a device paired with several
//! computers keeps recognising all of them instead of only the last one.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedHost {
    pub host_name: String,
    pub host_pubkey: [u8; 32],
    pub addrs: Vec<SocketAddr>,
    /// Wake-on-LAN facts cached from the host's `HostMsg::WakeInfo` (v4) —
    /// present only after a successful session against a host that reports
    /// them. `#[serde(default)]` keeps pre-v4 saved_host.json files loading.
    #[serde(default)]
    pub mac: Option<[u8; 6]>,
    #[serde(default)]
    pub wol_broadcast: Option<SocketAddr>,
}

impl SavedHost {
    pub fn from_pair_payload(payload: &str) -> Result<Self, streambeam_proto::ProtoError> {
        let info = streambeam_proto::pair::PairInfo::decode_payload(payload)?;
        Ok(Self {
            host_name: info.host_name,
            host_pubkey: info.host_pubkey,
            addrs: info.addrs,
            mac: None,
            wol_broadcast: None,
        })
    }

    pub fn primary_addr(&self) -> Option<SocketAddr> {
        self.addrs.first().copied()
    }
}

pub fn load(path: &Path) -> Result<Option<SavedHost>, Box<dyn std::error::Error + Send + Sync>> {
    if !path.exists() {
        return Ok(None);
    }
    let data = std::fs::read_to_string(path)?;
    let host: SavedHost = serde_json::from_str(&data)?;
    Ok(Some(host))
}

/// The list of known hosts that sits next to the last-used host file.
pub fn known_hosts_path(path: &Path) -> PathBuf {
    path.with_file_name("known_hosts.json")
}

fn load_list(path: &Path) -> Vec<SavedHost> {
    std::fs::read_to_string(known_hosts_path(path))
        .ok()
        .and_then(|data| serde_json::from_str(&data).ok())
        .unwrap_or_default()
}

fn save_list(
    path: &Path,
    hosts: &[SavedHost],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let data = serde_json::to_string_pretty(hosts)?;
    streambeam_net::write_private(&known_hosts_path(path), data.as_bytes())?;
    Ok(())
}

/// Every known host, most recently used first. A last-used host that predates
/// the list (or a list that failed to write) is included, so upgrading keeps
/// the host the app already knew.
pub fn load_all(path: &Path) -> Vec<SavedHost> {
    let mut hosts = load_list(path);
    if let Ok(Some(current)) = load(path) {
        if !hosts.iter().any(|h| h.host_pubkey == current.host_pubkey) {
            hosts.insert(0, current);
        }
    }
    hosts
}

/// Save `host` as the last-used host and put it at the top of the known list.
/// Wake-on-LAN facts already known for the same host are kept when `host`
/// lacks them.
pub fn save(path: &Path, host: &SavedHost) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut hosts = load_all(path);
    let mut host = host.clone();
    if let Some(old) = hosts.iter().find(|h| h.host_pubkey == host.host_pubkey) {
        if host.mac.is_none() {
            host.mac = old.mac;
            host.wol_broadcast = old.wol_broadcast;
        }
    }
    hosts.retain(|h| h.host_pubkey != host.host_pubkey);
    hosts.insert(0, host.clone());
    let data = serde_json::to_string_pretty(&host)?;
    streambeam_net::write_private(path, data.as_bytes())?;
    save_list(path, &hosts)
}

/// Forget the last-used host, both as last-used and from the known list.
pub fn clear(path: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    match load(path).ok().flatten() {
        Some(current) => forget(path, &current.host_pubkey),
        None => {
            if path.exists() {
                std::fs::remove_file(path)?;
            }
            Ok(())
        }
    }
}

/// Forget one host by its public key. When it was the last-used host, the
/// next most recent known host becomes last-used.
pub fn forget(
    path: &Path,
    host_pubkey: &[u8; 32],
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut hosts = load_all(path);
    hosts.retain(|h| &h.host_pubkey != host_pubkey);
    save_list(path, &hosts)?;
    let current_is_forgotten = load(path)
        .ok()
        .flatten()
        .is_none_or(|h| &h.host_pubkey == host_pubkey);
    if current_is_forgotten {
        match hosts.first() {
            Some(next) => {
                let data = serde_json::to_string_pretty(next)?;
                streambeam_net::write_private(path, data.as_bytes())?;
            }
            None => {
                if path.exists() {
                    std::fs::remove_file(path)?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str, key: u8) -> SavedHost {
        SavedHost {
            host_name: name.into(),
            host_pubkey: [key; 32],
            addrs: vec!["192.168.1.2:47989".parse().unwrap()],
            mac: None,
            wol_broadcast: None,
        }
    }

    fn temp_path(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "streambeam-saved-host-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("saved_host.json")
    }

    fn names(path: &Path) -> Vec<String> {
        load_all(path).into_iter().map(|h| h.host_name).collect()
    }

    #[test]
    fn keeps_every_paired_host() {
        let path = temp_path("keeps_every_paired_host");
        save(&path, &host("mancave", 1)).unwrap();
        save(&path, &host("mac-m1", 2)).unwrap();
        assert_eq!(names(&path), ["mac-m1", "mancave"]);
        // Reconnecting moves a host to the top without duplicating it.
        save(&path, &host("mancave", 1)).unwrap();
        assert_eq!(names(&path), ["mancave", "mac-m1"]);
        assert_eq!(load(&path).unwrap().unwrap().host_name, "mancave");
    }

    #[test]
    fn upgrade_keeps_the_single_saved_host() {
        let path = temp_path("upgrade_keeps_the_single_saved_host");
        let data = serde_json::to_string(&host("old", 3)).unwrap();
        std::fs::write(&path, data).unwrap();
        assert_eq!(names(&path), ["old"]);
        save(&path, &host("new", 4)).unwrap();
        assert_eq!(names(&path), ["new", "old"]);
    }

    #[test]
    fn keeps_wake_facts_across_reconnects() {
        let path = temp_path("keeps_wake_facts_across_reconnects");
        let mut woke = host("mancave", 1);
        woke.mac = Some([1, 2, 3, 4, 5, 6]);
        save(&path, &woke).unwrap();
        save(&path, &host("mac-m1", 2)).unwrap();
        save(&path, &host("mancave", 1)).unwrap();
        assert_eq!(load_all(&path)[0].mac, Some([1, 2, 3, 4, 5, 6]));
    }

    #[test]
    fn forget_one_host_keeps_the_others() {
        let path = temp_path("forget_one_host_keeps_the_others");
        save(&path, &host("mancave", 1)).unwrap();
        save(&path, &host("mac-m1", 2)).unwrap();
        forget(&path, &[2; 32]).unwrap();
        assert_eq!(names(&path), ["mancave"]);
        assert_eq!(load(&path).unwrap().unwrap().host_name, "mancave");
        clear(&path).unwrap();
        assert!(load_all(&path).is_empty());
        assert!(load(&path).unwrap().is_none());
    }
}
