//! The game's asset reader over out/asset-cache without the network.
//!
//! `Assets::open` asks the game's origin for its manifest (25 MB) before it reads anything, also when
//! every member it will read is in the disk cache. Without a network that is impossible, so this
//! helper writes a manifest of its own for the members found in out/asset-cache (the region catalog,
//! the region bundles, the object resource index and the object meshes, matched to their published
//! paths by their contents) and serves it from a local socket. Members are then read from the cache
//! by their SHA-256, exactly as `Assets::read` does with a real manifest.
//!
//! The manifest is kept in out/test-data so later runs need not read the cache again.

#![allow(dead_code)]

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, OnceLock},
};

use nix_native::assets::Assets;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// This process's folder under out/test-data (removed when the process ends).
static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

extern "C" {
    fn atexit(callback: extern "C" fn()) -> i32;
}

extern "C" fn remove_data_dir() {
    if let Some(d) = DATA_DIR.get() {
        let r = std::fs::remove_dir_all(d);
        if std::env::var_os("NIX_TRACE_CLEANUP").is_some() || r.is_err() {
            eprintln!("cleanup of {}: {r:?}", d.display());
        }
    }
}

/// NIXDECK_DATA_DIR and LOCALAPPDATA under out/test-data, before anything else; the folder is
/// removed when the test process ends.
pub fn test_data(name: &str) -> PathBuf {
    DATA_DIR
        .get_or_init(|| {
            let dir = root().join("out").join("test-data").join(format!("{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            // SAFETY: set once, before any other thread of the test reads them.
            unsafe {
                std::env::set_var("NIXDECK_DATA_DIR", &dir);
                std::env::set_var("LOCALAPPDATA", &dir);
                atexit(remove_data_dir);
            }
            dir
        })
        .clone()
}

/// The asset reader over out/asset-cache, or None (with a line saying so) where the cache is not
/// here (the public repository has none).
pub async fn assets_if_cached() -> Option<Arc<Assets>> {
    if std::fs::read_dir(cache_dir()).map_or(true, |mut d| d.next().is_none()) {
        eprintln!("skipped: out/asset-cache (the game's map files) is not here");
        return None;
    }
    Some(assets().await)
}

/// Whether sBot's route data for `area` is in out/navdata-cache (a line saying so when not).
pub fn navdata_cached(area: &str) -> bool {
    let here = std::fs::read_dir(root().join("out").join("navdata-cache"))
        .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with(&format!("{area}-"))))
        .unwrap_or(false);
    if !here {
        eprintln!("skipped: out/navdata-cache has no {area}");
    }
    here
}

/// out/asset-cache, or the folder `NIX_ASSET_CACHE` names (a cache kept elsewhere).
pub fn cache_dir() -> PathBuf {
    std::env::var_os("NIX_ASSET_CACHE").map(PathBuf::from).unwrap_or_else(|| root().join("out").join("asset-cache"))
}

fn gunzip(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = vec![];
    flate2::read::GzDecoder::new(b).read_to_end(&mut out).ok()?;
    Some(out)
}

