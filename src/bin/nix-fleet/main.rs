//! nix-fleet: NIX Deck's characters without the deck, for a Linux service (or any console).
//!
//!   nix-fleet run    [--data <dir>] [--out <dir>] [--api <url>] [--only <label>]... [--skip <label>]... [--dry-run]
//!   nix-fleet status [--data <dir>] [--json]
//!   nix-fleet update                 the latest release now (updater.rs; `run` also updates by itself)
//!   nix-fleet version
//!   nix-fleet call <GET|POST> <path> [--data <dir>]   one call of the running fleet's control page API
//!   ... run --web 127.0.0.1:8080    also serve the control page (web.rs) on that loopback address
//!   ... run --paused                 start nobody (Start on the control page does)
//!
//! `run` starts every saved account of the data folder (accounts.json, headless/profiles,
//! settings.json) hunting with its bot profile, exactly as the deck's Start does (fleet.rs), a few
//! seconds apart for the login limiter. Sessions reconnect by themselves (client.rs); alerts
//! and the watchdog run every 5 s as in the deck. SIGTERM or Ctrl+C takes every character out of
//! the world (character select) before the process ends.
//!
//! Every 5 s it writes `<data>/status.json`: per character its phase, level, gold and last bot
//! event. `status` prints it as a table.
//!
//! The data folder is `--data`, else NIXDECK_DATA_DIR, else /var/lib/nixdeck (Unix) or
//! %LOCALAPPDATA%\NixDeck. Logs and caches go to `--out`, else NIXDECK_OUT_DIR, else `<data>/out`.
//! Log folders older than NIXDECK_LOG_DAYS days (default 7, at least 2) are removed at start and daily.
//! On Unix accounts.json holds plain logins (nix-export), so it must be readable by its owner only.
//!
//! Files in the data folder:
//!   accounts.json, settings.json (alerts), gold-storage.json, headless/profiles   the deck's own
//!   status.json        written every 5 s (`nix-fleet status` reads it)
//!   web-token          the control page's access token (`--web`; made when missing, mode 600)
//!   web-addr           the control page's address (`--web`), for `nix-fleet call`
//!   telegram-token     a Telegram bot token from @BotFather (mode 600). Absent or empty: no bot.
//!   telegram-owner     the paired owner's chat id (written at pairing, mode 600; `/unpair` removes it)
//!
//! `call` (NIX Deck's Move to VPS runs it over SSH, server.rs): a POST body is read from stdin,
//! the token from `<data>/web-token`, so neither is ever on a command line; the answer goes to
//! stdout, an error to stderr with exit code 1.
//!
//! With `--web`, the fleet runs with no account too (a server set up by NIX Deck, waiting for
//! Move to VPS); accounts added or removed through the API start and stop without the others.
//!
//! Telegram (telegram.rs): outbound only (getUpdates long poll, no port). Without an owner a
//! six-digit code is printed at start and in `nix-fleet status`; send `/pair <code>` to the bot
//! from your own private chat. The owner then gets the same alerts as Discord (same per-kind
//! switches) and can send /status /gold /deposit /restart /stop /start /help; other chats are ignored.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

mod telegram;
mod updater;
mod web;

use anyhow::{bail, Context, Result};
use nix_native::fleet::{self, Fleet};
use serde_json::{json, Value};

const DEFAULT_API: &str = "https://opensro.online/api";
/// The accounts this runner manages: its `--only` / `--skip` choice at start, then the ones the
/// control page API adds or removes.
pub(crate) type Ids = Arc<RwLock<Vec<String>>>;

pub(crate) fn ids_now(ids: &Ids) -> Vec<String> {
    ids.read().unwrap().clone()
}

/// How long the characters get to leave the world on SIGTERM before they are cut.
pub(crate) const STOP_WAIT: Duration = Duration::from_secs(40);

struct Opts {
    data: PathBuf,
    api: String,
    only: Vec<String>,
    skip: Vec<String>,
    dry_run: bool,
    /// Start nobody: the control page's Start buttons do (`--paused`).
    paused: bool,
    json: bool,
    /// The control page's address (`--web`), loopback unless `--web-public`.
    web: Option<std::net::SocketAddr>,
    web_public: bool,
}

