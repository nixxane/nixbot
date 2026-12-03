//! The game's asset packs on disk, for the game window ("Game files" in About & Updates).
//!
//! Ported from the OpenSRO desktop launcher (its `assets.rs` and the shared parts of `mirror.rs`).
//!
//! The game's web client reads its assets from content-hashed packs
//! (`/assets/packs/<group>-<NNN>-<sha12>.bin`) listed in `/assets/packs/manifest.json`, and fetches
//! them lazily while you play. With "Game files" on, every pack is downloaded once into one folder,
//! and the game windows answer their pack requests from it (the app's `pack_intercept.rs` on
//! Windows, `pack_mirror.rs` elsewhere). A pack not on disk yet goes to the network as before.
//!
//! - The folder is the OpenSRO launcher's (`<local app data>/online.opensro.desktop/asset-packs`)
//!   when that exists, so the ~3 GB it may hold already are not downloaded twice; otherwise
//!   `<data folder>/asset-packs`. In the launcher's folder only packs the manifest no longer lists
//!   are ever deleted (as the launcher does itself); Remove deletes files only in nixbot's own.
//! - A pack's name holds a prefix of its sha256, so a pack that changed has a new name: a file
//!   with the size the manifest gives is current. A download is checked against the full sha256
//!   before it gets its `.bin` name, so a `.bin` in the folder is always whole.
//! - Settings: `<data>/game-files.json`, `{"on": bool, "paused": bool}`. Absent: on when the
//!   folder already holds packs, else off.

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const ORIGIN: &str = "https://opensro.online";
pub const MANIFEST_PATH: &str = "/assets/packs/manifest.json";
pub const PACKS_PREFIX: &str = "/assets/packs/";
/// The settings file in the data folder.
pub const SETTINGS_FILE: &str = "game-files.json";

/// Downloads at a time, tries per pack, and runs again after a failed one (this far apart).
const WORKERS: usize = 3;
const ATTEMPTS: u32 = 3;
const RETRIES: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_secs(60);

/// The largest answer read into memory. The page reads packs up to 4 MiB whole and larger ones
/// by range, at most 1 MiB at a time.
pub const MAX_RANGE: u64 = 64 * 1024 * 1024;

/// Our partial downloads. Not the launcher's `.part`, so neither program deletes a download the
/// other has under way in the shared folder.
const PART: &str = ".nixpart";

/// Pack groups not worth storing: ASTC textures are for mobile GPUs, which a desktop webview never
/// asks for. A skipped pack still loads from the network if the page does ask.
fn skip_group(name: &str) -> bool {
    name.contains("astc")
}

/// Pack names come from the server's manifest and from page requests: only the plain
/// `<group>-<NNN>-<hex>.bin` shape, never a path.
pub fn valid_pack_name(name: &str) -> bool {
    name.len() <= 128
        && name.ends_with(".bin")
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !name.contains("..")
}

/// One pack the manifest lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    pub file: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Deserialize)]
struct Manifest {
    format: String,
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    packs: Vec<PackEntry>,
}

#[derive(Deserialize)]
struct PackEntry {
    path: String,
    bytes: u64,
    sha256: String,
}

/// The packs worth storing from `manifest.json`: ASTC groups, odd names, bad hashes and repeats
/// left out.
pub fn parse_manifest(json: &[u8]) -> Result<Vec<Pack>> {
    let manifest: Manifest = serde_json::from_slice(json).context("bad asset manifest")?;
    if manifest.format != "sro-asset-pack-index" {
        bail!("unknown asset manifest format {}", manifest.format);
    }
    let mut seen = HashSet::new();
    let mut packs = Vec::new();
    for group in manifest.groups.iter().filter(|g| !skip_group(&g.name)) {
        for entry in &group.packs {
            let Some(file) = entry.path.strip_prefix(PACKS_PREFIX) else { continue };
            let hex_ok = entry.sha256.len() == 64 && entry.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if !valid_pack_name(file) || !hex_ok || !seen.insert(file.to_string()) {
                continue;
            }
            packs.push(Pack { file: file.to_string(), url: format!("{ORIGIN}{}", entry.path), bytes: entry.bytes, sha256: entry.sha256.to_ascii_lowercase() });
        }
    }
    if packs.is_empty() {
        bail!("the asset manifest lists no packs");
    }
    Ok(packs)
}

