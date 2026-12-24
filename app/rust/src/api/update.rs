//! Desktop self-update (Windows, macOS). See docs/UPDATES.md.

/// A downloaded, verified update waiting for a restart.
pub struct UpdateInfo {
    pub version: String,
    pub notes_url: Option<String>,
}

/// Whether this install can update itself. False on mobile and Linux, for
/// Store installs, unsigned macOS builds, read-only app folders, when no
/// signing key is configured, or with `STREAMBEAM_NO_AUTO_UPDATE` set.
#[flutter_rust_bridge::frb(sync)]
pub fn update_supported() -> bool {
    match crate::updater::supported() {
        Ok(()) => true,
        Err(e) => {
            log::info!("self-update unavailable: {e}");
            false
        }
    }
}

/// Check for a newer release and, if there is one, download and verify it.
/// Slow (network); runs off the UI thread. `None` means up to date.
pub fn update_check_and_download(current_version: String) -> Result<Option<UpdateInfo>, String> {
    crate::updater::check_and_download(&current_version)
        .map(|m| {
            m.map(|m| UpdateInfo {
                version: m.version,
                notes_url: m.notes_url,
            })
        })
        .map_err(|e| e.to_string())
}

/// Install the downloaded update (on Windows possibly after one UAC prompt)
/// and schedule the new version to start. The app must exit right after Ok.
pub fn update_install_and_relaunch() -> Result<(), String> {
    crate::updater::install_and_relaunch().map_err(|e| e.to_string())
}

/// Remove leftovers of an earlier update. Call once at startup.
pub fn update_cleanup() {
    crate::updater::cleanup();
}
