//! The list of devices: a Drive whose `read` and `write` rights name the
//! device keys that may connect.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use atomic_lib::agents::{Agent, ForAgent};
use atomic_lib::{Db, Storelike, Subject, hierarchy, identifiers, sync::peer, urls};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use streambeam_net::Identity;

#[derive(Clone)]
pub struct DeviceList {
    db: Db,
    drive: Arc<Mutex<Option<String>>>,
}

fn at<E: std::fmt::Display>(what: &'static str) -> impl Fn(E) -> anyhow::Error {
    move |e| anyhow!("{what}: {e}")
}

/// The Atomic agent that *is* this device: same Ed25519 key, no new secret.
fn agent_of(identity: &Identity, name: &str) -> Result<Agent> {
    let der = identity.private_key_der();
    // PKCS#8: the 32-byte seed sits in an OCTET STRING in an OCTET STRING.
    const SEED: [u8; 4] = [0x04, 0x22, 0x04, 0x20];
    let der = der.secret_der();
    let start = der
        .windows(4)
        .position(|w| w == SEED)
        .ok_or_else(|| anyhow!("no Ed25519 seed in the identity"))?
        + 4;
    let seed = der
        .get(start..start + 32)
        .ok_or_else(|| anyhow!("short Ed25519 seed"))?;
    let agent =
        Agent::new_from_private_key(Some(name), &STANDARD.encode(seed)).map_err(at("agent"))?;
    if agent.subject != subject_of(&identity.public_key()) {
        bail!("the agent does not have the key of the device");
    }
    Ok(agent)
}

fn subject_of(key: &[u8; 32]) -> Subject {
    Subject::from_raw(
        &identifiers::agent_subject(&URL_SAFE_NO_PAD.encode(key)),
        None,
    )
}

impl DeviceList {
    pub async fn open(dir: &Path, name: &str, identity: &Identity) -> Result<(Self, Value)> {
        let db = Db::init_redb_file(&dir.join("list.redb"), None, &dir.join("uploads"))
            .await
            .map_err(at("open"))?;
        db.set_default_agent(agent_of(identity, name)?);
        peer::set_device_name(&db, name);
        let drive = db.get_active_drive();
        let (id, _) = peer::start(db.clone()).await?;
        let addrs: Vec<String> = peer::endpoint()
            .ok_or_else(|| anyhow!("no endpoint"))?
            .addr()
            .ip_addrs()
            .map(|a| a.to_string())
            .collect();
        let list = Self {
            db,
            drive: Arc::new(Mutex::new(drive)),
        };
        Ok((list, json!({"id": id.to_string(), "addrs": addrs})))
    }

    fn drive(&self) -> Result<String> {
        let drive = self.drive.lock().unwrap().clone();
        drive.ok_or_else(|| anyhow!("this device has no list yet"))
    }

    fn use_drive(&self, drive: &str) -> Result<()> {
        self.db
            .set_active_drive(drive)
            .map_err(at("active drive"))?;
        *self.drive.lock().unwrap() = Some(drive.to_string());
        Ok(())
    }

    /// The whole access decision of a host.
    pub async fn admits(&self, key: &[u8; 32]) -> bool {
        let Ok(drive) = self.drive() else {
            return false;
        };
        let Ok(resource) = self.db.get_resource(&drive.as_str().into()).await else {
            return false;
        };
        let who = ForAgent::AgentSubject(subject_of(key));
        hierarchy::check_read(&self.db, &resource, &who)
            .await
            .is_ok()
    }

    async fn change(&self, right: &str, key: &str, add: bool) -> Result<()> {
        let agent = subject_of(&decode(key)?).to_string();
        let mut root = self
            .db
            .get_resource(&self.drive()?.as_str().into())
            .await
            .map_err(at("list"))?;
        let mut agents = match root.get(right) {
            Ok(v) => v.to_subjects(None).map_err(at("rights"))?,
            Err(_) => vec![],
        };
        agents.retain(|a| *a != agent);
        if add {
            agents.push(agent);
        }
        root.set(right.into(), agents.into(), &self.db)
            .await
            .map_err(at("set"))?;
        root.save(&self.db).await.map_err(at("save"))?;
        Ok(())
    }

    pub async fn command(&self, words: &[&str]) -> Result<Value> {
        match words {
            ["create"] => {
                let drive = self
                    .db
                    .create_drive("StreamBeam")
                    .await
                    .map_err(at("create"))?;
                self.use_drive(&drive)?;
                Ok(drive.into())
            }
            ["add", key, right] => {
                self.change(urls::READ, key, true).await?;
                if *right == "write" {
                    self.change(urls::WRITE, key, true).await?;
                }
                Ok(now().into())
            }
            ["remove", key] => {
                self.change(urls::WRITE, key, false).await?;
                self.change(urls::READ, key, false).await?;
                Ok(now().into())
            }
            // Pair with a device that holds the list, and stay connected.
            ["join", drive, node, addrs @ ..] => {
                let endpoint = peer::endpoint().ok_or_else(|| anyhow!("no endpoint"))?;
                let mut addr = iroh::EndpointAddr::new(node.parse()?);
                for a in addrs {
                    addr = addr.with_ip_addr(a.parse()?);
                }
                peer::add_endpoint_addr(&endpoint, addr).map_err(at("address"))?;
                let done = peer::sync_drive_with_peer_outcome(node, drive, &self.db)
                    .await
                    .map_err(at("sync"))?;
                self.use_drive(drive)?;
                Ok(json!({"received": done.count, "sent": done.pushed}))
            }
            ["admits", key] => Ok(self.admits(&decode(key)?).await.into()),
            // Until the decision about `key` is `want`; answers when it was.
            ["wait", key, want, seconds] => {
                let (key, want) = (decode(key)?, *want == "yes");
                let limit = Duration::from_secs(seconds.parse()?);
                tokio::time::timeout(limit, async {
                    while self.admits(&key).await != want {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    now()
                })
                .await
                .map(Value::from)
                .map_err(|_| anyhow!("no change in time"))
            }
            ["live"] => Ok(peer::live_peer_count().into()),
            _ => bail!("unknown command"),
        }
    }
}

fn decode(key: &str) -> Result<[u8; 32]> {
    URL_SAFE_NO_PAD
        .decode(key)?
        .try_into()
        .map_err(|_| anyhow!("a key is 32 bytes"))
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
