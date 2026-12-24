//! Putting a verified package in place.
//!
//! The Windows package is the same ZIP as `scripts/package-windows.ps1`
//! builds: the app folder's contents at the archive root. Windows will not let
//! a running image be overwritten but does let it be renamed, so every file
//! that changes is first renamed to `<name>.sbupdate-old` and the new one is
//! renamed in beside it. If any step fails the renames are undone. The old
//! copies are removed at the start of the next update (or next launch), when
//! nothing is running from them any more.
//!
//! This is plain file shuffling, so it is tested on every platform; only the
//! callers (elevation, service restart) are Windows-specific.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::UpdateError;

/// Suffix of a replaced file kept until the next update. Distinct from the
/// service's own `streambeam-host.old.exe` rollback copy, which this code
/// never touches.
pub const OLD_SUFFIX: &str = ".sbupdate-old";

/// Work folder inside the install folder. Inside, not in %TEMP%, so that the
/// final renames stay on one volume and, under `C:\Program Files`, it inherits
/// the admin-only ACL: an ordinary user cannot swap files in it between
/// verification and install.
pub const WORK_DIR: &str = ".sbupdate";

/// Version of the last package this updater installed, kept in [`WORK_DIR`].
pub const INSTALLED_VERSION_FILE: &str = "installed-version";

/// The executable a Windows package must contain at its root.
pub const WINDOWS_APP_EXE: &str = "streambeam.exe";

/// Turn an archive entry name into a safe relative path. Accepts `/` and `\`
/// separators (Windows PowerShell's `Compress-Archive` wrote backslashes);
/// rejects absolute paths, drive letters and `..`.
pub fn safe_relative(name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            p => out.push(p),
        }
    }
    let ok = out.components().all(|c| matches!(c, Component::Normal(_)));
    (ok && !out.as_os_str().is_empty()).then_some(out)
}

/// Extract `zip` into `dest` (created, must not exist yet). Returns the
/// relative paths of the extracted files, in archive order.
pub fn extract_zip(zip: &Path, dest: &Path) -> Result<Vec<PathBuf>, UpdateError> {
    let file = fs::File::open(zip)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| UpdateError::Invalid(format!("package is not a valid ZIP: {e}")))?;
    fs::create_dir(dest)?;
    let mut files = Vec::new();
    let mut total: u64 = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| UpdateError::Invalid(format!("package entry {i}: {e}")))?;
        let rel = safe_relative(entry.name()).ok_or_else(|| {
            UpdateError::Invalid(format!("unsafe path in package: {}", entry.name()))
        })?;
        let target = dest.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        total = total.saturating_add(entry.size());
        if total > 4 * crate::manifest::MAX_PACKAGE_BYTES {
            return Err(UpdateError::Invalid("package expands too far".into()));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&target)?;
        io::copy(&mut entry, &mut out)?;
        files.push(rel);
    }
    Ok(files)
}

fn old_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(OLD_SUFFIX);
    PathBuf::from(s)
}

/// Move a replaced file out of the way. A previous `.sbupdate-old` that is
/// still in use (rare: an old process still running) gets a numbered name.
fn move_aside(target: &Path) -> io::Result<PathBuf> {
    let mut aside = old_path(target);
    if aside.exists() && fs::remove_file(&aside).is_err() {
        let mut n = 1;
        loop {
            let mut s = old_path(target).into_os_string();
            s.push(format!("-{n}"));
            aside = PathBuf::from(s);
            if !aside.exists() || fs::remove_file(&aside).is_ok() {
                break;
            }
            n += 1;
            if n > 50 {
                return Err(io::Error::other("too many stale update copies"));
            }
        }
    }
    fs::rename(target, &aside)?;
    Ok(aside)
}

enum Undo {
    /// New file at `.0`, original moved to `.1`.
    Replaced(PathBuf, PathBuf),
    /// New file at `.0`, nothing there before.
    Added(PathBuf),
}

