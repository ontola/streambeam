//! The signed release manifest.
//!
//! What is published (at [`crate::MANIFEST_URLS`]) is an [`Envelope`]: the
//! manifest JSON as an opaque string plus Ed25519 signatures over exactly those
//! bytes. Signing the bytes rather than a re-serialized structure means there
//! is no canonical-JSON question, and it means the hosting (Netlify, GitHub)
//! is untrusted: a manifest only counts if a key compiled into the app signed
//! it. The package hash in the manifest then pins the download.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::UpdateError;

/// Domain separation: these keys sign nothing else, but a prefix makes sure a
/// signature over a manifest can never be confused with one over other data.
pub const SIGNING_CONTEXT: &[u8] = b"streambeam-update-v1\0";

/// Only this product's manifests are accepted, so a signed manifest for
/// another channel or a future product cannot be replayed here.
pub const PRODUCT: &str = "streambeam-desktop";

/// Largest package we will download (the Windows ZIP is ~40 MB today).
pub const MAX_PACKAGE_BYTES: u64 = 512 * 1024 * 1024;

/// Largest envelope we will read.
pub const MAX_ENVELOPE_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub format: u32,
    /// The manifest JSON, verbatim.
    pub payload: String,
    pub signatures: Vec<EnvelopeSignature>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvelopeSignature {
    /// Base64 Ed25519 public key, so rotation can carry two signatures.
    pub key: String,
    /// Base64 Ed25519 signature over `SIGNING_CONTEXT || payload`.
    pub sig: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub product: String,
    pub channel: String,
    /// Semantic version, the same string as the app's pubspec `version`
    /// without the `+build` part.
    pub version: String,
    /// Release page or notes, shown as "What's new".
    #[serde(default)]
    pub notes_url: Option<String>,
    /// Keyed by [`crate::platform_key`] values, e.g. `windows-x64`.
    pub assets: BTreeMap<String, Asset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub url: String,
    /// Lowercase hex SHA-256 of the package.
    pub sha256: String,
    pub size: u64,
}

/// Parse a trusted-keys list: one base64 Ed25519 public key per line, `#`
/// comments and blank lines ignored.
pub fn parse_trusted_keys(text: &str) -> Result<Vec<VerifyingKey>, UpdateError> {
    text.lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(decode_key)
        .collect()
}

pub fn decode_key(b64: &str) -> Result<VerifyingKey, UpdateError> {
    let bytes: [u8; 32] = B64
        .decode(b64.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| UpdateError::Invalid("public key is not 32 base64 bytes".into()))?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|_| UpdateError::Invalid("public key is not a valid Ed25519 point".into()))
}

pub fn signed_message(payload: &str) -> Vec<u8> {
    let mut msg = Vec::with_capacity(SIGNING_CONTEXT.len() + payload.len());
    msg.extend_from_slice(SIGNING_CONTEXT);
    msg.extend_from_slice(payload.as_bytes());
    msg
}

impl Envelope {
    pub fn parse(bytes: &[u8]) -> Result<Self, UpdateError> {
        if bytes.len() as u64 > MAX_ENVELOPE_BYTES {
            return Err(UpdateError::Invalid("manifest is too large".into()));
        }
        serde_json::from_slice(bytes)
            .map_err(|e| UpdateError::Invalid(format!("manifest envelope: {e}")))
    }

    /// Return the manifest only if a trusted key signed it and it is for this
    /// product and channel. Nothing in the payload is looked at before the
    /// signature checks out.
    pub fn verify(&self, trusted: &[VerifyingKey], channel: &str) -> Result<Manifest, UpdateError> {
        if trusted.is_empty() {
            return Err(UpdateError::NotConfigured);
        }
        if self.format != 1 {
            return Err(UpdateError::Invalid(format!(
                "unsupported manifest format {}",
                self.format
            )));
        }
        let msg = signed_message(&self.payload);
        let signed = self.signatures.iter().any(|s| {
            let Ok(key) = decode_key(&s.key) else {
                return false;
            };
            if !trusted.iter().any(|t| t.as_bytes() == key.as_bytes()) {
                return false;
            }
            let Some(sig) = B64
                .decode(s.sig.trim())
                .ok()
                .and_then(|b| <[u8; 64]>::try_from(b).ok())
            else {
                return false;
            };
            key.verify(&msg, &Signature::from_bytes(&sig)).is_ok()
        });
        if !signed {
            return Err(UpdateError::BadSignature);
        }
        let manifest: Manifest = serde_json::from_str(&self.payload)
            .map_err(|e| UpdateError::Invalid(format!("manifest: {e}")))?;
        if manifest.product != PRODUCT {
            return Err(UpdateError::Invalid(format!(
                "manifest is for {:?}, not {PRODUCT}",
                manifest.product
            )));
        }
        if manifest.channel != channel {
            return Err(UpdateError::Invalid(format!(
                "manifest is for channel {:?}, not {channel:?}",
                manifest.channel
            )));
        }
        parse_version(&manifest.version)?;
        for asset in manifest.assets.values() {
            if !asset.url.starts_with("https://") {
                return Err(UpdateError::Invalid("package URL is not https".into()));
            }
            if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(UpdateError::Invalid(
                    "package hash is not SHA-256 hex".into(),
                ));
            }
            if asset.size == 0 || asset.size > MAX_PACKAGE_BYTES {
                return Err(UpdateError::Invalid("package size out of range".into()));
            }
        }
        Ok(manifest)
    }
}