/// mimalloc on Linux: glibc kept freed memory a long-running fleet never got back (malloc_trim
/// once a minute could not return pages that still held a few small blocks). Counted, so
/// status.json reports the heap in use on every system.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[global_allocator]
static ALLOC: nix_native::sys::Counting<mimalloc::MiMalloc> = nix_native::sys::Counting(mimalloc::MiMalloc);
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
#[global_allocator]
static ALLOC: nix_native::sys::Counting<std::alloc::System> = nix_native::sys::Counting(std::alloc::System);

fn main() {
    nix_native::sys::limit_arenas();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_default();
    let opts = match parse(&args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("nix-fleet: {e:#}");
            std::process::exit(2);
        }
    };
    let result = match cmd.as_str() {
        "run" => tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(Into::into).and_then(|rt| rt.block_on(run(opts))),
        "status" => status(&opts),
        "call" => call(&opts, &args),
        "update" => tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(Into::into).and_then(|rt| rt.block_on(updater::update_now())),
        "version" | "--version" => {
            println!("nix-fleet {}", nix_native::update::current());
            return;
        }
        _ => {
            println!("nix-fleet run [--data <dir>] [--out <dir>] [--api <url>] [--only <label>]... [--skip <label>]... [--dry-run] [--web 127.0.0.1:8080]");
            println!("nix-fleet status [--data <dir>] [--json]");
            println!("nix-fleet update     the latest release now");
            println!("nix-fleet version");
            println!("nix-fleet call <GET|POST> <path> [--data <dir>]   (a POST body on stdin)");
            return;
        }
    };
    if let Err(e) = result {
        eprintln!("nix-fleet: {e:#}");
        std::process::exit(1);
    }
}

/// Options; the data and out folders are set in the environment here, before any thread starts,
/// because the library reads them from there (NIXDECK_DATA_DIR, NIXDECK_OUT_DIR).
fn parse(args: &[String]) -> Result<Opts> {
    let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let many = |name: &str| args.windows(2).filter(|w| w[0] == name).map(|w| w[1].trim().to_lowercase()).collect::<Vec<_>>();
    let data = match opt("--data") {
        Some(d) => PathBuf::from(d),
        None => match std::env::var_os("NIXDECK_DATA_DIR").filter(|d| !d.is_empty()) {
            Some(d) => PathBuf::from(d),
            None if cfg!(unix) => PathBuf::from("/var/lib/nixdeck"),
            None => nix_native::paths::data_dir().context("no data folder: pass --data <dir>")?,
        },
    };
    let out = match opt("--out") {
        Some(o) => PathBuf::from(o),
        None => std::env::var_os("NIXDECK_OUT_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).unwrap_or_else(|| data.join("out")),
    };
    let web = match opt("--web") {
        Some(a) => Some(a.parse::<std::net::SocketAddr>().with_context(|| format!("--web {a}: give an address like 127.0.0.1:8080"))?),
        None => None,
    };
    let web_public = args.iter().any(|a| a == "--web-public");
    if let Some(a) = web {
        if !a.ip().is_loopback() && !web_public {
            bail!("--web {a}: not a loopback address. Bind 127.0.0.1 and use an SSH tunnel (--web-public overrides; not recommended)");
        }
    }
    std::env::set_var("NIXDECK_DATA_DIR", &data);
    std::env::set_var("NIXDECK_OUT_DIR", &out);
    Ok(Opts {
        data,
        api: opt("--api").unwrap_or_else(|| DEFAULT_API.into()),
        only: many("--only"),
        skip: many("--skip"),
        dry_run: args.iter().any(|a| a == "--dry-run"),
        paused: args.iter().any(|a| a == "--paused"),
        json: args.iter().any(|a| a == "--json"),
        web,
        web_public,
    })
}

/// On Unix, accounts.json holds plain logins: refuse it when others may read it.
pub(crate) fn check_private(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).with_context(|| path.display().to_string())?.permissions().mode();
        if mode & 0o077 != 0 {
            bail!("{} may be read by other users (mode {:o}): run `chmod 600 {}`", path.display(), mode & 0o777, path.display());
        }
    }
    let _ = path;
    Ok(())
}

/// The login limiter allows a burst of 10 per IP, then one per 6 s (as the probe starts them).
pub(crate) fn start_delay(i: usize) -> u64 {
    if i < 8 {
        i as u64
    } else {
        8 + (i as u64 - 8) * 7
    }
}

