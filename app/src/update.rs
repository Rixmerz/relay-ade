//! Updates from GitHub releases: check the latest release, and install it in
//! place. Linux swaps the running binary for the release's; macOS swaps the
//! whole Relay.app for the one in the release's dmg (already signed, so the
//! signature stays whole). Either way the running process keeps the old files
//! until Relay restarts. A Mac build that does not run from a bundle, or
//! cannot write it, falls back to opening the dmg.
//! Relay never restarts itself: that would end every terminal it hosts.
//!
//! The installed app is never touched before its replacement is on disk and
//! checked: a release is offered only once this platform's asset is fully
//! uploaded, and the download must match the size (and SHA-256, when GitHub
//! lists one) of that asset, then mount or extract, before any swap.

use eframe::egui;
use relay_core::release::{self, Asset};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const LATEST: &str = "https://api.github.com/repos/Rixmerz/relay-ade/releases/latest";
const RELEASES: &str = "https://github.com/Rixmerz/relay-ade/releases";
/// Setting: unix seconds of the last automatic check.
const CHECKED_AT: &str = "update_checked_at";
/// Setting: "0" turns the daily automatic check off.
pub const AUTO: &str = "update_auto";
const DAY: u64 = 24 * 60 * 60;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Available {
        tag: String,
        url: String,
        /// Bytes and SHA-256 the download must match before anything is replaced.
        size: u64,
        sha256: Option<String>,
    },
    Installing {
        tag: String,
    },
    /// Installed on disk; Relay runs it after the next restart.
    Installed {
        tag: String,
    },
    /// The dmg was downloaded and opened (macOS).
    Opened {
        tag: String,
    },
    Failed(String),
}

#[derive(Clone)]
pub struct Updater(Arc<Mutex<Status>>);

impl Default for Updater {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Status::Idle)))
    }
}

impl Updater {
    pub fn status(&self) -> Status {
        self.0.lock().map(|s| s.clone()).unwrap_or(Status::Idle)
    }

    pub(crate) fn set(&self, s: Status) {
        if let Ok(mut g) = self.0.lock() {
            *g = s;
        }
    }

    fn busy(&self) -> bool {
        matches!(self.status(), Status::Checking | Status::Installing { .. })
    }

    /// Asks GitHub for the latest release on a background thread.
    pub fn check(&self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.set(Status::Checking);
        let me = self.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            me.set(match latest() {
                Ok(a) if newer(&a.tag, CURRENT) => Status::Available {
                    tag: a.tag,
                    url: a.url,
                    size: a.size,
                    sha256: a.sha256,
                },
                Ok(_) => Status::UpToDate,
                Err(e) => Status::Failed(e),
            });
            ctx.request_repaint();
        });
    }

    /// Downloads and installs the available release on a background thread.
    pub fn install(&self, ctx: &egui::Context) {
        let Status::Available {
            tag,
            url,
            size,
            sha256,
        } = self.status()
        else {
            return;
        };
        self.set(Status::Installing { tag: tag.clone() });
        let me = self.clone();
        let ctx = ctx.clone();
        let asset = Asset {
            tag,
            url,
            size,
            sha256,
        };
        std::thread::spawn(move || {
            me.set(match install(&asset) {
                Ok(s) => s,
                Err(e) => Status::Failed(e),
            });
            ctx.request_repaint();
        });
    }
}

/// The daily check, unless turned off or done in the last day. Asked at
/// startup and every hour: Relay often stays open for weeks.
pub fn check_daily(app: &mut crate::App, ctx: &egui::Context) {
    if app.store.setting(AUTO).ok().flatten().as_deref() == Some("0") {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let last = app
        .store
        .setting(CHECKED_AT)
        .ok()
        .flatten()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if now.saturating_sub(last) < DAY {
        return;
    }
    let _ = app.store.set_setting(CHECKED_AT, &now.to_string());
    app.update.check(ctx);
}

/// The asset this build installs: the Linux tarball or the macOS dmg.
fn asset_suffix() -> &'static str {
    if cfg!(target_os = "macos") {
        "-arm64-macos.dmg"
    } else {
        "-x86_64-linux.tar.gz"
    }
}

