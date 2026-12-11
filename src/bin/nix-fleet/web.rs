//! The fleet's control page: one static page and a small JSON API, served by nix-fleet itself on
//! a loopback address only (reach it through `ssh -L 8080:127.0.0.1:8080 <vps>`).
//!
//! Plain HTTP/1.1 on tokio, no web framework. Every response says `Connection: close`.
//!
//! - `GET /`, `/app.js`, `/app.css`: the page (no data in it). Strict CSP: only these files, no
//!   inline script or style, no other origin.
//! - `GET /api/status`: status.json's content plus gold per hour and fleet totals. `?view=1` (NIX
//!   Deck) adds per character its `view`: the snapshot row NIX Deck shows for its own characters
//!   (fleet::remote_row, without the map's monsters and the bot's events), and `alertSettings`
//!   (as `/api/alert-settings`); `goldStorage.settings` is gold-storage.json whole. `&detail=<account id>`
//!   adds `detail`, that character's `/api/account` answer (without `skills`), so NIX Deck needs one call per poll;
//!   `&chat=1` its chat too.
//! - `GET /api/account?id=<account id>[&chat=1]`: one character's detail, read only: `{id, row,
//!   inventory, skills, chat}` (the full snapshot row with the bot's events and the monsters in view, the
//!   Inventory tab's bag and pet, the learned skills for settings pickers (`account_skills`: `[{id, group,
//!   level, name, kind, friend, area, weaponKinds}]`, empty when not running), and with `chat=1` its chat as the deck's
//!   Chat tab shows it; reading the chat marks it read, as the tab does).
//! - `GET /api/profile?id=<account id>`: that character's bot settings as the deck's settings panel
//!   shows them (Fleet::profile_view), read only.
//! - `GET /api/stock`: every character's storage, bag and pet here (the deck's Storage tab).
//! - `GET /api/log?id=<account id>&lines=<n>`: the tail of a character's log for today.
//! - `GET /api/storage?id=<account id>`: that character's stock file (storage and bag).
//! - `GET /api/drops`: today's Moon and Sun pickups across the fleet, from the logs.
//! - `GET /icon/<path>.png`: a game item icon (no token: public game art, from the asset packs).
//! - `GET /api/gold-storage`: gold-storage.json whole (exchange::settings_json).
//! - `GET /api/alert-settings`: the alert settings without the webhook (server::alert_view: a
//!   short hash of it instead).
//! - `POST /api/gold-storage` `{storage, trigger, keep, allow, ...}`: NIX Deck's gold storage
//!   settings, saved as its dialog saves them (Fleet::save_gold_settings); unknown fields are kept.
//! - `POST /api/alert-settings` `{webhook, off, watchdogOn, watchdogMinutes, watchdogAction}`: NIX
//!   Deck's alert settings (Fleet::save_alert_settings). Telegram stays this server's own.
//! - `POST /api/action` `{"action": "start"|"stop"|"restart"|"deposit", "id": "<account id>"|"*"}`.
//!   Deposit is the deck's "Deposit gold now" (Fleet::deposit_now, gold-storage.json).
//! - `POST /api/accounts` `{"accounts": [{"row": {...}, "profile": "<text>"|null, "stock": "<text>"|null}], "start": bool}`:
//!   NIX Deck's Move to VPS (export::payload). The rows (logins as `plain:`) are checked and saved
//!   in the private accounts.json (fleet::import_accounts), and started when asked; the others
//!   keep running. A row of a character running here is refused (409).
//! - `POST /api/accounts/remove` `{"ids": ["<account id>", ...]}`: Bring back. Each character
//!   leaves the world, its row, profile and stock file are deleted here, and the answer carries
//!   the profile and stock texts home: `{"removed": [{id, character, profile, stock}], "missing": [ids], "failed": [...]}`.
//!
//! Security:
//! - The API needs the access token (`<data>/web-token`, mode 600) in the `X-Nixdeck-Token`
//!   header, compared in constant time.
//! - After 10 failed tokens in a minute, every API call gets 429 until a minute has passed.
//! - `Host` must be a loopback name, so a DNS-rebinding page cannot reach the API.
//! - A POST that carries an `Origin` must come from this page's origin (CSRF). The custom
//!   header also forces a preflight, which this server never answers.
//! - Every action is logged with its time and source, on stdout (journal) and in the character's
//!   log. Logins never reach this module.

use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{bail, Context, Result};
use nix_native::fleet::Fleet;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const HEADER_LIMIT: usize = 16 * 1024;
const BODY_LIMIT: usize = 4 * 1024;
/// `/api/accounts`: rows with their profiles and stock.
const ACCOUNTS_BODY_LIMIT: usize = 16 << 20;
const MAX_FAILS: usize = 10;
const FAIL_WINDOW: Duration = Duration::from_secs(60);
const MAX_CONNECTIONS: usize = 16;

pub struct Web {
    pub fleet: Arc<Fleet>,
    /// The accounts this runner manages (its `--only` / `--skip` choice, then the API's adds and removes).
    pub ids: crate::Ids,
    /// One account add or remove at a time.
    edits: tokio::sync::Mutex<()>,
    pub started: Instant,
    token_hash: [u8; 32],
    fails: Mutex<VecDeque<Instant>>,
    earned: Mutex<Earned>,
    drops: Mutex<Drops>,
}

/// The fleet's gold earned since this page started: each character's gold now minus its first
/// reading. Deposits move gold from a character to the storage character, so they cancel out;
/// gold taken out of the storage character (by its owner) is not counted as a loss.
#[derive(Default)]
struct Earned {
    since: Option<Instant>,
    /// account id → (first reading, adjusted; last reading)
    gold: HashMap<String, (i64, i64)>,
}

/// Moon and Sun pickups read from today's logs (`loot: picked up <item> (<tier>)`), each file
/// from where the last read stopped.
#[derive(Default)]
struct Drops {
    day: String,
    read_to: HashMap<PathBuf, u64>,
    rows: Vec<Value>,
}

/// The token file: read, or made (32 random bytes as hex, mode 600) when there is none.
pub fn load_or_make_token(path: &Path) -> Result<String> {
    if let Ok(t) = std::fs::read_to_string(path) {
        let t = t.trim().to_string();
        if t.len() < 32 {
            bail!("{} holds a token shorter than 32 characters", path.display());
        }
        crate::check_private(path)?;
        return Ok(t);
    }
    let token = hex::encode(random_bytes()?);
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).with_context(|| path.display().to_string())?;
        f.write_all(token.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(path, &token).with_context(|| path.display().to_string())?;
    println!("web: made a new access token in {}", path.display());
    Ok(token)
}

