//! One device of the trial: a StreamBeam identity, a StreamBeam QUIC listener
//! and (feature `list`) an Atomic node that holds the list of devices.
//!
//! Reads one command per line from stdin and answers with one JSON line. See
//! `run.py`, which drives several of these.

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use streambeam_net::{Identity, client_config, peer_pubkey, quinn, server_config};
use tokio::io::{AsyncBufReadExt, BufReader};

#[cfg(feature = "list")]
mod list;

/// `list: None` admits nobody, like a host nobody has paired with.
#[cfg(not(feature = "list"))]
#[derive(Clone)]
struct NoList;
#[cfg(not(feature = "list"))]
impl NoList {
    async fn admits(&self, _key: &[u8; 32]) -> bool {
        false
    }
}

#[cfg(feature = "list")]
type Admission = list::DeviceList;
#[cfg(not(feature = "list"))]
type Admission = NoList;

/// Accepts StreamBeam connections and answers with one byte: is the key that
/// TLS proved on the list? Nothing else is sent, as with an unverified `Hello`.
fn serve(identity: &Identity, admission: Admission) -> Result<quinn::Endpoint> {
    let endpoint = quinn::Endpoint::server(server_config(identity)?, "127.0.0.1:0".parse()?)?;
    let accept = endpoint.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accept.accept().await {
            let admission = admission.clone();
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else { return };
                let Ok(key) = peer_pubkey(&conn) else { return };
                let answer = u8::from(admission.admits(&key).await);
                if let Ok(mut send) = conn.open_uni().await {
                    let _ = send.write_all(&[answer]).await;
                    let _ = send.finish();
                    conn.closed().await;
                }
            });
        }
    });
    Ok(endpoint)
}

/// Connects as a viewer; `true` when the host lets this device in.
async fn view(identity: &Identity, host_key: &str, port: &str) -> Result<bool> {
    let pinned: [u8; 32] = URL_SAFE_NO_PAD
        .decode(host_key)?
        .try_into()
        .map_err(|_| anyhow!("host key is not 32 bytes"))?;
    let mut endpoint = quinn::Endpoint::client("127.0.0.1:0".parse()?)?;
    endpoint.set_default_client_config(client_config(identity, pinned)?);
    let conn = endpoint
        .connect(format!("127.0.0.1:{port}").parse()?, "streambeam")?
        .await?;
    let answer = conn.accept_uni().await?.read_to_end(1).await?;
    conn.close(0u32.into(), b"done");
    Ok(answer == [1])
}

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(dir), Some(name)) = (args.next(), args.next()) else {
        bail!("usage: device-list-trial <data dir> <device name>");
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir)?;
    let identity = Identity::load_or_generate(&dir.join("identity.pkcs8"))?;
    let key = URL_SAFE_NO_PAD.encode(identity.public_key());

    #[cfg(feature = "list")]
    let (admission, node) = list::DeviceList::open(&dir, &name, &identity).await?;
    #[cfg(not(feature = "list"))]
    let (admission, node) = (NoList, Value::Null);
    #[cfg(all(feature = "iroh", not(feature = "list")))]
    let _iroh = iroh::Endpoint::builder(iroh::endpoint::presets::N0)
        .bind()
        .await?;

    let endpoint = serve(&identity, admission.clone())?;
    println!(
        "{}",
        json!({"name": name, "key": key, "port": endpoint.local_addr()?.port(), "node": node})
    );

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        let words: Vec<&str> = line.split_whitespace().collect();
        let answer: Result<Value> = match words.as_slice() {
            ["view", host_key, port] => view(&identity, host_key, port).await.map(Value::from),
            #[cfg(feature = "list")]
            words => admission.command(words).await,
            #[cfg(not(feature = "list"))]
            _ => Err(anyhow!("built without the list")),
        };
        println!(
            "{}",
            match answer {
                Ok(ok) => json!({ "ok": ok }),
                Err(e) => json!({ "error": format!("{e:#}") }),
            }
        );
    }
    Ok(())
}
