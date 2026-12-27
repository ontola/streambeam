//! `apply-update` and `relaunch`: the Windows end of desktop self-update
//! (docs/UPDATES.md, crate `streambeam-update`).
//!
//! The app downloads and verifies the update unelevated, then runs
//!
//!   streambeam-svc apply-update --envelope <stable.json> --package <zip> --current <version>
//!
//! through one UAC prompt. Running elevated, this process trusts none of
//! that: it copies both files into the admin-only `.sbupdate` folder of its own
//! install folder, checks the manifest signature against the keys compiled
//! into *this* binary (the installed one, which only admins can replace),
//! checks the package hash, and refuses anything not newer than what it last
//! installed. Then it swaps the files in and restarts the service if it runs.
//!
//!   streambeam-svc relaunch --wait-pid <pid> <exe>
//!
//! runs unelevated: waits for the old app to exit, then starts the new one.

use std::path::{Path, PathBuf};

use streambeam_update::UpdateError;
use streambeam_update::windows::{EXIT_BAD_SIGNATURE, EXIT_FAILED, EXIT_NOT_NEWER};

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

pub fn apply_update(args: &[String]) -> ! {
    let code = match run_apply(args) {
        Ok(version) => {
            println!("installed StreamBeam {version}");
            0
        }
        Err(e) => {
            eprintln!("streambeam-svc apply-update failed: {e}");
            match e {
                UpdateError::BadSignature
                | UpdateError::HashMismatch
                | UpdateError::NotConfigured => EXIT_BAD_SIGNATURE,
                UpdateError::Invalid(ref m) if m.starts_with("no newer") => EXIT_NOT_NEWER,
                _ => EXIT_FAILED,
            }
        }
    };
    std::process::exit(code as i32)
}

fn run_apply(args: &[String]) -> Result<String, UpdateError> {
    let envelope = flag(args, "--envelope")
        .ok_or_else(|| UpdateError::Invalid("--envelope missing".into()))?;
    let package =
        flag(args, "--package").ok_or_else(|| UpdateError::Invalid("--package missing".into()))?;
    let current = flag(args, "--current").unwrap_or_else(|| "0.0.0".into());
    // Always this binary's own folder, never a path from the caller.
    let install_dir: PathBuf = streambeam_update::windows::install_dir()?;
    let trusted = streambeam_update::trusted_keys()?;
    let version = streambeam_update::install_windows_verified(
        &install_dir,
        Path::new(&envelope),
        Path::new(&package),
        &current,
        &trusted,
    )?;
    if let Err(e) = crate::service_win::restart_if_running() {
        // The files are in place; the service picks them up at its next
        // start. Not a reason to report the update as failed.
        eprintln!("service restart failed (will use the new build after reboot): {e}");
    }
    Ok(version)
}

pub fn relaunch(args: &[String]) -> ! {
    let pid = flag(args, "--wait-pid").and_then(|p| p.parse::<u32>().ok());
    let Some(exe) = args.last().filter(|a| a.ends_with(".exe")) else {
        eprintln!("usage: streambeam-svc relaunch --wait-pid <pid> <exe>");
        std::process::exit(2);
    };
    if let Some(pid) = pid {
        streambeam_update::windows::wait_for_pid(pid, 30_000);
    }
    let code = match std::process::Command::new(exe).spawn() {
        Ok(_) => 0,
        Err(e) => {
            eprintln!("could not start {exe}: {e}");
            1
        }
    };
    std::process::exit(code)
}
