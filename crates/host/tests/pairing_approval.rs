//! The real host's pairing paths, in-process: approval prompt contents,
//! limits, single-use QR codes, fresh codes after pairing, headless refusal
//! and view-only devices. (`e2e_stream` covers the headless binary; these
//! need a fake "UI" on the approval channel, which only an in-process host
//! can have.)

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use streambeam_core::{connect_as_identity, connect_known, fallback_video_caps};
use streambeam_host::{HostConfig, HostControls, PairApproval, server};
use streambeam_proto::pair::PairInfo;

struct Host {
    controls: Arc<HostControls>,
    links: Receiver<String>,
    approvals: Option<Receiver<PairApproval>>,
    first: PairInfo,
    dir: PathBuf,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.controls.request_shutdown();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "streambeam-host-test-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start_host(name: &str, interactive: bool) -> Host {
    // SAFETY: tests in this binary all want mDNS off; set before any host runs.
    unsafe { std::env::set_var("STREAMBEAM_NO_MDNS", "1") };
    let dir = temp_dir(name);
    let (link_tx, links) = channel();
    let (approval_tx, approvals) = channel();
    let controls = Arc::new(HostControls::new());
    let config = HostConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        host_name: format!("test-{name}"),
        fps: 30,
        max_encode_dim: 640,
        token_ttl_secs: 600,
        identity_path: dir.join("host_identity.pkcs8"),
        paired_store: Some(dir.join("paired.json")),
        pairing_payload_tx: Some(link_tx),
        pairing_request_tx: interactive.then_some(approval_tx),
        controls: controls.clone(),
        audio_tone_fallback: false,
    };
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(server::run(config)).unwrap();
    });
    let link = links
        .recv_timeout(Duration::from_secs(10))
        .expect("pairing link");
    let first = PairInfo::decode_payload(&link).unwrap();
    Host {
        controls,
        links,
        approvals: interactive.then_some(approvals),
        first,
        dir,
        thread: Some(thread),
    }
}

impl Host {
    fn addr(&self) -> SocketAddr {
        self.first.addrs[0]
    }

    /// Answer the next prompt on a helper thread; returns what it showed.
    fn answer_next(&mut self, allow: bool) -> std::thread::JoinHandle<(String, bool, String)> {
        let rx = self.approvals.take().expect("interactive host");
        std::thread::spawn(move || {
            let req = rx.recv_timeout(Duration::from_secs(10)).expect("prompt");
            let shown = (
                req.client_name.clone(),
                req.proof_verified,
                req.fingerprint.clone(),
            );
            let _ = req.respond.send(allow);
            // Keep the channel open so a later request isn't failed closed.
            std::thread::sleep(Duration::from_secs(5));
            drop(rx);
            shown
        })
    }
}

fn client_identity(dir: &std::path::Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.pkcs8"))
}

