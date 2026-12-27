# Updates

How each StreamBeam build gets new versions. Desktop (Windows, macOS) updates
itself from a signed manifest; mobile goes through the app stores.

| Platform | How it updates | State (2026-12-23) |
|---|---|---|
| Windows (direct ZIP) | built-in updater, this document | code ready, off until a signing key is in `crates/update/trusted-keys.txt` |
| macOS (Developer ID ZIP) | built-in updater, this document | same; needs the Developer ID secrets from DESKTOP_RELEASES.md |
| Windows (Microsoft Store MSIX) | the Store | built-in updater stays off for `WindowsApps` installs |
| Android | Google Play auto-update (+ optional in-app update prompt) | needs the Play listing (STORE_SUBMISSION.md) |
| iOS | App Store auto-update (+ optional "new version" prompt) | needs App Store release (STORE_SUBMISSION.md) |
| Linux | by hand | experimental shell, no updater |

## Desktop self-update

### What the user sees

Release builds on Windows and macOS check for an update 30 seconds after
start and then every six hours. A newer version is downloaded and verified in
the background. Then a bar at the bottom says *StreamBeam X is ready to
install* with **Restart to update**, **Later** and **What's new**. The bar is
hidden while a stream fills the window, and nothing restarts by itself, so an
update never cuts off a session. On Windows, **Restart to update** shows one
UAC prompt when the app sits in an admin-only folder (like
`C:\Program Files\StreamBeam`) or the secure-desktop service is installed.

Debug builds, Linux, mobile and Store installs never check. Setting
`STREAMBEAM_NO_AUTO_UPDATE=1` turns checks off on a machine.

### How it is trusted

- `https://streambeam.eu/update/stable.json`, falling back to the same file on
  `raw.githubusercontent.com` (`site/update/stable.json` on `main`), is an
  envelope: the manifest JSON as a string plus Ed25519 signatures over
  `"streambeam-update-v1\0" || manifest`. The hosts are not trusted; only a
  signature by a key in `crates/update/trusted-keys.txt`, compiled into the
  app, makes a manifest count.
- The manifest names product, channel, version and per platform a package URL
  (https only), size and SHA-256. The download is checked against both while
  it streams in.
- Only a version newer than the running one is offered, so replaying an old
  signed manifest cannot downgrade. The Windows updater also records what it
  last installed in the admin-only `.sbupdate\installed-version` and uses that
  as the floor.
