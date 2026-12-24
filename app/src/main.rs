//! NIX Deck: the window (Tauri) over the nix-native core.
//!
//! The core runs every character in this process (fleet.rs); the window gets a snapshot pushed
//! once a second ("snapshot" event) and calls start / stop. Play opens a character in a game
//! window (the game's web client, logged in by game.js); closing it gives the character back to
//! the bot. Updates come from the project's GitHub releases (nix_native::update).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod pack_intercept;
mod pack_mirror;
mod startup;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use nix_native::{
    export,
    fleet::{self, Fleet},
    packs, server,
    tipjar::{self, Moment, TipJar},
    update::{self, Found},
};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

const API: &str = "https://opensro.online/api";
/// The game's web client.
const GAME_URL: &str = "https://opensro.online/play";
/// The page script that logs the game window in (SessionBridge + AutoLogin + WorldLoadWatch).
const GAME_SCRIPT: &str = include_str!("game.js");
/// How long a headless character may take to leave the world before it is cut.
const STOP_WAIT: Duration = Duration::from_secs(30);

/// NIXDECK_WEB_LOGIN=off: for measuring with a test account, the game window never logs in and
/// going back to headless only closes it (nothing is sent to the game's servers).
fn dry_run() -> bool {
    std::env::var("NIXDECK_WEB_LOGIN").is_ok_and(|v| v == "off")
}

fn game_label(id: &str) -> String {
    // Window labels take letters, digits, '-', '/', ':' and '_'.
    format!("game-{}", id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect::<String>())
}

/// The accounts whose game window is open.
fn web_open_ids(app: &AppHandle) -> Vec<String> {
    let windows = app.webview_windows();
    nix_native::fleet::saved_accounts().unwrap_or_default().into_iter().filter(|a| windows.contains_key(&game_label(&a.id))).map(|a| a.id).collect()
}

/// What outage.rs says of the present outage, for the page.
static OUTAGE: std::sync::Mutex<Value> = std::sync::Mutex::new(Value::Null);

/// Every 20 s: is the internet there; after an outage the characters that fell out start again.
async fn outage_loop(app: AppHandle, fleet: Arc<Fleet>) {
    let mut outage = nix_native::outage::Outage::default();
    loop {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let set = startup::outage(&data_dir());
        let online = !set.on || nix_native::outage::online(API).await;
        let (lost, trying) = fleet.fallen_out();
        let web = web_open_ids(&app);
        let lost: Vec<String> = lost.into_iter().filter(|id| !web.contains(id)).collect();
        let now = std::time::Instant::now();
        let start = outage.check(&set, online, lost.is_empty() && !trying, now);
        *OUTAGE.lock().unwrap() = outage.view(&set, online, now);
        if start {
            for id in lost {
                if let Err(e) = fleet.start(&id, false) {
                    eprintln!("start after an outage: {e:#}");
                }
                tokio::time::sleep(Duration::from_millis(1500)).await;
            }
        }
    }
}

fn snapshot_of(app: &AppHandle, fleet: &Fleet) -> Value {
    let mut s = fleet.snapshot();
    s["web"] = serde_json::json!(web_open_ids(app));
    s["update"] = serde_json::json!(UPDATE.lock().unwrap().line.clone());
    // The player's server (Server window): Move to VPS shows only once one is set.
    let host = server::load().host;
    // Its characters as this deck shows its own (the last answers of server_status).
    {
        let v = VPS.lock().unwrap();
        let (status, detail, stale) = match v.as_ref().filter(|c| c.host == host) {
            Some(c) => (&c.status, &c.detail, c.failed || c.at.elapsed() > VPS_STALE),
            None => (&Value::Null, &Value::Null, false),
        };
        server::merge_status(&mut s, &host, status, detail, stale);
    }
    s["server"] = serde_json::json!(host);
    s["outage"] = OUTAGE.lock().unwrap().clone();
    s
}

#[tauri::command]
fn snapshot(app: AppHandle, fleet: State<Arc<Fleet>>) -> Value {
    snapshot_of(&app, &fleet)
}

/// Headless → game window: the headless session leaves the world (character select) and ends,
/// then a game window opens and logs the same account and character in with the saved login.
/// Game windows share one WebView2 environment of their own (game_data_dir), which ends with
/// the last of them.
#[tauri::command]
async fn web_open(app: AppHandle, fleet: State<'_, Arc<Fleet>>, id: String) -> Result<(), String> {
    let label = game_label(&id);
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.unminimize();
        let _ = w.set_focus();
        return Ok(());
    }
    let account = nix_native::fleet::saved_accounts().map_err(|e| format!("{e:#}"))?.into_iter().find(|a| a.id == id).ok_or("No such account")?;
    // A character the VPS runs would be taken from it (BYE 6 there).
    nix_native::fleet::check_not_remote(&account).map_err(|e| format!("{e:#}"))?;
    let login = nix_native::fleet::login_for(&account, API).map_err(|e| format!("{e:#}"))?;
    fleet.stop_and_wait(&id, STOP_WAIT).await;
    let url: tauri::Url = GAME_URL.parse().map_err(|e| format!("{e}"))?;
    let creds = serde_json::json!({ "id": login.id, "password": login.password, "server": login.server, "character": login.character });
    // Measuring with a test account: the page script attaches but never logs in.
    let creds = if dry_run() { serde_json::json!({ "dry": true }) } else { creds };
    let script = GAME_SCRIPT.replace("/*NIXDECK_LOGIN*/null", &creds.to_string());
    let title = format!("NIX Deck · {}", if account.character.is_empty() { &account.label } else { &account.character });
    let blank: tauri::Url = "about:blank".parse().map_err(|e| format!("{e}"))?;
    let cache = app.state::<GameFiles>().cache.clone();
    let builder = WebviewWindowBuilder::new(&app, &label, WebviewUrl::External(blank)).title(title).inner_size(1280.0, 800.0).data_directory(game_data_dir()).initialization_script(script);
    let builder = if game_starts_fullscreen() { builder.fullscreen(true).decorations(false) } else { builder };
    // Game files on macOS and Linux: the page's asset worker reads packs from sropack:// first.
    #[cfg(not(windows))]
    let builder = if cache.serving() { builder.initialization_script(packs::MIRROR_PAGE_SCRIPT) } else { builder };
    let w = builder.build().map_err(|e| format!("{e}"))?;
    // Game files on Windows: the window's pack requests are answered from disk.
    #[cfg(windows)]
    if cache.serving() {
        pack_intercept::install(&w, cache).map_err(|e| format!("{e}"))?;
    }
    #[cfg(not(windows))]
    let _ = cache;
    // The game restores its last login from a cookie, which may belong to another account (the
    // game windows share one data folder): clear it first, so this window logs in as this account.
    if let Ok(cookies) = w.cookies_for_url(url.clone()) {
        for c in cookies {
            let _ = w.delete_cookie(c);
        }
    }
    w.navigate(url).map_err(|e| format!("{e}"))?;
    let _ = app.emit("snapshot", snapshot_of(&app, &fleet));
    Ok(())
}

