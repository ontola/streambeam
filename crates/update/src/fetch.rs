//! HTTPS: fetch the signed manifest and download a package.
//!
//! The request carries only a generic `StreamBeam/<version>` user agent; no
//! device or pairing data. TLS uses the bundled Mozilla roots (rustls + ring,
//! the same TLS stack the rest of StreamBeam uses).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::UpdateError;
use crate::manifest::{Asset, Envelope, MAX_ENVELOPE_BYTES, Manifest};

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_body(Some(Duration::from_secs(600)))
        .build()
        .into()
}

fn net(e: impl std::fmt::Display) -> UpdateError {
    UpdateError::Network(e.to_string())
}

/// Fetch the envelope from the first of `urls` that answers, verify it, and
/// return the manifest plus the raw bytes (kept so the elevated Windows step
/// can verify the very same file).
pub fn fetch_manifest(
    urls: &[&str],
    user_agent: &str,
    trusted: &[ed25519_dalek::VerifyingKey],
    channel: &str,
) -> Result<(Manifest, Vec<u8>), UpdateError> {
    if trusted.is_empty() {
        return Err(UpdateError::NotConfigured);
    }
    let agent = agent();
    let mut last = UpdateError::Network("no manifest URL configured".into());
    for url in urls {
        let attempt = (|| {
            let mut resp = agent
                .get(*url)
                .header("User-Agent", user_agent)
                .call()
                .map_err(net)?;
            let bytes = resp
                .body_mut()
                .with_config()
                .limit(MAX_ENVELOPE_BYTES)
                .read_to_vec()
                .map_err(net)?;
            let manifest = Envelope::parse(&bytes)?.verify(trusted, channel)?;
            Ok((manifest, bytes))
        })();
        match attempt {
            Ok(ok) => return Ok(ok),
            // A bad signature is not a reason to try a mirror and quietly
            // succeed there; but it is also not worse than a network error,
            // so keep going and report the last failure.
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Download `asset` to `dest`, checking size and SHA-256 while streaming. The
/// file only gets its final name once the hash matches.
pub fn download(asset: &Asset, dest: &Path, user_agent: &str) -> Result<PathBuf, UpdateError> {
    if dest.exists()
        && crate::sha256_file(dest).is_ok_and(|h| h.eq_ignore_ascii_case(&asset.sha256))
    {
        return Ok(dest.to_path_buf());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let partial = dest.with_extension("partial");
    let resp = agent()
        .get(&asset.url)
        .header("User-Agent", user_agent)
        .call()
        .map_err(net)?;
    let mut reader = resp.into_body().into_reader();
    let mut out = fs::File::create(&partial)?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(net)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > asset.size {
            let _ = fs::remove_file(&partial);
            return Err(UpdateError::HashMismatch);
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])?;
    }
    out.sync_all()?;
    drop(out);
    let hash = crate::manifest::hex(&hasher.finalize());
    if total != asset.size || !hash.eq_ignore_ascii_case(&asset.sha256) {
        let _ = fs::remove_file(&partial);
        return Err(UpdateError::HashMismatch);
    }
    fs::rename(&partial, dest)?;
    Ok(dest.to_path_buf())
}
