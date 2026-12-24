//! The characters NIX Deck runs: NIX Deck's saved accounts, each started as a hunting session in
//! this process and stopped cleanly (back to character select), plus a snapshot for the GUI.
//!
//! Parts (sending chat) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::{
    client::{self, Live, Login},
    sys,
};

/// A party leader's spot edit (the hunt center first) and the edits that travel with it.
const SPOT_EDITS: [&str; 3] = ["hunt.center", "hunt.radius", "leveling.spots"];

/// One saved NIX Deck account (accounts.json), without its secrets.
#[derive(Debug, Clone)]
pub struct Account {
    pub id: String,
    pub label: String,
    pub group: String,
    pub character: String,
    pub server: String,
    pub has_login: bool,
    /// MuteAlerts: no Discord alerts for this account.
    pub mute: bool,
    login: Option<(String, String)>,
}

pub fn accounts_path() -> Result<PathBuf> {
    // Tests point this at a temporary folder (never the player's own accounts).
    Ok(crate::paths::data_dir().ok_or_else(|| anyhow!("no data folder: neither NIXDECK_DATA_DIR nor LOCALAPPDATA is set"))?.join("accounts.json"))
}

/// Whether NIX Deck's data folder takes a new file. A program started from a folder with a Low
/// integrity label runs at Low integrity and may not write there: every save would fail.
fn data_writable() -> Result<()> {
    let dir = accounts_path()?.parent().ok_or_else(|| anyhow!("no data folder"))?.to_path_buf();
    std::fs::create_dir_all(&dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    let probe = dir.join(format!(".write-check-{}", std::process::id()));
    std::fs::write(&probe, b"ok").with_context(|| format!("Cannot write in {}", dir.display()))?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// The accounts another host runs (`nix-export` lists them in remote.json beside accounts.json).
/// This deck does not start them: a second login of the same character replaces the first (BYE 6).
pub fn remote_path() -> Result<PathBuf> {
    Ok(accounts_path()?.with_file_name("remote.json"))
}

/// (where they run, account ids) from remote.json; nothing when there is none.
pub fn remote() -> (String, Vec<String>) {
    let Ok(text) = remote_path().and_then(|p| Ok(std::fs::read_to_string(p)?)) else { return (String::new(), vec![]) };
    let Ok(doc) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else { return (String::new(), vec![]) };
    let ids = doc["accounts"].as_array().into_iter().flatten().filter_map(|a| a["id"].as_str()).map(String::from).collect();
    (doc["host"].as_str().unwrap_or("the VPS").to_string(), ids)
}

/// An error when the account runs on another host (remote.json).
pub fn check_not_remote(account: &Account) -> Result<()> {
    let (host, ids) = remote();
    if ids.contains(&account.id) {
        bail!(
            "{} runs on {host} (listed in {}). Bring it back first (the Server window's Bring back, or stop it there and run `nix-export --unmark`)",
            account.label,
            remote_path()?.display()
        );
    }
    Ok(())
}

/// remote.json written whole: these accounts (`{id, label, character}`) run on `host`.
pub fn write_remote(host: &str, accounts: &[Value]) -> Result<()> {
    let path = remote_path()?;
    let doc = json!({
        "host": host,
        "exportedAt": crate::logfile::iso_now(),
        "note": "These accounts run on another host, so this deck does not start them. NIX Deck's Bring back (or `nix-export --unmark`) removes them.",
        "accounts": accounts,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?).with_context(|| format!("Cannot write {}", path.display()))
}

/// More accounts on `host` (Move to VPS). One host at a time: accounts listed for another host
/// must come back first.
pub fn add_remote(host: &str, accounts: &[Value]) -> Result<()> {
    let (was, ids) = remote();
    if !ids.is_empty() && was != host {
        bail!("{} character(s) are listed as running on {was}: bring them back (or `nix-export --unmark`) before moving others to {host}", ids.len());
    }
    let mut list: Vec<Value> = match std::fs::read_to_string(remote_path()?) {
        Ok(t) => serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok().and_then(|d| d["accounts"].as_array().cloned()).unwrap_or_default(),
        Err(_) => vec![],
    };
    for a in accounts {
        if !list.iter().any(|x| x["id"] == a["id"]) {
            list.push(a.clone());
        }
    }
    write_remote(host, &list)
}

/// These accounts run here again (Bring back); remote.json goes when it lists nobody.
pub fn remove_remote(ids: &[String]) -> Result<()> {
    let path = remote_path()?;
    let Ok(text) = std::fs::read_to_string(&path) else { return Ok(()) };
    let doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).with_context(|| path.display().to_string())?;
    let list: Vec<Value> = doc["accounts"].as_array().into_iter().flatten().filter(|a| !a["id"].as_str().is_some_and(|i| ids.iter().any(|x| x == i))).cloned().collect();
    if list.is_empty() {
        return std::fs::remove_file(&path).with_context(|| path.display().to_string());
    }
    write_remote(doc["host"].as_str().unwrap_or("the VPS"), &list)
}

/// NIX Deck's minimap tiles (MinimapTiles.cs): `<rx>x<rz>.png`, or `.none` for open sea.
fn minimap_dir() -> Result<PathBuf> {
    Ok(accounts_path()?.parent().ok_or_else(|| anyhow!("no data folder"))?.join("minimap"))
}

/// NIX Deck's saved accounts (the DPAPI-protected logins stay protected until a start).
pub fn saved_accounts() -> Result<Vec<Account>> {
    let path = accounts_path()?;
    let text = std::fs::read_to_string(&path).with_context(|| path.display().to_string())?;
    let rows: Vec<Value> = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    Ok(rows
        .iter()
        .map(|a| {
            let s = |k: &str| a[k].as_str().unwrap_or("").to_string();
            let login = match (a["LoginProtected"].as_str(), a["PasswordProtected"].as_str()) {
                (Some(l), Some(p)) => Some((l.to_string(), p.to_string())),
                _ => None,
            };
            Account { id: s("Id"), label: s("Label"), group: s("Group"), character: s("Character"), server: s("Server"), has_login: login.is_some(), mute: a["MuteAlerts"].as_bool().unwrap_or(false), login }
        })
        .collect())
}

/// What the deck's account dialog sends. Login and password: both to set them, both empty to keep
/// the saved ones (an edit), never one alone.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct AccountInput {
    pub id: Option<String>,
    pub label: String,
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub server: String,
    #[serde(default)]
    pub character: String,
    #[serde(default)]
    pub login: String,
    #[serde(default)]
    pub password: String,
    /// MuteAlerts; None keeps it.
    #[serde(default)]
    pub mute: Option<bool>,
}

/// Held while the accounts file is read, changed and written back, so two changes made at the same
/// time (a session saving its character while the deck saves an edit) cannot lose each other's.
/// Never held across an `.await`.
static ACCOUNTS_LOCK: Mutex<()> = Mutex::new(());

fn lock_accounts() -> std::sync::MutexGuard<'static, ()> {
    ACCOUNTS_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn accounts_raw() -> Result<Vec<Value>> {
    let path = accounts_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(serde_json::from_str(text.trim_start_matches('\u{feff}'))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e).with_context(|| path.display().to_string()),
    }
}

/// AccountStore.Save: a temporary file, the previous list kept as .bak, then the new one in place.
fn save_accounts(rows: &[Value]) -> Result<()> {
    let path = accounts_path()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Readable by the owner only (Unix): the file may hold logins (sys.rs).
    if path.exists() {
        let bak = path.with_extension("json.bak");
        std::fs::copy(&path, &bak).context("Cannot keep the previous accounts as .bak")?;
        sys::make_private(&bak).with_context(|| format!("Cannot make {} private", bak.display()))?;
    }
    sys::write_private(&path, serde_json::to_string_pretty(rows)?.as_bytes()).with_context(|| format!("Cannot save {}", path.display()))?;
    Ok(())
}

/// A new account id as Accounts.cs makes one: 12 hex characters.
fn new_id(taken: &[Value]) -> String {
    use std::hash::{BuildHasher, Hasher};
    loop {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        let id = format!("{:016x}", h.finish())[..12].to_string();
        if !taken.iter().any(|a| a["Id"].as_str() == Some(id.as_str())) {
            return id;
        }
    }
}

