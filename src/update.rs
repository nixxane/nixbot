//! Updates from the project's GitHub releases.
//!
//! - The latest release (GitHub's `releases/latest`: no drafts, no pre-releases) is read at start
//!   and once a day. Its tag is `v<major>.<minor>.<patch>`; newer than this build means an update.
//! - A release is used only once it is `DELAY` old, so a bad one can be pulled before most
//!   programs take it. `nix-fleet update` takes the latest at once.
//! - The program's file for this system is `<program>-<target>` (`.exe` on Windows), listed with
//!   its SHA-256 in the release's `SHA256SUMS`. A file whose hash differs is never used.
//! - The new file replaces the running one: on Windows the running file is renamed aside first
//!   (`<name>.old`, removed at the next start), elsewhere the new file is renamed over it.
//! - Only builds made by the release workflow (`NIX_RELEASE_BUILD` at build time) replace
//!   themselves on their own; a build from source only says that a release is out.
//!
//! Settings: `<data>/update.json`, `{"check": true, "auto": true}` (both true when absent).
//! `check: false` never contacts GitHub; `auto: false` only reports. `NIX_UPDATE_API` points the
//! check at another server (tests).

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The repository whose releases are read.
pub const REPO: &str = "nixxane/nixbot";
/// How old a release must be before it is applied on its own.
pub const DELAY: Duration = Duration::from_secs(24 * 3600);
/// How often a running program looks again.
pub const EVERY: Duration = Duration::from_secs(24 * 3600);
/// The largest file accepted.
const MAX_BYTES: usize = 80 << 20;

/// This build's version.
pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Whether this build came from the release workflow (and so may replace itself).
pub fn release_build() -> bool {
    option_env!("NIX_RELEASE_BUILD").is_some_and(|v| v == "1")
}

/// `update.json` in the data folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub check: bool,
    pub auto: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { check: true, auto: true }
    }
}

pub fn settings(data: &Path) -> Settings {
    let d = Settings::default();
    let Ok(text) = std::fs::read_to_string(data.join("update.json")) else { return d };
    let Ok(v) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { return d };
    Settings { check: v["check"].as_bool().unwrap_or(d.check), auto: v["auto"].as_bool().unwrap_or(d.auto) }
}

/// A version `a.b.c` (a leading `v` allowed; anything after a `-` or `+` is ignored).
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

pub fn newer(candidate: &str, than: &str) -> bool {
    matches!((parse_version(candidate), parse_version(than)), (Some(a), Some(b)) if a > b)
}

/// The target this build runs on, as the release names its files.
pub fn target() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        _ => return None,
    })
}

/// The release's file name of `program` for `target`.
pub fn asset_name(program: &str, target: &str) -> String {
    let exe = if target.contains("windows") { ".exe" } else { "" };
    format!("{program}-{target}{exe}")
}

/// An ISO 8601 UTC time (`2026-12-01T10:20:30Z`, fractions allowed) as Unix seconds.
pub fn unix_of(iso: &str) -> Option<i64> {
    let s = iso.trim().strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':');
    let (h, min) = (t.next()?.parse::<i64>().ok()?, t.next()?.parse::<i64>().ok()?);
    let sec = t.next()?.split('.').next()?.parse::<i64>().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || h > 23 || min > 59 || sec > 60 {
        return None;
    }
    Some(crate::dates::day_number(y, m as u32, day as u32) * 86_400 + h * 3600 + min * 60 + sec)
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// The latest release, as far as an update needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    /// Unix seconds.
    pub published: i64,
    /// (file name, download URL)
    pub assets: Vec<(String, String)>,
}

impl Release {
    pub fn from_json(v: &Value) -> Result<Release> {
        let tag = v["tag_name"].as_str().ok_or_else(|| anyhow!("the release has no tag"))?;
        parse_version(tag).ok_or_else(|| anyhow!("release tag {tag} is not a version"))?;
        let published = v["published_at"].as_str().and_then(unix_of).ok_or_else(|| anyhow!("the release has no publish time"))?;
        let assets = v["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| Some((a["name"].as_str()?.to_string(), a["browser_download_url"].as_str()?.to_string())))
            .collect();
        Ok(Release { version: tag.trim_start_matches('v').to_string(), published, assets })
    }

    pub fn url(&self, name: &str) -> Option<&str> {
        self.assets.iter().find(|(n, _)| n == name).map(|(_, u)| u.as_str())
    }

    /// Seconds until it may be applied on its own (0: now).
    pub fn wait_s(&self, now: i64) -> u64 {
        (self.published + DELAY.as_secs() as i64 - now).max(0) as u64
    }
}

/// What a check found.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    UpToDate,
    /// Newer, but not yet `DELAY` old: seconds left.
    Waiting(Release, u64),
    Ready(Release),
}