async fn run(o: Opts) -> Result<()> {
    let accounts_file = fleet::accounts_path()?;
    // A server set up by NIX Deck starts with no account: Move to VPS adds them.
    if o.web.is_some() && !accounts_file.exists() {
        std::fs::create_dir_all(&o.data).with_context(|| o.data.display().to_string())?;
        nix_native::sys::write_private(&accounts_file, b"[]\n").with_context(|| accounts_file.display().to_string())?;
    }
    check_private(&accounts_file)?;
    let all = fleet::saved_accounts()?;
    let mut chosen = vec![];
    for a in &all {
        let key = a.label.trim().to_lowercase();
        if (!o.only.is_empty() && !o.only.contains(&key)) || o.skip.contains(&key) {
            continue;
        }
        if !a.has_login {
            println!("skip {}: no saved login", a.label);
            continue;
        }
        // The login must be readable here (a DPAPI value means it was not exported).
        if let Err(e) = fleet::login_for(a, &o.api) {
            println!("skip {}: {e:#}", a.label);
            continue;
        }
        chosen.push(a.clone());
    }
    println!(
        "nix-fleet: {} of {} account(s) from {} · logs in {}",
        chosen.len(),
        all.len(),
        accounts_file.display(),
        nix_native::logfile::root().display()
    );
    if chosen.is_empty() {
        if o.web.is_none() {
            bail!("no account to start");
        }
        println!("no account yet: waiting for accounts from the control page API (NIX Deck's Move to VPS)");
    }
    let status_file = o.data.join("status.json");
    let gold = nix_native::exchange::load();
    if gold.on() {
        let here = chosen.iter().any(|a| gold.is_storage(if a.character.is_empty() { &a.label } else { &a.character }));
        if here {
            println!("gold storage: {} runs here (trigger {}, keep {})", gold.storage, gold.trigger, gold.keep);
        } else {
            println!("WARNING: {}", storage_warning(&gold.storage));
        }
    }

    if o.dry_run {
        let rows: Vec<Value> = chosen
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let character = if a.character.is_empty() { &a.label } else { &a.character };
                let profile = nix_native::profile::path_for(character).is_some_and(|p| p.exists());
                println!("  would start {:16} {:16} after {:3} s · profile {}", a.label, character, start_delay(i), if profile { "found" } else { "missing (defaults)" });
                json!({ "label": a.label, "character": character, "phase": "dry-run", "startAfterS": start_delay(i), "profile": profile })
            })
            .collect();
        write_status(&status_file, &json!({ "updatedAt": nix_native::logfile::iso_now(), "dryRun": true, "pid": std::process::id(), "accounts": rows }))?;
        if o.web.is_some() {
            web::load_or_make_token(&o.data.join("web-token"))?;
            println!("dry run: the web token is in {}", o.data.join("web-token").display());
        }
        println!("dry run: nothing was started · {}", status_file.display());
        return Ok(());
    }

    let fleet = Arc::new(Fleet::new(&o.api)?);
    if let Some(e) = &fleet.snapshot()["dataError"].as_str() {
        bail!("the data folder cannot be written: {e}");
    }
    let started = Instant::now();
    let ids: Ids = Arc::new(RwLock::new(chosen.iter().map(|a| a.id.clone()).collect()));
    let starter = {
        let (fleet, chosen) = (fleet.clone(), if o.paused { vec![] } else { chosen.clone() });
        if o.paused {
            println!("paused: nobody starts until asked");
        }
        tokio::spawn(async move {
            for (i, a) in chosen.iter().enumerate() {
                let at = started + Duration::from_secs(start_delay(i));
                tokio::time::sleep_until(at.into()).await;
                match fleet.start(&a.id, false) {
                    Ok(()) => println!("started {}", a.label),
                    Err(e) => println!("could not start {}: {e:#}", a.label),
                }
            }
        })
    };

    let web_task = match o.web {
        Some(addr) => {
            let token = web::load_or_make_token(&o.data.join("web-token"))?;
            let w = Arc::new(web::Web::new(fleet.clone(), ids.clone(), started, &token));
            drop(token);
            // For `nix-fleet call` on this host.
            let addr_file = o.data.join("web-addr");
            if let Err(e) = std::fs::write(&addr_file, addr.to_string()) {
                eprintln!("web: {} not written: {e}", addr_file.display());
            }
            let public = o.web_public;
            Some(tokio::spawn(async move {
                // The bots keep running when the page cannot be served.
                if let Err(e) = web::serve(w, addr, public).await {
                    eprintln!("web: {e:#}");
                }
            }))
        }
        None => None,
    };
    // The bots keep running when the Telegram bot cannot start.
    let telegram_task = telegram::start(fleet.clone(), ids.clone(), started, &o.data).unwrap_or_else(|e| {
        eprintln!("telegram: off: {e:#}");
        None
    });
    let (update_task, mut update_rx) = match updater::start(fleet.clone(), ids.clone(), &o.data) {
        Some((t, rx)) => (Some(t), Some(rx)),
        None => (None, None),
    };
    let mut restart = false;
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut ticks = 0u64;
    let stop_reason = loop {
        tokio::select! {
            Some(v) = async { match update_rx.as_mut() { Some(rx) => rx.recv().await, None => std::future::pending().await } } => {
                restart = true;
                break if v.is_empty() { "update" } else { "update installed" };
            }
            _ = tick.tick() => {
                fleet.watch();
                // Once a minute, freed memory goes back to the system (sys.rs trim_memory).
                ticks += 1;
                if ticks % 12 == 0 {
                    tokio::task::spawn_blocking(nix_native::sys::trim_memory);
                }
                if let Err(e) = write_status(&status_file, &status_of(&fleet, &ids_now(&ids), started)) {
                    eprintln!("status not written: {e:#}");
                }
            }
            why = shutdown() => break why,
        }
    };
    println!("{stop_reason}: taking every character out of the world");
    starter.abort();
    if let Some(w) = web_task {
        w.abort();
    }
    if let Some(t) = telegram_task {
        t.abort();
    }
    if let Some(t) = update_task {
        t.abort();
    }
    let waits = ids_now(&ids).into_iter().map(|id| {
        let fleet = fleet.clone();
        async move { fleet.stop_and_wait(&id, STOP_WAIT).await }
    });
    let clean = futures_util::future::join_all(waits).await;
    let cut = clean.iter().filter(|c| !**c).count();
    let mut last = status_of(&fleet, &ids_now(&ids), started);
    last["stopped"] = json!(true);
    let _ = write_status(&status_file, &last);
    println!("stopped: {} left the world, {cut} cut", clean.len() - cut);
    if restart {
        println!("starting the new version");
        updater::restart()?;
    }
    Ok(())
}

