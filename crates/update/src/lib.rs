//! StreamBeam desktop self-update. See docs/UPDATES.md.
//!
//! Flow: fetch the signed [`manifest::Envelope`], verify it against the keys in
//! `trusted-keys.txt` (compiled in), and if it offers a newer version for this
//! platform, download the package and check its SHA-256. Installing is
//! platform-specific:
//!
//! - **Windows**: the package ZIP is unpacked into the install folder with the
//!   rename-aside swap in [`install`]. When that folder is admin-only (as
//!   `C:\Program Files\StreamBeam` must be for the SYSTEM service) or the
//!   service is installed, `streambeam-svc apply-update` does it elevated
//!   (one UAC prompt), re-verifying the signature and hash itself on its own
//!   admin-only copy, and restarts the service.
//! - **macOS**: the notarized ZIP is unpacked next to the running bundle, its
//!   code signature must verify and carry the same Team ID as the running
//!   app (so Screen Recording/Accessibility grants carry over), then the two
//!   bundles are swapped.
//!
//! Nothing is installed while the app runs a stream: the app downloads in the
//! background and asks the user to restart.

pub use ed25519_dalek::VerifyingKey;

pub mod install;
pub mod manifest;

#[cfg(feature = "fetch")]
pub mod fetch;

pub mod macos;

#[cfg(windows)]
pub mod windows;

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Where the signed manifest is published, tried in order. Both serve the
/// same file from `site/update/stable.json`; the signature, not the host, is
/// what makes it trusted, so a second host only adds availability.
pub const MANIFEST_URLS: &[&str] = &[
    "https://streambeam.eu/update/stable.json",
    "https://raw.githubusercontent.com/ontola/streambeam/main/site/update/stable.json",
];

pub const CHANNEL: &str = "stable";

/// Public keys whose signatures are accepted (one base64 Ed25519 key per
/// line). Empty means updates are switched off: see docs/UPDATES.md for
/// generating the key pair.
pub const TRUSTED_KEYS_TEXT: &str = include_str!("../trusted-keys.txt");

/// Setting this environment variable to anything turns update checks off.
pub const DISABLE_ENV: &str = "STREAMBEAM_NO_AUTO_UPDATE";

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("updates are not configured in this build (no trusted signing key)")]
    NotConfigured,
    #[error("this installation can't update itself: {0}")]
    NotSupported(String),
    #[error("the update manifest is not signed by a trusted key")]
    BadSignature,
    #[error("the downloaded package does not match the signed manifest")]
    HashMismatch,
    #[error("invalid update: {0}")]
    Invalid(String),
    #[error("network: {0}")]
    Network(String),
    #[error("installing needs administrator approval, which was declined")]
    ElevationDeclined,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub fn trusted_keys() -> Result<Vec<ed25519_dalek::VerifyingKey>, UpdateError> {
    manifest::parse_trusted_keys(TRUSTED_KEYS_TEXT)
}

/// Manifest asset key for the running build, or `None` where the desktop
/// updater does not apply (mobile, Linux: those update through their store
/// or by hand).
pub fn platform_key() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x64")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("macos-arm64")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("macos-x86_64")
    } else {
        None
    }
}

pub fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(manifest::hex(&h.finalize()))
}

/// Verify a saved envelope and return the manifest and this platform's
/// package entry, provided it is newer than `current`.
pub fn verify_envelope_file(
    envelope: &Path,
    trusted: &[ed25519_dalek::VerifyingKey],
    platform: &str,
    current: &str,
) -> Result<(manifest::Manifest, manifest::Asset), UpdateError> {
    let bytes = std::fs::read(envelope)?;
    let manifest = manifest::Envelope::parse(&bytes)?.verify(trusted, CHANNEL)?;
    let asset = manifest
        .offer(current, platform)?
        .cloned()
        .ok_or_else(|| UpdateError::Invalid(format!("no newer {platform} package in manifest")))?;
    Ok((manifest, asset))
}

