//! Updates from the GitHub releases that `.github/workflows/release.yml` publishes: find the latest
//! release, download this platform's file, check it against the release's `SHA256SUMS.txt`, put
//! it in place of the running copy and restart.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", windows))]
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use gpui_kit::*;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::hub::Hub;
use crate::settings::SettingsSection;
use crate::toast::{ToastAction, ToastKind};

/// Where releases come from unless Settings names a fork (`owner/repo`).
pub(crate) const REPO: &str = "DanielTerletzkiy/ultira";
pub(crate) const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// How often a running Ultira looks for a new release, when that is switched on.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// Far above any real release file; only there so a broken server can't fill the disk.
const MAX_DOWNLOAD: u64 = 300 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Release {
    pub version: String,
    pub page: String,
    /// This platform's file, if the release has one.
    pub file: Option<(String, String)>,
    pub sums: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) enum UpdateState {
    #[default]
    Unchecked,
    Checking,
    UpToDate,
    Available(Release),
    Installing(String),
    /// Installed; takes effect on restart. Holds what to restart and the new version.
    Installed(PathBuf, String),
    Failed(String),
}

const FROM_SOURCE: &str = "This copy wasn't installed from a release (a build from source), so it can't replace itself.";

/// Where this copy of Ultira lives, when it can be replaced: a bundle, an AppImage or an exe.
/// Otherwise why not: a development build (`cargo run`) must never be overwritten, and a copy on
/// a read-only disk can't be.
pub(crate) fn installed() -> Result<PathBuf, &'static str> {
    if crate::sandbox::active() || cfg!(debug_assertions) {
        return Err(FROM_SOURCE);
    }
    let exe = std::env::current_exe().map_err(|_| FROM_SOURCE)?;
    if cfg!(target_os = "macos") {
        let app = exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).ok_or(FROM_SOURCE)?;
        return mac_replaceable(app).map(Path::to_path_buf);
    }
    if cfg!(target_os = "linux") {
        return std::env::var_os("APPIMAGE").map(PathBuf::from).ok_or(FROM_SOURCE);
    }
    // Windows: any exe but one cargo built in place (target\release).
    let built = exe.parent().and_then(Path::parent).and_then(Path::file_name).is_some_and(|n| n == "target");
    if built { Err(FROM_SOURCE) } else { Ok(exe) }
}

/// A bundle started from the mounted DMG, or one macOS runs from a temporary read-only copy
/// (App Translocation: a download opened where it landed), can't be replaced.
fn mac_replaceable(app: &Path) -> Result<&Path, &'static str> {
    let read_only = app.starts_with("/Volumes") || app.components().any(|c| c.as_os_str() == "AppTranslocation");
    if read_only { Err("Move Ultira to Applications first: this copy runs from the disk image or a read-only place, so it can't replace itself.") } else { Ok(app) }
}

/// The release file for this platform, as the release workflow names it.
fn file_name(version: &str) -> Option<String> {
    let suffix = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64.dmg",
        ("linux", "x86_64") => "linux-x86_64.AppImage",
        ("windows", "x86_64") => "windows-x86_64.zip",
        _ => return None,
    };
    Some(format!("Ultira-{version}-{suffix}"))
}

/// `MAJOR.MINOR.PATCH` with a pre-release (`-beta.1`) sorting before its release.
fn parse(version: &str) -> Option<(u64, u64, u64, bool)> {
    let (core, pre) = match version.trim_start_matches('v').split_once('-') {
        Some((core, _)) => (core, true),
        None => (version.trim_start_matches('v'), false),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let (major, minor, patch) = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some((major, minor, patch, !pre))
}

pub(crate) fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse(candidate), parse(current)), (Some(a), Some(b)) if a > b)
}

/// Whether to offer `candidate`: from the official repo only a newer version; from a fork any
/// other version, so you can move to its builds (or back down) on purpose.
pub(crate) fn offered(candidate: &str, current: &str, fork: bool) -> bool {
    if fork { parse(candidate).is_some() && candidate.trim_start_matches('v') != current } else { is_newer(candidate, current) }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(15))).build().into()
}

/// The newest published release (GitHub's "latest" leaves pre-releases out).
pub(crate) fn latest(repo: &str) -> Result<Release> {
    let mut response = agent()
        .get(&format!("https://api.github.com/repos/{repo}/releases/latest"))
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "ultira")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => anyhow!("{repo} has no published release (or doesn't exist)"),
            other => anyhow!(other).context(format!("asking GitHub for {repo}'s latest release")),
        })?;
    let json: Value = response.body_mut().read_json().context("reading GitHub's answer")?;
    release_from(&json, repo)
}

pub(crate) fn releases_page(repo: &str) -> String {
    format!("https://github.com/{repo}/releases")
}