/// Gives up on a stalled transfer, not on a slow one: the package is large.
const PATIENCE: [&str; 8] = [
    "--connect-timeout",
    "20",
    "--speed-limit",
    "1000",
    "--speed-time",
    "30",
    "--max-time",
    "3600",
];

/// Tests download from disk.
const PROTOCOLS: &str = if cfg!(test) { "=https,file" } else { "=https" };

fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("curl")
        .args(["-fsSL", "--proto", PROTOCOLS, "--proto-redir", "=https"])
        .args(["-A", "relay-ade-updater"])
        .args(PATIENCE)
        .args(args)
        .output()
        .map_err(|e| format!("could not run curl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("download failed: {}", err.trim()));
    }
    Ok(out.stdout)
}

/// The latest release's asset for this platform.
fn latest() -> Result<Asset, String> {
    // CI computers share one address, and GitHub's quota for anonymous calls
    // with it: there the test signs in with the token the workflow has.
    let token = std::env::var("GH_TOKEN").ok().filter(|_| cfg!(test));
    let auth = token.map(|t| format!("Authorization: Bearer {t}"));
    let body = match &auth {
        Some(auth) => curl(&["-H", auth, LATEST])?,
        None => curl(&[LATEST])?,
    };
    let v: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| format!("unexpected reply from GitHub: {e}"))?;
    pick(&v)
}

/// A release whose build for this computer is missing or still uploading is
/// not offered: CI may publish the release before every file is attached.
fn pick(v: &serde_json::Value) -> Result<Asset, String> {
    release::pick_asset(v, asset_suffix()).map_err(|tag| match tag {
        Some(tag) => format!("{tag} has no build for this computer yet; see {RELEASES}"),
        None => "the latest release has no tag".into(),
    })
}

/// Downloads `asset` to `file` and checks it is whole before anything uses
/// it. A file that fails the check is deleted.
fn download(asset: &Asset, file: &Path) -> Result<(), String> {
    curl(&["-o", &file.to_string_lossy(), &asset.url])?;
    let len = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let checked = release::check_download(asset, len, sha256_of(file).as_deref());
    if checked.is_err() {
        let _ = std::fs::remove_file(file);
    }
    checked
}

/// The file's SHA-256 from `sha256sum` (Linux) or `shasum -a 256` (macOS);
/// `None` when neither runs, and then nothing is installed.
fn sha256_of(file: &Path) -> Option<String> {
    let tries: [(&str, &[&str]); 2] = [("sha256sum", &[]), ("shasum", &["-a", "256"])];
    tries.iter().find_map(|(bin, args)| {
        let out = Command::new(bin).args(*args).arg(file).output().ok()?;
        out.status
            .success()
            .then(|| release::parse_sha256_output(&String::from_utf8_lossy(&out.stdout)))
            .flatten()
    })
}

fn version(s: &str) -> Option<(u64, u64, u64)> {
    let mut it = s.trim_start_matches('v').split('.');
    let mut n = || {
        it.next()?
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    };
    Some((n()?, n()?, n()?))
}

/// True when `tag` is a later version than `current`.
pub fn newer(tag: &str, current: &str) -> bool {
    matches!((version(tag), version(current)), (Some(a), Some(b)) if a > b)
}