/// Remove packs the manifest no longer lists, and our own leftover partial downloads. Other files
/// (the launcher's `.part` downloads, anything else) stay.
pub fn prune(dir: &Path, packs: &[Pack]) -> usize {
    let keep: HashSet<&str> = packs.iter().map(|p| p.file.as_str()).collect();
    let Ok(entries) = fs::read_dir(dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let stale_pack = valid_pack_name(name) && !keep.contains(name);
        if (stale_pack || name.ends_with(PART)) && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// The OpenSRO launcher's pack folder on this system (its Tauri local data folder), whether or
/// not it exists.
pub fn launcher_dir() -> Option<PathBuf> {
    let app = "online.opensro.desktop";
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()).map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library").join("Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME").filter(|d| !d.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share")))
    };
    base.map(|b| b.join(app).join("asset-packs"))
}

/// Where the packs go: the launcher's folder when it exists (shared: true), else nixbot's own.
pub fn choose_dir(launcher: Option<PathBuf>, data: Option<PathBuf>) -> Option<(PathBuf, bool)> {
    match launcher {
        Some(l) if l.is_dir() => Some((l, true)),
        _ => data.map(|d| (d.join("asset-packs"), false)),
    }
}

/// Whether a folder holds at least one pack.
pub fn has_packs(dir: &Path) -> bool {
    fs::read_dir(dir).map(|e| e.flatten().any(|e| e.file_name().to_str().is_some_and(valid_pack_name))).unwrap_or(false)
}

/// `game-files.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Settings {
    /// The game windows read packs from disk, and missing ones are downloaded.
    pub on: bool,
    /// Downloads stopped by the player (packs on disk are still used).
    pub paused: bool,
}

pub fn load_settings(data: &Path, dir: &Path) -> Settings {
    match fs::read(data.join(SETTINGS_FILE)).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
        Some(v) => Settings { on: v["on"].as_bool().unwrap_or(false), paused: v["paused"].as_bool().unwrap_or(false) },
        None => Settings { on: has_packs(dir), paused: false },
    }
}

pub fn save_settings(data: &Path, s: Settings) -> Result<()> {
    fs::create_dir_all(data).with_context(|| format!("cannot create {}", data.display()))?;
    let path = data.join(SETTINGS_FILE);
    crate::sys::write_private(&path, serde_json::json!({ "on": s.on, "paused": s.paused }).to_string().as_bytes()).with_context(|| format!("cannot write {}", path.display()))
}

/// What the window shows.
#[derive(Debug, Clone, Default)]
struct Status {
    /// idle, checking, downloading, ready, error
    phase: &'static str,
    total_bytes: u64,
    total_packs: usize,
    done_packs: usize,
    failed_packs: usize,
    message: String,
}

/// The pack folder, its settings and the background download.
pub struct Cache {
    dir: PathBuf,
    shared: bool,
    data: PathBuf,
    settings: Mutex<Settings>,
    status: Mutex<Status>,
    done_bytes: AtomicU64,
    /// A check or download is running.
    busy: AtomicBool,
    /// Pause or Remove asked the running download to stop.
    stop: AtomicBool,
    /// Download was pressed while a run was ending: run once more.
    again: AtomicBool,
    http: OnceLock<reqwest::Client>,
}

impl Cache {
    /// The cache for this computer: the launcher's folder or the data folder's.
    pub fn open() -> Option<Arc<Cache>> {
        let data = crate::paths::data_dir()?;
        let (dir, shared) = choose_dir(launcher_dir(), Some(data.clone()))?;
        Some(Cache::with_dir(dir, shared, data))
    }

