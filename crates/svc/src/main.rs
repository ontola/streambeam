//! StreamBeam host service (`streambeam-svc`) — docs/SECURE_DESKTOP.md.
//!
//! Runs as `LOCAL SYSTEM`, auto-start. Its job is to keep a **host worker**
//! process alive in the *active console session* so streaming survives logout
//! and — in a later phase — can follow the secure (lock/login/UAC) desktop
//! that an in-session app can never reach. The worker is the existing
//! `streambeam-host.exe` headless binary; the service only supervises it and
//! re-launches it into whatever session is currently at the console.
//!
//! This crate is purely additive: installing/starting it is an explicit
//! opt-in, and the normal in-app host keeps working untouched until a user
//! chooses the service.
//!
//! CLI (all Windows-only; non-Windows builds are a stub so the workspace
//! still type-checks on macOS/WSL):
//!   streambeam-svc install [--worker <path>]   register with the SCM
//!   streambeam-svc uninstall                   remove it
//!   streambeam-svc start | stop                control it
//!   streambeam-svc allow-user-control          let the console user do that
//!                                              without elevation (install
//!                                              does this too)
//!   streambeam-svc run                          SCM entry point (not for humans)
//!   streambeam-svc apply-update ...             install a signed app update
//!                                              (elevated; docs/UPDATES.md)
//!   streambeam-svc relaunch --wait-pid N <exe>  start the app after an update
//!
//! Updating the worker needs none of these, and no elevation: drop the new
//! binary beside the old one as `streambeam-host.new.exe` and the running
//! service swaps it in and restarts the worker within a tick (`staging`).

#[cfg(windows)]
mod service_win;
#[cfg(windows)]
mod update_cmd;

/// Worker-binary staging (see the module docs). Pure file shuffling, so it is
/// compiled — and tested — on every platform rather than only on the Windows
/// box where it runs. Its whole job is to make deploying a new worker a file
/// copy instead of an elevated stop/copy/start.
#[cfg_attr(not(windows), allow(dead_code))]
mod staging;
/// Whether a binary is safe to run as SYSTEM. The decision is pure and tested
/// everywhere; only reading the ACL is Windows-specific.
#[cfg_attr(not(windows), allow(dead_code))]
mod trust;

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("help");
    let result = match cmd {
        "allow-user-control" => service_win::allow_user_control(),
        "install" => {
            // Optional explicit worker path; default is streambeam-host.exe
            // next to this binary.
            let worker = args
                .iter()
                .position(|a| a == "--worker")
                .and_then(|i| args.get(i + 1))
                .cloned();
            service_win::install(worker, allow_user_writable(&args))
        }
        "uninstall" => service_win::uninstall(),
        "start" => service_win::start(),
        "stop" => service_win::stop(),
        // One-shot combinations the app's toggle invokes elevated (a single
        // UAC prompt each), so the user never runs install+start by hand.
        "enable" => {
            let worker = args
                .iter()
                .position(|a| a == "--worker")
                .and_then(|i| args.get(i + 1))
                .cloned();
            // Runs elevated-as-the-user, so it can record the user's data dir
            // for the SYSTEM worker to share (identity + pairings), in the
            // service's admin-only registry key (which `install` creates).
            service_win::install(worker, allow_user_writable(&args))
                .and_then(|()| service_win::record_worker_data_dir())
                .and_then(|()| service_win::start())
        }
        "disable" => service_win::disable(),
        // Non-elevated status query (the app polls this to render the toggle);
        // prints one word to stdout.
        "status" => {
            println!("{}", service_win::status_word());
            Ok(())
        }
        "run" => service_win::run_from_scm(),
        // Desktop self-update (docs/UPDATES.md). Both exit by themselves.
        "apply-update" => update_cmd::apply_update(&args),
        "relaunch" => update_cmd::relaunch(&args),
        other => {
            eprintln!(
                "streambeam-svc: unknown command {other:?}\n\
                 usage: streambeam-svc \
                 <install|uninstall|start|stop|allow-user-control|run|apply-update|relaunch> [--worker <path>] \
                 [--allow-user-writable]"
            );
            std::process::exit(2);
        }
    };
    if let Err(e) = result {
        eprintln!("streambeam-svc {cmd} failed: {e}");
        if e.is::<service_win::UntrustedLocation>() {
            std::process::exit(service_win::UNTRUSTED_LOCATION_EXIT);
        }
        std::process::exit(1);
    }
}

/// Development-machine opt-out of the "only admins can write the binaries"
/// rule (see `trust`). Recorded at install in the admin-only service key.
#[cfg(windows)]
fn allow_user_writable(args: &[String]) -> bool {
    args.iter().any(|a| a == "--allow-user-writable")
}

#[cfg(not(windows))]
fn main() {
    eprintln!("streambeam-svc is Windows-only");
    std::process::exit(1);
}