/// `nix-fleet call METHOD PATH`: one request to this host's running fleet (its `web-addr`),
/// with the token of its data folder and, for a POST, the body from stdin. The answer's body goes
/// to stdout; a refusal is an error with the API's reason.
fn call(o: &Opts, args: &[String]) -> Result<()> {
    use std::io::{Read, Write};
    let (Some(method), Some(path)) = (args.get(1), args.get(2)) else { bail!("call <GET|POST> <path>") };
    if !matches!(method.as_str(), "GET" | "POST") || !path.starts_with("/api/") || path.bytes().any(|b| b <= b' ' || b >= 0x7f) {
        bail!("call <GET|POST> /api/...");
    }
    let addr_file = o.data.join("web-addr");
    let addr = std::fs::read_to_string(&addr_file).with_context(|| format!("{} (is nix-fleet running with --web?)", addr_file.display()))?;
    let addr: std::net::SocketAddr = addr.trim().parse().with_context(|| format!("{}: not an address", addr_file.display()))?;
    if !addr.ip().is_loopback() {
        bail!("{}: the control page is not on this host's loopback", addr_file.display());
    }
    let token = std::fs::read_to_string(o.data.join("web-token")).context("the web-token file (is nix-fleet running with --web?)")?;
    let mut body = Vec::new();
    if method == "POST" {
        std::io::stdin().take(64 << 20).read_to_end(&mut body)?;
    }
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).with_context(|| format!("nix-fleet does not answer on {addr} (is the service running?)"))?;
    s.set_read_timeout(Some(Duration::from_secs(180)))?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nX-Nixdeck-Token: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        token.trim(),
        body.len()
    );
    drop(token);
    s.write_all(head.as_bytes())?;
    s.write_all(&body)?;
    let mut out = Vec::new();
    s.read_to_end(&mut out)?;
    let text = String::from_utf8_lossy(&out);
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let code: u16 = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if code != 200 {
        let why = serde_json::from_str::<Value>(body).ok().and_then(|v| v["error"].as_str().map(String::from)).unwrap_or_else(|| body.chars().take(200).collect());
        bail!("{why} ({code})");
    }
    println!("{body}");
    Ok(())
}