#[cfg(unix)]
pub(crate) fn random_bytes() -> Result<[u8; 32]> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b)
}

/// Off Unix (a local test of the page): the standard library's OS-seeded hasher keys, mixed.
#[cfg(not(unix))]
pub(crate) fn random_bytes() -> Result<[u8; 32]> {
    use std::hash::{BuildHasher, Hasher};
    let mut h = Sha256::new();
    for i in 0..8u64 {
        let mut s = std::collections::hash_map::RandomState::new().build_hasher();
        s.write_u64(i);
        h.update(s.finish().to_le_bytes());
    }
    h.update(format!("{:?}{}", Instant::now(), std::process::id()));
    Ok(h.finalize().into())
}

impl Web {
    pub fn new(fleet: Arc<Fleet>, ids: crate::Ids, started: Instant, token: &str) -> Web {
        Web { fleet, ids, edits: tokio::sync::Mutex::new(()), started, token_hash: Sha256::digest(token.as_bytes()).into(), fails: Mutex::new(VecDeque::new()), earned: Mutex::default(), drops: Mutex::default() }
    }

    fn ids_now(&self) -> Vec<String> {
        crate::ids_now(&self.ids)
    }

    fn has(&self, id: &str) -> bool {
        self.ids.read().unwrap().iter().any(|i| i == id)
    }

    /// Whether the token is right (constant time over the digests); failures are counted.
    fn authorize(&self, given: Option<&str>) -> Result<(), (u16, &'static str)> {
        let now = Instant::now();
        let mut fails = self.fails.lock().unwrap();
        while fails.front().is_some_and(|t| now.duration_since(*t) > FAIL_WINDOW) {
            fails.pop_front();
        }
        if fails.len() >= MAX_FAILS {
            return Err((429, "too many wrong tokens: wait a minute"));
        }
        let given: [u8; 32] = Sha256::digest(given.unwrap_or("").as_bytes()).into();
        let diff = given.iter().zip(self.token_hash.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b));
        if diff != 0 {
            fails.push_back(now);
            return Err((401, "wrong or missing token"));
        }
        Ok(())
    }
}

/// Serve on `addr` until the process ends. Loopback only unless `public` (never the default).
pub async fn serve(web: Arc<Web>, addr: SocketAddr, public: bool) -> Result<()> {
    if !addr.ip().is_loopback() && !public {
        bail!("--web {addr}: not a loopback address. Use 127.0.0.1 and an SSH tunnel (--web-public overrides, not recommended)");
    }
    let listener = TcpListener::bind(addr).await.with_context(|| format!("web: cannot listen on {addr}"))?;
    println!("web: control page on http://{addr}/ (token in the web-token file)");
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    loop {
        let (sock, peer) = match listener.accept().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("web: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else { continue };
        let web = web.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = tokio::time::timeout(Duration::from_secs(200), connection(web, sock, peer)).await;
        });
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn param(&self, name: &str) -> Option<String> {
        self.query.split('&').filter_map(|kv| kv.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }
}

async fn read_request(sock: &mut TcpStream) -> Result<Request, u16> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > HEADER_LIMIT {
            return Err(431);
        }
        let n = sock.read(&mut chunk).await.map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..head_end]).map_err(|_| 400u16)?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("").to_string());
    let headers: Vec<(String, String)> =
        lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.clone(), String::new()),
    };
    let len: usize = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    if len > if path == "/api/accounts" { ACCOUNTS_BODY_LIMIT } else { BODY_LIMIT } {
        return Err(413);
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < len {
        let n = sock.read(&mut chunk).await.map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    Ok(Request { method, path, query, headers, body })
}

/// Host must name this machine's loopback (any port: the tunnel's local port may differ).
fn loopback_host(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') { rest.split(']').next().unwrap_or("") } else { host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host) };
    matches!(name.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1")
}

/// One request: 60 s to send it (a Move to VPS may be large), 120 s to answer it (Bring back
/// waits for the characters to leave the world).
async fn connection(web: Arc<Web>, mut sock: TcpStream, peer: SocketAddr) {
    let (status, ctype, body) = match tokio::time::timeout(Duration::from_secs(60), read_request(&mut sock)).await {
        Err(_) => return,
        Ok(Err(code)) => (code, "text/plain", Vec::from(&b"bad request"[..])),
        Ok(Ok(req)) => match tokio::time::timeout(Duration::from_secs(120), route(&web, &req, peer)).await {
            Ok(r) => r,
            Err(_) => err(500, "timed out"),
        },
    };
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        500 => "Internal Server Error",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
         X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Resource-Policy: same-origin\r\n\r\n",
        body.len()
    );
    let _ = sock.write_all(head.as_bytes()).await;
    let _ = sock.write_all(&body).await;
    let _ = sock.shutdown().await;
}

fn json_reply(code: u16, v: Value) -> (u16, &'static str, Vec<u8>) {
    (code, "application/json", v.to_string().into_bytes())
}

fn err(code: u16, why: &str) -> (u16, &'static str, Vec<u8>) {
    json_reply(code, json!({ "error": why }))
}