- **Windows elevated step**: `streambeam-svc apply-update` runs elevated but
  trusts nothing from the unelevated app except two file paths. It copies the
  manifest and ZIP into `.sbupdate\` inside its own install folder (admin-only
  under Program Files, so nobody can swap them after the check), checks the
  signature with the keys compiled into *the installed* `streambeam-svc.exe`,
  checks the hash, unpacks with path checks (no `..`, no absolute paths) and
  only then replaces files. It also restarts the SYSTEM service so the service
  and worker run the new build. This keeps PR 15's rule intact: binaries the
  SYSTEM service runs stay in a folder only admins can write.
- **Windows file swap**: running images cannot be overwritten but can be
  renamed, so each changed file becomes `<name>.sbupdate-old` and the new one
  takes its name; any failure renames everything back. Old copies are removed
  on the next update or launch. Files not in the package (user files, the
  service's own `streambeam-host.old.exe` rollback copy) are left alone.
- **macOS**: the ZIP is unpacked with `ditto` next to the running bundle. The
  new bundle must pass `codesign --verify --deep --strict` and carry the same
  Team ID and bundle identifier as the running one. Ad-hoc or unsigned builds
  never self-update. Keeping team and bundle ID is what keeps the user's Screen
  Recording and Accessibility grants. The bundles are then swapped with two
  renames and the new one is opened once the old process has exited. If the
  app's folder is not writable for the user (an admin-owned
  `/Applications` copy), the updater stays off rather than asking for a
  password.

Code: `crates/update` (manifest, verification, install, HTTP behind the `fetch`
feature, signing tool behind `tool`), `crates/svc/src/update_cmd.rs`
(elevated step and relaunch), `app/rust/src/updater.rs` (app glue),
`app/lib/auto_update.dart` (checks and the bar).

### One-time setup (publisher)

1. Generate the signing key on a trusted machine:

   ```sh
   cargo run -p streambeam-update --features tool --bin streambeam-update-tool -- keygen update-key.txt
   ```

   It prints the public key. Put `update-key.txt`'s contents in the password
   manager and in the repository Actions secret
   `STREAMBEAM_UPDATE_SIGNING_KEY`, then delete the file.
2. Add the printed public key as a line in `crates/update/trusted-keys.txt`
   and commit. Only builds made *after* this commit can update themselves, so
   the first release with the key has to be installed by hand once.
3. macOS: the Developer ID and notarization secrets from
   [DESKTOP_RELEASES.md](DESKTOP_RELEASES.md). Without them the release
   workflow stops unless `macos` is unticked. The signing identity's name is
   read from the certificate, so `MACOS_SIGN_IDENTITY` is not needed here.
4. Windows: install to `C:\Program Files\StreamBeam` (needed for the secure
   desktop service anyway). A folder the user can write also works and needs
   no UAC prompt as long as the service is not installed.

### Publishing an update

1. Bump `version:` in `app/pubspec.yaml` and merge.
2. Run the **Desktop update release** workflow with that version (untick
   `macos` to release Windows only while the Apple secrets are missing; Macs
   then simply see no newer package). It builds
   the Windows ZIP and both notarized macOS ZIPs, signs `stable.json` and
   creates a **draft** release `v<version>` with all files and `SHA256SUMS`.
3. Check the draft, then publish it (the package URLs in the manifest only
   work once it is public).
4. Copy the release's `stable.json` to `site/update/stable.json` on `main`.
   From that moment installed apps see the update (Netlify and the raw GitHub
   fallback both serve it).

Rolling back means publishing a *higher* version: clients never go down.
To rotate the key: add the new public key, ship a release, sign with the new
key, and remove the old key a few releases later. A leaked key is handled the
same way, but users on builds that trust only the leaked key need a manual
reinstall, so keep it in the password manager only.

### Privacy

An update check is a plain HTTPS GET with user agent `StreamBeam/<version>` to
streambeam.eu (Netlify) or GitHub; they see the IP address, as with any
download. No device, pairing or usage data is sent. The privacy policy should
say this.

### Not yet verified

The verification and file-swap logic has unit tests on every platform (21 in
`crates/update`), the Windows paths type-check in CI, and the Flutter bar has
widget tests. An actual update on Mancave (UAC, service restart, relaunch)
and on a Mac (codesign check, TCC grants kept) has not been run yet: that needs
the signing key and a first release built with it.

## Mobile: what the stores need

Both stores update installed apps automatically by default; there is no
self-update to build. What is needed is getting into the stores at all, plus
optionally a prompt for people who turned auto-update off.

### Google Play

Play installs updates automatically (default setting, usually on Wi-Fi and
when the phone is idle). Requirements, most already listed in the store guide
of PR 8 (`docs/STORE_SUBMISSION.md`):

- Play Console **organization** account for Argu B.V. (skips the 12 testers /
  14 days closed-test rule for new personal accounts).
- Upload key (`scripts/create-android-upload-key.sh`) and **Play App Signing**.
  Every update must be signed with the same upload key and have a higher
  `versionCode` (the `+build` number in pubspec).
- App content forms: data safety, Accessibility API declaration (remote
  control), media projection foreground service declaration, target audience.
  The Accessibility declaration is the one most likely to cause review rounds.
- Keep `targetSdkVersion` at Google's yearly minimum, or updates are blocked.
- First AAB uploaded by hand; after that the service account lets CI upload
  (`upload-store.py`, PR 12) to internal testing, then promote to production.
  Staged rollout percentages are available per release.
- Optional: the Play **In-App Updates** API to show "update available" inside
  the app (flexible or immediate), via a Flutter plugin such as
  `in_app_update`. Only works for installs from Play. Worth it once there are
  breaking protocol changes.

The sideloaded preview APKs (GitHub releases) do not update by themselves.
Play cannot take over an install signed with the preview key: users have to
uninstall the preview once and install from Play.

### Apple App Store (iOS)

iOS installs App Store updates automatically by default (Settings, App Store,
App Updates). Requirements:

- Upload access: a new App Store Connect API key (`.p8`), still the blocker.
- Each update: a higher build number, a signed IPA, TestFlight processing and
  App Review, then release (manual, automatic or phased over 7 days).
- First release: privacy labels, age rating, screenshots, export compliance
  (StreamBeam uses standard TLS/QUIC encryption only), Local Network and camera
  usage strings, physical iPhone acceptance.
- Optional: an in-app "new version available" notice using the iTunes lookup
  endpoint (`itunes.apple.com/lookup?bundleId=io.streambeam.streambeam`), for
  example the `upgrader` Flutter package. Apple has no forced-update API.

### Mac App Store and Microsoft Store

Not needed for updates: macOS uses the self-updater above (the app is not
sandboxed, so the Mac App Store is not planned). A Microsoft Store MSIX would
update through the Store; the built-in updater switches itself off there.
