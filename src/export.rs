//! Accounts and bot settings for another host (a Linux server running nix-fleet): the saved
//! logins read back and written as `plain:` values, with each character's profile and stock.
//! `nix-export` writes a bundle into a folder; NIX Deck's "Move to VPS" sends one over SSH
//! (server.rs). Either way the plain logins exist only in memory here and on the server, in its
//! private accounts file.
//!
//! The accounts sent elsewhere are listed in remote.json beside accounts.json (fleet::remote), so
//! this computer's deck does not start them: a second login of a character takes it from the
//! other host.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::{fleet, profile, sys};

/// What goes to the other host. `rows` hold the logins as `plain:` values: never written on
/// this computer except by `write_folder` (nix-export), never logged.
pub struct Bundle {
    /// accounts.json rows of the accounts sent, logins as `plain:`.
    pub rows: Vec<Value>,
    /// `{id, label, character}` of each row sent (remote.json's list).
    pub ids: Vec<Value>,
    /// Each sent character's name (the label when no character is saved).
    pub characters: Vec<String>,
    /// (character, profile file's text) of the sent characters that have one.
    pub profiles: Vec<(String, String)>,
    /// (character, stock file's text).
    pub stock: Vec<(String, String)>,
    /// Characters sent without a profile (they get the default settings there).
    pub missing_profiles: Vec<String>,
    /// Accounts not sent, and why (no saved login, a login this user cannot read).
    pub skipped: Vec<String>,
    /// Characters the pick left out (they stay here).
    pub left_out: Vec<String>,
}

fn name_of(row: &Value) -> String {
    let s = |k: &str| row[k].as_str().unwrap_or("").to_string();
    let c = s("Character");
    if c.is_empty() { s("Label") } else { c }
}

/// The accounts of this computer's accounts.json that `pick` chooses, ready for another host.
pub fn bundle(pick: &dyn Fn(&Value) -> bool) -> Result<Bundle> {
    let src = fleet::accounts_path()?;
    let data = src.parent().context("no data folder")?.to_path_buf();
    let text = std::fs::read_to_string(&src).with_context(|| src.display().to_string())?;
    let all: Vec<Value> = serde_json::from_str(text.trim_start_matches('\u{feff}')).context("accounts.json")?;
    let mut b = Bundle { rows: vec![], ids: vec![], characters: vec![], profiles: vec![], stock: vec![], missing_profiles: vec![], skipped: vec![], left_out: vec![] };
    for row in &all {
        let s = |k: &str| row[k].as_str().unwrap_or("").to_string();
        let (label, character) = (s("Label"), name_of(row));
        if !pick(row) {
            b.left_out.push(character);
            continue;
        }
        let (Some(l), Some(p)) = (row["LoginProtected"].as_str(), row["PasswordProtected"].as_str()) else {
            b.skipped.push(format!("{label}: no saved login"));
            continue;
        };
        let (login, password) = match (sys::unprotect(l), sys::unprotect(p)) {
            (Ok(a), Ok(b)) => (a, b),
            _ => {
                b.skipped.push(format!("{label}: its login cannot be read by this user on this computer"));
                continue;
            }
        };
        let mut r = row.clone();
        r["LoginProtected"] = json!(sys::plain(&login));
        r["PasswordProtected"] = json!(sys::plain(&password));
        b.ids.push(json!({ "id": s("Id"), "label": label, "character": s("Character") }));
        b.rows.push(r);
        if let Some(path) = profile::path_for(&character) {
            match std::fs::read_to_string(&path) {
                Ok(t) => b.profiles.push((character.clone(), t)),
                Err(_) => b.missing_profiles.push(character.clone()),
            }
            if let Some(name) = path.file_name() {
                if let Ok(t) = std::fs::read_to_string(data.join("headless").join("stock").join(name)) {
                    b.stock.push((character.clone(), t));
                }
            }
        }
        b.characters.push(character);
    }
    Ok(b)
}

/// `<out>/nixdeck-vps`: accounts.json (logins as `plain:`, private), settings.json (the alert
/// webhook readable there), gold-storage.json, and the characters' profiles and stock.
pub fn write_folder(b: &Bundle, out: &Path) -> Result<PathBuf> {
    let data = fleet::accounts_path()?.parent().context("no data folder")?.to_path_buf();
    let dir = out.join("nixdeck-vps");
    std::fs::create_dir_all(&dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    write_private(&dir.join("accounts.json"), &serde_json::to_string_pretty(&b.rows)?)?;

    let settings = data.join("settings.json");
    if let Ok(text) = std::fs::read_to_string(&settings) {
        let mut doc: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).context("settings.json")?;
        if let Some(w) = doc["WebhookProtected"].as_str().filter(|w| !w.is_empty()) {
            doc["WebhookProtected"] = match sys::unprotect(w) {
                Ok(url) => json!(sys::plain(&url)),
                Err(_) => Value::Null,
            };
        }
        write_private(&dir.join("settings.json"), &serde_json::to_string_pretty(&doc)?)?;
    }
    let gold = data.join("gold-storage.json");
    if gold.exists() {
        copy_into(&gold, &dir.join("gold-storage.json"))?;
    }
    for (kind, list) in [("profiles", &b.profiles), ("stock", &b.stock)] {
        for (character, text) in list {
            let name = profile_file_name(character);
            let to = dir.join("headless").join(kind).join(name);
            std::fs::create_dir_all(to.parent().unwrap())?;
            std::fs::write(&to, text).with_context(|| format!("Cannot write {}", to.display()))?;
        }
    }
    Ok(dir)
}

/// A character's profile (and stock) file name: its name's bytes in hex, `.json`.
pub fn profile_file_name(character: &str) -> String {
    let hex: String = character.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    format!("{hex}.json")
}

/// The body of nix-fleet's `POST /api/accounts` for this bundle: each row with its profile and
/// stock text, and whether to start them.
pub fn payload(b: &Bundle, start: bool) -> Value {
    let find = |list: &[(String, String)], c: &str| list.iter().find(|(n, _)| n == c).map(|(_, t)| json!(t)).unwrap_or(Value::Null);
    let accounts: Vec<Value> = b
        .rows
        .iter()
        .map(|r| {
            let c = name_of(r);
            json!({ "row": r, "profile": find(&b.profiles, &c), "stock": find(&b.stock, &c) })
        })
        .collect();
    json!({ "accounts": accounts, "start": start })
}

fn copy_into(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.parent().ok_or_else(|| anyhow!("{} has no folder", to.display()))?)?;
    std::fs::copy(from, to).with_context(|| format!("copy {} → {}", from.display(), to.display()))?;
    Ok(())
}

/// A file that holds secrets: replaced whole; on Unix only its owner may read it.
fn write_private(path: &Path, text: &str) -> Result<()> {
    if path.is_dir() {
        bail!("{} is a folder", path.display());
    }
    sys::write_private(path, text.as_bytes()).with_context(|| format!("Cannot write {}", path.display()))
}