/// Add an account (no id) or change one; the login is encrypted for this Windows user as NIX Deck
/// does. Every other field NIX Deck keeps (LoadBot, AutoLogin, BotProfile, ...) is left as it was.
pub fn save_account(input: &AccountInput) -> Result<String> {
    let clean = |s: &str| s.trim().to_string();
    let (label, group, server, character) = (clean(&input.label), clean(&input.group), clean(&input.server), clean(&input.character));
    if label.is_empty() || label.chars().count() > 64 {
        bail!("Give the account a name (up to 64 characters)");
    }
    for (what, v) in [("Group", &group), ("Server", &server), ("Character", &character)] {
        if v.chars().count() > 64 || v.chars().any(char::is_control) {
            bail!("{what}: up to 64 printable characters");
        }
    }
    let (login, password) = (input.login.trim(), input.password.as_str());
    if login.is_empty() != password.is_empty() {
        bail!("Enter both the login and the password, or neither to keep the saved ones");
    }
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let index = match &input.id {
        Some(id) => Some(rows.iter().position(|a| a["Id"].as_str() == Some(id.as_str())).ok_or_else(|| anyhow!("No such account"))?),
        None => None,
    };
    if index.is_none() && login.is_empty() {
        bail!("A new account needs its login and password");
    }
    let row = match index {
        Some(i) => &mut rows[i],
        None => {
            let id = new_id(&rows);
            rows.push(json!({
                "Id": id, "Label": "", "Group": "", "LoadBot": true, "LoginProtected": null, "PasswordProtected": null,
                "AutoLogin": false, "Server": "", "Character": "", "HuntOnEnter": false, "MuteAlerts": false, "BotProfile": "", "Unverified": false,
            }));
            rows.last_mut().unwrap()
        }
    };
    row["Label"] = json!(label);
    row["Group"] = json!(group);
    row["Server"] = json!(server);
    row["Character"] = json!(character);
    if let Some(m) = input.mute {
        row["MuteAlerts"] = json!(m);
    }
    if !login.is_empty() {
        // The replaced login's password-store items go (sys.rs forget).
        let old: Vec<String> = ["LoginProtected", "PasswordProtected"].iter().filter_map(|k| row[*k].as_str().map(String::from)).collect();
        row["LoginProtected"] = json!(crate::sys::protect(login)?);
        row["PasswordProtected"] = json!(crate::sys::protect(password)?);
        old.iter().for_each(|s| crate::sys::forget(s));
        // Unverified marks a login made by "Create a game account"; one typed in here is the player's own.
        row["Unverified"] = json!(false);
    }
    let id = row["Id"].as_str().unwrap_or("").to_string();
    save_accounts(&rows)?;
    Ok(id)
}

/// The deck's rows grouped by game login (the same login on the same server). Logins are
/// compared decrypted and case-blind; a row without a login is left out.
pub fn logins_of(accounts: &[Account]) -> Vec<Vec<Account>> {
    let mut groups: Vec<(String, Vec<Account>)> = vec![];
    for a in accounts {
        let Some((l, _)) = &a.login else { continue };
        let Ok(id) = sys::unprotect(l) else { continue };
        let key = format!("{}|{}", id.trim().to_lowercase(), a.server.trim().to_lowercase());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, g)) => g.push(a.clone()),
            None => groups.push((key, vec![a.clone()])),
        }
    }
    groups.into_iter().map(|(_, g)| g).collect()
}

/// New rows for characters made on `source`'s login: the same encrypted login, server and alert
/// setting, the character's name as label and character, in `group`.
pub fn add_character_rows(source_id: &str, names: &[String], group: &str) -> Result<Vec<String>> {
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let source = rows.iter().find(|a| a["Id"].as_str() == Some(source_id)).cloned().ok_or_else(|| anyhow!("No such account"))?;
    let mut ids = vec![];
    for name in names {
        let id = new_id(&rows);
        let mut row = source.clone();
        row["Id"] = json!(id);
        row["Label"] = json!(name);
        row["Character"] = json!(name);
        row["Group"] = json!(group.trim());
        row["BotProfile"] = json!("");
        rows.push(row);
        ids.push(id);
    }
    save_accounts(&rows)?;
    Ok(ids)
}

/// The rows in a new order (NIX Deck's drag; the order is the start order of Start all), and the
/// dragged row `moved` into `group`. `ids` must name every row once; nothing else changes.
pub fn reorder(ids: &[String], moved: &str, group: &str) -> Result<()> {
    if group.chars().count() > 64 || group.chars().any(char::is_control) {
        bail!("Group: up to 64 printable characters");
    }
    let _lock = lock_accounts();
    let rows = accounts_raw()?;
    let mut by_id: HashMap<String, Value> = rows.iter().filter_map(|a| Some((a["Id"].as_str()?.to_string(), a.clone()))).collect();
    if ids.len() != rows.len() || ids.iter().any(|i| !by_id.contains_key(i)) || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        bail!("The account list changed meanwhile: try again");
    }
    let mut out: Vec<Value> = ids.iter().map(|i| by_id.remove(i).unwrap()).collect();
    let row = out.iter_mut().find(|a| a["Id"].as_str() == Some(moved)).ok_or_else(|| anyhow!("No such account"))?;
    row["Group"] = json!(group.trim());
    save_accounts(&out)
}

/// Save the character a row enters (Character), nothing else.
pub fn set_character(id: &str, character: &str) -> Result<()> {
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let row = rows.iter_mut().find(|a| a["Id"].as_str() == Some(id)).ok_or_else(|| anyhow!("No such account"))?;
    row["Character"] = json!(character);
    save_accounts(&rows)
}

/// A session entered `entered` on a row that names no character: save it as the row's Character, so
/// the deck's settings, stock and log files carry the in-game name the bot loads them by (an import on
/// a row keyed by its label would land where the bot never looks). A row with a character is left alone.
/// Returns whether it saved.
pub fn remember_entered(id: &str, entered: &str) -> Result<bool> {
    let entered = entered.trim();
    if entered.is_empty() {
        return Ok(false);
    }
    // The check and the write are one step under the lock: a character saved meanwhile stays.
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let Some(row) = rows.iter_mut().find(|a| a["Id"].as_str() == Some(id)).filter(|a| a["Character"].as_str().unwrap_or("").trim().is_empty()) else { return Ok(false) };
    row["Character"] = json!(entered);
    save_accounts(&rows)?;
    Ok(true)
}

pub fn remove_account(id: &str) -> Result<()> {
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let before = rows.len();
    let gone: Vec<String> = rows.iter().filter(|a| a["Id"].as_str() == Some(id)).flat_map(|a| ["LoginProtected", "PasswordProtected"].map(|k| a[k].as_str().map(String::from))).flatten().collect();
    rows.retain(|a| a["Id"].as_str() != Some(id));
    if rows.len() == before {
        bail!("No such account");
    }
    save_accounts(&rows)?;
    gone.iter().for_each(|s| crate::sys::forget(s));
    Ok(())
}

/// The most rows one Move to VPS may bring.
pub const IMPORT_MAX: usize = 500;
/// The largest profile or stock file a moved row may bring.
const IMPORT_FILE_MAX: usize = 4 << 20;

fn plain_ok(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.starts_with(sys::PLAIN) && sys::unprotect(s).is_ok_and(|t| !t.is_empty()))
}

/// Logins saved `plain:` sealed now, when this host seals (NIXBOT_KEY_FILE set, or a keyring):
/// for a server that ran without a key file before. The .bak copy is replaced too, so no plain
/// login stays behind in it. Returns how many accounts were sealed.
pub fn seal_saved_logins() -> Result<usize> {
    if !sys::seals() {
        return Ok(0);
    }
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let mut sealed = 0;
    for row in rows.iter_mut() {
        let mut changed = false;
        for k in ["LoginProtected", "PasswordProtected"] {
            if let Some(v) = row[k].as_str().filter(|v| v.starts_with(sys::PLAIN)) {
                let text = sys::unprotect(v)?;
                row[k] = json!(sys::protect(&text)?);
                changed = true;
            }
        }
        sealed += changed as usize;
    }
    if sealed > 0 {
        save_accounts(&rows)?;
        let path = accounts_path()?;
        let bak = path.with_extension("json.bak");
        sys::write_private(&bak, &std::fs::read(&path)?).with_context(|| format!("Cannot replace {}", bak.display()))?;
    }
    Ok(sealed)
}