/// path -> sha256 of the cached member (all are gzipped files: the path gets ".gz").
fn build_manifest() -> Vec<(String, String, u64)> {
    let mut catalogs: Vec<(usize, String, u64)> = vec![];
    let mut indices: Vec<(usize, String, u64, Value)> = vec![];
    // (sector id, area, regions in it) -> member
    let mut bundles: HashMap<(String, String, usize), (String, u64)> = HashMap::new();
    let mut meshes: HashMap<String, (String, u64)> = HashMap::new();
    for e in std::fs::read_dir(cache_dir()).expect("out/asset-cache") {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().to_string();
        let Ok(b) = std::fs::read(e.path()) else { continue };
        if !b.starts_with(&[0x1f, 0x8b]) || hex::encode(Sha256::digest(&b)) != name {
            continue;
        }
        let Some(body) = gunzip(&b) else { continue };
        let Ok(v) = serde_json::from_slice::<Value>(&body) else { continue };
        let len = b.len() as u64;
        if let Some(r) = v.get("regionsById").and_then(Value::as_object) {
            catalogs.push((r.len(), name, len));
        } else if let Some(bsr) = v.get("bsr").and_then(Value::as_array) {
            indices.push((bsr.len(), name, len, v["meshFiles"].clone()));
        } else if v.get("navmesh").is_some() {
            let s = &v["source"];
            let key = (s["sectorId"].as_str().unwrap_or("").to_lowercase(), s["area"].as_str().unwrap_or("").to_string(), v["navmesh"]["regions"].as_array().map_or(0, |a| a.len()));
            bundles.insert(key, (name, len));
        } else if let Some(p) = v["mesh"]["sourcePath"].as_str() {
            meshes.insert(p.to_lowercase(), (name, len));
        }
    }
    let mut out = vec![];
    catalogs.sort();
    let (_, catalog, catalog_len) = catalogs.last().cloned().expect("a region catalog in the cache");
    out.push(("/assets/world/world-region-catalog.json.gz".to_string(), catalog.clone(), catalog_len));
    let cat: Value = serde_json::from_slice(&gunzip(&std::fs::read(cache_dir().join(&catalog)).unwrap()).unwrap()).unwrap();
    for rows in cat["regionsById"].as_object().unwrap().values() {
        for row in rows.as_array().into_iter().flatten() {
            let (Some(path), Some(id), Some(area)) = (row["bundlePublicPath"].as_str(), row["id"].as_str(), row["area"].as_str()) else { continue };
            // A city bundle holds its neighbours too; an outdoor one its region alone.
            let found = bundles
                .iter()
                .filter(|((s, a, _), _)| *s == id.to_lowercase() && a == area)
                .max_by_key(|((_, _, n), _)| *n)
                .map(|(_, m)| m.clone());
            if let Some((m, len)) = found {
                out.push((format!("{path}.gz"), m, len));
            }
        }
    }
    indices.sort_by_key(|i| i.0);
    let (_, index, index_len, files) = indices.last().cloned().expect("an object resource index in the cache");
    out.push(("/assets/world/outdoor/object-resources.json.gz".to_string(), index, index_len));
    for f in files.as_array().into_iter().flatten() {
        let (Some(src), Some(public)) = (f["sourcePath"].as_str(), f["publicPath"].as_str()) else { continue };
        if let Some((m, len)) = meshes.get(&src.to_lowercase()) {
            out.push((format!("{public}.gz"), m.clone(), *len));
        }
    }
    out
}

fn manifest_bytes() -> &'static [u8] {
    static M: OnceLock<Vec<u8>> = OnceLock::new();
    M.get_or_init(|| {
        let names = std::fs::read_dir(cache_dir()).map(|d| d.count()).unwrap_or(0);
        let kept = root().join("out").join("test-data").join(format!("asset-manifest-{names}.json"));
        if let Ok(b) = std::fs::read(&kept) {
            return b;
        }
        let assets: Vec<Value> = build_manifest()
            .into_iter()
            .map(|(path, sha, len)| json!({ "path": path, "packPath": "/assets/packs/none.pack", "offset": 0, "length": len, "sha256": sha }))
            .collect();
        let b = serde_json::to_vec(&json!({ "assets": assets })).unwrap();
        let _ = std::fs::create_dir_all(kept.parent().unwrap());
        let _ = std::fs::write(&kept, &b);
        b
    })
}

/// A local origin that answers every request with `body` (the manifest; a range request for a
/// pack member gets it too, with 200, which `Assets` takes as a failed download).
pub fn serve(body: &'static [u8]) -> String {
    serve_with(body, std::time::Duration::ZERO, Arc::new(Counter::default()))
}

/// Requests for pack members (downloads) at the same moment: now and at most.
#[derive(Default)]
pub struct Counter {
    pub now: std::sync::atomic::AtomicUsize,
    pub most: std::sync::atomic::AtomicUsize,
}