/// `owner/repo` from what was typed: also takes a github.com URL. `None` if it isn't one.
pub(crate) fn parse_repo(text: &str) -> Option<String> {
    let text = text.trim().trim_end_matches('/').trim_end_matches(".git");
    let path = text.split_once("github.com/").map_or(text, |(_, p)| p);
    let mut parts = path.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    let ok = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (ok(owner) && ok(name) && parts.next().is_none_or(|rest| rest == "releases")).then(|| format!("{owner}/{name}"))
}

fn release_from(json: &Value, repo: &str) -> Result<Release> {
    let tag = json["tag_name"].as_str().ok_or_else(|| anyhow!("the release has no tag"))?;
    let version = tag.trim_start_matches('v').to_string();
    let asset = |name: &str| {
        json["assets"].as_array()?.iter().find(|a| a["name"] == name).and_then(|a| a["browser_download_url"].as_str()).map(str::to_string)
    };
    let file = file_name(&version).and_then(|name| asset(&name).map(|url| (name, url)));
    Ok(Release { page: json["html_url"].as_str().map_or_else(|| releases_page(repo), str::to_string), sums: asset("SHA256SUMS.txt"), file, version })
}

/// `name`'s checksum in a `sha256sum` listing (`<hex>  <name>`).
fn checksum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(hash)
    })
}

