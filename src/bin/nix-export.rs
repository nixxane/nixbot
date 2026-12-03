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

use anyhow::{Context, Result};
use nix_native::{export, fleet};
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
    let ids = export(&out, &exclude)?;
    if !args.iter().any(|a| a == "--no-mark") {
        mark_remote(&host, &ids)?;
        println!("Marked {} account(s) as running on {host} in {}.", ids.len(), fleet::remote_path()?.display());
    }
    Ok(())
}

/// Write `<out>/nixdeck-vps` (export.rs): accounts.json (logins as `plain:`), settings.json,
/// profiles, stock; and say what was left out or skipped.
fn export(out: &Path, exclude: &[String]) -> Result<Vec<Value>> {
    let excluded_seen = std::cell::RefCell::new(vec![]);
    let b = export::bundle(&|row: &Value| {
        let label = row["Label"].as_str().unwrap_or("").trim().to_lowercase();
        if exclude.contains(&label) {
            excluded_seen.borrow_mut().push(label);
            return false;
        }
        true
    })?;
    for e in exclude.iter().filter(|e| !excluded_seen.borrow().contains(e)) {
        eprintln!("note: no account is labelled {e:?}; nothing was left out for it");
    }
    let dir = export::write_folder(&b, out)?;
    let (characters, left_out) = (&b.characters, &b.left_out);

    println!("Exported {} account(s) and {} bot profile(s) to {}", b.rows.len(), b.profiles.len(), dir.display());
    if !left_out.is_empty() {
        println!("Left out (stays on this PC): {}", left_out.join(", "));
    }
    for s in &b.skipped {
        println!("Skipped {s}");
    }
    if !b.missing_profiles.is_empty() {
        println!("No bot profile yet (default settings on the VPS): {}", b.missing_profiles.join(", "));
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
    Ok(b.ids)
}

/// remote.json beside the deck's accounts.json: the accounts this PC's deck must not start.
fn mark_remote(host: &str, ids: &[Value]) -> Result<()> {
    fleet::write_remote(host, ids)
}