fn install(asset: &Asset) -> Result<Status, String> {
    // A name nobody can guess, in a folder only the user can enter: what is
    // unpacked here gets installed.
    let dir = std::env::temp_dir().join(format!("relay-update-{}", uuid::Uuid::new_v4()));
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .create(&dir)
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let result = if cfg!(target_os = "macos") {
        let bundle = std::env::current_exe().ok().and_then(|e| bundle_of(&e));
        match bundle {
            Some(app) => replace_bundle(asset, &dir, &app).or_else(|e| {
                log::warn!("in-place update failed, opening the dmg: {e}");
                open_dmg(asset)
            }),
            None => open_dmg(asset),
        }
    } else {
        // Not `current_exe`: after one update Linux calls the running file
        // "relay (deleted)", and the next would be installed under that name.
        crate::current_exe_path()
            .ok_or_else(|| "cannot tell where Relay is installed".to_string())
            .and_then(|exe| replace_binary(asset, &dir, Path::new(&exe)))
    };
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// The `.app` bundle an executable at `X.app/Contents/MacOS/bin` runs from.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let app = exe.parent()?.parent()?.parent()?;
    let is_app = app.extension().is_some_and(|e| e == "app")
        && exe.parent()?.file_name()? == "MacOS"
        && exe.parent()?.parent()?.file_name()? == "Contents";
    is_app.then(|| app.to_path_buf())
}