/// Game window → headless: the window closes (its renderer process ends with it); its Destroyed
/// event gives the character back to the bot (back_to_bot). With no window open, at once.
#[tauri::command]
async fn web_close(app: AppHandle, id: String) -> Result<(), String> {
    match app.get_webview_window(&game_label(&id)) {
        Some(w) => w.destroy().map_err(|e| format!("{e}"))?,
        None => back_to_bot(&app, &id).await,
    }
    Ok(())
}

/// The bot takes the character again once the game's connection has closed: settings and the
/// day's stats carried on. A start already under way (two closes at once) is left alone.
async fn back_to_bot(app: &AppHandle, id: &str) {
    tokio::time::sleep(Duration::from_secs(3)).await;
    let fleet = app.state::<Arc<Fleet>>().inner().clone();
    if CLOSING.load(Ordering::Relaxed) || dry_run() || fleet.is_running(id) {
        return;
    }
    if let Err(e) = fleet.start_keeping(id) {
        nix_native::logfile::note(&character_of(id), &format!("back to the bot after the game window: {e:#}"));
    }
    let _ = app.emit("snapshot", snapshot_of(app, &fleet));
}

fn character_of(id: &str) -> String {
    nix_native::fleet::saved_accounts().unwrap_or_default().into_iter().find(|a| a.id == id).map(|a| if a.character.is_empty() { a.label } else { a.character }).unwrap_or_default()
}

/// Set once the deck is closing (or restarting for an update): game windows closing then do not
/// hand their characters back to the bot.
static CLOSING: AtomicBool = AtomicBool::new(false);

/// Close the deck: the window says so, game windows close, every running character leaves the
/// world (each at most STOP_WAIT, all at once), then the program ends. A second close request
/// while waiting ends it at once.
fn close_deck(app: AppHandle) {
    if CLOSING.swap(true, Ordering::Relaxed) {
        app.exit(0);
        return;
    }
    let fleet = app.state::<Arc<Fleet>>().inner().clone();
    let ids: Vec<String> = fleet.snapshot()["accounts"].as_array().into_iter().flatten().filter(|a| a["running"] == true).filter_map(|a| a["id"].as_str().map(String::from)).collect();
    let _ = app.emit("closing", ids.len());
    for (label, w) in app.webview_windows() {
        if label != "main" {
            let _ = w.destroy();
        }
    }
    tauri::async_runtime::spawn(async move {
        let waits: Vec<_> = ids.into_iter().map(|id| {
            let fleet = fleet.clone();
            tauri::async_runtime::spawn(async move { fleet.stop_and_wait(&id, STOP_WAIT).await })
        }).collect();
        for w in waits {
            let _ = w.await;
        }
        app.exit(0);
    });
}

