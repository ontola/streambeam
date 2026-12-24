//! Desktop self-update glue (docs/UPDATES.md): decides whether this install
//! can update itself, downloads a verified update in the background, and
//! installs it when the user chooses to restart. The verification and file
//! work lives in the `streambeam-update` crate.

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use streambeam_update::{UpdateError, fetch, manifest::Manifest};

    pub struct Pending {
        pub manifest: Manifest,
        pub current: String,
        pub envelope: PathBuf,
        pub package: PathBuf,
    }

    static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

    fn platform() -> Result<&'static str, UpdateError> {
        streambeam_update::platform_key()
            .ok_or_else(|| UpdateError::NotSupported("no desktop package for this platform".into()))
    }

    #[cfg(windows)]
    fn svc_exe(dir: &std::path::Path) -> PathBuf {
        dir.join("streambeam-svc.exe")
    }

    pub fn supported() -> Result<(), UpdateError> {
        if std::env::var_os(streambeam_update::DISABLE_ENV).is_some() {
            return Err(UpdateError::NotSupported(format!(
                "{} is set",
                streambeam_update::DISABLE_ENV
            )));
        }
        platform()?;
        if streambeam_update::trusted_keys()?.is_empty() {
            return Err(UpdateError::NotConfigured);
        }
        #[cfg(windows)]
        {
            let dir = streambeam_update::windows::install_dir()?;
            if streambeam_update::windows::is_store_install(&dir) {
                return Err(UpdateError::NotSupported(
                    "Microsoft Store installs update through the Store".into(),
                ));
            }
            if !svc_exe(&dir).exists() {
                return Err(UpdateError::NotSupported(
                    "streambeam-svc.exe is missing next to the app".into(),
                ));
            }
        }
        #[cfg(target_os = "macos")]
        {
            let bundle = bundle()?;
            streambeam_update::macos::check_supported(&bundle)?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn bundle() -> Result<PathBuf, UpdateError> {
        streambeam_update::macos::bundle_of(&std::env::current_exe()?)
            .ok_or_else(|| UpdateError::NotSupported("not running from an .app bundle".into()))
    }

    fn user_agent(current: &str) -> String {
        format!("StreamBeam/{current}")
    }

    /// Check, and if there is a newer version, download and verify it. The
    /// result is kept until [`install_and_relaunch`].
    pub fn check_and_download(current: &str) -> Result<Option<Manifest>, UpdateError> {
        supported()?;
        if let Some(p) = PENDING.lock().unwrap().as_ref() {
            return Ok(Some(p.manifest.clone()));
        }
        let keys = streambeam_update::trusted_keys()?;
        let ua = user_agent(current);
        let (manifest, bytes) = fetch::fetch_manifest(
            streambeam_update::MANIFEST_URLS,
            &ua,
            &keys,
            streambeam_update::CHANNEL,
        )?;
        let Some(asset) = manifest.offer(current, platform()?)?.cloned() else {
            return Ok(None);
        };
        let root = std::env::temp_dir().join("streambeam-update");
        // Downloads of other versions are stale; this one is reused if a
        // previous run already fetched it (the hash is checked again).
        if let Ok(entries) = std::fs::read_dir(&root) {
            for e in entries.flatten() {
                if e.file_name() != manifest.version.as_str() {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        let dir = root.join(&manifest.version);
        std::fs::create_dir_all(&dir)?;
        let envelope = dir.join("stable.json");
        std::fs::write(&envelope, &bytes)?;
        let package = fetch::download(&asset, &dir.join("package.zip"), &ua)?;
        log::info!("update {} downloaded and verified", manifest.version);
        *PENDING.lock().unwrap() = Some(Pending {
            manifest: manifest.clone(),
            current: current.to_string(),
            envelope,
            package,
        });
        Ok(Some(manifest))
    }

    /// Install the downloaded update and arrange for the new version to start
    /// once this process exits. The caller exits right after `Ok`.
    pub fn install_and_relaunch() -> Result<(), UpdateError> {
        let pending = PENDING
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| UpdateError::Invalid("no update has been downloaded".into()))?;
        let keys = streambeam_update::trusted_keys()?;
        let result = install(&pending, &keys);
        if result.is_err() {
            // Let the user try again (e.g. after declining the UAC prompt).
            *PENDING.lock().unwrap() = Some(pending);
        }
        result
    }

    #[cfg(windows)]
    fn install(p: &Pending, keys: &[streambeam_update::VerifyingKey]) -> Result<(), UpdateError> {
        use std::os::windows::process::CommandExt;
        use streambeam_update::windows as win;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let dir = win::install_dir()?;
        let svc = svc_exe(&dir);
        let service_installed = std::process::Command::new(&svc)
            .arg("status")
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() != "notinstalled")
            .unwrap_or(false);
        if win::dir_is_writable(&dir) && !service_installed {
            streambeam_update::install_windows_verified(
                &dir,
                &p.envelope,
                &p.package,
                &p.current,
                keys,
            )?;
        } else {
            // Admin-only folder or a SYSTEM service to restart: one UAC prompt.
            let code = win::run_elevated(
                &svc,
                &[
                    "apply-update".as_ref(),
                    "--envelope".as_ref(),
                    p.envelope.as_os_str(),
                    "--package".as_ref(),
                    p.package.as_os_str(),
                    "--current".as_ref(),
                    p.current.as_ref(),
                ],
            )?;
            match code {
                win::EXIT_OK => {}
                win::EXIT_BAD_SIGNATURE => return Err(UpdateError::BadSignature),
                win::EXIT_NOT_NEWER => {
                    return Err(UpdateError::Invalid(
                        "this version is already installed".into(),
                    ));
                }
                other => {
                    return Err(UpdateError::Invalid(format!(
                        "the updater exited with code {other}; nothing was changed or the old version was restored"
                    )));
                }
            }
        }
        win::relaunch_after_exit(&svc, &dir.join(streambeam_update::install::WINDOWS_APP_EXE))
    }

    #[cfg(target_os = "macos")]
    fn install(p: &Pending, keys: &[streambeam_update::VerifyingKey]) -> Result<(), UpdateError> {
        // Re-verify from disk: the temp folder is the user's, not ours.
        let (_, asset) =
            streambeam_update::verify_envelope_file(&p.envelope, keys, platform()?, &p.current)?;
        if !streambeam_update::sha256_file(&p.package)?.eq_ignore_ascii_case(&asset.sha256) {
            return Err(UpdateError::HashMismatch);
        }
        let bundle = bundle()?;
        streambeam_update::macos::install_package(&bundle, &p.package)?;
        streambeam_update::macos::relaunch_after_exit(&bundle)
    }

    /// Remove leftovers of a previous update (old copies, work folders).
    pub fn cleanup() {
        #[cfg(windows)]
        if let Ok(dir) = streambeam_update::windows::install_dir()
            && streambeam_update::windows::dir_is_writable(&dir)
        {
            streambeam_update::install::cleanup(&dir);
        }
        #[cfg(target_os = "macos")]
        if let Ok(bundle) = bundle() {
            streambeam_update::macos::cleanup(&bundle);
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use streambeam_update::{UpdateError, manifest::Manifest};

    pub fn supported() -> Result<(), UpdateError> {
        Err(UpdateError::NotSupported(
            "this platform updates through its app store or by hand".into(),
        ))
    }
    pub fn check_and_download(_current: &str) -> Result<Option<Manifest>, UpdateError> {
        supported().map(|()| None)
    }
    pub fn install_and_relaunch() -> Result<(), UpdateError> {
        supported()
    }
    pub fn cleanup() {}
}

pub use imp::*;