#[tokio::test(flavor = "multi_thread")]
async fn qr_pairing_shows_verified_prompt_and_mints_a_fresh_code() {
    let mut host = start_host("qr", true);
    let prompt = host.answer_next(true);
    let payload = host.first.encode_payload().unwrap();
    let id = client_identity(&host.dir, "phone");
    let session = connect_as_identity(&payload, "phone", Some(&id), fallback_video_caps())
        .await
        .expect("QR pairing succeeds once approved");
    assert!(session.can_control);
    assert_eq!(session.proto_version, streambeam_proto::PROTO_VERSION);
    drop(session);

    let (name, verified, fingerprint) = prompt.join().unwrap();
    assert_eq!(name, "phone");
    assert!(verified, "a QR-scanned device must be marked as verified");
    assert_eq!(fingerprint.len(), "ab12-cd34-ef56".len());

    // The used code is replaced without restarting the host...
    let fresh = host
        .links
        .recv_timeout(Duration::from_secs(10))
        .expect("a new pairing code after the first was used");
    let fresh = PairInfo::decode_payload(&fresh).unwrap();
    assert_ne!(fresh.token, host.first.token);

    // ...and the old one no longer pairs a second device.
    let other = client_identity(&host.dir, "tablet");
    let err = connect_as_identity(&payload, "tablet", Some(&other), fallback_video_caps())
        .await
        .expect_err("a used pairing code must not pair another device");
    assert!(err.to_string().contains("invalid pair proof"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn proofless_request_is_flagged_and_a_denial_holds_back_retries() {
    let mut host = start_host("proofless", true);
    let prompt = host.answer_next(false);
    let id = client_identity(&host.dir, "stranger");
    let err = connect_known(
        host.first.host_pubkey,
        host.addr(),
        "Joep's phone",
        &id,
        fallback_video_caps(),
    )
    .await
    .expect_err("declined");
    assert!(err.to_string().contains("declined"), "{err}");
    let (_, verified, _) = prompt.join().unwrap();
    assert!(
        !verified,
        "a device that never scanned the QR must be flagged"
    );

    // Same address right away: refused without bothering the user again.
    let err = connect_known(
        host.first.host_pubkey,
        host.addr(),
        "Joep's phone",
        &id,
        fallback_video_caps(),
    )
    .await
    .expect_err("cooldown");
    assert!(err.to_string().contains("wait a moment"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn headless_host_refuses_requests_without_qr_proof() {
    let host = start_host("headless", false);
    let id = client_identity(&host.dir, "stranger");
    let err = connect_known(
        host.first.host_pubkey,
        host.addr(),
        "stranger",
        &id,
        fallback_video_caps(),
    )
    .await
    .expect_err("no proof, no UI");
    assert!(err.to_string().contains("requires a valid proof"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn view_only_devices_are_told_and_it_persists() {
    let host = start_host("viewonly", false);
    let payload = host.first.encode_payload().unwrap();
    let id = client_identity(&host.dir, "phone");
    let session = connect_as_identity(&payload, "phone", Some(&id), fallback_video_caps())
        .await
        .expect("headless QR pairing");
    assert!(session.can_control);

    // Find the live entry and make it view-only.
    let addr = host.controls.clients()[0].addr;
    assert!(host.controls.set_can_control(addr, false));
    drop(session);

    let paired = std::fs::read_to_string(host.dir.join("paired.json")).unwrap();
    assert!(paired.contains("\"can_control\": false"), "{paired}");

    let session = connect_known(
        host.first.host_pubkey,
        host.addr(),
        "phone",
        &id,
        fallback_video_caps(),
    )
    .await
    .expect("known device reconnects");
    assert!(!session.can_control, "the reconnect must report view-only");
}

#[tokio::test(flavor = "multi_thread")]
async fn devices_can_be_managed_while_offline() {
    let host = start_host("offline", false);
    let payload = host.first.encode_payload().unwrap();
    let id = client_identity(&host.dir, "tablet");
    let session = connect_as_identity(&payload, "tablet", Some(&id), fallback_video_caps())
        .await
        .expect("headless QR pairing");
    drop(session);

    // Wait for the host to notice the device is gone.
    for _ in 0..100 {
        if host.controls.clients().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let devices = host.controls.paired_devices();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "tablet");
    assert!(devices[0].paired_unix.is_some());
    assert!(devices[0].last_seen_unix.is_some());
    let key = devices[0].pubkey;

    // View-only and removal work without a live connection.
    assert!(host.controls.set_device_control(&key, false));
    assert!(!host.controls.paired_devices()[0].can_control);
    assert!(host.controls.forget_device(&key));
    assert!(host.controls.paired_devices().is_empty());
    let paired = std::fs::read_to_string(host.dir.join("paired.json")).unwrap();
    assert!(!paired.contains("tablet"), "{paired}");

    // A removed device can't get back in without the QR code.
    let back = connect_known(
        host.first.host_pubkey,
        host.addr(),
        "tablet",
        &id,
        fallback_video_caps(),
    )
    .await;
    assert!(back.is_err(), "a removed device must not reconnect");
}

#[tokio::test(flavor = "multi_thread")]
async fn removing_a_device_in_paired_json_disconnects_it() {
    let host = start_host("outside-edit", false);
    let payload = host.first.encode_payload().unwrap();
    let id = client_identity(&host.dir, "laptop");
    let session = connect_as_identity(&payload, "laptop", Some(&id), fallback_video_caps())
        .await
        .expect("headless QR pairing");
    assert_eq!(host.controls.clients().len(), 1);

    // Another process (the app, while the Windows service is the host)
    // removes the device from paired.json.
    let path = host.dir.join("paired.json");
    let mut store = streambeam_net::PairingStore::load_from(&path).unwrap();
    let key = store.paired_clients()[0].pubkey;
    assert!(store.forget(&key));
    store.save_to(&path).unwrap();

    let mut gone = false;
    for _ in 0..100 {
        if host.controls.clients().is_empty() && host.controls.paired_devices().is_empty() {
            gone = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(gone, "the host must drop a device removed on disk");
    drop(session);
}
