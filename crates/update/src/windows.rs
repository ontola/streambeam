//! Windows-only helpers: elevation through `streambeam-svc`, waiting for a
//! process to exit, and relaunching the app afterwards.

use std::path::{Path, PathBuf};

use crate::UpdateError;

/// Exit codes of `streambeam-svc apply-update`.
pub const EXIT_OK: u32 = 0;
pub const EXIT_FAILED: u32 = 1;
pub const EXIT_BAD_SIGNATURE: u32 = 4;
pub const EXIT_NOT_NEWER: u32 = 5;

/// Folder the app runs from.
pub fn install_dir() -> Result<PathBuf, UpdateError> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| UpdateError::NotSupported("cannot find the app folder".into()))
}

/// Store (MSIX) installs live under `WindowsApps` and update through the Store.
pub fn is_store_install(dir: &Path) -> bool {
    dir.components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case("WindowsApps"))
}

pub fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".sbupdate-write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Quote one argument for `lpParameters` / a command line. Windows paths
/// cannot contain `"`, so quoting is enough for the paths passed here.
pub fn quote(arg: &std::ffi::OsStr) -> String {
    format!("\"{}\"", arg.to_string_lossy())
}

/// Run `exe args...` elevated (one UAC prompt) and wait for its exit code.
pub fn run_elevated(exe: &Path, args: &[&std::ffi::OsStr]) -> Result<u32, UpdateError> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{PCWSTR, w};

    let file = wide(exe.as_os_str());
    let params: Vec<String> = args.iter().map(|a| quote(a)).collect();
    let params = wide(std::ffi::OsStr::new(&params.join(" ")));
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        if ShellExecuteExW(&mut info).is_err() {
            return Err(UpdateError::ElevationDeclined);
        }
        if info.hProcess.is_invalid() {
            return Err(UpdateError::ElevationDeclined);
        }
        let _ = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 0u32;
        let ok = GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        if !ok {
            return Err(UpdateError::Invalid(
                "could not read the updater's exit code".into(),
            ));
        }
        Ok(code)
    }
}

/// Block until process `pid` has exited, or `timeout_ms` passes.
pub fn wait_for_pid(pid: u32, timeout_ms: u32) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            let _ = WaitForSingleObject(h, timeout_ms);
            let _ = CloseHandle(h);
        }
    }
}

/// Have `streambeam-svc relaunch` start the app again once this process has
/// exited (two instances would fight over the host port).
pub fn relaunch_after_exit(svc: &Path, app_exe: &Path) -> Result<(), UpdateError> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(svc)
        .arg("relaunch")
        .arg("--wait-pid")
        .arg(std::process::id().to_string())
        .arg(app_exe)
        .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
        .spawn()?;
    Ok(())
}
