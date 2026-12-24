//! macOS: replace the running `.app` bundle with a verified new one.
//!
//! The swap itself is two renames in the bundle's own folder (same volume),
//! tested on every platform. The checks before it shell out to Apple's tools
//! and only run on macOS:
//!
//! - `ditto -x -k` unpacks the ZIP (it keeps symlinks, modes and extended
//!   attributes, which a generic unzip would break and with them the
//!   signature);
//! - `codesign --verify --deep --strict` must pass on the new bundle;
//! - its Team ID must equal the running bundle's, and must not be empty
//!   (ad-hoc builds never self-update). Same team and bundle ID is what keeps
//!   the user's Screen Recording and Accessibility grants valid.

use std::fs;
use std::path::{Path, PathBuf};

use crate::UpdateError;

/// Hidden work folder next to the bundle, removed on the next launch.
pub const WORK_DIR: &str = ".streambeam-update";

/// The `.app` bundle the running executable belongs to
/// (`X.app/Contents/MacOS/exe`).
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

/// Find the single `.app` directory directly inside `dir`.
pub fn find_app(dir: &Path) -> Result<PathBuf, UpdateError> {
    let apps: Vec<PathBuf> = fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.extension().is_some_and(|e| e == "app"))
        .collect();
    match apps.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(UpdateError::Invalid(format!(
            "package must contain exactly one .app, found {}",
            apps.len()
        ))),
    }
}

/// Swap `new_bundle` into `current`'s place; `current` moves into
/// `aside_dir`. Undone if the second rename fails.
pub fn swap_bundle(current: &Path, new_bundle: &Path, aside_dir: &Path) -> Result<(), UpdateError> {
    fs::create_dir_all(aside_dir)?;
    let aside = aside_dir.join("previous.app");
    if aside.exists() {
        fs::remove_dir_all(&aside)?;
    }
    fs::rename(current, &aside)?;
    if let Err(e) = fs::rename(new_bundle, current) {
        let _ = fs::rename(&aside, current);
        return Err(e.into());
    }
    Ok(())
}

/// Remove what an earlier update left next to the bundle.
pub fn cleanup(bundle: &Path) {
    if let Some(parent) = bundle.parent() {
        let _ = fs::remove_dir_all(parent.join(WORK_DIR));
    }
}

