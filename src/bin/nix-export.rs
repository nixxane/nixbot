//! nix-export: NIX Deck's accounts and bot settings for a Linux host (nix-fleet).
//!
//!   nix-export --out <folder> [--exclude <label>]... [--host <name>] [--no-mark]
//!   nix-export --mark-from <folder> [--host <name>]
//!   nix-export --unmark
//!
//! Decrypts the saved logins (DPAPI, this Windows user) and writes them as `plain:` values into
//! `<folder>/nixdeck-vps/accounts.json`, beside settings.json (the Discord webhook) and the
//! exported characters' profiles and stock. **That folder holds passwords in plain text.** The
//! accounts labelled as `--exclude` names them are left out.
//!
//! The exported accounts are listed in remote.json beside the deck's accounts.json, so this PC's
//! deck no longer starts them (a second login takes the character from the VPS: BYE 6).
//! `--no-mark` leaves that for later: `--mark-from <folder>` lists the accounts of an export
//! (deploy/vps/push.ps1 does so once the VPS has them). `--unmark` removes the list.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use nix_native::{fleet, profile, sys};
use serde_json::{json, Value};

fn main() {
    if let Err(e) = run() {
        eprintln!("nix-export: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    if args.iter().any(|a| a == "--help" || a == "-h") || args.is_empty() {
        println!("nix-export --out <folder> [--exclude <label>]... [--host <name>] [--no-mark]\nnix-export --mark-from <folder> [--host <name>]\nnix-export --unmark");
        return Ok(());
    }
    if args.iter().any(|a| a == "--unmark") {
        let path = fleet::remote_path()?;
        match std::fs::remove_file(&path) {
            Ok(()) => println!("Removed {}: this PC's deck may start those characters again (stop them on the VPS first).", path.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => println!("No {}: nothing is marked as remote.", path.display()),
            Err(e) => return Err(e).with_context(|| path.display().to_string()),
        }
        return Ok(());
    }
    let host = opt("--host").unwrap_or_else(|| "the VPS".into());
    if let Some(from) = opt("--mark-from") {
        let file = PathBuf::from(from).join("nixdeck-vps").join("accounts.json");
        let text = std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
        let rows: Vec<Value> = serde_json::from_str(&text)?;
        let ids: Vec<Value> = rows.iter().map(|r| json!({ "id": r["Id"], "label": r["Label"], "character": r["Character"] })).collect();
        mark_remote(&host, &ids)?;
        println!("Marked {} account(s) as running on {host} in {}.", ids.len(), fleet::remote_path()?.display());
        return Ok(());
    }
    let out = PathBuf::from(opt("--out").context("pass --out <folder> (where the export for the VPS goes)")?);
    let exclude: Vec<String> = args.windows(2).filter(|w| w[0] == "--exclude").map(|w| w[1].trim().to_lowercase()).collect();
    let summary = export(&out, &exclude)?;
    if !args.iter().any(|a| a == "--no-mark") {
        mark_remote(&host, &summary.ids)?;
        println!("Marked {} account(s) as running on {host} in {}.", summary.ids.len(), fleet::remote_path()?.display());
    }
    Ok(())
}

pub struct Summary {
    pub ids: Vec<Value>,
}

/// Write `<out>/nixdeck-vps`: accounts.json (logins as `plain:`), settings.json, profiles, stock.
fn export(out: &Path, exclude: &[String]) -> Result<Summary> {
    let src_accounts = fleet::accounts_path()?;
    let data = src_accounts.parent().context("no data folder")?.to_path_buf();
    let text = std::fs::read_to_string(&src_accounts).with_context(|| src_accounts.display().to_string())?;
    let rows: Vec<Value> = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;

    let dir = out.join("nixdeck-vps");
    std::fs::create_dir_all(&dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    let (mut kept, mut ids, mut skipped, mut left_out) = (vec![], vec![], vec![], vec![]);
    let mut excluded_seen = vec![];
    let mut characters = vec![];
    for row in &rows {
        let s = |k: &str| row[k].as_str().unwrap_or("").to_string();
        let (label, character) = (s("Label"), s("Character"));
        if exclude.contains(&label.trim().to_lowercase()) {
            excluded_seen.push(label.trim().to_lowercase());
            left_out.push(if character.is_empty() { label.clone() } else { character.clone() });
            continue;
        }
        let (Some(l), Some(p)) = (row["LoginProtected"].as_str(), row["PasswordProtected"].as_str()) else {
            skipped.push(format!("{label}: no saved login"));
            continue;
        };
        let (login, password) = match (sys::unprotect(l), sys::unprotect(p)) {
            (Ok(a), Ok(b)) => (a, b),
            _ => {
                skipped.push(format!("{label}: its login cannot be decrypted by this Windows user"));
                continue;
            }
        };
        let mut r = row.clone();
        r["LoginProtected"] = json!(sys::plain(&login));
        r["PasswordProtected"] = json!(sys::plain(&password));
        ids.push(json!({ "id": s("Id"), "label": label, "character": character }));
        characters.push(if character.is_empty() { label } else { character });
        kept.push(r);
    }
    for e in exclude.iter().filter(|e| !excluded_seen.contains(e)) {
        eprintln!("note: no account is labelled {e:?}; nothing was left out for it");
    }
    write_private(&dir.join("accounts.json"), &serde_json::to_string_pretty(&kept)?)?;

    // settings.json: the alert settings, with the webhook readable on Linux.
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

    // Gold storage (the deposit settings: storage character, trigger, keep), as it is.
    let gold = data.join("gold-storage.json");
    if gold.exists() {
        copy_into(&gold, &dir.join("gold-storage.json"))?;
    }

    // Profiles and stock of the exported characters only.
    let (mut profiles, mut missing) = (0, vec![]);
    for c in &characters {
        let Some(from) = profile::path_for(c) else { continue };
        let name = from.file_name().unwrap().to_owned();
        if from.exists() {
            copy_into(&from, &dir.join("headless").join("profiles").join(&name))?;
            profiles += 1;
        } else {
            missing.push(c.clone());
        }
        let stock = data.join("headless").join("stock").join(&name);
        if stock.exists() {
            copy_into(&stock, &dir.join("headless").join("stock").join(&name))?;
        }
    }

    println!("Exported {} account(s) and {profiles} bot profile(s) to {}", kept.len(), dir.display());
    if !left_out.is_empty() {
        println!("Left out (stays on this PC): {}", left_out.join(", "));
    }
    for s in &skipped {
        println!("Skipped {s}");
    }
    if !missing.is_empty() {
        println!("No bot profile yet (default settings on the VPS): {}", missing.join(", "));
    }
    // Gold storage works only inside one process: the storage character must go with its depositors.
    let gold = nix_native::exchange::load();
    if gold.on() {
        let same = |n: &String| gold.is_storage(n);
        if left_out.iter().any(same) {
            println!();
            println!("WARNING: the gold storage character {} stays on this PC. The VPS characters cannot deposit to it:", gold.storage);
            println!("         the storage character must run in the same nix-fleet process as its depositors.");
            println!("         Move it too (do not --exclude it), or set another storage character in the deck first.");
        } else if characters.iter().any(same) {
            println!("Gold storage: {} goes to the VPS with its depositors.", gold.storage);
            if !left_out.is_empty() {
                println!("note: {} stay(s) here and cannot deposit to {} on the VPS.", left_out.join(", "), gold.storage);
            }
        } else {
            println!("note: the gold storage character {} is not one of the exported accounts: the VPS characters cannot deposit to it.", gold.storage);
        }
    }

    println!();
    println!("WARNING: {} holds the game logins and passwords in plain text.", dir.join("accounts.json").display());
    println!("         Copy it to the VPS (deploy/vps/README.md), then delete this folder.");
    Ok(Summary { ids })
}

fn copy_into(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to.parent().unwrap())?;
    std::fs::copy(from, to).with_context(|| format!("copy {} → {}", from.display(), to.display()))?;
    Ok(())
}

/// Write a file that holds secrets: replaced whole; on Unix only its owner may read it.
fn write_private(path: &Path, text: &str) -> Result<()> {
    if path.exists() && std::fs::metadata(path)?.is_dir() {
        bail!("{} is a folder", path.display());
    }
    std::fs::write(path, text).with_context(|| format!("Cannot write {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// remote.json beside the deck's accounts.json: the accounts this PC's deck must not start.
fn mark_remote(host: &str, ids: &[Value]) -> Result<()> {
    let path = fleet::remote_path()?;
    let doc = json!({
        "host": host,
        "exportedAt": nix_native::logfile::iso_now(),
        "note": "Written by nix-export: these accounts run on another host, so this deck does not start them. Remove with `nix-export --unmark`.",
        "accounts": ids,
    });
    std::fs::write(&path, serde_json::to_string_pretty(&doc)?).with_context(|| format!("Cannot write {}", path.display()))?;
    Ok(())
}