async fn route(web: &Arc<Web>, req: &Request, peer: SocketAddr) -> (u16, &'static str, Vec<u8>) {
    if !req.header("host").is_some_and(loopback_host) {
        return err(403, "Host must be 127.0.0.1 or localhost (use the SSH tunnel)");
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => return (200, "text/html; charset=utf-8", PAGE.as_bytes().to_vec()),
        ("GET", "/app.js") => return (200, "text/javascript; charset=utf-8", SCRIPT.as_bytes().to_vec()),
        ("GET", "/app.css") => return (200, "text/css; charset=utf-8", STYLE.as_bytes().to_vec()),
        ("GET", p) if p.starts_with("/icon/") => return icon(web, p).await,
        (_, p) if !p.starts_with("/api/") => return err(404, "not found"),
        _ => {}
    }
    if let Err((code, why)) = web.authorize(req.header("x-nixdeck-token")) {
        if code == 401 {
            println!("{} web {peer}: refused {} {} ({why})", nix_native::logfile::iso_now(), req.method, req.path);
        }
        return err(code, why);
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/status") => {
            let snap = web.fleet.snapshot();
            let mut s = status(web, &snap, req.param("view").as_deref() == Some("1"));
            if let Some(id) = req.param("detail").filter(|id| web.has(id)) {
                s["detail"] = detail(web, &snap, &id, req.param("chat").as_deref() == Some("1"));
            }
            json_reply(200, s)
        }
        ("GET", "/api/account") => {
            let Some(id) = req.param("id").filter(|id| web.has(id)) else { return err(404, "no such character") };
            let mut d = detail(web, &web.fleet.snapshot(), &id, req.param("chat").as_deref() == Some("1"));
            d["skills"] = account_skills(web, &id);
            json_reply(200, d)
        }
        ("GET", "/api/profile") => {
            let Some(id) = req.param("id").filter(|id| web.has(id)) else { return err(404, "no such character") };
            match web.fleet.profile_view(&id) {
                Ok(v) => json_reply(200, v),
                Err(e) => err(404, &format!("{e:#}")),
            }
        }
        ("GET", "/api/stock") => json_reply(200, web.fleet.stock()),
        ("GET", "/api/log") => {
            let Some(id) = req.param("id").filter(|id| web.has(id)) else { return err(404, "no such character") };
            let lines = req.param("lines").and_then(|n| n.parse().ok()).unwrap_or(60usize).clamp(1, 400);
            match web.fleet.log_path(&id) {
                Ok(p) => json_reply(200, json!({ "id": id, "lines": tail(&p, lines) })),
                Err(e) => json_reply(200, json!({ "id": id, "lines": [], "note": format!("{e:#}") })),
            }
        }
        ("POST", "/api/action") => {
            let body = match post_json(req, peer) {
                Ok(b) => b,
                Err((code, why)) => return err(code, why),
            };
            let (action, id) = (body["action"].as_str().unwrap_or(""), body["id"].as_str().unwrap_or(""));
            match act(web, action, id, peer).await {
                Ok(v) => json_reply(200, v),
                Err((code, why)) => err(code, &why),
            }
        }
        ("POST", p @ ("/api/accounts" | "/api/accounts/remove")) => {
            let body = match post_json(req, peer) {
                Ok(b) => b,
                Err((code, why)) => return err(code, why),
            };
            let done = if p == "/api/accounts" { add_accounts(web, &body, peer).await } else { remove_accounts(web, &body, peer).await };
            match done {
                Ok(v) => json_reply(200, v),
                Err((code, why)) => err(code, &why),
            }
        }
        ("GET", "/api/storage") => {
            let Some(id) = req.param("id").filter(|id| web.has(id)) else { return err(404, "no such character") };
            match web.fleet.stock_of(&id) {
                Ok((name, doc)) => json_reply(200, json!({ "id": id, "character": name, "storage": doc["storage"], "bag": doc["bag"] })),
                Err(e) => err(404, &format!("{e:#}")),
            }
        }
        ("GET", "/api/drops") => json_reply(200, drops(web)),
        ("GET", "/api/storages") => json_reply(200, storages(web)),
        ("GET", "/api/gold-storage") => json_reply(200, nix_native::exchange::settings_json()),
        ("GET", "/api/alert-settings") => json_reply(200, nix_native::server::alert_view(&web.fleet.alert_settings())),
        ("POST", p @ ("/api/gold-storage" | "/api/alert-settings")) => {
            let body = match post_json(req, peer) {
                Ok(b) if b.is_object() => b,
                Ok(_) => return err(400, "send a JSON object"),
                Err((code, why)) => return err(code, why),
            };
            let _one = web.edits.lock().await;
            let saved = if p == "/api/gold-storage" { save_gold(web, &body, peer) } else { save_alerts(web, &body, peer) };
            match saved {
                Ok(v) => json_reply(200, v),
                Err(e) => err(400, &format!("{e:#}")),
            }
        }
        (
            _,
            "/api/status" | "/api/log" | "/api/action" | "/api/storage" | "/api/storages" | "/api/drops" | "/api/accounts" | "/api/accounts/remove" | "/api/account" | "/api/profile" | "/api/stock"
            | "/api/gold-storage" | "/api/alert-settings",
        ) => {
            err(405, "method not allowed")
        }
        _ => err(404, "not found"),
    }
}

/// NIX Deck's gold storage settings (Fleet::save_gold_settings: gold-storage.json, the storage
/// character's goldStorage.on, running bots reload). Fields this build does not know are kept.
fn save_gold(web: &Web, body: &Value, peer: SocketAddr) -> Result<Value> {
    let mut v = web.fleet.save_gold_settings(body)?;
    let storage = v["storage"].as_str().filter(|s| !s.is_empty()).unwrap_or("off").to_string();
    println!("{} web {peer}: gold storage settings saved (storage {storage})", nix_native::logfile::iso_now());
    if let Some(o) = v.as_object_mut() {
        o.remove("characters");
    }
    Ok(v)
}