    pub fn with_dir(dir: PathBuf, shared: bool, data: PathBuf) -> Arc<Cache> {
        let settings = load_settings(&data, &dir);
        Arc::new(Cache {
            dir,
            shared,
            data,
            settings: Mutex::new(settings),
            status: Mutex::new(Status { phase: "idle", ..Default::default() }),
            done_bytes: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            again: AtomicBool::new(false),
            http: OnceLock::new(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn settings(&self) -> Settings {
        *self.settings.lock().unwrap()
    }

    /// Game windows read packs from disk.
    pub fn serving(&self) -> bool {
        self.settings().on
    }

    /// Downloads should run.
    pub fn wants_download(&self) -> bool {
        let s = self.settings();
        s.on && !s.paused
    }

    fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
    }

    fn save(&self, s: Settings) -> Result<()> {
        *self.settings.lock().unwrap() = s;
        save_settings(&self.data, s)
    }

    /// The cached file for a pack name the page asked for, when the setting is on and the pack is
    /// whole on disk.
    pub fn lookup(&self, file: &str) -> Option<PathBuf> {
        if !self.serving() || !valid_pack_name(file) {
            return None;
        }
        let path = self.dir.join(file);
        path.is_file().then_some(path)
    }

    /// The window's view: setting, folder, sizes and progress.
    pub fn status_json(&self) -> Value {
        let st = self.status.lock().unwrap().clone();
        let s = self.settings();
        let busy = self.busy.load(Ordering::Relaxed);
        let phase = if busy { st.phase } else if !s.on { "off" } else if s.paused && st.phase != "error" { "paused" } else { st.phase };
        serde_json::json!({
            "on": s.on, "paused": s.paused, "busy": busy, "phase": phase,
            "dir": self.dir.display().to_string(), "shared": self.shared,
            "totalBytes": st.total_bytes, "doneBytes": self.done_bytes.load(Ordering::Relaxed),
            "totalPacks": st.total_packs, "donePacks": st.done_packs, "failedPacks": st.failed_packs,
            "message": st.message,
        })
    }

    /// Download: on, not paused. The caller then spawns `run`.
    pub fn turn_on(&self) -> Result<()> {
        self.stop.store(false, Ordering::Relaxed);
        self.again.store(true, Ordering::Relaxed);
        self.save(Settings { on: true, paused: false })
    }

    /// Pause: the running download stops between chunks; the packs on disk are still used.
    pub fn pause(&self) -> Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        let on = self.settings().on;
        self.save(Settings { on, paused: true })
    }

    /// Remove: off, the download stops, and in nixbot's own folder the packs are deleted (the
    /// launcher's folder is left as it is: the launcher uses those files). The bytes deleted.
    pub fn remove(&self) -> Result<u64> {
        self.stop.store(true, Ordering::Relaxed);
        self.save(Settings { on: false, paused: false })?;
        if self.shared {
            return Ok(0);
        }
        let mut freed = 0;
        for entry in fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if valid_pack_name(name) || name.ends_with(PART) {
                let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if fs::remove_file(entry.path()).is_ok() {
                    freed += len;
                }
            }
        }
        self.done_bytes.store(0, Ordering::Relaxed);
        self.set(|s| {
            s.done_packs = 0;
            s.failed_packs = 0;
        });
        Ok(freed)
    }

    /// Check the manifest and, with `download`, fetch every missing pack, 3 at a time; after a
    /// failed run, again a few times a minute apart. Returns at once when another run is under way.
    /// Never fails loudly: the window shows the error.
    pub async fn run(self: Arc<Self>, download: bool) {
        let http = match self.http.get() {
            Some(h) => h.clone(),
            None => match http_client() {
                Ok(h) => self.http.get_or_init(|| h).clone(),
                Err(e) => {
                    self.set(|s| {
                        s.phase = "error";
                        s.message = format!("{e:#}");
                    });
                    return;
                }
            },
        };
        let mut download = download;
        loop {
            if self.busy.swap(true, Ordering::Relaxed) {
                return;
            }
            self.again.store(false, Ordering::Relaxed);
            self.run_once(&http, download).await;
            self.busy.store(false, Ordering::Relaxed);
            if !(self.again.swap(false, Ordering::Relaxed) && self.wants_download()) {
                return;
            }
            download = true;
        }
    }

    async fn run_once(self: &Arc<Self>, http: &reqwest::Client, download: bool) {
        for attempt in 0..=RETRIES {
            if attempt > 0 {
                tokio::time::sleep(RETRY_DELAY).await;
                if !self.wants_download() || self.stop.load(Ordering::Relaxed) {
                    break;
                }
            }
            self.set(|s| s.phase = "checking");
            let download = download && self.wants_download();
            match self.sync(http, download).await {
                Ok(()) => {
                    self.set(|s| {
                        s.phase = if s.done_packs == s.total_packs { "ready" } else { "idle" };
                        s.message.clear();
                    });
                    break;
                }
                Err(e) => {
                    self.set(|s| {
                        s.phase = "error";
                        s.message = format!("{e:#}");
                    });
                    if !download || self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                }
            }
        }
    }

    async fn sync(self: &Arc<Self>, http: &reqwest::Client, download: bool) -> Result<()> {
        let url = format!("{ORIGIN}{MANIFEST_PATH}");
        let r = http.get(&url).send().await.context("cannot reach opensro.online")?.error_for_status()?;
        let packs = parse_manifest(&r.bytes().await?)?;
        let (present, missing): (Vec<Pack>, Vec<Pack>) = packs.iter().cloned().partition(|p| fs::metadata(self.dir.join(&p.file)).map(|m| m.len() == p.bytes).unwrap_or(false));
        self.done_bytes.store(present.iter().map(|p| p.bytes).sum(), Ordering::Relaxed);
        self.set(|s| {
            s.total_bytes = packs.iter().map(|p| p.bytes).sum();
            s.total_packs = packs.len();
            s.done_packs = present.len();
            s.failed_packs = 0;
            s.message.clear();
        });
        if !download {
            return Ok(());
        }
        fs::create_dir_all(&self.dir).with_context(|| format!("cannot create {}", self.dir.display()))?;
        prune(&self.dir, &packs);
        if missing.is_empty() {
            return Ok(());
        }
        self.set(|s| s.phase = "downloading");
        let queue = Mutex::new(missing);
        let worker = || async {
            loop {
                if self.stop.load(Ordering::Relaxed) {
                    break;
                }
                let Some(pack) = queue.lock().unwrap().pop() else { break };
                let mut ok = false;
                for _ in 0..ATTEMPTS {
                    if self.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if self.download(http, &pack).await.is_ok() {
                        ok = true;
                        break;
                    }
                }
                if !self.stop.load(Ordering::Relaxed) {
                    self.set(|s| if ok { s.done_packs += 1 } else { s.failed_packs += 1 });
                }
            }
        };
        futures_util::future::join_all((0..WORKERS).map(|_| worker())).await;
        if self.stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match self.status.lock().unwrap().failed_packs {
            0 => Ok(()),
            n => bail!("{n} file(s) failed to download"),
        }
    }

    async fn download(&self, http: &reqwest::Client, pack: &Pack) -> Result<()> {
        let part = self.dir.join(format!("{}{PART}", pack.file));
        let mut counted = 0u64;
        let result = async {
            let mut r = http.get(&pack.url).send().await?.error_for_status()?;
            let mut out = File::create(&part)?;
            let mut hasher = Sha256::new();
            while let Some(chunk) = r.chunk().await? {
                if self.stop.load(Ordering::Relaxed) {
                    bail!("stopped");
                }
                if counted + chunk.len() as u64 > pack.bytes {
                    bail!("pack longer than the manifest says");
                }
                hasher.update(&chunk);
                out.write_all(&chunk)?;
                counted += chunk.len() as u64;
                self.done_bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            }
            out.sync_all()?;
            drop(out);
            if counted != pack.bytes {
                bail!("pack shorter than the manifest says");
            }
            if hex::encode(hasher.finalize()) != pack.sha256 {
                bail!("pack sha256 mismatch");
            }
            fs::rename(&part, self.dir.join(&pack.file))?;
            Ok(())
        }
        .await;
        if result.is_err() {
            self.done_bytes.fetch_sub(counted, Ordering::Relaxed);
            let _ = fs::remove_file(&part);
        }
        result
    }
}

/// An HTTP client for the downloads: no overall timeout (a pack can take minutes), but a stalled
/// connection gives up.
pub fn http_client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).user_agent(format!("nixbot/{}", env!("CARGO_PKG_VERSION"))).build()?)
}