/// Rows a deck sent with Move to VPS (export::payload: `{row, profile, stock}` each), checked and
/// saved on this host: its accounts.json (private, logins as `plain:` as nix-export writes them),
/// the characters' profiles and stock files. A row with an id already saved replaces it. Returns
/// the ids saved. Nothing is saved when any row is refused; the error never holds a login.
pub fn import_accounts(entries: &[Value]) -> Result<Vec<String>> {
    if entries.is_empty() || entries.len() > IMPORT_MAX {
        bail!("send 1 to {IMPORT_MAX} accounts");
    }
    let text_ok = |v: &str, max: usize| v.chars().count() <= max && !v.chars().any(char::is_control);
    let mut checked: Vec<(Value, String, Option<String>, Option<String>)> = vec![];
    for (i, e) in entries.iter().enumerate() {
        let row = &e["row"];
        let id = row["Id"].as_str().unwrap_or("");
        if id.is_empty() || id.len() > 40 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            bail!("account {}: a bad or missing Id", i + 1);
        }
        let label = row["Label"].as_str().unwrap_or("").trim();
        if label.is_empty() || !text_ok(label, 64) {
            bail!("account {id}: Label must be 1 to 64 printable characters");
        }
        for k in ["Group", "Server", "Character"] {
            if !row[k].is_null() && !row[k].as_str().is_some_and(|v| text_ok(v, 64)) {
                bail!("account {id}: {k} must be up to 64 printable characters");
            }
        }
        if !plain_ok(&row["LoginProtected"]) || !plain_ok(&row["PasswordProtected"]) {
            bail!("account {id}: the login must come as plain: values (export.rs)");
        }
        if checked.iter().any(|(r, ..)| r["Id"].as_str() == Some(id)) {
            bail!("account {id} is sent twice");
        }
        let file = |k: &str| -> Result<Option<String>> {
            match &e[k] {
                Value::Null => Ok(None),
                Value::String(t) if t.len() <= IMPORT_FILE_MAX && serde_json::from_str::<Value>(t).is_ok_and(|v| v.is_object()) => Ok(Some(t.clone())),
                _ => bail!("account {id}: {k} must be a JSON object's text, up to {} MB", IMPORT_FILE_MAX >> 20),
            }
        };
        let (profile, stock) = (file("profile")?, file("stock")?);
        let c = row["Character"].as_str().unwrap_or("").trim();
        let name = if c.is_empty() { label.to_string() } else { c.to_string() };
        checked.push((row.clone(), name, profile, stock));
    }
    let _lock = lock_accounts();
    let mut rows = accounts_raw()?;
    let mut ids = vec![];
    for (mut row, name, profile, stock) in checked {
        // The logins came `plain:` (checked above); saved the way this host keeps them: sealed
        // when it can (a key file or a keyring), else as they came.
        for k in ["LoginProtected", "PasswordProtected"] {
            let text = sys::unprotect(row[k].as_str().unwrap_or(""))?;
            row[k] = json!(sys::protect(&text)?);
        }
        let id = row["Id"].as_str().unwrap_or("").to_string();
        match rows.iter_mut().find(|r| r["Id"].as_str() == Some(id.as_str())) {
            Some(r) => *r = row,
            None => rows.push(row),
        }
        for (text, path) in [(profile, crate::profile::path_for(&name)), (stock, crate::stock::path_for(&name))] {
            if let (Some(text), Some(path)) = (text, path) {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
                }
                std::fs::write(&path, text).with_context(|| format!("Cannot write {}", path.display()))?;
            }
        }
        ids.push(id);
    }
    save_accounts(&rows)?;
    Ok(ids)
}

/// An account's character name and the texts of its profile and stock files (None: no file),
/// as Bring back takes them home.
pub fn files_of(id: &str) -> Result<(String, Option<String>, Option<String>)> {
    let a = saved_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| anyhow!("No such account"))?;
    let name = if a.character.is_empty() { a.label } else { a.character };
    let read = |p: Option<PathBuf>| p.and_then(|p| std::fs::read_to_string(p).ok());
    Ok((name.clone(), read(crate::profile::path_for(&name)), read(crate::stock::path_for(&name))))
}

/// The login for an account, decrypted with this Windows user's DPAPI key.
pub fn login_for(a: &Account, api: &str) -> Result<Login> {
    let (l, p) = a.login.as_ref().ok_or_else(|| anyhow!("{} has no saved login", a.label))?;
    Ok(Login {
        label: a.label.clone(),
        api: api.to_string(),
        id: sys::unprotect(l)?,
        password: sys::unprotect(p)?,
        server: a.server.clone(),
        character: a.character.clone(),
        hunt: false,
        town_now: false,
        stop: None,
        on_entered: None,
    })
}

struct Running {
    live: client::Shared,
    stop: Arc<tokio::sync::Notify>,
    task: tokio::task::JoinHandle<()>,
    started: Instant,
}

pub struct Fleet {
    http: reqwest::Client,
    api: String,
    running: Mutex<BTreeMap<String, Running>>,
    /// Discord alerts and the watchdog (alerts.rs): settings.json, and the watch of each account.
    alert_settings: Mutex<crate::alerts::Settings>,
    monitor: Mutex<crate::alerts::Monitor>,
    /// The fleet-down alert: many characters out at once.
    fleet_watch: Mutex<crate::alerts::FleetWatch>,
    /// Each account's last bot event and when it happened: the bot stamps events with seconds
    /// since it started, which say nothing of how fresh the event is.
    last_events: Mutex<HashMap<String, (String, Instant)>>,
    /// When old log folders were last pruned (logfile::prune_old); None until the first watch.
    pruned_at: Mutex<Option<Instant>>,
    /// Why NIX Deck's data folder cannot be written (checked at start), if it cannot.
    data_error: Option<String>,
    /// Another place the alerts go besides Discord (nix-fleet's Telegram owner), if any.
    alert_relay: Mutex<Option<AlertRelay>>,
    /// Each skill's icon path, read once when the page first shows skills.
    skill_icons: tokio::sync::OnceCell<HashMap<u32, Arc<str>>>,
}

/// Alerts relayed beside Discord: each text is sent on `tx` while `active` (a Telegram owner is
/// paired); the per-kind settings, mutes and cooldowns are the same as Discord's.
#[derive(Clone)]
pub struct AlertRelay {
    pub tx: tokio::sync::mpsc::UnboundedSender<Relayed>,
    pub active: Arc<std::sync::atomic::AtomicBool>,
}

/// One relayed alert: its text (Discord markup) and, for a SoX pickup, the item's icon path
/// (Fleet::item_icon) to show with it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Relayed {
    pub text: String,
    pub icon: Option<String>,
}

impl From<String> for Relayed {
    fn from(text: String) -> Relayed {
        Relayed { text, icon: None }
    }
}

impl Fleet {
    /// Relay the alerts to another place too (nix-fleet's Telegram bot).
    pub fn set_alert_relay(&self, relay: Option<AlertRelay>) {
        *self.alert_relay.lock().unwrap() = relay;
    }

    pub fn new(api: &str) -> Result<Fleet> {
        Ok(Fleet {
            http: reqwest::Client::builder().timeout(Duration::from_secs(60)).build()?,
            api: api.to_string(),
            running: Mutex::new(BTreeMap::new()),
            skill_icons: Default::default(),
            alert_settings: Mutex::new(crate::alerts::load()),
            monitor: Mutex::new(Default::default()),
            fleet_watch: Mutex::new(Default::default()),
            last_events: Mutex::new(HashMap::new()),
            pruned_at: Mutex::new(None),
            data_error: data_writable().err().map(|e| format!("{e:#}")),
            alert_relay: Mutex::new(None),
        })
    }

    /// Start an account hunting with its bot profile. Must be called inside a tokio runtime.
    pub fn start(&self, id: &str, town_now: bool) -> Result<()> {
        self.start_with(id, town_now, Live::default())
    }

    /// The watchdog's account restart: the account goes on spending on the last run's Item Mall ledger.
    fn restart(&self, id: &str) -> Result<()> {
        let mut live = Live::default();
        if let Some(r) = self.running.lock().unwrap().get(id) {
            live.take_over_mall(&r.live.lock().unwrap());
        }
        self.start_with(id, false, live)
    }