#[cfg(target_os = "macos")]
fn run(cmd: &str, args: &[&std::ffi::OsStr]) -> Result<std::process::Output, UpdateError> {
    let out = std::process::Command::new(cmd).args(args).output()?;
    if !out.status.success() {
        return Err(UpdateError::Invalid(format!(
            "{cmd} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out)
}

/// `TeamIdentifier=` from `codesign -dv`, if the bundle has one.
pub fn parse_team_id(codesign_dv_stderr: &str) -> Option<String> {
    codesign_dv_stderr
        .lines()
        .find_map(|l| l.strip_prefix("TeamIdentifier="))
        .map(str::trim)
        .filter(|t| !t.is_empty() && *t != "not set")
        .map(str::to_string)
}

/// Identifier= (bundle ID) from `codesign -dv`.
pub fn parse_identifier(codesign_dv_stderr: &str) -> Option<String> {
    codesign_dv_stderr
        .lines()
        .find_map(|l| l.strip_prefix("Identifier="))
        .map(|t| t.trim().to_string())
}

#[cfg(target_os = "macos")]
fn signing_info(bundle: &Path) -> Result<(Option<String>, Option<String>), UpdateError> {
    let out = run(
        "/usr/bin/codesign",
        &["-dv".as_ref(), "--verbose=2".as_ref(), bundle.as_os_str()],
    )?;
    let text = String::from_utf8_lossy(&out.stderr);
    Ok((parse_team_id(&text), parse_identifier(&text)))
}

/// Whether this bundle can be replaced by its own process: it must be
/// Developer ID (or Apple Development) signed with a Team ID, and its folder
/// writable by this user.
#[cfg(target_os = "macos")]
pub fn check_supported(bundle: &Path) -> Result<(), UpdateError> {
    let (team, _) = signing_info(bundle)?;
    if team.is_none() {
        return Err(UpdateError::NotSupported(
            "this build is not signed with a Team ID".into(),
        ));
    }
    let parent = bundle
        .parent()
        .ok_or_else(|| UpdateError::NotSupported("no parent folder".into()))?;
    let probe = parent.join(format!(".streambeam-write-test-{}", std::process::id()));
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(_) => Err(UpdateError::NotSupported(format!(
            "{} is not writable for this user",
            parent.display()
        ))),
    }
}

/// Unpack, verify and swap. The caller has checked the package hash against
/// the signed manifest. After this returns, relaunch with [`relaunch_after_exit`].
#[cfg(target_os = "macos")]
pub fn install_package(current: &Path, package: &Path) -> Result<(), UpdateError> {
    let parent = current
        .parent()
        .ok_or_else(|| UpdateError::NotSupported("no parent folder".into()))?;
    let work = parent.join(WORK_DIR);
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    let unpacked = work.join("new");
    fs::create_dir_all(&unpacked)?;
    run(
        "/usr/bin/ditto",
        &[
            "-x".as_ref(),
            "-k".as_ref(),
            package.as_os_str(),
            unpacked.as_os_str(),
        ],
    )?;
    let new_bundle = find_app(&unpacked)?;
    run(
        "/usr/bin/codesign",
        &[
            "--verify".as_ref(),
            "--deep".as_ref(),
            "--strict".as_ref(),
            new_bundle.as_os_str(),
        ],
    )?;
    let (cur_team, cur_id) = signing_info(current)?;
    let (new_team, new_id) = signing_info(&new_bundle)?;
    if cur_team.is_none() || cur_team != new_team {
        return Err(UpdateError::Invalid(format!(
            "new app is signed by team {new_team:?}, the running app by {cur_team:?}"
        )));
    }
    if cur_id != new_id {
        return Err(UpdateError::Invalid(format!(
            "new app has identifier {new_id:?}, expected {cur_id:?}"
        )));
    }
    swap_bundle(current, &new_bundle, &work)
}

/// Start the (new) bundle once this process has exited.
#[cfg(target_os = "macos")]
pub fn relaunch_after_exit(bundle: &Path) -> Result<(), UpdateError> {
    std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "while kill -0 \"$0\" 2>/dev/null; do sleep 0.2; done; exec /usr/bin/open \"$1\"",
        ])
        .arg(std::process::id().to_string())
        .arg(bundle)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_bundle_of_the_executable() {
        let exe = Path::new("/Applications/StreamBeam.app/Contents/MacOS/streambeam");
        assert_eq!(
            bundle_of(exe),
            Some(PathBuf::from("/Applications/StreamBeam.app"))
        );
        assert_eq!(bundle_of(Path::new("/usr/local/bin/streambeam")), None);
    }

    #[test]
    fn parses_codesign_output() {
        let text = "Executable=/A.app/Contents/MacOS/a\nIdentifier=io.streambeam.streambeam\nTeamIdentifier=Q9WPWRTU7G\n";
        assert_eq!(parse_team_id(text).as_deref(), Some("Q9WPWRTU7G"));
        assert_eq!(
            parse_identifier(text).as_deref(),
            Some("io.streambeam.streambeam")
        );
        assert_eq!(parse_team_id("TeamIdentifier=not set\n"), None);
    }

    #[test]
    fn swaps_bundles_and_cleans_up() {
        let d = std::env::temp_dir().join(format!("sbupdate-mac-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let current = d.join("StreamBeam.app");
        fs::create_dir_all(current.join("Contents")).unwrap();
        fs::write(current.join("Contents/v"), b"old").unwrap();
        let work = d.join(WORK_DIR);
        let new = work.join("new").join("StreamBeam.app");
        fs::create_dir_all(new.join("Contents")).unwrap();
        fs::write(new.join("Contents/v"), b"new").unwrap();

        assert_eq!(find_app(&work.join("new")).unwrap(), new);
        swap_bundle(&current, &new, &work).unwrap();
        assert_eq!(fs::read(current.join("Contents/v")).unwrap(), b"new");
        assert_eq!(
            fs::read(work.join("previous.app/Contents/v")).unwrap(),
            b"old"
        );
        cleanup(&current);
        assert!(!work.exists());
        assert!(current.exists());
        let _ = fs::remove_dir_all(&d);
    }
}