/// Downloads `url` to `to`, returning its SHA-256 in lowercase hex.
fn download(url: &str, to: &Path) -> Result<String> {
    let mut response = agent().get(url).header("User-Agent", "ultira").call().with_context(|| format!("downloading {url}"))?;
    let mut reader = response.body_mut().with_config().limit(MAX_DOWNLOAD).reader();
    let mut file = std::fs::File::create(to).with_context(|| format!("creating {}", to.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).context("downloading the update")?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).context("saving the update")?;
    }
    file.sync_all()?;
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Downloads `release`, verifies it and puts it in place of `target` (see [`installed`]). The
/// running copy keeps running; the new one starts with the next launch.
pub(crate) fn install(release: &Release, target: &Path) -> Result<()> {
    let (name, url) = release.file.as_ref().ok_or_else(|| anyhow!("Release {} has no file for this platform", release.version))?;
    let sums_url = release.sums.as_ref().ok_or_else(|| anyhow!("Release {} has no checksums to verify against", release.version))?;
    let sums = agent().get(sums_url).header("User-Agent", "ultira").call().and_then(|mut r| r.body_mut().read_to_string()).context("downloading the checksums")?;
    let expected = checksum(&sums, name).ok_or_else(|| anyhow!("The checksums don't list {name}"))?.to_ascii_lowercase();

    let work = std::env::temp_dir().join(format!("ultira-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).context("making a folder for the download")?;
    let result = (|| {
        let file = work.join(name);
        if download(url, &file)? != expected {
            bail!("The download doesn't match its checksum; nothing was changed");
        }
        replace(&file, target, &work)
    })();
    let _ = std::fs::remove_dir_all(&work);
    result
}

#[cfg(target_os = "macos")]
fn replace(dmg: &Path, app: &Path, work: &Path) -> Result<()> {
    let mount = work.join("mount");
    run(Command::new("hdiutil").args(["attach", "-nobrowse", "-readonly", "-mountpoint"]).arg(&mount).arg(dmg))?;
    let staged = app.with_extension("app.new");
    let _ = std::fs::remove_dir_all(&staged);
    let copied = run(Command::new("ditto").arg(mount.join("Ultira.app")).arg(&staged));
    let _ = run(Command::new("hdiutil").args(["detach", "-quiet"]).arg(&mount));
    copied?;
    swap(&staged, app)
}

#[cfg(target_os = "linux")]
fn replace(image: &Path, target: &Path, _: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    // Staged next to the target, so the final rename stays on one file system.
    let staged = target.with_extension("AppImage.new");
    std::fs::copy(image, &staged).with_context(|| format!("writing {}", staged.display()))?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
    std::fs::rename(&staged, target).with_context(|| format!("replacing {}", target.display()))
}

#[cfg(windows)]
fn replace(zip: &Path, exe: &Path, work: &Path) -> Result<()> {
    // Windows 10 and later ship bsdtar, which reads zip files.
    run(Command::new("tar").arg("-xf").arg(zip).arg("-C").arg(work))?;
    let unpacked = work.join("ultira.exe");
    let staged = exe.with_extension("exe.new");
    std::fs::copy(&unpacked, &staged).with_context(|| format!("writing {}", staged.display()))?;
    // A running exe can't be overwritten, but it can be renamed; `clean_up` removes it next time.
    let old = exe.with_extension("exe.old");
    let _ = std::fs::remove_file(&old);
    std::fs::rename(exe, &old).context("moving the running Ultira aside")?;
    if let Err(err) = std::fs::rename(&staged, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(err).context("putting the new Ultira in place");
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn replace(_: &Path, _: &Path, _: &Path) -> Result<()> {
    bail!("Updating isn't supported on this system")
}

/// Puts the `staged` folder at `target`, keeping the old one until the new one is there.
#[cfg(target_os = "macos")]
fn swap(staged: &Path, target: &Path) -> Result<()> {
    let old = target.with_extension("app.old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(target, &old).with_context(|| format!("moving {} aside", target.display()))?;
    if let Err(err) = std::fs::rename(staged, target) {
        let _ = std::fs::rename(&old, target);
        return Err(err).context("putting the new Ultira in place");
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

#[cfg(any(target_os = "macos", windows))]
fn run(command: &mut Command) -> Result<()> {
    let program = command.get_program().to_string_lossy().into_owned();
    let out = command.output().with_context(|| format!("running {program}"))?;
    if !out.status.success() {
        bail!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

/// Removes what the last update left behind (Windows keeps the replaced exe until it exits).
pub(crate) fn clean_up() {
    if cfg!(windows) && let Ok(exe) = installed() {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
    }
}

impl Hub {
    /// Checks at launch and every few hours, while "Check automatically" is on.
    pub(crate) fn start_update_checks(&mut self, cx: &mut Context<Self>) {
        clean_up();
        if crate::pulls::demo_mode() || crate::sandbox::active() {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                let go = this.update(cx, |this, cx| {
                    if this.config.check_updates {
                        this.check_for_update(false, cx);
                    }
                });
                if go.is_err() {
                    break;
                }
                cx.background_executor().timer(EVERY).await;
            }
        })
        .detach();
    }

    /// Looks for a newer release. `asked`: the user clicked, so say the outcome even when there
    /// is nothing new; an automatic check only speaks up for a new version.
    pub(crate) fn check_for_update(&mut self, asked: bool, cx: &mut Context<Self>) {
        if matches!(self.update, UpdateState::Checking | UpdateState::Installing(_) | UpdateState::Installed(..)) {
            return;
        }
        let before = std::mem::replace(&mut self.update, UpdateState::Checking);
        let repo = self.update_repo();
        let fork = self.config.update_repo.is_some();
        self.background(cx, move || latest(&repo), move |this, result, _| {
            this.update = match result {
                Ok(release) if offered(&release.version, CURRENT, fork) => {
                    let already_told = matches!(&before, UpdateState::Available(r) if r.version == release.version);
                    if !already_told {
                        let action = ToastAction::new("Show", |this, cx| {
                            this.settings_section = SettingsSection::Version;
                            this.go_to(crate::hub::View::Settings, cx);
                        });
                        let text = match &this.config.update_repo {
                            Some(repo) => format!("Ultira {} is available from {repo}", release.version),
                            None => format!("Ultira {} is available", release.version),
                        };
                        this.toast_about("Update", ToastKind::Info, text, Some(action));
                    }
                    UpdateState::Available(release)
                }
                Ok(_) => {
                    if asked {
                        let text = match &this.config.update_repo {
                            Some(repo) => format!("You already run {repo}'s latest release ({CURRENT})"),
                            None => format!("Ultira {CURRENT} is the latest version"),
                        };
                        this.toast_replacing("Update", ToastKind::Done, text);
                    }
                    UpdateState::UpToDate
                }
                Err(err) if asked => UpdateState::Failed(format!("{err:#}")),
                // A quiet check that failed (offline): keep what was known.
                Err(_) => match before {
                    UpdateState::Checking => UpdateState::Unchecked,
                    other => other,
                },
            };
        });
    }

    pub(crate) fn install_update(&mut self, cx: &mut Context<Self>) {
        let (UpdateState::Available(release), Ok(target)) = (&self.update, installed()) else { return };
        let (release, version) = (release.clone(), release.version.clone());
        self.update = UpdateState::Installing(version.clone());
        let busy = "Downloading the update…";
        self.set_message(busy);
        let to = target.clone();
        self.background(cx, move || install(&release, &to).map_err(|e| (format!("{e:#}"), release)), move |this, result, _| {
            this.settle_message(busy);
            this.update = match result {
                Ok(()) => {
                    let action = ToastAction::new("Restart", |this, cx| this.restart_for_update(cx));
                    this.toast_about("Update", ToastKind::Done, format!("Ultira {version} is installed: restart to use it"), Some(action));
                    UpdateState::Installed(target, version)
                }
                Err((err, release)) => {
                    this.toast_about("Update", ToastKind::Failed, format!("Couldn't install {version}: {err}"), None);
                    // Still available: the button stays, to try again.
                    UpdateState::Available(release)
                }
            };
        });
    }

    /// The `owner/repo` updates come from: a fork named in Settings, else the official one.
    pub(crate) fn update_repo(&self) -> String {
        self.config.update_repo.clone().unwrap_or_else(|| REPO.to_string())
    }

    /// Switches where updates come from (`None`: back to the official repo) and checks it.
    pub(crate) fn set_update_repo(&mut self, repo: Option<String>, cx: &mut Context<Self>) {
        self.config.update_repo = repo.filter(|r| r != REPO);
        self.save_config();
        // What the old source offered no longer applies.
        if matches!(self.update, UpdateState::Available(_) | UpdateState::UpToDate | UpdateState::Failed(_)) {
            self.update = UpdateState::Unchecked;
        }
        self.check_for_update(true, cx);
    }

    pub(crate) fn restart_for_update(&mut self, cx: &mut Context<Self>) {
        if let UpdateState::Installed(path, _) = &self.update {
            cx.set_restart_path(path.clone());
            cx.restart();
        }
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui's `test` macro would shadow `#[test]`.
    use super::{Value, checksum, file_name, is_newer, offered, parse_repo, release_from};

    #[test]
    fn versions_compare_by_semver() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("0.1.0", "0.1.0-beta.2"), "a release beats its pre-release");
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0-beta.1", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("1.2", "0.1.0"));
    }

    #[test]
    fn a_fork_offers_any_other_version_the_official_repo_only_newer_ones() {
        assert!(offered("0.2.0", "0.1.1", false));
        assert!(!offered("0.1.0", "0.1.1", false));
        assert!(offered("0.1.0", "0.1.1", true), "a fork may go back");
        assert!(offered("0.1.1-fork.1", "0.1.1", true));
        assert!(!offered("v0.1.1", "0.1.1", true), "not the version you run");
        assert!(!offered("nightly", "0.1.1", true));
    }

    #[test]
    fn a_fork_is_typed_as_owner_repo_or_a_github_url() {
        assert_eq!(parse_repo("me/ultira").as_deref(), Some("me/ultira"));
        assert_eq!(parse_repo(" https://github.com/me/ultira.git ").as_deref(), Some("me/ultira"));
        assert_eq!(parse_repo("github.com/me/ultira/releases/").as_deref(), Some("me/ultira"));
        assert_eq!(parse_repo("me"), None);
        assert_eq!(parse_repo("me/ultira/tree/main"), None);
        assert_eq!(parse_repo("me/ult ira"), None);
        assert_eq!(parse_repo("/ultira"), None);
    }

    #[test]
    fn a_mac_app_on_a_read_only_disk_is_not_replaced() {
        use std::path::Path;
        assert!(super::mac_replaceable(Path::new("/Applications/Ultira.app")).is_ok());
        assert!(super::mac_replaceable(Path::new("/Users/me/Applications/Ultira.app")).is_ok());
        assert!(super::mac_replaceable(Path::new("/Volumes/Ultira/Ultira.app")).is_err());
        assert!(super::mac_replaceable(Path::new("/private/var/folders/x/T/AppTranslocation/1A2B/d/Ultira.app")).is_err());
    }

    #[test]
    fn checksums_are_found_by_exact_name() {
        let sums = "aa11  Ultira-0.2.0-linux-x86_64.AppImage\nbb22 *Ultira-0.2.0-macos-arm64.dmg\ncc33  Ultira-0.2.0-windows-x86_64.zip\n";
        assert_eq!(checksum(sums, "Ultira-0.2.0-macos-arm64.dmg"), Some("bb22"));
        assert_eq!(checksum(sums, "Ultira-0.2.0-windows-x86_64.zip"), Some("cc33"));
        assert_eq!(checksum(sums, "Ultira-0.2.0-macos"), None);
    }

    #[test]
    fn a_release_names_this_platforms_file() {
        let json: Value = serde_json::from_str(
            r#"{"tag_name": "v0.2.0", "html_url": "https://github.com/DanielTerletzkiy/ultira/releases/tag/v0.2.0", "assets": [
                {"name": "Ultira-0.2.0-macos-arm64.dmg", "browser_download_url": "https://x/mac"},
                {"name": "Ultira-0.2.0-linux-x86_64.AppImage", "browser_download_url": "https://x/linux"},
                {"name": "Ultira-0.2.0-windows-x86_64.zip", "browser_download_url": "https://x/win"},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://x/sums"}]}"#,
        )
        .unwrap();
        let release = release_from(&json, "DanielTerletzkiy/ultira").unwrap();
        assert_eq!(release.version, "0.2.0");
        assert_eq!(release.sums.as_deref(), Some("https://x/sums"));
        assert_eq!(release.file.map(|(name, _)| name), file_name("0.2.0"));
    }
}