    fn start_with(&self, id: &str, town_now: bool, live: Live) -> Result<()> {
        let mut running = self.running.lock().unwrap();
        if running.get(id).is_some_and(|r| !r.task.is_finished()) {
            bail!("already running");
        }
        let account = saved_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| anyhow!("no saved account {id}"))?;
        check_not_remote(&account)?;
        let mut login = login_for(&account, &self.api)?;
        login.hunt = true;
        login.town_now = town_now;
        let stop = Arc::new(tokio::sync::Notify::new());
        login.stop = Some(stop.clone());
        if account.character.trim().is_empty() {
            // The save runs off the session's task and takes this thread's data folder along (a test's own).
            let (row, dir) = (id.to_string(), crate::paths::current_override());
            login.on_entered = Some(Arc::new(move |name| {
                let (row, dir, name) = (row.clone(), dir.clone(), name.to_string());
                tokio::task::spawn_blocking(move || {
                    let _dir = crate::paths::TestDataDir::set_opt(dir);
                    if let Err(e) = remember_entered(&row, &name) {
                        eprintln!("could not save the entered character {name} on its row: {e:#}");
                    }
                });
            }));
        }
        let live: client::Shared = Arc::new(Mutex::new(live));
        let (l, h) = (live.clone(), self.http.clone());
        let name = if account.character.trim().is_empty() { account.label.clone() } else { account.character.clone() };
        let task = tokio::spawn(async move {
            crate::logfile::note(&name, &format!("session start{}", if town_now { " (--town-now)" } else { "" }));
            let ended = client::run(login, l, h).await;
            crate::logfile::note(&name, &match ended {
                Ok(()) => "session ended".to_string(),
                Err(e) => format!("session ended: {e:#}"),
            });
        });
        running.insert(id.to_string(), Running { live, stop, task, started: Instant::now() });
        Ok(())
    }

    /// Leave the world cleanly; a session not in the world yet is cut.
    pub fn stop(&self, id: &str) {
        let running = self.running.lock().unwrap();
        if let Some(r) = running.get(id) {
            let mut l = r.live.lock().unwrap();
            if r.task.is_finished() {
                // It gave up earlier: stopped by hand now, so nothing starts it again.
                if l.phase != "left" {
                    l.phase = "stopped".into();
                }
            } else if l.in_world_at.is_some() {
                r.stop.notify_one();
            } else {
                r.task.abort();
                l.phase = "stopped".into();
            }
        }
    }

    /// The characters started here that are not in the world though nobody stopped them and they did not
    /// leave by their own settings: (those that gave up, for a new start; whether others still try).
    pub fn fallen_out(&self) -> (Vec<String>, bool) {
        let (mut lost, mut trying) = (vec![], false);
        for (id, r) in self.running.lock().unwrap().iter() {
            let phase = r.live.lock().unwrap().phase.clone();
            match (r.task.is_finished(), phase.as_str()) {
                (_, "left" | "stopped") => {}
                (true, _) => lost.push(id.clone()),
                (false, "world") => {}
                (false, _) => trying = true,
            }
        }
        (lost, trying)
    }

    /// `stop`, then wait for the session to end (it has left the world and closed its
    /// connection), so the same login can be used elsewhere. A session still running after
    /// `wait` is cut. Returns whether it ended by itself.
    pub async fn stop_and_wait(&self, id: &str, wait: Duration) -> bool {
        self.stop(id);
        let until = Instant::now() + wait;
        loop {
            {
                let running = self.running.lock().unwrap();
                match running.get(id) {
                    None => return true,
                    Some(r) if r.task.is_finished() => return true,
                    Some(r) if Instant::now() >= until => {
                        r.task.abort();
                        r.live.lock().unwrap().phase = "stopped".into();
                        return false;
                    }
                    Some(_) => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// `start`, carrying the last run's stats, deaths, reconnects and chat into the new one
    /// (the character comes back from the game window as the same run).
    pub fn start_keeping(&self, id: &str) -> Result<()> {
        let prev = self.running.lock().unwrap().get(id).map(|r| r.live.clone());
        self.start(id, false)?;
        let Some(prev) = prev else { return Ok(()) };
        let running = self.running.lock().unwrap();
        if let Some(r) = running.get(id) {
            let mut old = prev.lock().unwrap();
            let mut new = r.live.lock().unwrap();
            new.stats_carried = old.stats_carried.plus(old.stats_session);
            new.stats_offset = old.stats_offset;
            new.deaths = old.deaths;
            new.reconnects = old.reconnects;
            new.chat = std::mem::take(&mut old.chat);
        }
        Ok(())
    }

    /// Whether the account's session is running.
    pub fn is_running(&self, id: &str) -> bool {
        self.running.lock().unwrap().get(id).is_some_and(|r| !r.task.is_finished())
    }

    fn character_of(id: &str) -> Result<String> {
        let account = saved_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| anyhow!("no saved account {id}"))?;
        Ok(if account.character.is_empty() { account.label } else { account.character })
    }

    /// The settings panel's values for an account's character (profile_edit.rs view).
    pub fn profile_view(&self, id: &str) -> Result<Value> {
        let name = Self::character_of(id)?;
        let record = crate::profile_edit::load_record(&name)?;
        let refs = crate::refs::shared_cache().lock().unwrap().values().next().cloned();
        Ok(crate::profile_edit::view(&record, &|skill| refs.as_ref().and_then(|r| r.skills.get(&skill)).map(|s| s.name.to_string())))
    }

    /// A bug report of this deck (bugreport.rs): its characters, their settings and recent logs, as
    /// the player sees it before sending.
    pub fn bug_report(&self) -> String {
        let (today, yesterday) = (crate::bugreport::day_folder(0), crate::bugreport::day_folder(1));
        self.bug_report_in(&crate::bugreport::logs_root(), &today, &yesterday, &crate::bugreport::Env::here())
    }

    /// `bug_report` with the log folder, its day names and the program's facts given (tests).
    pub fn bug_report_in(&self, logs: &std::path::Path, today: &str, yesterday: &str, env: &crate::bugreport::Env) -> String {
        let refs = crate::refs::shared_cache().lock().unwrap().values().next().cloned();
        let settings = |name: &str| -> Result<Value> {
            let record = crate::profile_edit::load_record(name)?;
            Ok(crate::profile_edit::view(&record, &|skill| refs.as_ref().and_then(|r| r.skills.get(&skill)).map(|s| s.name.to_string())))
        };
        crate::bugreport::build(&self.snapshot(), &settings, logs, today, yesterday, env)
    }

    /// Save edits ([path, value] pairs) to the character's settings; a running bot reloads them.
    pub fn profile_edit(&self, id: &str, edits: &[(String, Value)]) -> Result<Value> {
        let name = Self::character_of(id)?;
        crate::profile_edit::edit(&name, edits)?;
        if let Some(r) = self.running.lock().unwrap().get(id) {
            r.live.lock().unwrap().reload_profile = true;
        }
        let shared = self.share_spot(id, edits);
        let mut view = self.profile_view(id)?;
        if !shared.is_empty() {
            view["sharedWith"] = json!(shared);
        }
        Ok(view)
    }

    /// A party leader's new hunting spot goes to the rest of its party: the members this deck
    /// runs get the same hunt center (and the leveling spot switch, when the edit carries it).
    /// Returns the members' names that took it.
    fn share_spot(&self, id: &str, edits: &[(String, Value)]) -> Vec<String> {
        let spot: Vec<(String, Value)> = edits.iter().filter(|(k, _)| k == SPOT_EDITS[0] || SPOT_EDITS[1..].contains(&k.as_str())).cloned().collect();
        if !spot.iter().any(|(k, _)| k == SPOT_EDITS[0]) {
            return vec![];
        }
        let running = self.running.lock().unwrap();
        let Some(me) = running.get(id).and_then(|r| r.live.lock().unwrap().world.clone()) else { return vec![] };
        let party = &me["party"];
        if party["lead"] != true {
            return vec![];
        }
        let my_name = me["me"]["name"].as_str().unwrap_or("").to_string();
        let names: Vec<String> = party["members"].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str()).filter(|n| !n.is_empty() && *n != my_name).map(String::from).collect();
        let mut shared = vec![];
        for (other, r) in running.iter() {
            if other == id || r.task.is_finished() {
                continue;
            }
            let mut live = r.live.lock().unwrap();
            let Some(n) = live.world.as_ref().and_then(|w| w["me"]["name"].as_str()).map(String::from) else { continue };
            if !names.contains(&n) {
                continue;
            }
            match crate::profile_edit::edit(&n, &spot) {
                Ok(_) => {
                    live.reload_profile = true;
                    shared.push(n);
                }
                Err(e) => crate::logfile::note(&n, &format!("the party leader's hunting spot was not saved here: {e:#}")),
            }
        }
        shared
    }

    /// A running character's learned skills for the picker (empty when it is not in the world).
    pub fn skills(&self, id: &str) -> Value {
        let running = self.running.lock().unwrap();
        Value::Array(running.get(id).map(|r| r.live.lock().unwrap().skills.clone()).unwrap_or_default())
    }

    pub fn save_account(&self, input: &AccountInput) -> Result<String> {
        if let Some(id) = &input.id {
            if self.running.lock().unwrap().get(id).is_some_and(|r| !r.task.is_finished()) {
                bail!("Stop the character before changing its account");
            }
        }
        save_account(input)
    }

    pub fn remove_account(&self, id: &str) -> Result<()> {
        if self.running.lock().unwrap().get(id).is_some_and(|r| !r.task.is_finished()) {
            bail!("Stop the character before removing its account");
        }
        remove_account(id)?;
        self.running.lock().unwrap().remove(id);
        Ok(())
    }

    /// Import a browser backup file ("Export full backup") as the account's character's settings.
    pub fn profile_import(&self, id: &str, text: &str, file_name: &str) -> Result<Value> {
        let name = Self::character_of(id)?;
        crate::profile_edit::import(&name, text, file_name)?;
        if let Some(r) = self.running.lock().unwrap().get(id) {
            r.live.lock().unwrap().reload_profile = true;
        }
        self.profile_view(id)
    }

    /// New settings for an account's character that has none (profile_edit::new_plain).
    pub fn profile_new(&self, id: &str) -> Result<Value> {
        crate::profile_edit::new_plain(&Self::character_of(id)?)?;
        if let Some(r) = self.running.lock().unwrap().get(id) {
            r.live.lock().unwrap().reload_profile = true;
        }
        self.profile_view(id)
    }

    /// Copy one account's character's settings over others' (NIX Deck's "Copy bot settings"): all
    /// of them, or with `item_filter_only` just the item filter (profile_edit::copy_item_filter).
    /// Running bots take them at once.
    pub fn profile_copy(&self, from: &str, to: &[String], item_filter_only: bool, keep: &[String]) -> Result<usize> {
        let source = Self::character_of(from)?;
        let mut done = 0;
        for id in to.iter().filter(|t| t.as_str() != from) {
            let name = Self::character_of(id)?;
            if item_filter_only {
                crate::profile_edit::copy_item_filter(&source, &name)?;
            } else {
                crate::profile_edit::copy_keeping(&source, &name, keep)?;
            }
            if let Some(r) = self.running.lock().unwrap().get(id) {
                r.live.lock().unwrap().reload_profile = true;
            }
            done += 1;
        }
        Ok(done)
    }

    /// The Inventory tab: a running character's bag and pet (stock::bag), or null.
    pub fn inventory(&self, id: &str) -> Value {
        self.running.lock().unwrap().get(id).map(|r| r.live.lock().unwrap().inventory.clone()).unwrap_or(Value::Null)
    }

    /// The Item filter tab: the drops a running character saw, and why each was left (drop_log.rs).
    pub fn drops(&self, id: &str) -> Value {
        self.running.lock().unwrap().get(id).map(|r| r.live.lock().unwrap().drops.clone()).unwrap_or(Value::Null)
    }

    /// Every item of the game for the item rules (catalog.rs), read once.
    pub async fn item_catalog(&self) -> Result<Vec<Value>> {
        crate::catalog::load(&*client::shared_assets(&self.http, &self.api).await?).await
    }

    /// The fleet page's storage view: one account's character and its stock file (storage, bag),
    /// or null when none was written yet.
    pub fn stock_of(&self, id: &str) -> Result<(String, Value)> {
        let name = Self::character_of(id)?;
        let doc = crate::stock::read(&name).unwrap_or(Value::Null);
        Ok((name, doc))
    }

    /// An item icon (`item/china/weapon/sword_09`, from a refs icon path) as PNG, from the game's
    /// asset packs (kept on disk by hash after the first read). Since asset schema 6 (release
    /// protocol 28) the packs hold it as an NTX1 texture, decoded here (texture.rs); older builds
    /// had the PNG itself.
    pub async fn item_icon(&self, path: &str) -> Result<Vec<u8>> {
        self.icon(&format!("item/{}", path.trim_start_matches("item/"))).await
    }

    /// Any of the game's icons (`item/...`, `skill/china/cold_shield_a`) as PNG.
    async fn icon(&self, path: &str) -> Result<Vec<u8>> {
        let assets = client::shared_assets(&self.http, &self.api).await?;
        let base = format!("{}{path}", crate::assets::ICONS);
        if assets.has(&format!("{base}.texture")) {
            let raw = assets.read(&format!("{base}.texture")).await?;
            return crate::texture::to_png(&raw);
        }
        assets.read(&format!("{base}.png")).await
    }

    /// The icons of these skills for the page, `{id: "data:image/png;base64,..."}`; null for a skill the
    /// game has no icon for. One that could not be read now is left out.
    pub async fn skill_icons(&self, ids: &[u32]) -> Result<Value> {
        use base64::Engine;
        let paths = self
            .skill_icons
            .get_or_try_init(|| async { crate::catalog::load_skill_icons(&*client::shared_assets(&self.http, &self.api).await?).await })
            .await?;
        let mut out = serde_json::Map::new();
        for id in ids {
            let Some(path) = paths.get(id) else {
                out.insert(id.to_string(), Value::Null);
                continue;
            };
            if let Ok(png) = self.icon(path).await {
                out.insert(id.to_string(), json!(format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))));
            }
        }
        Ok(Value::Object(out))
    }

    /// The Storage tab: every character's storage, bag and pet from the stock files.
    pub fn stock(&self) -> Value {
        crate::stock::load_all()
    }

    /// Today's log file of an account's character (logfile.rs), if it exists.
    pub fn log_path(&self, id: &str) -> Result<std::path::PathBuf> {
        let account = saved_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| anyhow!("no saved account {id}"))?;
        let name = if account.character.is_empty() { account.label } else { account.character };
        let path = crate::logfile::path_for(&name);
        if !path.exists() {
            bail!("no log for {name} today");
        }
        Ok(path)
    }

    /// "Reset stats": every character's counters start again from zero (nothing stops).
    pub fn reset_stats(&self) {
        self.reset_stats_of(None)
    }

    /// One account's counters from zero (`Some(id)`), or every account's (`None`).
    pub fn reset_stats_of(&self, id: Option<&str>) {
        for (_, r) in self.running.lock().unwrap().iter().filter(|(k, _)| id.is_none_or(|i| i == k.as_str())) {
            let mut l = r.live.lock().unwrap();
            l.stats_offset = l.stats_carried.plus(l.stats_session);
        }
    }

    /// The Alerts and Watchdog dialogs' view of settings.json (the webhook decrypted, as NIX Deck shows it).
    pub fn alert_settings(&self) -> Value {
        let s = self.alert_settings.lock().unwrap().clone();
        json!({
            "webhook": s.webhook.unwrap_or_default(),
            "off": s.off,
            "kinds": crate::alerts::KINDS.iter().map(|(k, t)| json!({ "kind": k, "text": t })).collect::<Vec<_>>(),
            "watchdogOn": s.watchdog_on, "watchdogMinutes": s.watchdog_minutes, "watchdogAction": s.watchdog_action,
        })
    }

    /// Save the dialogs' settings: only the fields given change.
    pub fn save_alert_settings(&self, v: &Value) -> Result<Value> {
        let mut s = self.alert_settings.lock().unwrap().clone();
        if let Some(w) = v.get("webhook").and_then(Value::as_str) {
            let w = w.trim();
            if !w.is_empty() && !crate::alerts::is_webhook(w) {
                bail!("That is not a Discord webhook URL.");
            }
            s.webhook = Some(w.to_string()).filter(|w| !w.is_empty());
        }
        if let Some(off) = v.get("off").and_then(Value::as_array) {
            // Kinds this client does not show (PMs, GM chat, world reload) keep their setting.
            let shown: Vec<u8> = crate::alerts::KINDS.iter().map(|(k, _)| *k).collect();
            s.off.retain(|k| !shown.contains(k));
            s.off.extend(off.iter().filter_map(|k| k.as_u64()).map(|k| k as u8).filter(|k| shown.contains(k)));
        }
        if let Some(b) = v.get("watchdogOn").and_then(Value::as_bool) {
            s.watchdog_on = b;
        }
        if let Some(m) = v.get("watchdogMinutes").and_then(Value::as_u64) {
            s.watchdog_minutes = (m as u32).clamp(3, 180);
        }
        if let Some(a) = v.get("watchdogAction").and_then(Value::as_u64) {
            s.watchdog_action = (a as u8).min(2);
        }
        crate::alerts::save(&s)?;
        *self.alert_settings.lock().unwrap() = s;
        Ok(self.alert_settings())
    }

    /// The Gold storage dialog (exchange.rs): the deck's settings and the deck's character names.
    pub fn gold_settings(&self) -> Value {
        let mut v = crate::exchange::settings_json();
        let names: Vec<String> = saved_accounts().unwrap_or_default().into_iter().map(|a| if a.character.is_empty() { a.label } else { a.character }).collect();
        v["characters"] = json!(names);
        v
    }

    /// Save the Gold storage dialog. The character named (and no other) gets goldStorage.on in
    /// its bot settings when it has them; running bots read the new settings within 10 s.
    pub fn save_gold_settings(&self, v: &Value) -> Result<Value> {
        let before = crate::exchange::load();
        let mut s = crate::exchange::GoldSettings::from_json(v);
        s.storage = s.storage.trim().to_string();
        crate::exchange::save_keeping(&s, v)?;
        let mut notes = vec![];
        let mut mark = |name: &str, on: bool| {
            if name.is_empty() || crate::profile_edit::load_record(name).is_err() {
                return;
            }
            if let Err(e) = crate::profile_edit::edit(name, &[("goldStorage.on".into(), json!(on))]) {
                notes.push(format!("{name}: {e:#}"));
            }
        };
        if !before.storage.eq_ignore_ascii_case(&s.storage) {
            mark(&before.storage, false);
        }
        mark(&s.storage, true);
        for r in self.running.lock().unwrap().values() {
            r.live.lock().unwrap().reload_profile = true;
        }
        let mut out = self.gold_settings();
        if !notes.is_empty() {
            out["warning"] = json!(notes.join("; "));
        }
        Ok(out)
    }

    /// "Deposit gold now" for these accounts: each running character's next town trip starts now
    /// and deposits down to the keep amount. Returns the characters asked.
    pub fn deposit_now(&self, ids: &[String]) -> Result<Vec<String>> {
        let s = crate::exchange::load();
        if !s.on() {
            bail!("Set the storage character first (Gold storage).");
        }
        let running = self.running.lock().unwrap();
        let mut asked = vec![];
        for id in ids {
            let Some(r) = running.get(id).filter(|r| !r.task.is_finished()) else { continue };
            let name = r.live.lock().unwrap().world.as_ref().and_then(|w| w["me"]["name"].as_str()).map(String::from);
            let Some(name) = name.or_else(|| Self::character_of(id).ok()).filter(|n| !n.is_empty() && !s.is_storage(n)) else { continue };
            crate::exchange::ask_deposit(&name);
            asked.push(name);
        }
        Ok(asked)
    }

    /// "Send test": one message to the URL typed in, saved or not.
    /// The "Create characters" dialog: each game login with the deck rows on it, its characters
    /// (signed in and listed one login at a time) and its free slots.
    pub async fn game_logins(&self) -> Result<Value> {
        self.game_logins_of(None).await
    }

    /// The same for one account's game login only (the rows sharing its login), signed in once.
    pub async fn game_login(&self, id: &str) -> Result<Value> {
        self.game_logins_of(Some(id)).await
    }

    async fn game_logins_of(&self, only: Option<&str>) -> Result<Value> {
        let mut out = vec![];
        for group in logins_of(&saved_accounts()?) {
            if only.is_some_and(|id| !group.iter().any(|a| a.id == id)) {
                continue;
            }
            let first = &group[0];
            let known: Vec<String> = group.iter().map(|a| if a.character.is_empty() { a.label.clone() } else { a.character.clone() }).collect();
            let (characters, error) = match login_for(first, &self.api) {
                Ok(login) => match crate::chargen::list(self.http.clone(), &login).await {
                    Ok(c) => (c, None),
                    Err(e) => (vec![], Some(format!("{e:#}"))),
                },
                Err(e) => (vec![], Some(format!("{e:#}"))),
            };
            let free = if error.is_some() { 0 } else { crate::chargen::MAX_CHARACTERS.saturating_sub(characters.len()) };
            out.push(json!({ "id": first.id, "labels": group.iter().map(|a| a.label.clone()).collect::<Vec<_>>(), "group": first.group,
                "characters": characters.iter().map(|c| json!({ "name": c, "inDeck": known.iter().any(|k| k.eq_ignore_ascii_case(c)) })).collect::<Vec<_>>(),
                "free": free, "error": error }));
        }
        Ok(Value::Array(out))
    }

    /// The characters already on the login of account `id` that the deck has no row for, added as
    /// rows (same login, no retyping): `names` from `game_login`'s list, checked against the login
    /// again. A row on this login with no character saved enters one of them instead of staying
    /// unable to start: the character named like its label, else the first added. The new rows go
    /// in `group`. Returns the names added.
    pub async fn add_login_characters(&self, id: &str, names: &[String], group: &str) -> Result<Vec<String>> {
        if group.chars().count() > 64 || group.chars().any(char::is_control) {
            bail!("Group: up to 64 printable characters");
        }
        let account = saved_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| anyhow!("No such account"))?;
        let login = login_for(&account, &self.api)?;
        let on_login = crate::chargen::list(self.http.clone(), &login).await?;
        let same_login = logins_of(&saved_accounts()?).into_iter().find(|g| g.iter().any(|a| a.id == id)).unwrap_or_default();
        let in_deck = |c: &str| same_login.iter().any(|a| a.character.eq_ignore_ascii_case(c));
        // Only names the login has and the deck lacks, each once, in the login's spelling.
        let mut wanted: Vec<String> = vec![];
        for n in names {
            let Some(c) = on_login.iter().find(|c| c.eq_ignore_ascii_case(n.trim())) else {
                bail!("{n} is not a character of this login");
            };
            if !in_deck(c) && !wanted.iter().any(|w| w.eq_ignore_ascii_case(c)) {
                wanted.push(c.clone());
            }
        }
        // Rows of this login with no character saved: one character each.
        for a in same_login.iter().filter(|a| a.character.trim().is_empty()) {
            let pick = if let [only] = on_login.as_slice() {
                // It entered that one already: saved in the row, not a second row for it.
                wanted.retain(|w| !w.eq_ignore_ascii_case(only));
                Some(only.clone())
            } else {
                wanted.iter().position(|w| w.eq_ignore_ascii_case(a.label.trim())).or(if wanted.is_empty() { None } else { Some(0) }).map(|i| wanted.remove(i))
            };
            if let Some(c) = pick {
                set_character(&a.id, &c)?;
            }
        }
        let mut added: Vec<String> = names.iter().filter_map(|n| on_login.iter().find(|c| c.eq_ignore_ascii_case(n.trim())).cloned()).filter(|c| !in_deck(c)).collect();
        added.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        if !wanted.is_empty() {
            add_character_rows(id, &wanted, group)?;
        }
        Ok(added)
    }

    /// Create up to `count` characters on the login of account `id`, and add a deck row for each.
    /// `model` empty: a random model for each character. `template`: the account whose character's
    /// bot settings the new characters start from (profile_edit::new_leveler, leveling on); empty, the
    /// bot's default settings (a fresh account has no character to copy them from).
    pub async fn create_characters(&self, id: &str, count: usize, model: &str, weapon: u8, armour: u8, group: &str, template: &str) -> Result<Value> {
        if group.chars().count() > 64 || group.chars().any(char::is_control) {
            bail!("Group: up to 64 printable characters");
        }
        let source = match template.trim() {
            "" => None,
            t => Some(Self::character_of(t).context("Pick the character whose bot settings the new ones start from")?),
        };
        if let Some(source) = &source {
            crate::profile_edit::load_record(source)?;
        }
        let account = saved_accounts()?.into_iter().find(|a| a.id == id).ok_or_else(|| anyhow!("No such account"))?;
        let login = login_for(&account, &self.api)?;
        let model = Some(model.trim()).filter(|m| !m.is_empty());
        let (before, made) = crate::chargen::create(self.http.clone(), &login, count, model, weapon, armour).await?;
        let names: Vec<String> = made.iter().filter_map(|m| if let crate::chargen::Made::Created(n) = m { Some(n.clone()) } else { None }).collect();
        let failed: Vec<String> = made.iter().filter_map(|m| if let crate::chargen::Made::Failed(w) = m { Some(w.clone()) } else { None }).collect();
        let mut failed = failed;
        if !names.is_empty() {
            // A row on this login with no character saved entered the login's only character; with
            // more on it now, that one is saved in the row so the row keeps entering it.
            if let [only] = before.as_slice() {
                let same_login = logins_of(&saved_accounts()?).into_iter().find(|g| g.iter().any(|a| a.id == id)).unwrap_or_default();
                for a in same_login.iter().filter(|a| a.character.trim().is_empty()) {
                    set_character(&a.id, only)?;
                }
            }
            // A login that had no character: the row it was added with (no character saved, so it
            // could not start) enters the first new one, instead of a second row for that character.
            let mut new_rows = names.as_slice();
            if before.is_empty() && account.character.trim().is_empty() {
                set_character(id, &names[0])?;
                new_rows = &names[1..];
            }
            if !new_rows.is_empty() {
                add_character_rows(id, new_rows, group)?;
            }
            for n in &names {
                let made = match &source {
                    Some(source) => crate::profile_edit::new_leveler(source, n),
                    None => crate::profile_edit::new_leveler_from_defaults(n),
                };
                if let Err(e) = made {
                    failed.push(format!("{n}: created, but its bot settings were not made: {e:#}"));
                }
            }
        }
        Ok(json!({ "created": names, "failed": failed }))
    }

    pub async fn test_alert(&self, webhook: &str) -> Result<()> {
        match crate::alerts::post(&self.http, webhook.trim(), "✅ NIX Deck is connected: alerts will appear here.").await {
            None => Ok(()),
            Some(problem) => bail!("{problem}"),
        }
    }

    /// One poll of every running account (ManagerForm's timer): alerts on what changed, and the
    /// watchdog. Must be called inside a tokio runtime.
    pub fn watch(self: &Arc<Self>) {
        let mut settings = self.alert_settings.lock().unwrap().clone();
        let relay = self.alert_relay.lock().unwrap().clone().filter(|r| r.active.load(std::sync::atomic::Ordering::Relaxed));
        settings.telegram = relay.is_some();
        let accounts = saved_accounts().unwrap_or_default();
        let now = Instant::now();
        let mut posts = vec![];
        let mut restart = vec![];
        self.prune_logs(now);
        {
            let running = self.running.lock().unwrap();
            let mut monitor = self.monitor.lock().unwrap();
            // The fleet-down alert: who is in, who the deck stopped, and why the others are out.
            let (mut in_world, mut stopped, mut errors) = (0, 0, vec![]);
            for r in running.values() {
                let l = r.live.lock().unwrap();
                match l.phase.as_str() {
                    "world" if !r.task.is_finished() => in_world += 1,
                    "stopped" => stopped += 1,
                    _ => errors.extend(l.error.clone()),
                }
            }
            posts.extend(self.fleet_watch.lock().unwrap().check(in_world, stopped, &errors, &settings, now).map(Relayed::from));
            for (id, r) in running.iter() {
                let Some(a) = accounts.iter().find(|a| &a.id == id) else { continue };
                let mut l = r.live.lock().unwrap();
                let w = l.world.as_ref();
                let me = w.map(|w| &w["me"]);
                let stats = l.stats_carried.plus(l.stats_session);
                let o = crate::alerts::Obs {
                    name: me.and_then(|m| m["name"].as_str()).unwrap_or("").to_string(),
                    phase: if r.task.is_finished() && !matches!(l.phase.as_str(), "left" | "failed") { "ended".into() } else { l.phase.clone() },
                    error: l.error.clone(),
                    dead: me.and_then(|m| m["dead"].as_bool()).unwrap_or(false),
                    bot: w.and_then(|w| w["bot"]["status"].as_str()).map(str::to_string),
                    level: me.and_then(|m| m["level"].as_i64()),
                    region: me.and_then(|m| m["region"].as_i64()),
                    deaths: l.deaths,
                    sox: stats.sox,
                    sox_items: w.and_then(|w| serde_json::from_value(w["bot"]["sox"].clone()).ok()).unwrap_or_default(),
                    progress: (stats.kills, stats.xp, stats.gold, stats.items),
                    chat: vec![],
                };
                let mut o = o;
                let seen = l.chat.alerted;
                o.chat = l.chat.lines.iter().filter(|(seq, c)| *seq > seen && !c.outgoing && (c.channel == 2 || c.channel == 3)).map(|(seq, c)| (*seq, c.channel, c.name.clone(), c.text.clone())).collect();
                l.chat.alerted = l.chat.seq;
                let out = monitor.check(id, &a.label, a.mute, &o, &settings, now);
                let name = if a.character.is_empty() { a.label.clone() } else { a.character.clone() };
                for n in &out.notes {
                    crate::logfile::note(&name, n);
                }
                posts.extend(out.post.into_iter().zip(out.icons.into_iter().chain(std::iter::repeat(None))).map(|(text, icon)| Relayed { text, icon }));
                match out.act {
                    Some(crate::alerts::Act::RestartHunting) => l.restart_bot = true,
                    Some(crate::alerts::Act::RestartAccount) => restart.push(id.clone()),
                    None => {}
                }
            }
        }
        if let Some(r) = &relay {
            for p in &posts {
                let _ = r.tx.send(p.clone());
            }
        }
        if let Some(url) = settings.webhook {
            for Relayed { text, .. } in posts {
                let (http, url) = (self.http.clone(), url.clone());
                tokio::spawn(async move {
                    if let Some(problem) = crate::alerts::post(&http, &url, &text).await {
                        eprintln!("Discord alert not sent: {problem}");
                    }
                });
            }
        }
        for id in restart {
            // Out of the world cleanly, then in again once the old session has ended.
            self.stop(&id);
            let fleet = self.clone();
            tokio::spawn(async move {
                for _ in 0..60 {
                    let done = fleet.running.lock().unwrap().get(&id).is_none_or(|r| r.task.is_finished());
                    if done {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
                if let Err(e) = fleet.restart(&id) {
                    eprintln!("watchdog: could not restart {id}: {e:#}");
                }
            });
        }
    }

    /// Old per-character log folders off the disk: at the first watch, then once a day. A full
    /// disk stops every log (LogFile::open gives up quietly).
    fn prune_logs(&self, now: Instant) {
        let mut at = self.pruned_at.lock().unwrap();
        if at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(24 * 3600)) {
            return;
        }
        *at = Some(now);
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        tokio::task::spawn_blocking(|| {
            let gone = crate::logfile::prune_old();
            if !gone.is_empty() {
                println!("logs: removed {} folder(s) older than {} days", gone.len(), crate::logfile::keep_days());
            }
        });
    }

    /// One minimap tile for the Map: the PNG NIX Deck saved under minimap\ (shared with it), else
    /// the game's texture for the deck to decode and save, else `missing` (remembered as .none).
    pub async fn map_tile(&self, rx: u8, rz: u8) -> Result<Value> {
        use base64::Engine;
        let b64 = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let dir = minimap_dir()?;
        let png = dir.join(format!("{rx}x{rz}.png"));
        if let Ok(b) = std::fs::read(&png) {
            return Ok(json!({ "png": b64(&b) }));
        }
        if dir.join(format!("{rx}x{rz}.none")).exists() {
            return Ok(json!({ "missing": true }));
        }
        let assets = client::shared_assets(&self.http, &self.api).await?;
        let path = format!("{}{rx}x{rz}", crate::assets::MINIMAP);
        if assets.has(&format!("{path}.texture")) {
            return Ok(json!({ "texture": b64(&assets.read(&format!("{path}.texture")).await?) }));
        }
        if assets.has(&format!("{path}.png")) {
            let b = assets.read(&format!("{path}.png")).await?;
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&png, &b)?;
            return Ok(json!({ "png": b64(&b) }));
        }
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{rx}x{rz}.none")), b"")?;
        Ok(json!({ "missing": true }))
    }

    /// The deck decoded a tile's texture: keep it as NIX Deck does, a PNG under minimap\.
    pub fn save_map_tile(&self, rx: u8, rz: u8, png: &str) -> Result<()> {
        use base64::Engine;
        let b = base64::engine::general_purpose::STANDARD.decode(png.trim_start_matches("data:image/png;base64,"))?;
        if !b.starts_with(b"\x89PNG") {
            bail!("not a PNG");
        }
        let dir = minimap_dir()?;
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{rx}x{rz}.png"));
        let tmp = file.with_extension("png.tmp");
        std::fs::write(&tmp, b)?;
        std::fs::rename(&tmp, &file)?;
        Ok(())
    }

    /// The Chat tab: a character's last `limit` lines (every channel), and who last whispered.
    /// Reading them clears its unread count.
    pub fn chat(&self, id: &str, limit: usize) -> Value {
        let running = self.running.lock().unwrap();
        let Some(r) = running.get(id) else { return json!({ "lines": [], "lastWhisperer": "" }) };
        let mut l = r.live.lock().unwrap();
        l.chat.unread = 0;
        l.chat.unread_gm = 0;
        let skip = l.chat.lines.len().saturating_sub(limit);
        let lines: Vec<Value> = l
            .chat
            .lines
            .iter()
            .skip(skip)
            .map(|(seq, c)| json!({ "seq": seq, "at": c.at_ms, "channel": c.channel, "channelName": client::chat_channel(c.channel), "name": c.name, "text": c.text, "outgoing": c.outgoing }))
            .collect();
        json!({ "lines": lines, "lastWhisperer": l.chat.last_whisperer, "queued": l.chat.outbox.len(), "inWorld": l.phase == "world" })
    }

    /// Send a PM (with its target), a party, guild or union message, as the game's chat box does.
    pub fn send_chat(&self, id: &str, channel: u8, target: &str, text: &str) -> Result<()> {
        let (target, text) = (target.trim(), text.trim());
        if ![2, 4, 5, 11].contains(&channel) {
            bail!("That channel cannot be written from the deck");
        }
        if text.is_empty() || text.encode_utf16().count() > crate::world::CHAT_TEXT_LIMIT || text.contains('\0') {
            bail!("Write 1 to {} characters", crate::world::CHAT_TEXT_LIMIT);
        }
        if channel == 2 && (target.is_empty() || target.len() >= 128 || target.contains('\0')) {
            bail!("Who is the PM for?");
        }
        let running = self.running.lock().unwrap();
        let r = running.get(id).filter(|r| !r.task.is_finished()).ok_or_else(|| anyhow!("That character is not running"))?;
        let mut l = r.live.lock().unwrap();
        if l.phase != "world" {
            bail!("That character is not in the world");
        }
        if l.chat.outbox.len() >= 5 {
            bail!("Wait for the messages already on their way");
        }
        l.chat.outbox.push_back((channel, target.to_string(), text.to_string()));
        Ok(())
    }

    pub fn stop_all(&self) {
        let ids: Vec<String> = self.running.lock().unwrap().keys().cloned().collect();
        for id in ids {
            self.stop(&id);
        }
    }

    /// Seconds since an account's last bot event. An event seen for the first time is dated when
    /// it is seen, but the first one after this process starts watching is dated from the bot's own
    /// stamp (seconds since it started, which is about when the character entered the world).
    fn event_age(&self, id: &str, last: &str, in_world_at: Option<Instant>) -> u64 {
        let now = Instant::now();
        let mut seen = self.last_events.lock().unwrap();
        let at = match seen.get(id) {
            Some((e, at)) if e == last => *at,
            known => {
                let stamped = (|| Some(in_world_at? + Duration::from_secs(event_stamp(last)?)))();
                let at = if known.is_none() { stamped.filter(|t| *t <= now).unwrap_or(now) } else { now };
                seen.insert(id.to_string(), (last.to_string(), at));
                at
            }
        };
        now.duration_since(at).as_secs()
    }

    /// Everything the GUI shows: every saved account, and for running ones their live state.
    pub fn snapshot(&self) -> Value {
        let (ws, private) = sys::memory();
        // Collision windows in memory, built since the start, and the seconds spent building them;
        // the heap in use and kept beyond it (sys::heap): what a memory report over SSH needs.
        let (windows, built, build_ms) = crate::route_search::window_counts();
        // And an estimate of the heap they hold (a region's grid shared by windows counted once).
        let windows_mb = crate::route_search::windows_bytes() >> 20;
        let heap = sys::heap();
        let running = self.running.lock().unwrap();
        let accounts = saved_accounts().unwrap_or_default();
        let (remote_host, remote_ids) = remote();
        let rows: Vec<Value> = accounts
            .iter()
            .map(|a| {
                let mut row = json!({
                    "id": a.id, "label": a.label, "group": a.group, "character": a.character, "server": a.server, "hasLogin": a.has_login,
                    "running": false, "phase": "", "mute": a.mute,
                });
                if remote_ids.contains(&a.id) {
                    row["remote"] = json!(remote_host);
                }
                if let Some(r) = running.get(&a.id) {
                    let l = r.live.lock().unwrap();
                    let alive = !r.task.is_finished();
                    row["running"] = json!(alive);
                    row["phase"] = json!(if alive { l.phase.clone() } else if l.phase.is_empty() { "ended".into() } else { l.phase.clone() });
                    row["error"] = json!(l.error);
                    row["pingMs"] = json!(l.ping_ms.map(|p| p as u64));
                    row["uptimeS"] = json!(r.started.elapsed().as_secs());
                    row["deaths"] = json!(l.deaths);
                    row["stats"] = l.stats_carried.plus(l.stats_session).minus(l.stats_offset).json();
                    row["reconnects"] = json!(l.reconnects);
                    row["chatUnread"] = json!(l.chat.unread);
                    row["chatUnreadGm"] = json!(l.chat.unread_gm);
                    if let Some(w) = &l.world {
                        row["me"] = w["me"].clone();
                        row["entities"] = w["entities"].clone();
                        row["bagItems"] = w["bagItems"].clone();
                        row["decodeErrors"] = w["decodeErrors"].clone();
                        row["party"] = w["party"].clone();
                        row["mall"] = w["mall"].clone();
                        row["monsters"] = w["monsterSpots"].clone();
                        if let Some(b) = w.get("bot") {
                            row["bot"] = json!({
                                "status": b["status"], "center": b["center"], "radius": b["radius"],
                                "events": b["events"].as_array().map(|e| e.iter().rev().take(client::PUBLISHED_EVENTS).rev().cloned().collect::<Vec<_>>()).unwrap_or_default(),
                            });
                            if let Some(last) = b["events"].as_array().and_then(|e| e.last()).and_then(Value::as_str) {
                                let age = self.event_age(&a.id, last, l.in_world_at);
                                row["bot"]["lastEventAgeS"] = json!(age);
                            }
                        }
                    }
                }
                row
            })
            .collect();
        let in_world = rows.iter().filter(|r| r["phase"] == "world" && r["running"] == true).count();
        // Reference rows the running characters read besides the references file (as if each had
        // its own), the rows this process holds for them (one copy of each distinct row), the row
        // pool's entries (refPartsHeld: live rows plus dead ones not yet swept), and the largest
        // frame received.
        let (mut ref_rows, mut largest) = (0, 0);
        for r in running.values().filter(|r| !r.task.is_finished()) {
            let l = r.live.lock().unwrap();
            ref_rows += l.ref_rows;
            largest = largest.max(l.largest_frame);
        }
        let (parts, held) = crate::refs::constants_held();
        json!({ "cpu": sys::cpu().map(|(own, pc)| json!({ "own": own, "pc": pc })), "memory": { "workingSetMB": ws, "privateMB": private, "windows": windows, "windowsBuilt": built, "windowBuildS": build_ms / 1000, "windowsMB": windows_mb, "heapUsedMB": heap.map(|h| h.0), "heapFreeMB": heap.and_then(|h| h.1), "rssAnonMB": sys::rss_anon().map(|b| b >> 20),
                            "refRowsRead": ref_rows, "refRowsHeld": held, "refPartsHeld": parts, "largestFrameKB": largest >> 10 }, "inWorld": in_world, "accounts": rows, "dataError": self.data_error, "protocolNote": crate::client::protocol_note(), "secretStorage": sys::storage_text() })
    }
}

/// A snapshot row as nix-fleet's control page sends it to NIX Deck for a character on the
/// player's server: the same fields the deck shows for its own characters, without the entity
/// counts and decode errors only this process looks at. `light` (every character, every status
/// poll) leaves out the map's monsters and the bot's events too; the selected character's detail
/// has them.
pub fn remote_row(row: &Value, light: bool) -> Value {
    let mut out = row.clone();
    if let Some(o) = out.as_object_mut() {
        o.remove("entities");
        o.remove("decodeErrors");
        if light {
            o.remove("monsters");
            if let Some(b) = o.get_mut("bot").and_then(Value::as_object_mut) {
                b.remove("events");
            }
        }
    }
    out
}

/// A bot event's own stamp: "87886s walked to the spot" → 87886 (seconds since the bot started).
pub fn event_stamp(event: &str) -> Option<u64> {
    event.split_once("s ")?.0.parse().ok()
}

/// A bot event without its stamp.
pub fn event_text(event: &str) -> &str {
    match event.split_once("s ") {
        Some((t, rest)) if t.parse::<u64>().is_ok() => rest,
        _ => event,
    }
}

/// An age the way a person reads it at a glance: "12s", "4m", "3h", "2d".
pub fn age_text(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}