// ───────────────────────────── answering the page ─────────────────────────────

/// `bytes=a-b`, `bytes=a-` or `bytes=-n`: a single range inside the file.
pub fn parse_range(value: &str, total: u64) -> Option<(u64, u64)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    if spec.contains(',') || total == 0 {
        return None;
    }
    let (a, b) = spec.split_once('-')?;
    let (a, b) = (a.trim(), b.trim());
    let (start, end) = if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 {
            return None;
        }
        (total.saturating_sub(n), total - 1)
    } else {
        let start: u64 = a.parse().ok()?;
        let end = if b.is_empty() { total - 1 } else { b.parse::<u64>().ok()?.min(total - 1) };
        (start, end)
    };
    (start <= end && end < total && end - start < MAX_RANGE).then_some((start, end))
}

/// Bytes `start..=end` of a cached pack.
pub fn read_range(path: &Path, start: u64, end: u64) -> Option<Vec<u8>> {
    let mut file = File::open(path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = vec![0u8; (end - start + 1) as usize];
    file.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

/// An answer to the `sropack://` scheme (macOS, Linux).
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

/// Answer one `sropack://localhost/assets/packs/<name>.bin` request from the cache.
///
/// The page is another origin, so every answer carries CORS headers, 404s too: a 404 tells the
/// page "not cached, use the network", while a CORS failure looks like a broken scheme and turns
/// the mirror off for the session. A range answer is exactly 206 with `Content-Range`, which is
/// exposed so the page's worker can check it, and never has a Content-Encoding.
pub fn mirror_answer(cache: &Cache, method: &str, path: &str, range: Option<&str>) -> Answer {
    let mut headers = vec![
        ("Access-Control-Allow-Origin", ORIGIN.to_string()),
        ("Access-Control-Expose-Headers", "Content-Range, Content-Length, Accept-Ranges".to_string()),
        ("Cache-Control", "no-store".to_string()),
        ("Vary", "Origin".to_string()),
    ];
    let bare = |status: u16, headers: Vec<(&'static str, String)>| Answer { status, headers, body: Vec::new() };
    if method.eq_ignore_ascii_case("OPTIONS") {
        // The preflight for the Range header, where the webview sends one.
        headers.push(("Access-Control-Allow-Headers", "Range".to_string()));
        headers.push(("Access-Control-Allow-Methods", "GET, OPTIONS".to_string()));
        return bare(204, headers);
    }
    if !method.eq_ignore_ascii_case("GET") {
        return bare(405, headers);
    }
    let Some(file) = path.strip_prefix(PACKS_PREFIX) else { return bare(404, headers) };
    let Some(file_path) = cache.lookup(file) else { return bare(404, headers) };
    let Ok(total) = fs::metadata(&file_path).map(|m| m.len()) else { return bare(404, headers) };
    let (start, end, status) = match range {
        Some(value) => match parse_range(value, total) {
            Some((start, end)) => (start, end, 206),
            // A range this cannot answer exactly: the network can.
            None => return bare(416, headers),
        },
        None if total > 0 && total <= MAX_RANGE => (0, total - 1, 200),
        None => return bare(404, headers),
    };
    let Some(body) = read_range(&file_path, start, end) else { return bare(404, headers) };
    headers.push(("Content-Type", "application/octet-stream".to_string()));
    headers.push(("Content-Length", body.len().to_string()));
    headers.push(("Accept-Ranges", "bytes".to_string()));
    if status == 206 {
        headers.push(("Content-Range", format!("bytes {start}-{end}/{total}")));
    }
    Answer { status, headers, body }
}

/// Run in the game page before its own scripts (macOS, Linux): where the pack copy is. The page's
/// asset worker reads packs there first and falls back to the network.
pub const MIRROR_PAGE_SCRIPT: &str = "globalThis.__opensroPackMirror = \"sropack://localhost\";";
/// The scheme the app registers for it.
pub const MIRROR_SCHEME: &str = "sropack";