/// SIGTERM (systemd stop), SIGINT or Ctrl+C.
async fn shutdown() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = term.recv() => "SIGTERM",
            _ = tokio::signal::ctrl_c() => "SIGINT",
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "Ctrl+C"
    }
}

/// status.json: the deck's snapshot, cut to what a check over SSH needs.
pub(crate) fn status_of(fleet: &Fleet, ids: &[String], started: Instant) -> Value {
    status_from(&fleet.snapshot(), ids, started, false)
}

/// status_of from a snapshot taken already. `with_view` (NIX Deck's `/api/status?view=1`, not the
/// file) adds each character's `view`: its snapshot row as NIX Deck shows it (fleet::remote_row),
/// so a character moved to this server shows there as it did at home.
pub(crate) fn status_from(snap: &Value, ids: &[String], started: Instant, with_view: bool) -> Value {
    let gold = nix_native::exchange::load();
    let rows: Vec<Value> = snap["accounts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["id"].as_str().is_some_and(|id| ids.iter().any(|i| i == id)))
        .map(|a| {
            let me = &a["me"];
            let bot = &a["bot"];
            let status = bot["status"].as_str().unwrap_or("");
            let ms = a["stats"]["ms"].as_f64().unwrap_or(0.0);
            let name = me["name"].as_str().filter(|n| !n.is_empty()).or(a["character"].as_str().filter(|n| !n.is_empty())).or(a["label"].as_str()).unwrap_or("");
            let storage = gold.is_storage(name);
            let gold_per_hour = if ms >= 60_000.0 { a["stats"]["gold"].as_f64().map(|g| (g / (ms / 3_600_000.0)).round()) } else { None };
            let mut row = json!({
                "id": a["id"],
                "label": a["label"],
                "character": me["name"].as_str().filter(|n| !n.is_empty()).or(a["character"].as_str()),
                "phase": if storage && a["running"] == true && a["phase"] == "world" { "gold storage".to_string() } else { phase_of(a) },
                "goldStorage": storage,
                "level": me["level"],
                "gold": me["gold"],
                "hp": me["hp"],
                "region": me["region"],
                "bot": status,
                "lastEvent": bot["events"].as_array().and_then(|e| e.last()).cloned().unwrap_or(Value::Null),
                // lastEvent's stamp counts from the bot's start; this is how long ago it happened.
                "lastEventAgeS": bot["lastEventAgeS"],
                "error": a["error"],
                "uptimeS": a["uptimeS"],
                "reconnects": a["reconnects"],
                "deaths": a["deaths"],
                "pingMs": a["pingMs"],
                "stats": a["stats"],
                "goldPerHour": gold_per_hour,
            });
            if with_view {
                row["view"] = fleet::remote_row(a, true);
            }
            row
        })
        .collect();
    json!({
        "updatedAt": nix_native::logfile::iso_now(),
        "pid": std::process::id(),
        "uptimeS": started.elapsed().as_secs(),
        "inWorld": snap["inWorld"],
        "memory": snap["memory"],
        "telegram": telegram::status_line(),
        "protocol": nix_native::client::protocol_note(),
        "version": nix_native::update::current(),
        "update": updater::status_line(),
        "goldStorage": gold_storage_status(&gold, &rows),
        "accounts": rows,
    })
}

/// Gold storage (exchange.rs): the settings, and whether the storage character runs in this
/// process. A depositor announces its amount in this process only, so a storage character run
/// anywhere else (the PC's deck, another runner) refuses every deposit. `settings`: the file
/// whole, fields this build does not know included, so NIX Deck can tell whether its own differ.
fn gold_storage_status(gold: &nix_native::exchange::GoldSettings, rows: &[Value]) -> Value {
    let settings = nix_native::exchange::settings_json();
    if !gold.on() {
        return json!({ "on": false, "settings": settings });
    }
    let here = rows.iter().any(|r| r["goldStorage"] == true);
    json!({
        "on": true, "storage": gold.storage, "trigger": gold.trigger, "keep": gold.keep, "inThisProcess": here,
        "warning": if here { Value::Null } else { json!(storage_warning(&gold.storage)) },
        "settings": settings,
    })
}

fn storage_warning(storage: &str) -> String {
    format!("gold storage character {storage} is not run by this nix-fleet: deposits are refused (it must run in the same process as the depositors)")
}

/// The deck's state column (index.html stateOf), in words.
fn phase_of(a: &Value) -> String {
    let phase = a["phase"].as_str().unwrap_or("");
    if a["running"] != true {
        return if a["error"].is_string() { "failed".into() } else if phase.is_empty() { "waiting to start".into() } else { phase.into() };
    }
    if phase == "world" {
        let mode = a["bot"]["status"].as_str().unwrap_or("in world").split(" · ").next().unwrap_or("").to_string();
        return mode.split(" (").next().unwrap_or("").to_string();
    }
    if phase.is_empty() { "starting".into() } else { phase.into() }
}

/// Replace the status file whole (a reader never sees half of it).
fn write_status(path: &Path, v: &Value) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(v)?).with_context(|| tmp.display().to_string())?;
    std::fs::rename(&tmp, path).with_context(|| path.display().to_string())?;
    Ok(())
}