#[tauri::command]
async fn start(fleet: State<'_, Arc<Fleet>>, id: String, town_now: Option<bool>) -> Result<(), String> {
    fleet.start(&id, town_now.unwrap_or(false)).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn stop(fleet: State<Arc<Fleet>>, id: String) {
    fleet.stop(&id);
}

/// The settings panel's values; for a character on the server, its settings there (read only:
/// `readOnly` and `remote` say so).
#[tauri::command]
async fn profile_view(fleet: State<'_, Arc<Fleet>>, id: String) -> Result<Value, String> {
    if let Some(host) = on_server(&id) {
        let s = server_or_err()?;
        let path = format!("/api/profile?id={}", api_id(&id)?);
        let mut v = blocking(move || server::call(&s, "GET", &path, b"", Duration::from_secs(30))).await.map_err(|e| {
            // nix-fleet 0.1.0 has no /api/profile.
            if e.ends_with(": not found (404)") { format!("{host}'s nix-fleet is too old to show settings here: update it there") } else { e }
        })?;
        v["readOnly"] = serde_json::json!(true);
        v["remote"] = serde_json::json!(host);
        return Ok(v);
    }
    fleet.profile_view(&id).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn profile_edit(fleet: State<Arc<Fleet>>, id: String, edits: Vec<(String, Value)>) -> Result<Value, String> {
    not_on_server(&id)?;
    fleet.profile_edit(&id, &edits).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn skills(fleet: State<Arc<Fleet>>, id: String) -> Value {
    fleet.skills(&id)
}

#[tauri::command]
fn save_account(fleet: State<Arc<Fleet>>, input: nix_native::fleet::AccountInput) -> Result<String, String> {
    fleet.save_account(&input).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn remove_account(fleet: State<Arc<Fleet>>, id: String) -> Result<(), String> {
    fleet.remove_account(&id).map_err(|e| format!("{e:#}"))
}

/// The rows in the order dragged (the start order), the dragged one into `group`.
#[tauri::command]
fn reorder(ids: Vec<String>, moved: String, group: String) -> Result<(), String> {
    nix_native::fleet::reorder(&ids, &moved, &group).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn profile_import(fleet: State<Arc<Fleet>>, id: String, text: String, file_name: String) -> Result<Value, String> {
    not_on_server(&id)?;
    fleet.profile_import(&id, &text, &file_name).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn profile_new(fleet: State<Arc<Fleet>>, id: String) -> Result<Value, String> {
    not_on_server(&id)?;
    fleet.profile_new(&id).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn profile_copy(fleet: State<Arc<Fleet>>, from: String, to: Vec<String>, item_filter_only: Option<bool>, keep: Option<Vec<String>>) -> Result<usize, String> {
    for id in &to {
        not_on_server(id)?;
    }
    fleet.profile_copy(&from, &to, item_filter_only.unwrap_or(false), &keep.unwrap_or_default()).map_err(|e| format!("{e:#}"))
}

/// A bug report of every character (bugreport.rs), for the player to read before sending.
#[tauri::command]
async fn bug_report(fleet: State<'_, Arc<Fleet>>) -> Result<String, String> {
    let fleet: Arc<Fleet> = Arc::clone(&*fleet);
    blocking(move || Ok::<_, String>(fleet.bug_report())).await
}

/// Sends the report as shown, with what the player wrote, to NIX Cloud.
#[tauri::command]
async fn send_bug_report(report: String, description: String) -> Result<(), String> {
    nix_native::bugreport::send(nix_native::bugreport::REPORT_URL, &report, &description, &nix_native::bugreport::Env::here()).await.map_err(|e| format!("{e:#}"))
}

/// Open the character's log file in the default text viewer.
#[tauri::command]
fn open_log(fleet: State<Arc<Fleet>>, id: String) -> Result<(), String> {
    let path = fleet.log_path(&id).map_err(|e| format!("{e:#}"))?;
    open_with_system(path.as_os_str())
}

/// A file or web address opened by the system (its viewer, the default browser).
fn open_with_system(what: &std::ffi::OsStr) -> Result<(), String> {
    let opener = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    std::process::Command::new(opener).arg(what).spawn().map_err(|e| format!("{e}"))?;
    Ok(())
}

// ───────────────────────────── the player's server ─────────────────────────────

/// How long a move or a bring-back may take over SSH (the server waits up to 40 s for each
/// character to leave the world).
const SERVER_WAIT: Duration = Duration::from_secs(180);

/// A blocking SSH step off the async runtime.
async fn blocking<T: Send + 'static, E: std::fmt::Display + Send + 'static>(f: impl FnOnce() -> Result<T, E> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("{e}"))?.map_err(|e| format!("{e:#}"))
}

/// The saved server, checked; an error when none is set.
fn server_or_err() -> Result<server::Settings, String> {
    let s = server::load();
    if !s.configured() {
        return Err("Set up your server first (Server in the top bar)".into());
    }
    s.checked().map_err(|e| format!("Server settings: {e:#}"))
}

#[tauri::command]
fn server_settings() -> Value {
    let s = server::load();
    serde_json::json!({ "host": s.host, "user": s.user, "key": s.key, "folder": s.folder, "port": s.port, "configured": s.configured(), "version": update::current(), "releaseBuild": update::release_build() })
}

#[tauri::command]
fn save_server_settings(settings: server::Settings) -> Result<Value, String> {
    server::save(&settings).map_err(|e| format!("{e:#}"))?;
    Ok(server_settings())
}

/// "Test connection" with the settings as typed (saved or not): what the server is and whether
/// the fleet runs there.
#[tauri::command]
async fn server_test(settings: server::Settings) -> Result<String, String> {
    let s = settings.checked().map_err(|e| format!("{e:#}"))?;
    blocking(move || {
        let command = server::test_command(&s).map_err(|e| format!("{e:#}"))?;
        let o = server::run(&s, &command, b"", Duration::from_secs(30)).map_err(|e| format!("{e:#}"))?;
        if !o.ok || !o.stdout.starts_with("nixbot-ok") {
            return Err(server::explain(&s, &o));
        }
        let lines: Vec<&str> = o.stdout.lines().skip(1).map(str::trim).filter(|l| !l.is_empty()).collect();
        Ok(format!("Connected to {}: {}", s.host, lines.join(" · ")))
    })
    .await
}

/// "Set up server": install or update nix-fleet there and (re)start its service (server.rs setup_script).
#[tauri::command]
async fn server_setup() -> Result<String, String> {
    let s = server_or_err()?;
    let version = update::release_build().then(update::current);
    let script = server::setup_script(&s, version).map_err(|e| format!("{e:#}"))?;
    blocking(move || {
        let o = server::run(&s, server::SCRIPT_COMMAND, script.as_bytes(), Duration::from_secs(600)).map_err(|e| format!("{e:#}"))?;
        if !o.ok {
            let why = o.stderr.lines().rev().find_map(|l| l.strip_prefix("nixbot: ")).map(String::from).unwrap_or_else(|| server::explain(&s, &o));
            return Err(format!("Setup failed on {}: {why}", s.host));
        }
        let notes: Vec<&str> = o.stdout.lines().filter(|l| l.starts_with("NOTE") || l.starts_with("linger") || l.starts_with("nix-fleet ")).collect();
        let which = if version.is_some() { "this version's" } else { "the latest release's" };
        Ok(format!("{} is set up: nix-fleet ({which}) runs as the service {}. {}", s.host, server::SERVICE, notes.join(" ")))
    })
    .await
}

/// Move to VPS: the chosen characters stop here (leaving the world), go to the server with their
/// logins and settings over SSH (export.rs, the server's `POST /api/accounts`), start there,
/// and are marked as running there (remote.json), so this deck does not start them. When the
/// server cannot take them, nothing is marked and the ones that ran here start again.
#[tauri::command]
async fn server_move(app: AppHandle, fleet: State<'_, Arc<Fleet>>, ids: Vec<String>) -> Result<Value, String> {
    let s = server_or_err()?;
    if ids.is_empty() {
        return Err("No character chosen".into());
    }
    let (was, remote_ids) = fleet::remote();
    if !remote_ids.is_empty() && was != s.host {
        return Err(format!("{} character(s) are listed as running on {was}: bring them back first", remote_ids.len()));
    }
    let accounts = fleet::saved_accounts().map_err(|e| format!("{e:#}"))?;
    let open = web_open_ids(&app);
    for id in &ids {
        let a = accounts.iter().find(|a| &a.id == id).ok_or("An account is gone: try again")?;
        let name = if a.character.is_empty() { &a.label } else { &a.character };
        if remote_ids.contains(id) {
            return Err(format!("{name} is on {} already", s.host));
        }
        if !a.has_login {
            return Err(format!("{name} has no saved login"));
        }
        if open.contains(id) {
            return Err(format!("{name} is in a game window: close it first"));
        }
    }
    let pick = ids.clone();
    let b = export::bundle(&move |row: &Value| row["Id"].as_str().is_some_and(|i| pick.iter().any(|p| p == i))).map_err(|e| format!("{e:#}"))?;
    if !b.skipped.is_empty() {
        return Err(format!("Nothing moved: {}", b.skipped.join("; ")));
    }
    let payload = export::payload(&b, true).to_string().into_bytes();
    // Never in two places: the local sessions end before the server has the logins.
    let was_running: Vec<String> = ids.iter().filter(|id| fleet.is_running(id)).cloned().collect();
    let waits: Vec<_> = was_running
        .iter()
        .map(|id| {
            let (fleet, id) = (fleet.inner().clone(), id.clone());
            tauri::async_runtime::spawn(async move { fleet.stop_and_wait(&id, STOP_WAIT).await })
        })
        .collect();
    for w in waits {
        let _ = w.await;
    }
    let s2 = s.clone();
    let sent = blocking(move || server::call(&s2, "POST", "/api/accounts", &payload, SERVER_WAIT)).await;
    if let Err(e) = sent {
        for id in &was_running {
            let _ = fleet.start_keeping(id);
        }
        let again = if was_running.is_empty() { "" } else { " The characters that ran here started again." };
        return Err(format!("{e} · Nothing was moved.{again}"));
    }
    if let Err(e) = fleet::add_remote(&s.host, &b.ids) {
        return Err(format!("They run on {} now, but this deck could not note it ({e:#}): do not start them here", s.host));
    }
    for c in &b.characters {
        nix_native::logfile::note(c, &format!("moved to {}", s.host));
    }
    let _ = app.emit("snapshot", snapshot_of(&app, &fleet));
    // The page then compares this deck's gold storage and alert settings with the server's and
    // asks before sending them (server_settings_review).
    Ok(serde_json::json!({ "host": s.host, "moved": b.characters }))
}

/// Bring back: the server stops the characters (they leave the world), deletes them there and
/// sends their profiles and stock home; then this deck may start them again. When the server
/// cannot be reached nothing changes here.
#[tauri::command]
async fn server_bring_back(app: AppHandle, fleet: State<'_, Arc<Fleet>>, ids: Vec<String>) -> Result<Value, String> {
    let s = server_or_err()?;
    let (was, remote_ids) = fleet::remote();
    if ids.is_empty() || ids.iter().any(|i| !remote_ids.contains(i)) {
        return Err("Only characters on a server can be brought back".into());
    }
    if was != s.host {
        return Err(format!("These characters were moved to {was} by hand (nix-export): stop them there, then run nix-export --unmark"));
    }
    let body = serde_json::json!({ "ids": ids }).to_string().into_bytes();
    let s2 = s.clone();
    let v = blocking(move || server::call(&s2, "POST", "/api/accounts/remove", &body, SERVER_WAIT))
        .await
        .map_err(|e| format!("{e} · Nothing changed here: they stay marked as running on {}.", s.host))?;
    let accounts = fleet::saved_accounts().unwrap_or_default();
    let mut back: Vec<String> = v["missing"].as_array().into_iter().flatten().filter_map(|i| i.as_str().map(String::from)).filter(|i| ids.contains(i)).collect();
    for r in v["removed"].as_array().into_iter().flatten() {
        let Some(id) = r["id"].as_str().filter(|i| ids.iter().any(|x| x == i)) else { continue };
        // The files go where this deck's row names them, never where the server says.
        if let Some(a) = accounts.iter().find(|a| a.id == id) {
            let name = if a.character.is_empty() { &a.label } else { &a.character };
            for (text, path) in [(&r["profile"], nix_native::profile::path_for(name)), (&r["stock"], nix_native::stock::path_for(name))] {
                let (Some(text), Some(path)) = (text.as_str(), path) else { continue };
                if serde_json::from_str::<Value>(text).is_ok_and(|v| v.is_object()) {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(&path, text);
                }
            }
            nix_native::logfile::note(name, &format!("brought back from {}", s.host));
        }
        back.push(id.to_string());
    }
    fleet::remove_remote(&back).map_err(|e| format!("{e:#}"))?;
    let failed: Vec<String> = v["failed"].as_array().into_iter().flatten().map(|f| f["error"].as_str().unwrap_or("?").to_string()).collect();
    let _ = app.emit("snapshot", snapshot_of(&app, &fleet));
    Ok(serde_json::json!({ "host": s.host, "back": back.len(), "failed": failed }))
}

/// The server's last answers: its status (every character's view) and the selected character's
/// detail. snapshot_of shows them on the rows of the characters there (server::merge_status);
/// inventory and chat read the detail.
struct VpsCache {
    host: String,
    status: Value,
    detail: Value,
    /// When the last answer came.
    at: Instant,
    /// The last poll failed: the answer kept is old.
    failed: bool,
}

static VPS: Mutex<Option<VpsCache>> = Mutex::new(None);

/// An answer older than this (the deck polls every 8 s) shows as stale, not live.
const VPS_STALE: Duration = Duration::from_secs(30);

/// The server's `/api/stock` (or why it failed), its host and when it came: the Storage tab asks
/// every 10 s, the server at most once a minute (after a failure, once in 20 s).
#[allow(clippy::type_complexity)]
static VPS_STOCK: Mutex<Option<(String, Instant, Result<Value, String>)>> = Mutex::new(None);

/// The server this account runs on (remote.json), if any.
fn on_server(id: &str) -> Option<String> {
    let (host, ids) = fleet::remote();
    ids.iter().any(|i| i == id).then_some(host)
}

/// An error for a change that would only reach this deck's copy of a character on the server.
fn not_on_server(id: &str) -> Result<(), String> {
    match on_server(id) {
        Some(host) => Err(format!("{} runs on {host}: its bot settings and chat are read only here. Bring it back to change them", character_of(id))),
        None => Ok(()),
    }
}

/// An account id as a query value (ids are letters, digits, '-' and '_').
fn api_id(id: &str) -> Result<&str, String> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
        return Err("Not a character on the server".into());
    }
    Ok(id)
}

/// The server's detail for a character on it, once server_status brought it.
fn vps_detail(id: &str) -> Option<Value> {
    let v = VPS.lock().unwrap();
    v.as_ref().map(|c| &c.detail).filter(|d| d["id"].as_str() == Some(id)).cloned()
}

/// The server fleet's status (its control page API), for the VPS rows; `detail` (a character on
/// the server, the selected one) brings its detail in the same call, with its chat when `chat`.
#[tauri::command]
async fn server_status(app: AppHandle, fleet: State<'_, Arc<Fleet>>, detail: Option<String>, chat: Option<bool>) -> Result<Value, String> {
    let s = server_or_err()?;
    let detail = detail.filter(|d| fleet::remote().1.contains(d));
    let path = match &detail {
        Some(id) => format!("/api/status?view=1&detail={}{}", api_id(id)?, if chat == Some(true) { "&chat=1" } else { "" }),
        None => "/api/status?view=1".to_string(),
    };
    let host = s.host.clone();
    let answer = blocking(move || server::call(&s, "GET", &path, b"", Duration::from_secs(30))).await;
    let mut status = match answer {
        Ok(v) => v,
        Err(e) => {
            // The last answer stays, marked stale (snapshot_of), so nothing old reads as live.
            if let Some(c) = VPS.lock().unwrap().as_mut().filter(|c| c.host == host) {
                c.failed = true;
            }
            let _ = app.emit("snapshot", snapshot_of(&app, &fleet));
            return Err(e);
        }
    };
    let got = status.as_object_mut().and_then(|o| o.remove("detail")).unwrap_or(Value::Null);
    // A server too old for the detail sends none.
    let detail = if got.is_object() { got } else { Value::Null };
    *VPS.lock().unwrap() = Some(VpsCache { host: host.clone(), status: status.clone(), detail, at: Instant::now(), failed: false });
    let _ = app.emit("snapshot", snapshot_of(&app, &fleet));
    // The server's gold storage and alert settings beside this deck's: only a note (with a
    // Review button) when they differ. A poll never sends them (server_settings_send does, when
    // the player says so).
    let review = server::review(&host, &nix_native::exchange::settings_json(), &fleet.alert_settings(), &status, &here_names());
    let note = server::poll_note(&review, server::reviewed(&review.host).as_ref());
    if let Some(o) = status.as_object_mut() {
        o.insert("deckSettings".into(), note.unwrap_or(Value::Null));
    }
    Ok(status)
}

/// This deck's characters that run on this PC (not on the server).
fn here_names() -> Vec<String> {
    let (_, away) = fleet::remote();
    fleet::saved_accounts().unwrap_or_default().into_iter().filter(|a| !away.contains(&a.id)).map(|a| if a.character.is_empty() { a.label } else { a.character }).collect()
}

/// One send at a time.
static SETTINGS_SEND_ONE: tauri::async_runtime::Mutex<()> = tauri::async_runtime::Mutex::const_new(());

/// The server to compare the settings with: the one characters run on (remote.json), when it is
/// the one set up here. None when no character runs on a server.
fn settings_server() -> Option<server::Settings> {
    let (host, ids) = fleet::remote();
    let s = server::load();
    (!ids.is_empty() && s.configured() && s.host == host).then(|| s.checked().ok()).flatten()
}

/// The server's settings now (its status) and this deck's, compared.
async fn fresh_review(fleet: &Arc<Fleet>) -> Result<Option<(server::Settings, server::Review, Value)>, String> {
    let Some(s) = settings_server() else { return Ok(None) };
    let s2 = s.clone();
    let status = blocking(move || server::call(&s2, "GET", "/api/status?view=1", b"", Duration::from_secs(30))).await?;
    let review = server::review(&s.host, &nix_native::exchange::settings_json(), &fleet.alert_settings(), &status, &here_names());
    Ok(Some((s, review, status)))
}

/// After a save, a move, or the Review button: this deck's gold storage and alert settings beside
/// the server's, for the page to ask "Send mine" / "Keep the server's". Null when no character
/// runs on a server. `ask`: false when the player kept the server's for these very differences.
#[tauri::command]
async fn server_settings_review(fleet: State<'_, Arc<Fleet>>) -> Result<Value, String> {
    let Some((_, review, _)) = fresh_review(fleet.inner()).await? else { return Ok(Value::Null) };
    let remembered = server::reviewed(&review.host);
    let mut v = serde_json::to_value(&review).map_err(|e| e.to_string())?;
    v["ask"] = Value::Bool(server::should_ask(&review, remembered.as_ref()));
    v["question"] = Value::String(review.words());
    Ok(v)
}

/// "Send mine": the differences the player saw (`fingerprint`) go to the server, merged field by
/// field (server::gold_body, server::alert_patch). When the server's changed in the meantime,
/// nothing is sent and the page asks again.
#[tauri::command]
async fn server_settings_send(fleet: State<'_, Arc<Fleet>>, fingerprint: String) -> Result<Value, String> {
    let _one = SETTINGS_SEND_ONE.lock().await;
    let Some((s, review, status)) = fresh_review(fleet.inner()).await? else { return Err("No character runs on a server".into()) };
    let host = s.host.clone();
    if review.fingerprint != fingerprint {
        return Err(format!("{host}'s settings changed while you were deciding: nothing was sent. Review them again."));
    }
    let mut calls = vec![];
    if review.gold() {
        let body = server::gold_body(&nix_native::exchange::settings_json(), &status["goldStorage"]["settings"]);
        calls.push(("/api/gold-storage", "gold storage", server::settings_body(&host, &body)?));
    }
    if review.alerts() {
        let body = server::alert_patch(&fleet.alert_settings(), &status["alertSettings"]);
        calls.push(("/api/alert-settings", "alert settings", server::settings_body(&host, &body)?));
    }
    let h = host.clone();
    let sent = blocking(move || {
        let mut done: Vec<&str> = vec![];
        let mut warning = None;
        for (path, what, body) in calls {
            match server::call(&s, "POST", path, &body, Duration::from_secs(30)) {
                Ok(answer) => {
                    warning = warning.or_else(|| answer["warning"].as_str().map(String::from));
                    done.push(what);
                }
                Err(e) => {
                    let why = server::push_hint(&h, &format!("{e:#}"));
                    let part = if done.is_empty() { String::new() } else { format!(" ({} went through)", done.join(" and ")) };
                    return Err(format!("{why}{part}"));
                }
            }
        }
        Ok::<_, String>((done.join(" and "), warning))
    })
    .await?;
    let _ = server::remember(&host, &fingerprint, "send");
    Ok(serde_json::json!({ "host": host, "sent": sent.0, "warning": sent.1, "storageNote": review.storage_note }))
}

/// "Keep the server's": remembered for these differences, so the deck does not ask again until
/// they change.
#[tauri::command]
fn server_settings_keep(fingerprint: String) -> Result<(), String> {
    let host = settings_server().map(|s| s.host).ok_or("No character runs on a server")?;
    server::remember(&host, &fingerprint, "keep").map_err(|e| format!("{e:#}"))
}

/// The last lines of a character's log on the server (today's), for its Log tab.
#[tauri::command]
async fn server_log(id: String) -> Result<Value, String> {
    let s = server_or_err()?;
    if on_server(&id).is_none() {
        return Err("Not a character on the server".into());
    }
    let path = format!("/api/log?id={}&lines=400", api_id(&id)?);
    blocking(move || server::call(&s, "GET", &path, b"", Duration::from_secs(30))).await
}

/// Start, stop or restart a character on the server (its `/api/action`).
#[tauri::command]
async fn server_action(action: String, id: String) -> Result<Value, String> {
    let s = server_or_err()?;
    if !["start", "stop", "restart"].contains(&action.as_str()) || !fleet::remote().1.contains(&id) {
        return Err("Not a character on the server".into());
    }
    let body = serde_json::json!({ "action": action, "id": id }).to_string().into_bytes();
    blocking(move || server::call(&s, "POST", "/api/action", &body, Duration::from_secs(30))).await
}

// ───────────────────────────── the tip jar ─────────────────────────────

/// The Ko-fi card's state (tipjar.rs), counted once a second from the snapshot.
static TIPJAR: Mutex<Option<TipJar>> = Mutex::new(None);

/// The snapshot counted, and the card added to it when it is due.
fn tipjar_tick(s: &mut Value) {
    let mut t = TIPJAR.lock().unwrap();
    let t = t.get_or_insert_with(|| TipJar::open(Some(data_dir())));
    t.tick(s);
    if let Some(m) = t.due() {
        s["tipjar"] = serde_json::json!({ "moment": if m == Moment::Level90 { "level90" } else { "hours" }, "hours": t.hours() });
    }
}

/// The card was shown: never again.
#[tauri::command]
fn tipjar_shown() {
    if let Some(t) = TIPJAR.lock().unwrap().as_mut() {
        t.shown();
    }
}

/// The tip jar in the default browser (the card's button and the Updates window's link).
#[tauri::command]
fn open_kofi() -> Result<(), String> {
    open_with_system(std::ffi::OsStr::new(tipjar::URL))
}

// ───────────────────────────── game files ─────────────────────────────

/// The game's asset packs on disk (nix_native::packs), for the game windows.
struct GameFiles {
    cache: Arc<packs::Cache>,
}

impl GameFiles {
    /// Check the manifest, and download what is missing when the setting says so, in the
    /// background (never in the bots' way: it only waits on the network and the disk).
    fn spawn_run(&self, download: bool) {
        tauri::async_runtime::spawn(self.cache.clone().run(download));
    }
}

/// The Game files section of About & Updates. The first look checks the manifest for the total.
#[tauri::command]
fn game_files(files: State<GameFiles>) -> Value {
    let s = files.cache.status_json();
    if s["totalBytes"] == 0 && s["busy"] == false && s["phase"] != "error" {
        files.spawn_run(files.cache.wants_download());
    }
    s
}

#[tauri::command]
fn game_files_download(files: State<GameFiles>) -> Result<Value, String> {
    files.cache.turn_on().map_err(|e| format!("{e:#}"))?;
    files.spawn_run(true);
    Ok(files.cache.status_json())
}

#[tauri::command]
fn game_files_pause(files: State<GameFiles>) -> Result<Value, String> {
    files.cache.pause().map_err(|e| format!("{e:#}"))?;
    Ok(files.cache.status_json())
}

/// Off, and the packs deleted from nixbot's own folder (the launcher's folder keeps its files).
#[tauri::command]
fn game_files_remove(files: State<GameFiles>) -> Result<Value, String> {
    let freed = files.cache.remove().map_err(|e| format!("{e:#}"))?;
    let mut s = files.cache.status_json();
    s["freed"] = serde_json::json!(freed);
    Ok(s)
}

// ───────────────────────────── updates ─────────────────────────────

/// The update check's state, for the window.
struct UpdateState {
    line: String,
    /// A release waiting for a quiet moment to install.
    ready: Option<update::Release>,
    ready_since: Option<Instant>,
}

static UPDATE: Mutex<UpdateState> = Mutex::new(UpdateState { line: String::new(), ready: None, ready_since: None });

/// The characters to start again after an update restart.
const RESUME: &str = "update-resume.json";

fn data_dir() -> std::path::PathBuf {
    nix_native::paths::data_dir().unwrap_or_else(|| std::path::PathBuf::from("."))
}

fn set_line(line: String) {
    UPDATE.lock().unwrap().line = line;
}

#[tauri::command]
fn update_info() -> Value {
    let s = update::settings(&data_dir());
    let line = UPDATE.lock().unwrap().line.clone();
    serde_json::json!({ "version": update::current(), "releaseBuild": update::release_build(), "line": line, "check": s.check, "auto": s.auto, "gameFullscreen": game_starts_fullscreen() })
}

/// The game window opens fullscreen (About & Updates): built so from the start, without a frame,
/// as the OpenSRO launcher does. Switching a window into fullscreen later froze WebView2's cursor
/// image, so there is no switch: Back to bot (or Alt+Tab) leaves it.
fn game_starts_fullscreen() -> bool {
    std::fs::read(data_dir().join("game-window.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v["fullscreen"].as_bool()).unwrap_or(false)
}

#[tauri::command]
fn save_update_settings(check: bool, auto: bool, game_fullscreen: Option<bool>) -> Result<(), String> {
    if let Some(on) = game_fullscreen {
        let path = data_dir().join("game-window.json");
        std::fs::write(&path, serde_json::json!({ "fullscreen": on }).to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let path = data_dir().join("update.json");
    std::fs::write(&path, serde_json::json!({ "check": check, "auto": auto }).to_string()).map_err(|e| format!("{}: {e}", path.display()))
}

#[tauri::command]
fn start_settings() -> Value {
    startup::view(&data_dir())
}

#[tauri::command]
fn save_start_settings(with_windows: bool, start_all: bool, outage: Value) -> Result<(), String> {
    startup::save(&data_dir(), with_windows, start_all, &outage)
}

/// Whether the page is to start every character now: asked once, when it has opened.
#[tauri::command]
fn start_all_on_open() -> bool {
    startup::start_all_once(&data_dir())
}

/// "Install now": the latest release without the day's wait, at the next quiet moment.
#[tauri::command]
async fn install_update_now() -> Result<String, String> {
    let r = update::latest().await.map_err(|e| format!("{e:#}"))?;
    if !update::newer(&r.version, update::current()) {
        return Ok(format!("Up to date (latest release {})", r.version));
    }
    let v = r.version.clone();
    let mut u = UPDATE.lock().unwrap();
    u.ready = Some(r);
    u.ready_since = Some(Instant::now());
    Ok(format!("{v} installs at the next quiet moment"))
}

/// The daily check: a release a day old is installed by a release build with `auto` on.
async fn update_checks() {
    loop {
        let s = update::settings(&data_dir());
        if !s.check {
            set_line(format!("{} · update checks off", update::current()));
            tokio::time::sleep(Duration::from_secs(600)).await;
            continue;
        }
        let auto = s.auto && update::release_build();
        let next = match update::check(update::unix_now()).await {
            Ok(Found::UpToDate) => {
                set_line(format!("{} · up to date", update::current()));
                update::EVERY
            }
            Ok(Found::Waiting(r, wait)) => {
                set_line(format!("{} · {} is out; {} in {}h{:02}m", update::current(), r.version, if auto { "installed" } else { "ready" }, wait / 3600, wait / 60 % 60));
                Duration::from_secs(wait.max(60)).min(update::EVERY)
            }
            Ok(Found::Ready(r)) if auto => {
                let mut u = UPDATE.lock().unwrap();
                u.line = format!("{} · {} is out: installing at a quiet moment", update::current(), r.version);
                u.ready = Some(r);
                u.ready_since = Some(Instant::now());
                return;
            }
            Ok(Found::Ready(r)) => {
                let how = if update::release_build() { "Updates → Install now" } else { "a build from source" };
                set_line(format!("{} · {} is out ({how})", update::current(), r.version));
                update::EVERY
            }
            Err(e) => {
                let e: String = e.to_string().chars().take(80).collect();
                set_line(format!("{} · update check failed ({e})", update::current()));
                Duration::from_secs(3600)
            }
        };
        tokio::time::sleep(next).await;
    }
}

/// No character in town, on a trip, trading or depositing, and no game window open.
fn quiet(app: &AppHandle, fleet: &Fleet) -> bool {
    let snap = fleet.snapshot();
    web_open_ids(app).is_empty()
        && snap["accounts"].as_array().into_iter().flatten().all(|a| a["running"] != true || a["phase"] != "world" || update::free_to_restart(a["bot"]["status"].as_str().unwrap_or("")))
}

/// A release is ready and the moment is quiet (or an hour has passed): install it, take every
/// character out of the world, and start the new version, which starts the same characters again.
async fn install_when_quiet(app: AppHandle, fleet: Arc<Fleet>) {
    let r = {
        let u = UPDATE.lock().unwrap();
        let Some(r) = u.ready.clone() else { return };
        let waited = u.ready_since.is_some_and(|t| t.elapsed() >= Duration::from_secs(3600));
        if !waited && !quiet(&app, &fleet) {
            return;
        }
        r
    };
    UPDATE.lock().unwrap().ready = None;
    set_line(format!("{} · installing {}", update::current(), r.version));
    if let Err(e) = update::apply(&r, "nix-deck").await {
        set_line(format!("{} · {} failed: {e:#}", update::current(), r.version));
        return;
    }
    set_line(format!("{} in place: restarting", r.version));
    CLOSING.store(true, Ordering::Relaxed);
    let ids: Vec<String> = fleet.snapshot()["accounts"].as_array().into_iter().flatten().filter(|a| a["running"] == true).filter_map(|a| a["id"].as_str().map(String::from)).collect();
    let _ = std::fs::write(data_dir().join(RESUME), serde_json::to_string(&ids).unwrap_or_default());
    for (label, w) in app.webview_windows() {
        if label != "main" {
            let _ = w.destroy();
        }
    }
    for id in &ids {
        fleet.stop_and_wait(id, STOP_WAIT).await;
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(std::env::args().skip(1)).spawn();
    }
    app.exit(0);
}

/// After an update restart: the characters that were running start again, a few seconds apart.
fn resume_after_update(fleet: Arc<Fleet>) {
    let file = data_dir().join(RESUME);
    let Ok(text) = std::fs::read_to_string(&file) else { return };
    let _ = std::fs::remove_file(&file);
    let ids: Vec<String> = serde_json::from_str(&text).unwrap_or_default();
    tauri::async_runtime::spawn(async move {
        for (i, id) in ids.iter().enumerate() {
            tokio::time::sleep(Duration::from_secs(if i < 8 { 1 } else { 7 })).await;
            let _ = fleet.start(id, false);
        }
    });
}

/// The data folder and the folder for logs and caches, set before any thread starts: the library
/// reads them from the environment. Elsewhere than Windows the data folder is ~/.local/share/nixdeck.
fn folders() {
    let data = nix_native::paths::data_dir().unwrap_or_else(|| {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_else(|| std::path::PathBuf::from("."));
        home.join(".local").join("share").join("nixdeck")
    });
    let _ = std::fs::create_dir_all(&data);
    // SAFETY: at the start of main, before the runtime or any window starts a thread.
    unsafe {
        if nix_native::paths::data_dir().is_none() {
            std::env::set_var("NIXDECK_DATA_DIR", &data);
        }
        if std::env::var_os("NIXDECK_OUT_DIR").is_none_or(|d| d.is_empty()) {
            std::env::set_var("NIXDECK_OUT_DIR", data.join("out"));
        }
    }
}

/// The Inventory tab; for a character on the server, its bag and pet from the server's detail.
#[tauri::command]
fn inventory(fleet: State<Arc<Fleet>>, id: String) -> Value {
    if on_server(&id).is_some() {
        return vps_detail(&id).map(|d| d["inventory"].clone()).unwrap_or(Value::Null);
    }
    fleet.inventory(&id)
}

/// The Item filter tab's drops; the server does not send them, so null for a character there.
#[tauri::command]
fn drops(fleet: State<Arc<Fleet>>, id: String) -> Value {
    if on_server(&id).is_some() {
        return Value::Null;
    }
    fleet.drops(&id)
}

/// The icons of these skills (the page keeps them).
#[tauri::command]
async fn skill_icons(fleet: State<'_, Arc<Fleet>>, ids: Vec<u32>) -> Result<Value, String> {
    fleet.skill_icons(&ids).await.map_err(|e| format!("{e:#}"))
}

/// Every item of the game, for the item rules (the page keeps it).
#[tauri::command]
async fn item_catalog(fleet: State<'_, Arc<Fleet>>) -> Result<Vec<Value>, String> {
    fleet.item_catalog().await.map_err(|e| format!("{e:#}"))
}

/// The Storage tab: every character's stock files, the server's characters from the server
/// (server::merge_stock). When it cannot be reached, this deck's copies from the move show.
#[tauri::command]
async fn stock(fleet: State<'_, Arc<Fleet>>) -> Result<Value, String> {
    let local = fleet.stock();
    let (host, ids) = fleet::remote();
    let s = server::load();
    if ids.is_empty() || !s.configured() || s.host != host {
        return Ok(local);
    }
    let names: Vec<String> = fleet::saved_accounts().unwrap_or_default().into_iter().filter(|a| ids.contains(&a.id)).map(|a| if a.character.is_empty() { a.label } else { a.character }).collect();
    let fresh = |at: &Instant, r: &Result<Value, String>| at.elapsed() < Duration::from_secs(if r.is_ok() { 60 } else { 20 });
    let cached = VPS_STOCK.lock().unwrap().as_ref().filter(|(h, at, r)| *h == host && fresh(at, r)).map(|(_, _, r)| r.clone());
    let theirs = match cached {
        Some(r) => r,
        None => {
            let s = server_or_err()?;
            let r = blocking(move || server::call(&s, "GET", "/api/stock", b"", Duration::from_secs(30))).await;
            *VPS_STOCK.lock().unwrap() = Some((host.clone(), Instant::now(), r.clone()));
            r
        }
    };
    match theirs {
        Ok(v) => Ok(server::merge_stock(&local, &v, &names, &host)),
        Err(e) => {
            let mut local = local;
            local["note"] = serde_json::json!(format!("{host}'s characters as they were when they moved: {e}"));
            Ok(local)
        }
    }
}

#[tauri::command]
fn alert_settings(fleet: State<Arc<Fleet>>) -> Value {
    fleet.alert_settings()
}

#[tauri::command]
fn save_alert_settings(fleet: State<Arc<Fleet>>, settings: Value) -> Result<Value, String> {
    fleet.save_alert_settings(&settings).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn gold_settings(fleet: State<Arc<Fleet>>) -> Value {
    fleet.gold_settings()
}

#[tauri::command]
fn save_gold_settings(fleet: State<Arc<Fleet>>, settings: Value) -> Result<Value, String> {
    fleet.save_gold_settings(&settings).map_err(|e| format!("{e:#}"))
}

/// "Deposit gold now" for these accounts (exchange.rs): the names asked.
#[tauri::command]
fn deposit_now(fleet: State<Arc<Fleet>>, ids: Vec<String>) -> Result<Vec<String>, String> {
    fleet.deposit_now(&ids).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn test_alert(fleet: State<'_, Arc<Fleet>>, webhook: String) -> Result<(), String> {
    fleet.test_alert(&webhook).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn game_logins(fleet: State<'_, Arc<Fleet>>) -> Result<Value, String> {
    fleet.game_logins().await.map_err(|e| format!("{e:#}"))
}

/// One account's game login only (Create characters for the selected account).
#[tauri::command]
async fn game_login(fleet: State<'_, Arc<Fleet>>, id: String) -> Result<Value, String> {
    fleet.game_login(&id).await.map_err(|e| format!("{e:#}"))
}

/// The login's characters the deck has no row for, added as rows (fleet.rs add_login_characters).
#[tauri::command]
async fn add_login_characters(fleet: State<'_, Arc<Fleet>>, id: String, names: Vec<String>, group: String) -> Result<Vec<String>, String> {
    fleet.add_login_characters(&id, &names, &group).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn create_characters(fleet: State<'_, Arc<Fleet>>, id: String, count: usize, model: String, weapon: u8, armour: u8, group: String, template: String) -> Result<Value, String> {
    fleet.create_characters(&id, count, &model, weapon, armour, &group, &template).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
async fn map_tile(fleet: State<'_, Arc<Fleet>>, rx: u8, rz: u8) -> Result<Value, String> {
    fleet.map_tile(rx, rz).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn save_map_tile(fleet: State<Arc<Fleet>>, rx: u8, rz: u8, png: String) -> Result<(), String> {
    fleet.save_map_tile(rx, rz, &png).map_err(|e| format!("{e:#}"))
}

/// The Chat tab; for a character on the server, its chat from the server's detail (read only:
/// `remote` says so).
#[tauri::command]
fn chat(fleet: State<Arc<Fleet>>, id: String) -> Value {
    if let Some(host) = on_server(&id) {
        let mut c = vps_detail(&id).map(|d| d["chat"].clone()).filter(Value::is_object).unwrap_or_else(|| serde_json::json!({ "lines": [], "lastWhisperer": "" }));
        c["remote"] = serde_json::json!(host);
        return c;
    }
    fleet.chat(&id, 300)
}

#[tauri::command]
fn send_chat(fleet: State<Arc<Fleet>>, id: String, channel: u8, target: String, text: String) -> Result<(), String> {
    not_on_server(&id)?;
    fleet.send_chat(&id, channel, &target, &text).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn reset_stats(fleet: State<Arc<Fleet>>, id: Option<String>) {
    fleet.reset_stats_of(id.as_deref());
}

#[tauri::command]
fn stop_all(fleet: State<Arc<Fleet>>) {
    fleet.stop_all();
}

/// Where the webview keeps its profile: NIX Deck's own data folder, or next to the exe when that
/// cannot be written.
fn webview_data_dir() -> std::path::PathBuf {
    let writable = |d: &std::path::Path| std::fs::create_dir_all(d).is_ok() && std::fs::write(d.join(".probe"), b"ok").is_ok();
    let d = data_dir().join("deck-webview");
    if writable(&d) {
        return d;
    }
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_default();
    exe.join("deck-data")
}

/// The game windows' own WebView2 folder, beside the deck's: one environment (browser, GPU and
/// network processes) that every game window shares, and that ends completely when the last
/// game window closes, so going back to headless gives all of its memory back.
fn game_data_dir() -> std::path::PathBuf {
    let deck = webview_data_dir();
    let name = format!("{}-game", deck.file_name().and_then(|n| n.to_str()).unwrap_or("webview"));
    deck.with_file_name(name)
}

fn main() {
    nix_native::sys::limit_arenas();
    let own_folder = std::env::var_os("NIXDECK_DATA_DIR").is_some_and(|d| !d.is_empty());
    folders();
    startup::opened(&data_dir(), own_folder || dry_run());
    if let Ok(exe) = std::env::current_exe() {
        update::clean_up(&exe);
    }
    let fleet = Arc::new(Fleet::new(API).expect("http client"));
    resume_after_update(fleet.clone());
    let cache = packs::Cache::open().unwrap_or_else(|| packs::Cache::with_dir(data_dir().join("asset-packs"), false, data_dir()));
    let files = GameFiles { cache };
    tauri::Builder::default()
        .manage(fleet)
        .manage(files)
        // Game files for webviews that cannot intercept https (pack_mirror.rs). Answered off the
        // main thread: a range can be megabytes of disk.
        .register_asynchronous_uri_scheme_protocol(packs::MIRROR_SCHEME, |ctx, request, responder| {
            let cache = ctx.app_handle().state::<GameFiles>().cache.clone();
            std::thread::spawn(move || responder.respond(pack_mirror::respond(&cache, &request)));
        })
        .invoke_handler(tauri::generate_handler![snapshot, web_open, web_close, start, stop, stop_all, open_log, profile_view, profile_edit, skills, save_account, remove_account, profile_import, profile_new, profile_copy, reset_stats, inventory, drops, item_catalog, skill_icons, start_settings, save_start_settings, start_all_on_open, stock, alert_settings, save_alert_settings, gold_settings, save_gold_settings, deposit_now, test_alert, map_tile, save_map_tile, chat, send_chat, game_logins, game_login, create_characters, add_login_characters, reorder, update_info, save_update_settings, install_update_now, bug_report, send_bug_report, tipjar_shown, open_kofi, server_settings, save_server_settings, server_test, server_setup, server_move, server_bring_back, server_status, server_settings_review, server_settings_send, server_settings_keep, server_action, server_log, game_files, game_files_download, game_files_pause, game_files_remove])
        .setup(|app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title(format!("NIX Deck {}", update::current()))
                .inner_size(1320.0, 820.0)
                .min_inner_size(900.0, 560.0)
                .data_directory(webview_data_dir())
                .build()?;
            tauri::async_runtime::spawn(update_checks());
            let files = app.state::<GameFiles>();
            if files.cache.wants_download() {
                files.spawn_run(true);
            }
            let handle = app.handle().clone();
            let fleet = app.state::<Arc<Fleet>>().inner().clone();
            if !dry_run() {
                tauri::async_runtime::spawn(outage_loop(handle.clone(), fleet.clone()));
            }
            tauri::async_runtime::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_secs(1));
                let mut n = 0u64;
                loop {
                    tick.tick().await;
                    let mut s = snapshot_of(&handle, &fleet);
                    tipjar_tick(&mut s);
                    let _ = handle.emit("snapshot", s);
                    // Alerts and the watchdog every 5 s (NIX Deck's poll).
                    n += 1;
                    if n % 60 == 0 {
                        tokio::task::spawn_blocking(nix_native::sys::trim_memory);
                    }
                    if n % 5 == 0 {
                        fleet.watch();
                        install_when_quiet(handle.clone(), fleet.clone()).await;
                    }
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            let app = window.app_handle().clone();
            match event {
                // Closing the deck: every character leaves the world cleanly first, then it ends.
                tauri::WindowEvent::CloseRequested { api, .. } if window.label() == "main" => {
                    api.prevent_close();
                    close_deck(app);
                }
                // A game window closed, by its X or by Back to bot: the character goes back to the bot.
                tauri::WindowEvent::Destroyed if window.label().starts_with("game-") => {
                    if CLOSING.load(Ordering::Relaxed) || dry_run() {
                        return;
                    }
                    let label = window.label().to_string();
                    let Some(id) = nix_native::fleet::saved_accounts().unwrap_or_default().into_iter().find(|a| game_label(&a.id) == label).map(|a| a.id) else { return };
                    tauri::async_runtime::spawn(async move {
                        back_to_bot(&app, &id).await;
                    });
                }
                _ => {}
            }
        })
        .run(tauri::generate_context!())
        .expect("NIX Deck");
}