/// NIX Deck's alert settings (Fleet::save_alert_settings: the Discord webhook, the kinds off, the
/// watchdog). Telegram is not touched; the answer never carries the webhook.
fn save_alerts(web: &Web, body: &Value, peer: SocketAddr) -> Result<Value> {
    let keys = ["webhook", "off", "watchdogOn", "watchdogMinutes", "watchdogAction"];
    let given: serde_json::Map<String, Value> = body.as_object().into_iter().flatten().filter(|(k, _)| keys.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    let a = web.fleet.save_alert_settings(&Value::Object(given))?;
    let view = nix_native::server::alert_view(&a);
    println!(
        "{} web {peer}: alert settings saved (webhook {}, {} kind(s) off, watchdog {})",
        nix_native::logfile::iso_now(),
        if view["webhookHash"] == "" { "none" } else { "set" },
        view["off"].as_array().map_or(0, Vec::len),
        if a["watchdogOn"] == true { "on" } else { "off" },
    );
    Ok(view)
}

/// A POST's JSON body, refused when it comes from another page (CSRF: a browser POST carries
/// its page's Origin) or is not JSON.
fn post_json(req: &Request, peer: SocketAddr) -> Result<Value, (u16, &'static str)> {
    if let Some(origin) = req.header("origin") {
        let host = req.header("host").unwrap_or("");
        if origin != format!("http://{host}") {
            println!("{} web {peer}: refused an action from origin {origin:?}", nix_native::logfile::iso_now());
            return Err((403, "cross-origin request"));
        }
    }
    if !req.header("content-type").is_some_and(|c| c.starts_with("application/json")) {
        return Err((400, "send JSON"));
    }
    serde_json::from_slice::<Value>(&req.body).map_err(|_| (400, "bad JSON"))
}

fn character_name(row: &Value) -> String {
    let c = row["Character"].as_str().unwrap_or("").trim();
    if c.is_empty() { row["Label"].as_str().unwrap_or("").trim().to_string() } else { c.to_string() }
}

/// Move to VPS: save the rows sent (fleet::import_accounts), manage them here, start them if asked.
async fn add_accounts(web: &Arc<Web>, body: &Value, peer: SocketAddr) -> Result<Value, (u16, String)> {
    let Some(entries) = body["accounts"].as_array() else { return Err((400, "send {\"accounts\": [...]}".into())) };
    let start = body["start"].as_bool().unwrap_or(false);
    let _one = web.edits.lock().await;
    // A character running here is not replaced under itself.
    if let Some(e) = entries.iter().find(|e| e["row"]["Id"].as_str().is_some_and(|id| web.fleet.is_running(id))) {
        return Err((409, format!("{} runs here already", character_name(&e["row"]))));
    }
    let ids = nix_native::fleet::import_accounts(entries).map_err(|e| (400, format!("{e:#}")))?;
    {
        let mut managed = web.ids.write().unwrap();
        for id in &ids {
            if !managed.contains(id) {
                managed.push(id.clone());
            }
        }
    }
    let names: Vec<String> = entries.iter().map(|e| character_name(&e["row"])).collect();
    println!("{} web {peer}: added {} account(s): {}", nix_native::logfile::iso_now(), ids.len(), names.join(", "));
    for n in &names {
        nix_native::logfile::note(n, &format!("web control ({peer}): added to this fleet"));
    }
    if start {
        queue(web.fleet.clone(), ids.clone(), "start", "web");
    }
    Ok(json!({ "ok": true, "added": ids, "started": start }))
}

/// Bring back: each character leaves the world, then its row, profile and stock go; their texts
/// come back in the answer.
async fn remove_accounts(web: &Arc<Web>, body: &Value, peer: SocketAddr) -> Result<Value, (u16, String)> {
    let Some(list) = body["ids"].as_array() else { return Err((400, "send {\"ids\": [...]}".into())) };
    let ids: Vec<String> = list.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    if ids.is_empty() || ids.len() != list.len() || ids.len() > nix_native::fleet::IMPORT_MAX {
        return Err((400, format!("send 1 to {} account ids", nix_native::fleet::IMPORT_MAX)));
    }
    let _one = web.edits.lock().await;
    let (here, missing): (Vec<String>, Vec<String>) = ids.into_iter().partition(|id| web.has(id));
    let waits = here.iter().map(|id| {
        let fleet = web.fleet.clone();
        let id = id.clone();
        async move { fleet.stop_and_wait(&id, crate::STOP_WAIT).await }
    });
    futures_util::future::join_all(waits).await;
    let (mut removed, mut failed) = (vec![], vec![]);
    for id in &here {
        // A cut session ends a moment after it is aborted.
        for _ in 0..50 {
            if !web.fleet.is_running(id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let files = nix_native::fleet::files_of(id);
        match web.fleet.remove_account(id) {
            Ok(()) => {
                let (name, profile, stock) = files.unwrap_or_default();
                for p in [nix_native::profile::path_for(&name), nix_native::stock::path_for(&name)].into_iter().flatten() {
                    let _ = std::fs::remove_file(p);
                }
                web.ids.write().unwrap().retain(|i| i != id);
                nix_native::logfile::note(&name, &format!("web control ({peer}): removed from this fleet"));
                removed.push(json!({ "id": id, "character": name, "profile": profile, "stock": stock }));
            }
            Err(e) => failed.push(json!({ "id": id, "error": format!("{e:#}") })),
        }
    }
    println!("{} web {peer}: removed {} account(s){}", nix_native::logfile::iso_now(), removed.len(), if failed.is_empty() { String::new() } else { format!(", {} failed", failed.len()) });
    Ok(json!({ "ok": failed.is_empty(), "removed": removed, "missing": missing, "failed": failed }))
}

/// One character's detail for NIX Deck (`/api/account`): its full snapshot row, its bag and pet,
/// and with `chat` its chat (marked read, as the deck's Chat tab does).
fn detail(web: &Web, snap: &Value, id: &str, chat: bool) -> Value {
    let row = snap["accounts"].as_array().into_iter().flatten().find(|a| a["id"] == id).map(|a| nix_native::fleet::remote_row(a, false)).unwrap_or(Value::Null);
    let mut d = json!({ "id": id, "row": row, "inventory": web.fleet.inventory(id) });
    if chat {
        d["chat"] = web.fleet.chat(id, 300);
    }
    d
}

/// `/api/account`'s `skills` (profile_edit::account_skills): the learned skills of the account's own
/// session in the world, kept by the session when they change; empty when the account is not running,
/// between sessions (a reconnect: client.rs clears them when a session ends), before the world has
/// them, or without skill references.
fn account_skills(web: &Web, id: &str) -> Value {
    if !web.fleet.is_running(id) {
        return json!([]);
    }
    match web.fleet.skills(id) {
        Value::Array(learned) => Value::Array(nix_native::profile_edit::account_skills(&learned)),
        _ => json!([]),
    }
}

/// The status file's content, plus gold per hour, the fleet's totals and, with `view`, each
/// character's view and the alert settings (without the webhook), for NIX Deck to compare.
fn status(web: &Web, snap: &Value, view: bool) -> Value {
    let mut s = crate::status_from(snap, &web.ids_now(), web.started, view);
    if view {
        s["alertSettings"] = nix_native::server::alert_view(&web.fleet.alert_settings());
    }
    let (mut gold, mut gph, mut deaths, mut kills) = (0i64, 0f64, 0i64, 0i64);
    for a in s["accounts"].as_array_mut().into_iter().flatten() {
        gold += a["gold"].as_i64().unwrap_or(0);
        gph += a["goldPerHour"].as_f64().unwrap_or(0.0);
        deaths += a["deaths"].as_i64().unwrap_or(0);
        kills += a["stats"]["kills"].as_i64().unwrap_or(0);
    }
    let (earned, hours) = earned(web, &s);
    let fleet_gph = (hours >= 0.25).then(|| (earned as f64 / hours).round());
    let (mut sox, mut moon, mut sun) = (0i64, 0i64, 0i64);
    for a in s["accounts"].as_array().into_iter().flatten() {
        sox += a["stats"]["sox"].as_i64().unwrap_or(0);
        moon += a["stats"]["moon"].as_i64().unwrap_or(0);
        sun += a["stats"]["sun"].as_i64().unwrap_or(0);
    }
    s["totals"] = json!({
        "characters": web.ids.read().unwrap().len(), "gold": gold, "goldPerHour": gph.round(), "deaths": deaths, "kills": kills,
        "earned": earned, "earnedHours": hours, "fleetGoldPerHour": fleet_gph, "sox": sox, "moon": moon, "sun": sun,
    });
    s
}

/// Update the earned-gold readings from a status and return (gold earned, hours measured).
fn earned(web: &Web, s: &Value) -> (i64, f64) {
    let mut e = web.earned.lock().unwrap();
    let now = Instant::now();
    for a in s["accounts"].as_array().into_iter().flatten() {
        // No reading before the character is in the world (gold 0 or none).
        let (Some(id), Some(g)) = (a["id"].as_str(), a["gold"].as_i64().filter(|g| *g > 0)) else { continue };
        e.since.get_or_insert(now);
        let storage = a["goldStorage"] == true;
        let entry = e.gold.entry(id.to_string()).or_insert((g, g));
        if storage && g < entry.1 {
            entry.0 -= entry.1 - g;
        }
        entry.1 = g;
    }
    let total = e.gold.values().map(|(first, last)| last - first).sum();
    (total, e.since.map(|t| now.duration_since(t).as_secs_f64() / 3600.0).unwrap_or(0.0))
}

/// Today's Moon and Sun pickups, newest first, read on from where each log was last read.
fn drops(web: &Web) -> Value {
    use std::io::{Read, Seek, SeekFrom};
    let mut d = web.drops.lock().unwrap();
    let today = nix_native::logfile::iso_now().get(..10).unwrap_or("").to_string();
    if d.day != today {
        *d = Drops { day: today, ..Default::default() };
    }
    for id in &web.ids_now() {
        let Ok(path) = web.fleet.log_path(id) else { continue };
        let name = path.file_stem().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        let from = d.read_to.get(&path).copied().unwrap_or(0);
        let Ok(mut f) = std::fs::File::open(&path) else { continue };
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        if len < from {
            d.read_to.insert(path.clone(), 0);
            continue;
        }
        if len == from || f.seek(SeekFrom::Start(from)).is_err() {
            continue;
        }
        let mut bytes = vec![];
        let _ = (&mut f).take(len - from).read_to_end(&mut bytes);
        // Only whole lines: a line still being written is read next time.
        let Some(end) = bytes.iter().rposition(|b| *b == b'\n') else { continue };
        d.read_to.insert(path.clone(), from + end as u64 + 1);
        for line in String::from_utf8_lossy(&bytes[..end]).lines() {
            let Some(at) = line.find("loot: picked up ") else { continue };
            let rest = &line[at + "loot: picked up ".len()..];
            let Some((item, tier)) = rest.rsplit_once(" (").map(|(i, t)| (i, t.trim_end_matches(')'))) else { continue };
            if tier == "Moon" || tier == "Sun" {
                let time = line.split(' ').next().unwrap_or("").get(..8).unwrap_or("");
                d.rows.push(json!({ "time": time, "character": name, "item": item, "tier": tier.to_lowercase() }));
            }
        }
    }
    let mut rows = d.rows.clone();
    rows.sort_by(|a, b| b["time"].as_str().cmp(&a["time"].as_str()));
    rows.truncate(200);
    let count = |t: &str| d.rows.iter().filter(|r| r["tier"] == t).count();
    json!({ "day": d.day, "moon": count("moon"), "sun": count("sun"), "rows": rows })
}

/// The storage tab's character list: per character, whether its storage was seen, its size and
/// how many Sun, Moon and Star pieces it holds.
fn storages(web: &Web) -> Value {
    let rows: Vec<Value> = web
        .ids_now()
        .iter()
        .filter_map(|id| {
            let (name, doc) = web.fleet.stock_of(id).ok()?;
            let st = &doc["storage"];
            let items = st["items"].as_array();
            let count = |q: &str| items.map(|i| i.iter().filter(|x| x["quality"] == q).count()).unwrap_or(0);
            Some(json!({
                "id": id, "character": name, "seen": items.is_some(),
                "items": items.map(|i| i.len()).unwrap_or(0), "capacity": st["capacity"],
                "sun": count("sun"), "moon": count("moon"), "star": count("star"),
            }))
        })
        .collect();
    json!({ "characters": rows })
}

/// `/icon/item/china/weapon/sword_09.png`: a game item icon from the asset packs.
async fn icon(web: &Web, p: &str) -> (u16, &'static str, Vec<u8>) {
    let Some(path) = p.strip_prefix("/icon/").and_then(|p| p.strip_suffix(".png")) else { return err(404, "not found") };
    let path = path.to_ascii_lowercase();
    if !path.starts_with("item/") || path.contains("..") || !path.bytes().all(|b| b.is_ascii_alphanumeric() || b"_/.-".contains(&b)) {
        return err(404, "not found");
    }
    match web.fleet.item_icon(&path).await {
        Ok(png) => (200, "image/png", png),
        Err(_) => err(404, "no such icon"),
    }
}

/// The last `n` lines of a log (only its last 256 KB are read).
fn tail(path: &PathBuf, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return vec![] };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let from = len.saturating_sub(256 * 1024);
    if f.seek(SeekFrom::Start(from)).is_err() {
        return vec![];
    }
    let mut bytes = vec![];
    let _ = f.read_to_end(&mut bytes);
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<&str> = text.lines().collect();
    if from > 0 && !lines.is_empty() {
        lines.remove(0); // a cut line
    }
    lines[lines.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

/// Run one action on a character or, with `*`, on every character of this runner.
async fn act(web: &Arc<Web>, action: &str, id: &str, peer: SocketAddr) -> Result<Value, (u16, String)> {
    if !["start", "stop", "restart", "deposit"].contains(&action) {
        return Err((400, format!("unknown action {action:?}")));
    }
    let targets: Vec<String> = if id == "*" { web.ids_now() } else if web.has(id) { vec![id.to_string()] } else { return Err((404, "no such character".into())) };
    let accounts = nix_native::fleet::saved_accounts().unwrap_or_default();
    let name_of = |id: &str| accounts.iter().find(|a| a.id == id).map(|a| if a.character.is_empty() { a.label.clone() } else { a.character.clone() }).unwrap_or_else(|| id.to_string());
    let when = nix_native::logfile::iso_now();
    println!("{when} web {peer}: {action} {}", if id == "*" { "all".to_string() } else { name_of(id) });
    for t in &targets {
        nix_native::logfile::note(&name_of(t), &format!("web control ({peer}): {action}"));
    }
    if action == "deposit" {
        return deposit(web, &targets).map_err(|e| (400, format!("{e:#}")));
    }
    let queued = targets.len();
    queue(web.fleet.clone(), targets, action, "web");
    Ok(json!({ "ok": true, "queued": queued }))
}

/// Start, stop or restart these accounts in the background (the web page's and Telegram's
/// actions). Starts go a few seconds apart for the login limiter, as at the runner's start; the
/// caller does not wait for them.
pub(crate) fn queue(fleet: Arc<Fleet>, targets: Vec<String>, action: &str, from: &'static str) {
    let action = action.to_string();
    tokio::spawn(async move {
        if action != "start" {
            let waits = targets.iter().map(|t| {
                let fleet = fleet.clone();
                let t = t.clone();
                async move { fleet.stop_and_wait(&t, crate::STOP_WAIT).await }
            });
            futures_util::future::join_all(waits).await;
        }
        if action == "stop" {
            return;
        }
        if action == "restart" {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let begin = Instant::now();
        for (i, t) in targets.iter().filter(|t| !fleet.is_running(t)).enumerate() {
            tokio::time::sleep_until((begin + Duration::from_secs(crate::start_delay(i))).into()).await;
            if let Err(e) = fleet.start_keeping(t) {
                println!("{from}: could not start {t}: {e:#}");
            }
        }
    });
}

/// "Deposit gold now" (Fleet::deposit_now): each running character's next town trip starts now.
fn deposit(web: &Web, targets: &[String]) -> Result<Value> {
    let asked = web.fleet.deposit_now(targets)?;
    Ok(json!({ "ok": true, "queued": asked.len(), "characters": asked }))
}

const PAGE: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>NIX fleet</title><link rel="stylesheet" href="/app.css"></head>
<body><main>
<header><b>nix fleet</b> <span id="sum"></span><span class="grow"></span>
<form id="login"><label for="token" class="hide">access token</label><input id="token" type="password" autocomplete="off" placeholder="access token (nixdeck web-token)" size="34"><button>use</button></form>
<span id="all"><button data-a="deposit" data-id="*">deposit all</button><button data-a="start" data-id="*">start all</button><button data-a="restart" data-id="*">restart all</button><button data-a="stop" data-id="*" class="bad">stop all</button></span>
</header>
<section><div id="gold"></div><div id="alerts"></div><div id="msg"></div></section>
<nav id="tabs" class="tabs"><button class="tab" data-tab="fleet">fleet</button><button class="tab" data-tab="storage">storage</button><button class="tab" data-tab="drops">drops <span id="dropcount"></span></button></nav>

<div id="tab-fleet">
<nav id="filters"></nav>
<div class="scroll"><table><thead><tr><th>character</th><th>lv</th><th>phase</th><th class="n">gold</th><th class="n">kills</th><th class="n">deaths</th><th class="n">sox</th><th class="n">moon</th><th class="n">sun</th><th>last event</th></tr></thead><tbody id="rows"></tbody></table></div>
<section class="rule"><div><b id="selname">click a character for its log</b> <span id="selinfo"></span></div>
<div id="selbtns" class="btns"></div><pre id="log" hidden></pre></section>
</div>

<div id="tab-storage" hidden>
<div class="split">
<div class="list"><div class="dim">character · items · sun/moon</div><div id="chars"></div></div>
<div class="half"><div class="row"><b id="storename">pick a character</b> <span id="storesum" class="dim"></span><span class="grow"></span><span id="tiers"></span></div>
<div id="grid"></div><div id="lines"></div></div>
</div>
</div>

<div id="tab-drops" hidden>
<div id="dropsum"></div>
<div class="scroll"><table><thead><tr class="dim"><th>time</th><th>character</th><th>tier</th><th>item</th></tr></thead><tbody id="drops"></tbody></table></div>
</div>
</main><script src="/app.js"></script></body></html>
"#;

const STYLE: &str = r#":root{--bg:#111;--fg:#d8d8d8;--dim:#9a9a9a;--line:#d8d8d8;--soft:#1a1a1a;--hover:#1e1e1e;--sel:#3a3214;--link:#7fb2f0;--bad:#ff7a7a;--warn:#e6b450;--sun:#f2c66d;--moon:#b9a6f5;--star:#7fb2f0;--blue:#6fcf97}
body{margin:0;background:var(--bg);color:var(--fg);font:13px/1.5 ui-monospace,"DejaVu Sans Mono",Menlo,Consolas,monospace}
main{max-width:1180px;margin:0 auto;padding:16px;box-sizing:border-box;display:flex;flex-direction:column;gap:16px}
header{display:flex;flex-wrap:wrap;gap:6px 16px;align-items:baseline;border-bottom:1px solid var(--line);padding-bottom:8px}
[hidden]{display:none!important}.grow{flex:1 1 0}.hide{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0)}.dim{color:var(--dim)}
button{font:inherit;cursor:pointer;padding:2px 8px;border:1px solid var(--line);background:var(--bg);color:var(--fg);margin-right:4px}
button.bad{color:var(--bad)}button.link{border:0;padding:0;background:transparent;color:var(--link);margin-right:12px}button.link.on{color:var(--fg);font-weight:700;text-decoration:underline}
.tabs{display:flex;gap:0;border-bottom:1px solid var(--line)}.tab{border:1px solid transparent;border-bottom:0;margin:0 4px -1px 0;padding:4px 14px;color:var(--link)}
.tab.on{border-color:var(--line);background:var(--bg);color:var(--fg);font-weight:700}
input{font:inherit;background:var(--soft);color:var(--fg);border:1px solid #444;padding:2px 6px}
#msg{color:var(--bad);min-height:1.2em}.bang{color:var(--bad)}.what{color:var(--warn)}.note{color:var(--dim)}
.scroll{overflow-x:auto}table{border-collapse:collapse;width:100%}th{text-align:left;padding:2px 12px 2px 0;border-bottom:1px solid var(--line)}
td{padding:1px 12px 1px 0;white-space:nowrap}th.n,td.n{text-align:right}td.ev{overflow:hidden;text-overflow:ellipsis;max-width:300px}
tr.dim th{color:var(--dim);font-weight:400;border-bottom:0}#rows tr{cursor:pointer}#rows tr:hover{background:var(--hover)}#rows tr.sel{background:var(--sel)}
.p-failed{color:var(--bad);font-weight:700}.p-parked{color:var(--warn);font-weight:700}.p-other{color:var(--dim)}
#tab-fleet{display:flex;flex-direction:column;gap:16px}#filters{display:flex;flex-wrap:wrap}
.rule{border-top:1px solid var(--line);padding-top:8px}.split{display:flex;flex-wrap:wrap;gap:16px 24px;align-items:flex-start}.half{flex:1 1 440px;min-width:0}.row{display:flex;flex-wrap:wrap;gap:4px 12px;align-items:baseline}
.list{flex:0 1 260px;min-width:220px;max-height:75vh;overflow:auto}
.ch{display:flex;width:100%;gap:8px;border:0;margin:0;padding:2px 6px;text-align:left;background:transparent}.ch:hover{background:var(--hover)}.ch.on{background:var(--sel)}
.ch .nm{flex:1 1 auto;overflow:hidden;text-overflow:ellipsis}.ch.unseen{color:var(--dim)}
.btns{margin-top:6px}pre{margin:8px 0 0;font:inherit;background:var(--soft);padding:8px;max-height:360px;overflow:auto;white-space:pre-wrap}
#grid{display:grid;grid-template-columns:repeat(auto-fill,40px);gap:4px;margin-top:8px}
.slot{position:relative;width:40px;height:40px;box-sizing:border-box;border:1px solid #333;background:var(--soft);display:flex;align-items:center;justify-content:center}
.slot img{width:32px;height:32px}.slot span{position:absolute;right:1px;bottom:-2px;font-size:10px;color:#fff;text-shadow:0 0 2px #000}
.q-sun{border-color:var(--sun)}.q-moon{border-color:var(--moon)}.q-star{border-color:var(--star)}.q-magic{border-color:var(--blue)}
.t-sun{color:var(--sun)}.t-moon{color:var(--moon)}.t-star{color:var(--star)}#lines{margin-top:8px}
"#;

const SCRIPT: &str = r##""use strict";
const $ = id => document.getElementById(id);
const remember = (k, v) => { try { sessionStorage.setItem(k, v); } catch (e) {} };
const recall = k => { try { return sessionStorage.getItem(k) || ""; } catch (e) { return ""; } };
let token = recall("nixToken"), tab = recall("nixTab") || "fleet", status = null, filter = "all", selected = "", storeId = "", tier = "all", store = null;
const fmt = n => n == null ? "–" : Math.round(n).toLocaleString("en-US");
const short = n => n == null ? "–" : Math.abs(n) >= 1e9 ? (n / 1e9).toFixed(2) + "B" : Math.abs(n) >= 1e6 ? (n / 1e6).toFixed(1) + "M" : fmt(n);
const say = t => { $("msg").textContent = t || ""; };
function el(tag, text, cls) { const e = document.createElement(tag); if (text != null) e.textContent = text; if (cls) e.className = cls; return e; }
async function api(path, body) {
  const opt = { headers: { "X-Nixdeck-Token": token }, cache: "no-store" };
  if (body) { opt.method = "POST"; opt.headers["Content-Type"] = "application/json"; opt.body = JSON.stringify(body); }
  const r = await fetch(path, opt);
  const j = await r.json().catch(() => ({ error: "HTTP " + r.status }));
  if (!r.ok) throw new Error(j.error || ("HTTP " + r.status));
  return j;
}
const kind = p => p === "hunting" ? "hunting" : p === "failed" ? "failed" : p === "parked" ? "parked" : "other";
const nameOf = a => (a.character || a.label || a.id) + "";
function showTab(t) {
  tab = t; remember("nixTab", t);
  for (const b of document.querySelectorAll(".tab")) b.classList.toggle("on", b.dataset.tab === t);
  for (const k of ["fleet", "storage", "drops"]) $("tab-" + k).hidden = k !== t;
  if (t === "storage") loadChars().catch(e => say(e.message));
  if (t === "drops") drops().catch(e => say(e.message));
}
function header(s) {
  const t = s.totals || {}, up = s.uptimeS || 0;
  const gph = t.fleetGoldPerHour == null ? "gold/h after 15 min" : short(t.fleetGoldPerHour) + "/h";
  $("sum").textContent = `${s.inWorld ?? 0}/${t.characters ?? 0} in world · ${gph} · earned ${short(t.earned)} · deaths ${t.deaths ?? 0} · sox ${t.sox ?? 0} (moon ${t.moon ?? 0}, sun ${t.sun ?? 0}) · ${s.memory?.workingSetMB ?? "?"} MB · up ${Math.floor(up / 3600)}h${String(Math.floor(up / 60) % 60).padStart(2, "0")}m`;
  $("dropcount").textContent = (t.moon || t.sun) ? `(${(t.sun || 0) + (t.moon || 0)})` : "";
  const g = s.goldStorage || {};
  const st = (s.accounts || []).find(a => a.goldStorage);
  $("gold").textContent = g.on ? `storage ${g.storage}: ${st ? fmt(st.gold) : "–"} · trigger ${fmt(g.trigger)} · keep ${fmt(g.keep)}` + (g.warning ? ` · ${g.warning}` : "") : "gold storage off";
  const al = $("alerts"); al.textContent = "";
  if (s.update && / is out/.test(s.update)) { const d = el("div"); d.append(el("span", "^", "what"), " nix-fleet " + s.update); al.append(d); }
  for (const a of s.accounts || []) {
    const k = kind(a.phase);
    if (k !== "failed" && k !== "parked") continue;
    const d = el("div");
    d.append(el("span", k === "failed" ? "!" : "?", k === "failed" ? "bang" : "what"), " " + nameOf(a) + ": " + k + " · " + (a.error || (typeof a.lastEvent === "string" ? a.lastEvent : "") || "see its log"));
    al.append(d);
  }
}
function filters(s) {
  const n = { all: 0, hunting: 0, other: 0, parked: 0, failed: 0 };
  for (const a of s.accounts || []) { n.all++; n[kind(a.phase)]++; }
  const nav = $("filters"); nav.textContent = "";
  for (const [k, label] of [["all", "all"], ["hunting", "hunting"], ["other", "moving/town"], ["parked", "parked"], ["failed", "failed"]]) {
    const b = el("button", `[${label} ${n[k]}]`, "link" + (k === filter ? " on" : ""));
    b.dataset.f = k; nav.append(b);
  }
}
function rows(s) {
  const tb = $("rows"); tb.textContent = "";
  for (const a of s.accounts || []) {
    if (filter !== "all" && kind(a.phase) !== filter) continue;
    const st = a.stats || {}, tr = el("tr", null, a.id === selected ? "sel" : "");
    tr.dataset.id = a.id;
    tr.append(el("td", nameOf(a) + (a.goldStorage ? " (storage)" : "")), el("td", a.level ?? "–"), el("td", a.phase || "", "p-" + kind(a.phase)),
      el("td", fmt(a.gold), "n"), el("td", fmt(st.kills), "n"), el("td", a.deaths ?? 0, "n"), el("td", st.sox ?? 0, "n"), el("td", st.moon ?? 0, "n t-moon"), el("td", st.sun ?? 0, "n t-sun"),
      el("td", typeof a.lastEvent === "string" ? a.lastEvent : (a.error || ""), "ev"));
    tb.append(tr);
  }
}
async function drops() {
  const d = await api("/api/drops");
  $("dropsum").textContent = `today: sun ${d.sun} · moon ${d.moon} · stars are sold in town`;
  const tb = $("drops"); tb.textContent = "";
  if (!d.rows.length) { const tr = el("tr"); const td = el("td", "no Moon or Sun picked up yet today", "note"); td.colSpan = 4; tr.append(td); tb.append(tr); }
  for (const r of d.rows) { const tr = el("tr"); tr.append(el("td", r.time), el("td", r.character), el("td", r.tier, "t-" + r.tier), el("td", r.item)); tb.append(tr); }
}
async function showSelected(scroll) {
  const a = (status?.accounts || []).find(x => x.id === selected);
  if (!a) return;
  $("selname").textContent = nameOf(a);
  $("selinfo").textContent = `lv ${a.level ?? "–"} · ${a.phase || ""} · gold ${fmt(a.gold)} · deaths ${a.deaths ?? 0}`;
  const btns = $("selbtns");
  if (btns.dataset.id !== a.id) {
    btns.textContent = ""; btns.dataset.id = a.id;
    for (const [act, cls] of [["deposit"], ["restart"], ["stop", "bad"]]) { const b = el("button", act, cls); b.dataset.a = act; b.dataset.id = a.id; btns.append(b); }
    const s = el("button", "storage"); s.dataset.store = a.id; btns.append(s);
  }
  const j = await api("/api/log?id=" + encodeURIComponent(a.id) + "&lines=200");
  const pre = $("log"), atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 4;
  pre.hidden = false;
  const ev = (j.lines || []).filter(l => / [ES] /.test(l.slice(0, 16))).slice(-80);
  pre.textContent = ev.join("\n") || (j.note || "no log today");
  if (scroll || atEnd) pre.scrollTop = pre.scrollHeight;
}
async function loadChars() {
  const j = await api("/api/storages");
  const list = $("chars"); list.textContent = "";
  const seen = j.characters.filter(c => c.seen).sort((a, b) => (b.sun * 100 + b.moon) - (a.sun * 100 + a.moon) || a.character.localeCompare(b.character));
  const unseen = j.characters.filter(c => !c.seen).sort((a, b) => a.character.localeCompare(b.character));
  for (const c of [...seen, ...unseen]) {
    const b = el("button", null, "ch" + (c.id === storeId ? " on" : "") + (c.seen ? "" : " unseen"));
    b.dataset.store = c.id;
    b.append(el("span", c.character, "nm"));
    if (c.seen) { b.append(el("span", String(c.items), "dim"), el("span", String(c.sun), "t-sun"), el("span", String(c.moon), "t-moon")); } else b.append(el("span", "not seen", "dim"));
    list.append(b);
  }
  if (!storeId && seen.length) await openStore(seen[0].id);
}
async function openStore(id) {
  storeId = id; tier = "all";
  for (const b of document.querySelectorAll("#chars .ch")) b.classList.toggle("on", b.dataset.store === id);
  store = await api("/api/storage?id=" + encodeURIComponent(id));
  drawStore();
}
function drawStore() {
  const grid = $("grid"), lines = $("lines"), tiers = $("tiers");
  grid.textContent = ""; lines.textContent = ""; tiers.textContent = "";
  $("storename").textContent = "storage · " + (store?.character || "");
  const s = store?.storage;
  if (!s || !Array.isArray(s.items)) { $("storesum").textContent = ""; lines.append(el("div", "storage not seen yet: it is recorded on this character's next visit to the storage NPC", "note")); return; }
  const items = s.items, count = q => items.filter(i => i.quality === q).length;
  $("storesum").textContent = `${items.length}/${s.capacity ?? "?"} slots · gold ${fmt(Number(s.gold || 0))}`;
  for (const [k, label] of [["all", "all " + items.length], ["sun", "sun " + count("sun")], ["moon", "moon " + count("moon")], ["star", "star " + count("star")]]) {
    const b = el("button", `[${label}]`, "link" + (k === tier ? " on" : "")); b.dataset.t = k; tiers.append(b);
  }
  for (const i of items) {
    if (tier !== "all" && i.quality !== tier) continue;
    const d = el("div", null, "slot" + (i.quality ? " q-" + i.quality : ""));
    d.title = `${i.name}${i.plus ? " +" + i.plus : ""}${i.quantity > 1 ? " ×" + i.quantity : ""}${i.quality ? " (" + i.quality + ")" : ""} · slot ${i.slot}`;
    if (i.icon) { const img = el("img"); img.alt = ""; img.loading = "lazy"; img.src = "/icon/" + i.icon.replace(/\\/g, "/").replace(/\.ddj$/i, "").toLowerCase() + ".png"; img.onerror = () => img.remove(); d.append(img); }
    const badge = i.quantity > 1 ? String(i.quantity) : (i.plus ? "+" + i.plus : "");
    if (badge) d.append(el("span", badge));
    grid.append(d);
    if (i.quality === "sun" || i.quality === "moon") { const ln = el("div"); ln.append(el("span", i.quality.padEnd(4), "t-" + i.quality), ` ${i.name}${i.plus ? " +" + i.plus : ""} · slot ${i.slot}`); lines.append(ln); }
  }
}
async function refresh() {
  if (!token) { say("Enter the access token (nixdeck web-token on the VPS)."); return; }
  try {
    status = await api("/api/status");
    $("login").hidden = true;
    header(status); filters(status); rows(status);
    if (tab === "fleet" && selected) await showSelected(false);
    if (tab === "drops") await drops();
    say("");
  } catch (e) { say(e.message); if (/token/.test(e.message)) $("login").hidden = false; }
}
document.addEventListener("click", async e => {
  try {
    const tb = e.target.closest("button[data-tab]"); if (tb) { showTab(tb.dataset.tab); return; }
    const f = e.target.closest("button[data-f]"); if (f) { filter = f.dataset.f; filters(status); rows(status); return; }
    const t = e.target.closest("button[data-t]"); if (t) { tier = t.dataset.t; drawStore(); return; }
    const sb = e.target.closest("button[data-store]"); if (sb) { if (tab !== "storage") { storeId = sb.dataset.store; showTab("storage"); } await openStore(sb.dataset.store); return; }
    const b = e.target.closest("button[data-a]");
    if (b) {
      const { a, id } = b.dataset;
      if (id === "*" && !confirm(`${a} every character?`)) return;
      const r = await api("/api/action", { action: a, id }); say(`${a}: ${r.queued ?? ""} queued`); setTimeout(refresh, 1500);
      return;
    }
    const tr = e.target.closest("#rows tr");
    if (tr) { selected = tr.dataset.id; rows(status); await showSelected(true); }
  } catch (err) { say(err.message); }
});
$("login").addEventListener("submit", e => { e.preventDefault(); token = $("token").value.trim(); remember("nixToken", token); $("token").value = ""; refresh(); });
showTab(tab);
refresh(); setInterval(refresh, 5000);
"##;