/// Move each staged file into `install_dir`, all or nothing.
pub fn swap_into(install_dir: &Path, staged: &Path, files: &[PathBuf]) -> Result<(), UpdateError> {
    let mut undo: Vec<Undo> = Vec::new();
    let result = (|| -> io::Result<()> {
        for rel in files {
            let from = staged.join(rel);
            let to = install_dir.join(rel);
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            if to.exists() {
                let aside = move_aside(&to)?;
                if let Err(e) = fs::rename(&from, &to) {
                    let _ = fs::rename(&aside, &to);
                    return Err(e);
                }
                undo.push(Undo::Replaced(to, aside));
            } else {
                fs::rename(&from, &to)?;
                undo.push(Undo::Added(to));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        for step in undo.into_iter().rev() {
            match step {
                Undo::Replaced(new, old) => {
                    let _ = fs::remove_file(&new).or_else(|_| fs::rename(&new, old_path(&new)));
                    let _ = fs::rename(&old, &new);
                }
                Undo::Added(new) => {
                    let _ = fs::remove_file(&new);
                }
            }
        }
        return Err(UpdateError::Io(e));
    }
    Ok(())
}

/// Delete the `.sbupdate-old` copies an earlier update left behind and the
/// work folder. Best effort: a file still in use stays for next time.
pub fn cleanup(install_dir: &Path) {
    fn walk(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name == WORK_DIR {
                continue;
            }
            if path.is_dir() {
                walk(&path);
            } else if name.ends_with(OLD_SUFFIX) || name.contains(&format!("{OLD_SUFFIX}-")) {
                let _ = fs::remove_file(&path);
            }
        }
    }
    walk(install_dir);
    let work = install_dir.join(WORK_DIR);
    if let Ok(entries) = fs::read_dir(&work) {
        for entry in entries.flatten() {
            if entry.file_name() != INSTALLED_VERSION_FILE {
                let p = entry.path();
                let _ = if p.is_dir() {
                    fs::remove_dir_all(&p)
                } else {
                    fs::remove_file(&p)
                };
            }
        }
    }
}

pub fn read_installed_version(install_dir: &Path) -> Option<String> {
    fs::read_to_string(install_dir.join(WORK_DIR).join(INSTALLED_VERSION_FILE))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Install a Windows package into `install_dir`. The caller has verified the
/// signed manifest; this re-checks the package hash on the copy that will be
/// extracted, then extracts, checks the layout and swaps.
pub fn install_windows_package(
    install_dir: &Path,
    package: &Path,
    expected_sha256: &str,
    version: &str,
) -> Result<(), UpdateError> {
    cleanup(install_dir);
    let work = install_dir.join(WORK_DIR);
    fs::create_dir_all(&work)?;
    let local = work.join("package.zip");
    if package != local {
        fs::copy(package, &local)?;
    }
    let actual = crate::sha256_file(&local)?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(UpdateError::HashMismatch);
    }
    let staged = work.join("staged");
    if staged.exists() {
        fs::remove_dir_all(&staged)?;
    }
    let files = extract_zip(&local, &staged)?;
    if !files.iter().any(|f| f == Path::new(WINDOWS_APP_EXE)) {
        return Err(UpdateError::Invalid(format!(
            "package has no {WINDOWS_APP_EXE} at its root"
        )));
    }
    swap_into(install_dir, &staged, &files)?;
    let _ = fs::remove_dir_all(&staged);
    let _ = fs::remove_file(&local);
    fs::write(work.join(INSTALLED_VERSION_FILE), version)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "sbupdate-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn safe_relative_rejects_escapes() {
        assert_eq!(
            safe_relative("a/b.dll"),
            Some(PathBuf::from("a").join("b.dll"))
        );
        assert_eq!(
            safe_relative("data\\flutter_assets\\x"),
            Some(["data", "flutter_assets", "x"].iter().collect())
        );
        assert_eq!(
            safe_relative("./streambeam.exe"),
            Some(PathBuf::from("streambeam.exe"))
        );
        for bad in [
            "../x",
            "a/../../x",
            "/etc/passwd",
            "C:\\Windows\\x",
            "\\\\server\\x",
            "",
            ".",
        ] {
            assert_eq!(safe_relative(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn zip_slip_entry_is_refused() {
        let d = tmp("slip");
        let z = d.join("p.zip");
        make_zip(&z, &[("streambeam.exe", b"x"), ("../evil.dll", b"x")]);
        assert!(extract_zip(&z, &d.join("out")).is_err());
        assert!(!d.join("evil.dll").exists());
    }

    #[test]
    fn installs_replaces_and_keeps_old_copies_until_cleanup() {
        let d = tmp("install");
        let install = d.join("StreamBeam");
        fs::create_dir_all(install.join("data")).unwrap();
        fs::write(install.join("streambeam.exe"), b"old exe").unwrap();
        fs::write(install.join("keep.txt"), b"user file").unwrap();
        fs::write(install.join("data").join("a.bin"), b"old a").unwrap();

        let z = d.join("pkg.zip");
        make_zip(
            &z,
            &[
                ("streambeam.exe", b"new exe"),
                ("data\\a.bin", b"new a"),
                ("data/new.bin", b"added"),
            ],
        );
        let sha = crate::sha256_file(&z).unwrap();
        install_windows_package(&install, &z, &sha, "0.2.0").unwrap();

        assert_eq!(
            fs::read(install.join("streambeam.exe")).unwrap(),
            b"new exe"
        );
        assert_eq!(
            fs::read(install.join("data").join("a.bin")).unwrap(),
            b"new a"
        );
        assert_eq!(
            fs::read(install.join("data").join("new.bin")).unwrap(),
            b"added"
        );
        assert_eq!(fs::read(install.join("keep.txt")).unwrap(), b"user file");
        assert_eq!(
            fs::read(install.join("streambeam.exe.sbupdate-old")).unwrap(),
            b"old exe"
        );
        assert_eq!(read_installed_version(&install).as_deref(), Some("0.2.0"));

        cleanup(&install);
        assert!(!install.join("streambeam.exe.sbupdate-old").exists());
        assert!(!install.join("data").join("a.bin.sbupdate-old").exists());
        assert_eq!(read_installed_version(&install).as_deref(), Some("0.2.0"));
    }

    #[test]
    fn hash_mismatch_changes_nothing() {
        let d = tmp("hash");
        let install = d.join("StreamBeam");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("streambeam.exe"), b"old").unwrap();
        let z = d.join("pkg.zip");
        make_zip(&z, &[("streambeam.exe", b"new")]);
        let err = install_windows_package(&install, &z, &"00".repeat(32), "0.2.0");
        assert!(matches!(err, Err(UpdateError::HashMismatch)));
        assert_eq!(fs::read(install.join("streambeam.exe")).unwrap(), b"old");
    }

    #[test]
    fn package_without_app_exe_is_refused() {
        let d = tmp("noexe");
        let install = d.join("StreamBeam");
        fs::create_dir_all(&install).unwrap();
        fs::write(install.join("streambeam.exe"), b"old").unwrap();
        let z = d.join("pkg.zip");
        make_zip(&z, &[("StreamBeam/streambeam.exe", b"nested")]);
        let sha = crate::sha256_file(&z).unwrap();
        assert!(install_windows_package(&install, &z, &sha, "0.2.0").is_err());
        assert_eq!(fs::read(install.join("streambeam.exe")).unwrap(), b"old");
    }

    #[test]
    fn failed_swap_rolls_back() {
        let d = tmp("rollback");
        let install = d.join("app");
        let staged = d.join("staged");
        fs::create_dir_all(&install).unwrap();
        fs::create_dir_all(&staged).unwrap();
        fs::write(install.join("a"), b"old a").unwrap();
        fs::write(staged.join("a"), b"new a").unwrap();
        fs::write(staged.join("b"), b"new b").unwrap();
        // "c" is listed but missing from staging: the swap fails on it.
        let files = vec![PathBuf::from("a"), PathBuf::from("b"), PathBuf::from("c")];
        assert!(swap_into(&install, &staged, &files).is_err());
        assert_eq!(fs::read(install.join("a")).unwrap(), b"old a");
        assert!(!install.join("b").exists());
        assert!(!install.join("a.sbupdate-old").exists());
    }

    #[test]
    fn busy_old_copy_gets_a_numbered_name() {
        let d = tmp("busy");
        fs::write(d.join("x"), b"v2").unwrap();
        // A directory can't be removed with remove_file: stands in for a
        // still-running old copy.
        fs::create_dir(d.join("x.sbupdate-old")).unwrap();
        let aside = move_aside(&d.join("x")).unwrap();
        assert_eq!(aside, d.join("x.sbupdate-old-1"));
        assert_eq!(fs::read(&aside).unwrap(), b"v2");
    }
}