/// Downloads and checks the dmg, mounts it, copies its Relay.app beside
/// `app` and verifies its signature; only then swaps the two by rename, so
/// `app` is never missing or half written. The old bundle is removed last.
fn replace_bundle(asset: &Asset, dir: &Path, app: &Path) -> Result<Status, String> {
    let tag = asset.tag.as_str();
    let dmg = dir.join("relay.dmg");
    download(asset, &dmg)?;
    let mount = dir.join("mnt");
    run(Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-quiet", "-mountpoint"])
        .arg(&mount)
        .arg(&dmg))?;
    let staged = app.with_extension("app-new");
    let _ = std::fs::remove_dir_all(&staged);
    // ditto keeps the bundle's signature, extended attributes and symlinks.
    let copied = run(Command::new("ditto")
        .arg(mount.join("Relay.app"))
        .arg(&staged));
    let _ = run(Command::new("hdiutil")
        .args(["detach", "-quiet"])
        .arg(&mount));
    copied?;
    let checked = run(Command::new("codesign")
        .args(["--verify", "--deep"])
        .arg(&staged));
    if let Err(e) = checked {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(format!("the new Relay.app failed its signature check: {e}"));
    }
    let old = app.with_extension("app-old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(app, &old).map_err(|e| format!("could not move {}: {e}", app.display()))?;
    if let Err(e) = std::fs::rename(&staged, app) {
        let _ = std::fs::rename(&old, app);
        return Err(format!("could not install the new Relay.app: {e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(Status::Installed { tag: tag.into() })
}

/// Runs a command and turns a failure into its stderr.
fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd
        .output()
        .map_err(|e| format!("could not run {cmd:?}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn open_dmg(asset: &Asset) -> Result<Status, String> {
    let tag = asset.tag.as_str();
    let downloads = dirs_downloads();
    let file = downloads.join(format!("relay-{tag}-arm64-macos.dmg"));
    let path = file.to_string_lossy().to_string();
    download(asset, &file)?;
    Command::new("open")
        .arg(&file)
        .status()
        .map_err(|e| format!("could not open {path}: {e}"))?;
    Ok(Status::Opened { tag: tag.into() })
}

fn dirs_downloads() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Downloads"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

fn replace_binary(asset: &Asset, dir: &Path, exe: &Path) -> Result<Status, String> {
    let tag = asset.tag.as_str();
    let archive = dir.join("relay.tar.gz");
    download(asset, &archive)?;
    let ok = Command::new("tar")
        .arg("xzf")
        .arg(&archive)
        .arg("-C")
        .arg(dir)
        .status()
        .map_err(|e| format!("could not run tar: {e}"))?
        .success();
    if !ok {
        return Err("the downloaded archive is damaged".into());
    }
    let new = dir.join(format!("relay-{tag}-x86_64-linux")).join("relay");
    if !new.is_file() {
        return Err("the archive holds no relay binary".into());
    }
    swap(&new, exe)?;
    Ok(Status::Installed { tag: tag.into() })
}

/// Copies `new` beside `exe`, then renames it over `exe`. A rename keeps the
/// running process on the old file, and never leaves a half-written binary.
fn swap(new: &Path, exe: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let staged = exe.with_extension("new");
    let denied = |e: std::io::Error| {
        format!(
            "could not write {}: {e}. Install the update by hand from {RELEASES}",
            exe.display()
        )
    };
    std::fs::copy(new, &staged).map_err(denied)?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).map_err(denied)?;
    std::fs::rename(&staged, exe).map_err(|e| {
        let _ = std::fs::remove_file(&staged);
        denied(e)
    })
}

/// The update row in the sidebar menu: version, state and the one action.
pub fn menu_row(app: &mut crate::App, ui: &mut egui::Ui) {
    use crate::theme;
    use egui::RichText;
    let status = app.update.status();
    ui.label(RichText::new(format!("Relay {CURRENT}")).color(theme::TEXT_2()));
    let note = match &status {
        Status::Idle => None,
        Status::Checking => Some("Checking…".to_string()),
        Status::UpToDate => Some("Up to date".to_string()),
        Status::Available { tag, .. } => Some(format!("{tag} is available")),
        Status::Installing { tag } => Some(format!("Installing {tag}…")),
        Status::Installed { tag } => Some(format!("{tag} installed: restart Relay to use it")),
        Status::Opened { tag } => Some(format!("{tag} opened: drag Relay to Applications")),
        Status::Failed(e) => Some(e.clone()),
    };
    if let Some(n) = note {
        ui.label(RichText::new(n).small().color(theme::TEXT_2()));
    }
    if let Status::Available { tag, .. } = &status {
        if ui.button(format!("Install {tag}")).clicked() {
            app.update.install(ui.ctx());
        }
    } else if ui
        .add_enabled(!app.update.busy(), egui::Button::new("Check for updates"))
        .clicked()
    {
        app.update.check(ui.ctx());
    }
    let mut auto = app.store.setting(AUTO).ok().flatten().as_deref() != Some("0");
    if theme::with_marks(ui, |ui| ui.checkbox(&mut auto, "Check for updates daily")).changed() {
        let r = app.store.set_setting(AUTO, if auto { "1" } else { "0" });
        app.report(r);
    }
}

/// The top-bar button while an update waits or installs; nothing otherwise.
pub fn bar_button(app: &mut crate::App, ui: &mut egui::Ui) {
    match app.update.status() {
        Status::Available { tag, .. } => {
            if ui
                .button(format!("Update to {tag}"))
                .on_hover_text("Downloads and installs it; your sessions keep running")
                .clicked()
            {
                app.update.install(ui.ctx());
            }
        }
        Status::Installing { tag } => {
            ui.add_enabled(false, egui::Button::new(format!("Installing {tag}…")));
        }
        Status::Installed { tag } => {
            ui.label(
                egui::RichText::new(format!("{tag} ready · restart to use it"))
                    .small()
                    .color(crate::theme::TEXT_2()),
            )
            .on_hover_text("Restart Relay when your sessions can stop");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(newer("v0.2.2", "0.2.1"));
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(newer("v1.0.0", "0.99.0"));
        assert!(!newer("v0.2.1", "0.2.1"));
        assert!(!newer("v0.2.0", "0.2.1"));
        assert!(!newer("nonsense", "0.2.1"));
    }

    #[test]
    fn picks_this_platforms_asset() {
        let v = serde_json::json!({
            "tag_name": "v0.3.0",
            "assets": [
                {"browser_download_url": "https://x/relay-v0.3.0-arm64-macos.dmg", "state": "uploaded", "size": 9},
                {"browser_download_url": "https://x/relay-v0.3.0-x86_64-linux.tar.gz", "state": "uploaded", "size": 9}
            ]
        });
        let a = pick(&v).unwrap();
        assert_eq!(a.tag, "v0.3.0");
        assert!(a.url.ends_with(asset_suffix()));
        let none = serde_json::json!({"tag_name": "v0.3.0", "assets": []});
        assert!(pick(&none).is_err());
    }

    #[test]
    fn a_second_update_goes_to_the_installed_name() {
        assert_eq!(crate::installed_path("/b/relay (deleted)"), "/b/relay");
        assert_eq!(crate::installed_path("/b/relay"), "/b/relay");
    }

    #[test]
    fn swap_replaces_the_file_in_place() {
        let dir = std::env::temp_dir().join(format!("relay-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (new, exe) = (dir.join("new"), dir.join("relay"));
        std::fs::write(&new, b"v2").unwrap();
        std::fs::write(&exe, b"v1").unwrap();
        swap(&new, &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"v2");
        assert!(!exe.with_extension("new").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A download that does not match the release leaves the installed
    /// binary as it was and no partial file behind.
    #[test]
    fn a_bad_download_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("relay-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let src = dir.join("relay.tar.gz");
        std::fs::write(&src, b"not the whole archive").unwrap();
        let exe = dir.join("relay");
        std::fs::write(&exe, b"v1").unwrap();
        let asset = |size: u64, sha256: Option<&str>| Asset {
            tag: "v9.9.9".into(),
            url: format!("file://{}", src.display()),
            size,
            sha256: sha256.map(str::to_string),
        };
        let short = replace_binary(&asset(1_000_000, None), &dir.join("work"), &exe);
        assert!(short.unwrap_err().contains("incomplete"));
        let wrong = replace_binary(&asset(21, Some(&"0".repeat(64))), &dir.join("work"), &exe);
        let can_hash = sha256_of(&src).is_some();
        if can_hash {
            assert!(wrong.unwrap_err().contains("checksum"));
            assert!(!dir.join("work/relay.tar.gz").exists());
        }
        assert_eq!(std::fs::read(&exe).unwrap(), b"v1");
        // The size and digest match, but the archive does not extract.
        let sha = sha256_of(&src);
        let whole = replace_binary(&asset(21, sha.as_deref()), &dir.join("work"), &exe);
        assert!(whole.is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"v1");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_the_bundle_of_an_app_executable() {
        assert_eq!(
            bundle_of(Path::new("/Applications/Relay.app/Contents/MacOS/relay")),
            Some(PathBuf::from("/Applications/Relay.app"))
        );
        assert_eq!(bundle_of(Path::new("/home/u/.local/bin/relay")), None);
        assert_eq!(
            bundle_of(Path::new("/x/Relay.app/Contents/Resources/relay")),
            None
        );
    }

    /// Installs the real latest release's dmg over a scratch Relay.app.
    #[test]
    #[cfg(target_os = "macos")]
    #[ignore = "downloads the latest release from GitHub; run by hand or in CI"]
    fn installs_the_latest_release_into_a_bundle() {
        let asset = latest().unwrap();
        let tag = asset.tag.clone();
        let dir = std::env::temp_dir().join(format!("relay-bundle-{}", std::process::id()));
        let app = dir.join("Relay.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::write(app.join("Contents/MacOS/relay"), b"old").unwrap();
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let status = replace_bundle(&asset, &work, &app).unwrap();
        assert_eq!(status, Status::Installed { tag });
        let bin = app.join("Contents/MacOS/relay");
        assert!(std::fs::metadata(&bin).unwrap().len() > 1_000_000);
        assert!(!dir.join("Relay.app-old").exists());
        assert!(
            run(Command::new("codesign")
                .args(["--verify", "--deep"])
                .arg(&app))
            .is_ok()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Downloads the real latest release and installs it over a scratch file.
    #[test]
    #[ignore = "downloads the latest release from GitHub; run by hand"]
    fn installs_the_latest_release() {
        let asset = latest().unwrap();
        let tag = asset.tag.clone();
        let dir = std::env::temp_dir().join(format!("relay-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("relay");
        std::fs::write(&exe, b"old").unwrap();
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let status = replace_binary(&asset, &work, &exe).unwrap();
        assert_eq!(status, Status::Installed { tag });
        assert!(std::fs::metadata(&exe).unwrap().len() > 1_000_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