/// Accepts `1.2.3`, `1.2.3+7` (Flutter's build number is dropped) and
/// pre-release tags such as `1.3.0-beta.1`.
pub fn parse_version(v: &str) -> Result<semver::Version, UpdateError> {
    let core = v.trim().trim_start_matches('v');
    let core = core.split('+').next().unwrap_or(core);
    semver::Version::parse(core).map_err(|e| UpdateError::Invalid(format!("version {v:?}: {e}")))
}

impl Manifest {
    /// The package for `platform` if this manifest is newer than `current`.
    /// Equal or older versions return `None`: an old, validly signed manifest
    /// replayed by a mirror can never downgrade an install.
    pub fn offer(&self, current: &str, platform: &str) -> Result<Option<&Asset>, UpdateError> {
        let current = parse_version(current)?;
        let offered = parse_version(&self.version)?;
        if offered <= current {
            return Ok(None);
        }
        Ok(self.assets.get(platform))
    }
}

/// Lowercase hex, for comparing with [`Asset::sha256`].
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn key() -> SigningKey {
        SigningKey::generate(&mut rand_core::OsRng)
    }

    fn manifest(version: &str) -> Manifest {
        let mut assets = BTreeMap::new();
        assets.insert(
            "windows-x64".into(),
            Asset {
                url: "https://example.invalid/sb.zip".into(),
                sha256: "ab".repeat(32),
                size: 10,
            },
        );
        Manifest {
            product: PRODUCT.into(),
            channel: "stable".into(),
            version: version.into(),
            notes_url: None,
            assets,
        }
    }

    pub(crate) fn sign(m: &Manifest, k: &SigningKey) -> Envelope {
        let payload = serde_json::to_string(m).unwrap();
        let sig = k.sign(&signed_message(&payload));
        Envelope {
            format: 1,
            payload,
            signatures: vec![EnvelopeSignature {
                key: B64.encode(k.verifying_key().as_bytes()),
                sig: B64.encode(sig.to_bytes()),
            }],
        }
    }

    #[test]
    fn accepts_trusted_signature() {
        let k = key();
        let env = sign(&manifest("0.2.0"), &k);
        let m = env.verify(&[k.verifying_key()], "stable").unwrap();
        assert_eq!(m.version, "0.2.0");
    }

    #[test]
    fn rejects_untrusted_key_even_if_signature_is_valid() {
        let env = sign(&manifest("0.2.0"), &key());
        let other = key().verifying_key();
        assert!(matches!(
            env.verify(&[other], "stable"),
            Err(UpdateError::BadSignature)
        ));
    }

    #[test]
    fn rejects_tampered_payload() {
        let k = key();
        let mut env = sign(&manifest("0.2.0"), &k);
        env.payload = env.payload.replace("0.2.0", "9.9.9");
        assert!(matches!(
            env.verify(&[k.verifying_key()], "stable"),
            Err(UpdateError::BadSignature)
        ));
    }

    #[test]
    fn signature_without_context_prefix_is_rejected() {
        let k = key();
        let mut env = sign(&manifest("0.2.0"), &k);
        env.signatures[0].sig = B64.encode(k.sign(env.payload.as_bytes()).to_bytes());
        assert!(env.verify(&[k.verifying_key()], "stable").is_err());
    }

    #[test]
    fn no_keys_means_not_configured() {
        let env = sign(&manifest("0.2.0"), &key());
        assert!(matches!(
            env.verify(&[], "stable"),
            Err(UpdateError::NotConfigured)
        ));
    }

    #[test]
    fn wrong_channel_or_product_is_rejected() {
        let k = key();
        let env = sign(&manifest("0.2.0"), &k);
        assert!(env.verify(&[k.verifying_key()], "beta").is_err());
        let mut m = manifest("0.2.0");
        m.product = "something-else".into();
        assert!(sign(&m, &k).verify(&[k.verifying_key()], "stable").is_err());
    }

    #[test]
    fn rejects_plain_http_and_bad_hash() {
        let k = key();
        let mut m = manifest("0.2.0");
        m.assets.get_mut("windows-x64").unwrap().url = "http://example.invalid/a.zip".into();
        assert!(sign(&m, &k).verify(&[k.verifying_key()], "stable").is_err());
        let mut m = manifest("0.2.0");
        m.assets.get_mut("windows-x64").unwrap().sha256 = "zz".into();
        assert!(sign(&m, &k).verify(&[k.verifying_key()], "stable").is_err());
    }

    #[test]
    fn offers_only_newer_versions() {
        let m = manifest("0.2.0");
        assert!(m.offer("0.1.0+2", "windows-x64").unwrap().is_some());
        assert!(m.offer("0.2.0", "windows-x64").unwrap().is_none());
        assert!(m.offer("0.3.0", "windows-x64").unwrap().is_none());
        assert!(m.offer("0.1.0", "macos-arm64").unwrap().is_none());
        // A pre-release is older than its release.
        assert!(m.offer("0.2.0-beta.1", "windows-x64").unwrap().is_some());
    }

    #[test]
    fn trusted_keys_file_format() {
        let k = key().verifying_key();
        let text = format!("# comment\n\n{}  # 2026 key\n", B64.encode(k.as_bytes()));
        assert_eq!(parse_trusted_keys(&text).unwrap(), vec![k]);
        assert!(parse_trusted_keys("# none yet\n").unwrap().is_empty());
        assert!(parse_trusted_keys("not-a-key").is_err());
    }
}
