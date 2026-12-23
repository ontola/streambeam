//! `streambeam-update-tool`: make the update signing key and sign manifests.
//!
//!   streambeam-update-tool keygen <private-key-file>
//!       Writes a new private key (base64, keep it secret) and prints the
//!       public key for crates/update/trusted-keys.txt.
//!   streambeam-update-tool sign --version 0.2.0 [--notes-url URL]
//!       --asset windows-x64=<file>=<url> [--asset ...] --out stable.json
//!       Private key from $STREAMBEAM_UPDATE_SIGNING_KEY (base64), never a flag,
//!       so it does not end up in shell history or CI logs.
//!   streambeam-update-tool verify <stable.json> [trusted-keys.txt]

use std::collections::BTreeMap;
use std::path::Path;
use std::process::exit;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signer, SigningKey};
use streambeam_update::manifest::{self, Asset, Envelope, EnvelopeSignature, Manifest};

fn die(msg: impl std::fmt::Display) -> ! {
    eprintln!("streambeam-update-tool: {msg}");
    exit(1)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("keygen") => keygen(
            args.get(1)
                .unwrap_or_else(|| die("keygen <private-key-file>")),
        ),
        Some("sign") => sign(&args[1..]),
        Some("verify") => verify(
            args.get(1)
                .unwrap_or_else(|| die("verify <stable.json> [trusted-keys.txt]")),
            args.get(2),
        ),
        _ => die("usage: keygen | sign | verify (see the source header)"),
    }
}

fn keygen(out: &str) {
    if Path::new(out).exists() {
        die(format!("{out} exists; refusing to overwrite a key"));
    }
    let key = SigningKey::generate(&mut rand_core::OsRng);
    std::fs::write(out, format!("{}\n", B64.encode(key.to_bytes()))).unwrap_or_else(|e| die(e));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(out, std::fs::Permissions::from_mode(0o600));
    }
    eprintln!("private key written to {out}: store it in the password manager and as the");
    eprintln!("STREAMBEAM_UPDATE_SIGNING_KEY Actions secret, then delete this file.");
    eprintln!("public key (add to crates/update/trusted-keys.txt):");
    println!("{}", B64.encode(key.verifying_key().as_bytes()));
}

fn sign(args: &[String]) {
    let secret = std::env::var("STREAMBEAM_UPDATE_SIGNING_KEY")
        .unwrap_or_else(|_| die("set STREAMBEAM_UPDATE_SIGNING_KEY"));
    let seed: [u8; 32] = B64
        .decode(secret.trim())
        .ok()
        .and_then(|b| b.try_into().ok())
        .unwrap_or_else(|| die("STREAMBEAM_UPDATE_SIGNING_KEY is not 32 base64 bytes"));
    let key = SigningKey::from_bytes(&seed);

    let mut version = None;
    let mut notes_url = None;
    let mut out = None;
    let mut assets = BTreeMap::new();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .unwrap_or_else(|| die(format!("{flag} needs a value")))
        };
        match flag.as_str() {
            "--version" => version = Some(value()),
            "--notes-url" => notes_url = Some(value()),
            "--out" => out = Some(value()),
            "--asset" => {
                let v = value();
                let mut parts = v.splitn(3, '=');
                let (Some(platform), Some(file), Some(url)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    die("--asset platform=file=url");
                };
                let sha256 =
                    streambeam_update::sha256_file(Path::new(file)).unwrap_or_else(|e| die(e));
                let size = std::fs::metadata(file).unwrap_or_else(|e| die(e)).len();
                assets.insert(
                    platform.to_string(),
                    Asset {
                        url: url.to_string(),
                        sha256,
                        size,
                    },
                );
            }
            other => die(format!("unknown flag {other}")),
        }
    }
    let version = version.unwrap_or_else(|| die("--version is required"));
    manifest::parse_version(&version).unwrap_or_else(|e| die(e));
    if assets.is_empty() {
        die("at least one --asset is required");
    }
    let m = Manifest {
        product: manifest::PRODUCT.into(),
        channel: streambeam_update::CHANNEL.into(),
        version,
        notes_url,
        assets,
    };
    let payload = serde_json::to_string_pretty(&m).unwrap();
    let sig = key.sign(&manifest::signed_message(&payload));
    let env = Envelope {
        format: 1,
        payload,
        signatures: vec![EnvelopeSignature {
            key: B64.encode(key.verifying_key().as_bytes()),
            sig: B64.encode(sig.to_bytes()),
        }],
    };
    // Self-check with the key we just used.
    env.verify(&[key.verifying_key()], streambeam_update::CHANNEL)
        .unwrap_or_else(|e| die(format!("self-check failed: {e}")));
    let json = serde_json::to_string_pretty(&env).unwrap() + "\n";
    match out {
        Some(path) => std::fs::write(path, json).unwrap_or_else(|e| die(e)),
        None => print!("{json}"),
    }
}

fn verify(envelope: &str, keys: Option<&String>) {
    let keys_text = match keys {
        Some(p) => std::fs::read_to_string(p).unwrap_or_else(|e| die(e)),
        None => streambeam_update::TRUSTED_KEYS_TEXT.to_string(),
    };
    let trusted = manifest::parse_trusted_keys(&keys_text).unwrap_or_else(|e| die(e));
    let bytes = std::fs::read(envelope).unwrap_or_else(|e| die(e));
    let m = Envelope::parse(&bytes)
        .and_then(|e| e.verify(&trusted, streambeam_update::CHANNEL))
        .unwrap_or_else(|e| die(e));
    println!(
        "ok: {} {} ({} packages)",
        m.product,
        m.version,
        m.assets.len()
    );
    for (platform, a) in &m.assets {
        println!(
            "  {platform}: {} bytes sha256 {} {}",
            a.size, a.sha256, a.url
        );
    }
}