fn status(o: &Opts) -> Result<()> {
    let path = o.data.join("status.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("{} (is nix-fleet running?)", path.display()))?;
    if o.json {
        println!("{text}");
        return Ok(());
    }
    let s: Value = serde_json::from_str(&text)?;
    let num = |v: &Value| v.as_i64().map(|n| n.to_string()).unwrap_or_else(|| "–".into());
    let gold = |v: &Value| {
        v.as_i64().map(|n| {
            let t = n.abs().to_string();
            let mut out = String::new();
            for (i, c) in t.chars().enumerate() {
                if i > 0 && (t.len() - i) % 3 == 0 {
                    out.push(',');
                }
                out.push(c);
            }
            if n < 0 { format!("-{out}") } else { out }
        }).unwrap_or_else(|| "–".into())
    };
    println!(
        "updated {} · pid {} · up {} min · {} in world · memory {} MB resident, {} MB private{}",
        s["updatedAt"].as_str().unwrap_or("?"),
        s["pid"],
        s["uptimeS"].as_u64().unwrap_or(0) / 60,
        num(&s["inWorld"]),
        s["memory"]["workingSetMB"],
        s["memory"]["privateMB"],
        if s["stopped"] == true { " · STOPPED" } else if s["dryRun"] == true { " · DRY RUN" } else { "" }
    );
    if let Some(t) = s["telegram"].as_str() {
        println!("{t}");
    }
    let g = &s["goldStorage"];
    if g["on"] == true {
        println!(
            "gold storage: {} · trigger {} · keep {}{}",
            g["storage"].as_str().unwrap_or("?"),
            gold(&g["trigger"]),
            gold(&g["keep"]),
            g["warning"].as_str().map(|w| format!("\nWARNING: {w}")).unwrap_or_default()
        );
    }
    println!("{:16} {:16} {:22} {:>4} {:>15}  last event (how long ago)", "account", "character", "phase", "lv", "gold");
    for a in s["accounts"].as_array().into_iter().flatten() {
        let ev = match &a["lastEvent"] {
            // "4m walked to the spot": the event's age, not the bot's seconds since it started.
            Value::String(t) => match a["lastEventAgeS"].as_u64() {
                Some(age) => format!("{} {}", fleet::age_text(age), fleet::event_text(t)),
                None => t.clone(),
            },
            Value::Null => a["error"].as_str().unwrap_or("").to_string(),
            v => v.to_string(),
        };
        let ev: String = ev.chars().take(70).collect();
        let cut = |v: &Value, n: usize| v.as_str().unwrap_or("").chars().take(n).collect::<String>();
        println!("{:16} {:16} {:22} {:>4} {:>15}  {ev}", cut(&a["label"], 16), cut(&a["character"], 16), cut(&a["phase"], 22), num(&a["level"]), gold(&a["gold"]));
    }
    Ok(())
}