fn api() -> String {
    std::env::var("NIX_UPDATE_API").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "https://api.github.com".into())
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().timeout(Duration::from_secs(120)).user_agent(format!("nixbot-updater/{}", current())).build()?)
}

pub async fn latest() -> Result<Release> {
    let url = format!("{}/repos/{REPO}/releases/latest", api());
    let r = client()?.get(&url).header("Accept", "application/vnd.github+json").send().await.context("update check")?;
    if r.status() == reqwest::StatusCode::NOT_FOUND {
        bail!("no release yet");
    }
    if !r.status().is_success() {
        bail!("update check: {}", r.status());
    }
    Release::from_json(&r.json::<Value>().await?)
}

pub async fn check(now: i64) -> Result<Found> {
    let r = latest().await?;
    Ok(if !newer(&r.version, current()) {
        Found::UpToDate
    } else if r.wait_s(now) > 0 {
        let w = r.wait_s(now);
        Found::Waiting(r, w)
    } else {
        Found::Ready(r)
    })
}

async fn fetch(url: &str) -> Result<Vec<u8>> {
    let mut r = client()?.get(url).send().await.with_context(|| format!("download {url}"))?;
    if !r.status().is_success() {
        bail!("download {url}: {}", r.status());
    }
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BYTES {
            bail!("download {url}: larger than {} MB", MAX_BYTES >> 20);
        }
    }
    Ok(body)
}

/// The hash `SHA256SUMS` lists for `name` (`<hex>  <name>` or `<hex> *<name>` per line).
pub fn listed_hash(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| hash.to_ascii_lowercase())
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The program's new file from `release`, checked against its listed hash.
pub async fn download(release: &Release, program: &str) -> Result<Vec<u8>> {
    let target = target().ok_or_else(|| anyhow!("no release builds for this system"))?;
    let name = asset_name(program, target);
    let url = release.url(&name).ok_or_else(|| anyhow!("release {} has no {name}", release.version))?;
    let sums_url = release.url("SHA256SUMS").ok_or_else(|| anyhow!("release {} has no SHA256SUMS", release.version))?;
    let sums = String::from_utf8(fetch(sums_url).await?).context("SHA256SUMS is not text")?;
    let want = listed_hash(&sums, &name).ok_or_else(|| anyhow!("SHA256SUMS does not list {name}"))?;
    let bytes = fetch(url).await?;
    let got = sha256_hex(&bytes);
    if got != want {
        bail!("{name}: SHA-256 {got} is not the listed {want}: not used");
    }
    Ok(bytes)
}

/// The file renamed aside on Windows.
pub fn old_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

/// Put `bytes` in place of `exe` (which may be running). The new file is written beside it
/// first, so a failed write leaves the old program as it was.
pub fn replace(exe: &Path, bytes: &[u8]) -> Result<()> {
    let mut name = exe.file_name().ok_or_else(|| anyhow!("{} is not a file", exe.display()))?.to_os_string();
    name.push(".new");
    let new = exe.with_file_name(name);
    std::fs::write(&new, bytes).with_context(|| format!("write {}", new.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(exe).map(|m| m.permissions().mode() & 0o777).unwrap_or(0o755) | 0o700;
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(mode))?;
    }
    if cfg!(windows) {
        let old = old_path(exe);
        let _ = std::fs::remove_file(&old);
        if exe.exists() {
            std::fs::rename(exe, &old).with_context(|| format!("move {} aside", exe.display()))?;
        }
        if let Err(e) = std::fs::rename(&new, exe) {
            let _ = std::fs::rename(&old, exe);
            return Err(e).with_context(|| format!("put the new {} in place", exe.display()));
        }
    } else {
        std::fs::rename(&new, exe).with_context(|| format!("put the new {} in place", exe.display()))?;
    }
    Ok(())
}

/// At start: remove what the last update left aside.
pub fn clean_up(exe: &Path) {
    let _ = std::fs::remove_file(old_path(exe));
}

/// Download and verify `release`'s file of the running program and put it in place.
pub async fn apply(release: &Release, program: &str) -> Result<PathBuf> {
    let exe = std::env::current_exe().context("the running program's path")?;
    let bytes = download(release, program).await?;
    replace(&exe, &bytes)?;
    Ok(exe)
}

/// Whether a character's bot status allows a restart now: not in town, a trip, a trade or a
/// deposit. A character not in the world is always free.
pub fn free_to_restart(bot_status: &str) -> bool {
    let s = bot_status.trim();
    s.is_empty() || s.starts_with("hunting") || s.starts_with("parked") || (s.starts_with("gold storage") && !s.contains("exchanging"))
}