/// The elevated (or in-place) Windows install step: verify the envelope with
/// the compiled-in keys, refuse anything not newer than what this updater
/// last installed here, and install the package. `streambeam-svc
/// apply-update` calls this; it trusts nothing the unelevated caller says
/// except which files to look at.
pub fn install_windows_verified(
    install_dir: &Path,
    envelope: &Path,
    package: &Path,
    claimed_current: &str,
    trusted: &[ed25519_dalek::VerifyingKey],
) -> Result<String, UpdateError> {
    let floor =
        install::read_installed_version(install_dir).unwrap_or_else(|| claimed_current.to_string());
    // Copy the envelope next to the package in the admin-only work folder
    // before reading it, so it can't change between check and use.
    let work = install_dir.join(install::WORK_DIR);
    std::fs::create_dir_all(&work)?;
    let local_env = work.join("manifest.json");
    if envelope != local_env {
        std::fs::copy(envelope, &local_env)?;
    }
    let (manifest, asset) = verify_envelope_file(&local_env, trusted, "windows-x64", &floor)?;
    install::install_windows_package(install_dir, package, &asset.sha256, &manifest.version)?;
    let _ = std::fs::remove_file(&local_env);
    Ok(manifest.version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use ed25519_dalek::{Signer, SigningKey};
    use std::io::Write;

    #[test]
    fn shipped_trusted_keys_parse() {
        trusted_keys().unwrap();
    }

    #[test]
    fn end_to_end_windows_install_from_signed_manifest() {
        let d = std::env::temp_dir().join(format!("sbupdate-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let install_dir = d.join("StreamBeam");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::write(install_dir.join("streambeam.exe"), b"0.1.0").unwrap();

        let pkg = d.join("pkg.zip");
        {
            let mut w = zip::ZipWriter::new(std::fs::File::create(&pkg).unwrap());
            w.start_file("streambeam.exe", zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"0.2.0").unwrap();
            w.finish().unwrap();
        }
        let sha = sha256_file(&pkg).unwrap();
        let size = std::fs::metadata(&pkg).unwrap().len();
        let payload = serde_json::json!({
            "product": manifest::PRODUCT, "channel": "stable", "version": "0.2.0",
            "assets": {"windows-x64": {"url": "https://example.invalid/p.zip", "sha256": sha, "size": size}}
        })
        .to_string();
        let key = SigningKey::generate(&mut rand_core::OsRng);
        let b64 = base64::engine::general_purpose::STANDARD;
        let env = manifest::Envelope {
            format: 1,
            signatures: vec![manifest::EnvelopeSignature {
                key: b64.encode(key.verifying_key().as_bytes()),
                sig: b64.encode(key.sign(&manifest::signed_message(&payload)).to_bytes()),
            }],
            payload,
        };
        let env_path = d.join("stable.json");
        std::fs::write(&env_path, serde_json::to_vec(&env).unwrap()).unwrap();

        let trusted = [key.verifying_key()];
        // A caller claiming to be newer gets nothing.
        assert!(
            install_windows_verified(&install_dir, &env_path, &pkg, "0.3.0", &trusted).is_err()
        );
        let v = install_windows_verified(&install_dir, &env_path, &pkg, "0.1.0", &trusted).unwrap();
        assert_eq!(v, "0.2.0");
        assert_eq!(
            std::fs::read(install_dir.join("streambeam.exe")).unwrap(),
            b"0.2.0"
        );
        // Replaying the same manifest is refused: the recorded install is the floor.
        assert!(
            install_windows_verified(&install_dir, &env_path, &pkg, "0.0.1", &trusted).is_err()
        );
        // Untrusted key: refused.
        let other = [SigningKey::generate(&mut rand_core::OsRng).verifying_key()];
        assert!(matches!(
            install_windows_verified(&install_dir, &env_path, &pkg, "0.1.0", &other),
            Err(UpdateError::BadSignature)
        ));
        let _ = std::fs::remove_dir_all(&d);
    }
}