/// `serve`, answering a download only after `delay`, counted in `counter`.
pub fn serve_with(body: &'static [u8], delay: std::time::Duration, counter: Arc<Counter>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { continue };
            let counter = counter.clone();
            std::thread::spawn(move || {
                use std::sync::atomic::Ordering::SeqCst;
                let mut buf = [0u8; 4096];
                let mut got = vec![];
                while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                if got.starts_with(b"GET /assets/packs/") && !got.starts_with(b"GET /assets/packs/manifest.json") {
                    let n = counter.now.fetch_add(1, SeqCst) + 1;
                    counter.most.fetch_max(n, SeqCst);
                    std::thread::sleep(delay);
                    counter.now.fetch_sub(1, SeqCst);
                }
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body);
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn origin() -> &'static str {
    static O: OnceLock<String> = OnceLock::new();
    O.get_or_init(|| serve(manifest_bytes()))
}

/// An asset reader with this manifest over this cache.
pub async fn open(manifest: Vec<u8>, cache: PathBuf) -> Arc<Assets> {
    open_with(manifest, cache, std::time::Duration::ZERO, Arc::new(Counter::default())).await
}

/// `open`, downloads answered after `delay` and counted.
pub async fn open_with(manifest: Vec<u8>, cache: PathBuf, delay: std::time::Duration, counter: Arc<Counter>) -> Arc<Assets> {
    let body: &'static [u8] = Box::leak(manifest.into_boxed_slice());
    let o = serve_with(body, delay, counter);
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    Assets::open(http, &o, Some(cache)).await.expect("the local manifest")
}

/// The asset reader over the cache (one for the binary).
pub async fn assets() -> Arc<Assets> {
    static A: tokio::sync::OnceCell<Arc<Assets>> = tokio::sync::OnceCell::const_new();
    A.get_or_init(|| async {
        let o = tokio::task::spawn_blocking(origin).await.unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        Assets::open(http, o, Some(cache_dir())).await.expect("the local manifest")
    })
    .await
    .clone()
}

// ───────────────────────────── a synthetic world ─────────────────────────────

/// One region of a synthetic world: flat ground at `height`, the tiles `blocked` says (tile x, z
/// within the region) closed, and two-sided walls (region-local segments).
pub struct RegionSpec {
    pub height: f32,
    pub blocked: Box<dyn Fn(usize, usize) -> bool>,
    pub walls: Vec<((f32, f32), (f32, f32))>,
}

impl RegionSpec {
    pub fn open() -> RegionSpec {
        RegionSpec { height: 0.0, blocked: Box::new(|_, _| false), walls: vec![] }
    }
}

fn b64(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// An object navigation mesh of one thin triangle whose edge a-b is a wall (flags 3: both sides).
fn wall_mesh(path: &str, a: (f32, f32), b: (f32, f32)) -> Value {
    let (dx, dz) = (b.0 - a.0, b.1 - a.1);
    let len = dx.hypot(dz).max(1e-3);
    // The third vertex 0.5 to one side.
    let c = ((a.0 + b.0) / 2.0 - dz / len * 0.5, (a.1 + b.1) / 2.0 + dx / len * 0.5);
    let mut p = vec![];
    p.extend_from_slice(&3u32.to_le_bytes());
    for v in [a, b, c] {
        for f in [v.0, 0.0, v.1] {
            p.extend_from_slice(&f.to_le_bytes());
        }
        p.push(0);
    }
    p.extend_from_slice(&1u32.to_le_bytes());
    for i in [0u16, 1, 2, 0] {
        p.extend_from_slice(&i.to_le_bytes());
    }
    // Outline edges: a-b, a wall; internal: none.
    p.extend_from_slice(&1u32.to_le_bytes());
    for v in [0u16, 1, 0, 65535] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.push(3);
    p.extend_from_slice(&0u32.to_le_bytes());
    let off = 100u32;
    let mut headers = vec![0u32; 12];
    headers[7] = off;
    json!({
        "sourcePath": path,
        "byteLength": off + p.len() as u32,
        "headerOffsets": headers,
        "nativePayloads": [{ "kind": "bms-offset7-post-payload-tail", "byteOffset": off, "byteLength": p.len(), "rawBase64": b64(&p) }],
    })
}

fn bundle(region: u16, spec: &RegionSpec) -> Vec<u8> {
    let mut blocked = vec![0u8; 96 * 96];
    for z in 0..96 {
        for x in 0..96 {
            if (spec.blocked)(x, z) {
                blocked[z * 96 + x] = 1;
            }
        }
    }
    let heights: Vec<u8> = (0..97 * 97).flat_map(|_| spec.height.to_le_bytes()).collect();
    let mut objects = vec![];
    let mut bsr = vec![];
    let mut meshes = vec![];
    for (i, (a, b)) in spec.walls.iter().enumerate() {
        let path = format!("synthetic/wall{i}.bms");
        objects.push(json!({ "assetId": i + 1, "x": 0.0, "y": spec.height, "z": 0.0, "yaw": 0.0 }));
        bsr.push(json!({ "objectId": i + 1, "primaryMeshPath": path }));
        meshes.push(wall_mesh(&path, *a, *b));
    }
    let row = json!({
        "dx": 0, "dz": 0,
        "blockedTiles": b64(&blocked),
        "tileCellIds": b64(&vec![0u8; 96 * 96 * 4]),
        "heightMap": b64(&heights),
        "cells": { "count": 1 },
        "objects": objects,
    });
    let objects = if spec.walls.is_empty() { Value::Null } else { json!({ "resources": { "bsr": bsr, "meshes": meshes } }) };
    serde_json::to_vec(&json!({
        "source": { "sectorX": region & 0xff, "sectorY": (region >> 8) & 0x7f },
        "navmesh": { "tileSize": 20, "tilesPerAxis": 96, "regions": [row] },
        "objects": objects,
    }))
    .unwrap()
}

/// A synthetic world: its regions, served by a manifest of its own over a cache of its own.
pub struct World {
    pub cache: PathBuf,
    entries: Vec<Value>,
    catalog: serde_json::Map<String, Value>,
    /// Members registered but not in the cache yet: path -> bytes.
    pub held_back: HashMap<String, Vec<u8>>,
}

impl World {
    pub fn new(dir: &std::path::Path) -> World {
        let cache = dir.join("synthetic-cache");
        let _ = std::fs::remove_dir_all(&cache);
        std::fs::create_dir_all(&cache).unwrap();
        World { cache, entries: vec![], catalog: Default::default(), held_back: HashMap::new() }
    }

    fn add(&mut self, path: &str, bytes: Vec<u8>, present: bool) {
        let sha = hex::encode(Sha256::digest(&bytes));
        self.entries.push(json!({ "path": path, "packPath": "/assets/packs/none.pack", "offset": 0, "length": bytes.len(), "sha256": sha }));
        if present {
            std::fs::write(self.cache.join(&sha), &bytes).unwrap();
        } else {
            self.held_back.insert(path.to_string(), bytes);
        }
    }

    /// A region with its bundle; `present`: its bundle is in the cache (else it cannot be had until
    /// `release`).
    pub fn region(&mut self, region: u16, spec: &RegionSpec, present: bool) {
        let path = format!("/assets/world/outdoor/regions/region-{region:04x}.json");
        self.catalog.insert(format!("0x{region:04x}"), json!([{ "area": "outdoor", "bundlePublicPath": path }]));
        self.add(&path, bundle(region, spec), present);
    }

    /// The bundle of `region` can be had now.
    pub fn release(&mut self, region: u16) {
        let path = format!("/assets/world/outdoor/regions/region-{region:04x}.json");
        let bytes = self.held_back.remove(&path).expect("a held back bundle");
        std::fs::write(self.cache.join(hex::encode(Sha256::digest(&bytes))), bytes).unwrap();
    }

    pub async fn assets(&mut self) -> Arc<Assets> {
        self.assets_with(std::time::Duration::ZERO, Arc::new(Counter::default())).await
    }

    /// `assets`, downloads (of the members held back) answered after `delay` and counted.
    pub async fn assets_with(&mut self, delay: std::time::Duration, counter: Arc<Counter>) -> Arc<Assets> {
        let catalog = serde_json::to_vec(&json!({ "regionsById": self.catalog })).unwrap();
        self.add("/assets/world/world-region-catalog.json", catalog, true);
        let manifest = serde_json::to_vec(&json!({ "assets": self.entries })).unwrap();
        open_with(manifest, self.cache.clone(), delay, counter).await
    }
}

/// A route graph file in the NVL1 format: nodes (absolute x, z, height; x and z multiples of 10)
/// and undirected links.
pub fn nvl1(nodes: &[(i32, i32, i16)], links: &[(u16, u16)]) -> Vec<u8> {
    let ox = nodes.iter().map(|n| n.0).min().unwrap();
    let oz = nodes.iter().map(|n| n.1).min().unwrap();
    let mut adj: Vec<Vec<u16>> = vec![vec![]; nodes.len()];
    for &(a, b) in links {
        adj[a as usize].push(b);
        adj[b as usize].push(a);
    }
    let arcs: usize = adj.iter().map(Vec::len).sum();
    let mut out = b"NVL1".to_vec();
    out.extend_from_slice(&[1, 0, 0, 0]);
    out.extend_from_slice(&ox.to_le_bytes());
    out.extend_from_slice(&oz.to_le_bytes());
    out.extend_from_slice(&(nodes.len() as u32).to_le_bytes());
    out.extend_from_slice(&(arcs as u32).to_le_bytes());
    for n in nodes {
        out.extend_from_slice(&(((n.0 - ox) / 10) as i16).to_le_bytes());
        out.extend_from_slice(&(((n.1 - oz) / 10) as i16).to_le_bytes());
        out.extend_from_slice(&n.2.to_le_bytes());
    }
    let mut at = 0u32;
    out.extend_from_slice(&at.to_le_bytes());
    for a in &adj {
        at += a.len() as u32;
        out.extend_from_slice(&at.to_le_bytes());
    }
    for a in &adj {
        for v in a {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}
