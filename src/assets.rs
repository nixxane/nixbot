//! The game's published asset packs (packs.ts, index/index.ts): one manifest names every member's
//! pack, offset and length; packs are `SROPACK2` files (8-byte magic, u32 header length, JSON
//! header, then members). A member is read by HTTP range, gunzipped when stored compressed, checked
//! against the manifest's SHA-256, and kept on disk by its hash. Only what is read here is indexed
//! (`/assets/world/`, minimap, icons, a few tables), which keeps the index small.

use std::{
    collections::HashMap,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

#[derive(Deserialize)]
struct Manifest {
    assets: Vec<ManifestAsset>,
}

#[derive(Deserialize)]
struct ManifestAsset {
    path: String,
    #[serde(rename = "packPath")]
    pack_path: String,
    offset: u64,
    length: u64,
    sha256: String,
    stored: Option<Stored>,
}

#[derive(Deserialize)]
struct Stored {
    length: u64,
    encoding: String,
}

#[derive(Debug, Clone)]
struct Entry {
    pack: Arc<str>,
    offset: u64,
    /// Bytes in the pack (the stored length when compressed).
    span: u64,
    length: u64,
    gzip_stored: bool,
    /// The member is itself a `.json.gz` file (gunzip after reading).
    gz_file: bool,
    sha256: Box<str>,
}

pub struct Assets {
    http: reqwest::Client,
    origin: String,
    index: HashMap<String, Entry>,
    /// Pack path → first member byte (12 + header length).
    starts: Mutex<HashMap<Arc<str>, u64>>,
    cache: Option<PathBuf>,
}

fn gunzip(b: &[u8]) -> Result<Vec<u8>> {
    let mut out = vec![];
    flate2::read::GzDecoder::new(b).read_to_end(&mut out)?;
    Ok(out)
}

/// The game's minimap tiles (`<rx>x<rz>.texture`, or `.png` in older builds), for the deck's Map.
pub const MINIMAP: &str = "/assets/images/media_extracted/minimap/";
/// The game's icons (`<icon path>.texture`, or `.png` in older builds; the `.ddj` names of the refs and
/// the skill table): items for the fleet page's storage view, skills for the deck's skill lists.
pub const ICONS: &str = "/assets/images/media_extracted/icon/";
/// The deck's own tables: experience per level, the item list and its names, the skill table (`.json.gz` members).
const TABLES: [&str; 4] = [crate::levels::PATH, crate::catalog::ITEMS, crate::catalog::NAMES, crate::catalog::SKILLS];

impl Assets {
    /// Loads the manifest (25 MB) from the game's origin, e.g. `https://opensro.online`.
    pub async fn open(http: reqwest::Client, origin: &str, cache: Option<PathBuf>) -> Result<Arc<Assets>> {
        let url = format!("{origin}/assets/packs/manifest.json");
        let bytes = http.get(&url).send().await?.error_for_status()?.bytes().await.context("asset manifest")?;
        let m: Manifest = serde_json::from_slice(&bytes).context("asset manifest")?;
        drop(bytes);
        let mut packs: HashMap<String, Arc<str>> = HashMap::new();
        let mut index = HashMap::new();
        for a in m.assets {
            let lower = a.path.to_lowercase();
            if !a.path.starts_with("/assets/world/") && !lower.starts_with(MINIMAP) && !lower.starts_with(ICONS) && !TABLES.contains(&a.path.trim_end_matches(".gz")) {
                continue;
            }
            let pack = packs.entry(a.pack_path.clone()).or_insert_with(|| a.pack_path.as_str().into()).clone();
            let gzip_stored = a.stored.as_ref().is_some_and(|s| s.encoding == "gzip");
            let span = a.stored.as_ref().map(|s| s.length).unwrap_or(a.length);
            let gz_file = a.path.ends_with(".gz");
            index.insert(
                a.path.to_lowercase(),
                Entry { pack, offset: a.offset, span, length: a.length, gzip_stored, gz_file, sha256: a.sha256.into() },
            );
        }
        if let Some(c) = &cache {
            let _ = std::fs::create_dir_all(c);
        }
        Ok(Arc::new(Assets { http, origin: origin.trim_end_matches('/').to_string(), index, starts: Mutex::new(HashMap::new()), cache }))
    }

    pub fn has(&self, path: &str) -> bool {
        let p = path.to_lowercase();
        self.index.contains_key(&p) || self.index.contains_key(&(p + ".gz"))
    }

    async fn range(&self, pack: &str, a: u64, b: u64) -> Result<Vec<u8>> {
        let resp = self
            .http
            .get(format!("{}{pack}", self.origin))
            .header(reqwest::header::RANGE, format!("bytes={a}-{b}"))
            .send()
            .await?
            .error_for_status()?;
        if resp.status().as_u16() != 206 {
            bail!("pack range answered {}", resp.status());
        }
        let v = resp.bytes().await?.to_vec();
        if v.len() as u64 != b - a + 1 {
            bail!("short pack range");
        }
        Ok(v)
    }

    async fn start_of(&self, pack: &Arc<str>) -> Result<u64> {
        if let Some(s) = self.starts.lock().unwrap().get(pack) {
            return Ok(*s);
        }
        let prefix = self.range(pack, 0, 11).await?;
        if &prefix[..8] != b"SROPACK2" {
            bail!("not an asset pack: {pack}");
        }
        let start = 12 + u32::from_le_bytes(prefix[8..12].try_into()?) as u64;
        self.starts.lock().unwrap().insert(pack.clone(), start);
        Ok(start)
    }

    /// The member's content (a `.json` path also finds its `.json.gz` member, decompressed).
    pub async fn read(&self, path: &str) -> Result<Vec<u8>> {
        let p = path.to_lowercase();
        let e = self.index.get(&p).or_else(|| self.index.get(&(p.clone() + ".gz"))).cloned().ok_or_else(|| anyhow!("asset not published: {path}"))?;
        let file = self.cache.as_ref().map(|c| c.join(&*e.sha256));
        let member = match file.as_ref().and_then(|f| std::fs::read(f).ok()).filter(|b| hex::encode(Sha256::digest(b)) == *e.sha256) {
            Some(b) => b,
            None => {
                let start = self.start_of(&e.pack).await?;
                let at = start + e.offset;
                let raw = self.range(&e.pack, at, at + e.span - 1).await?;
                let b = if e.gzip_stored { gunzip(&raw)? } else { raw };
                if b.len() as u64 != e.length || hex::encode(Sha256::digest(&b)) != *e.sha256 {
                    bail!("asset member failed its check: {path}");
                }
                if let Some(f) = &file {
                    let _ = std::fs::write(f, &b);
                }
                b
            }
        };
        if e.gz_file && !p.ends_with(".gz") {
            gunzip(&member)
        } else {
            Ok(member)
        }
    }
}
