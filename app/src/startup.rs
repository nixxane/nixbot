//! What happens when the window opens: whether it opens with Windows (the user's own Run entry), and
//! whether every character starts then, and again after an outage (outage.rs). `start.json` in the data
//! folder; all of it is off until switched on.

use std::{
    fs::File,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
};

use nix_native::outage::Settings;
use serde_json::{json, Value};

/// A window on a data folder of its own (a test) never registers itself with Windows.
static TEST: AtomicBool = AtomicBool::new(false);
/// Held while this window is open: a second one on the same data folder starts no characters.
static LOCK: OnceLock<File> = OnceLock::new();
/// The Run entry's name.
const ENTRY: &str = "NIX Deck";
static ASKED: AtomicBool = AtomicBool::new(false);

fn file(dir: &Path) -> Value {
    std::fs::read(dir.join("start.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Starting the characters again after an outage of the internet.
pub fn outage(dir: &Path) -> Settings {
    Settings::from_json(&file(dir)["outage"])
}

fn read(dir: &Path) -> (bool, bool) {
    let v = file(dir);
    (v["withWindows"].as_bool().unwrap_or(false), v["startAll"].as_bool().unwrap_or(false))
}

/// The program opened: its Run entry follows the setting (and the program's present place).
pub fn opened(dir: &Path, test: bool) {
    TEST.store(test, Ordering::Relaxed);
    if let Ok(f) = File::create(dir.join("window.lock")) {
        if f.try_lock().is_ok() {
            let _ = LOCK.set(f);
        }
    }
    if let Err(e) = register(ENTRY, read(dir).0) {
        eprintln!("start with Windows: {e}");
    }
}

pub fn view(dir: &Path) -> Value {
    let (with_windows, start_all) = read(dir);
    json!({ "withWindows": with_windows, "startAll": start_all, "outage": outage(dir).to_json(), "canRegister": cfg!(windows) && !TEST.load(Ordering::Relaxed) })
}

pub fn save(dir: &Path, with_windows: bool, start_all: bool, outage: &Value) -> Result<(), String> {
    let path = dir.join("start.json");
    std::fs::write(&path, json!({ "withWindows": with_windows, "startAll": start_all, "outage": Settings::from_json(outage).to_json() }).to_string()).map_err(|e| format!("{}: {e}", path.display()))?;
    register(ENTRY, with_windows)
}

/// True once, for the first window on this data folder, when the setting is on.
pub fn start_all_once(dir: &Path) -> bool {
    !ASKED.swap(true, Ordering::Relaxed) && LOCK.get().is_some() && read(dir).1
}

#[cfg(windows)]
fn register(name: &str, on: bool) -> Result<(), String> {
    use windows::{
        core::{w, HSTRING},
        Win32::{
            Foundation::ERROR_FILE_NOT_FOUND,
            System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ},
        },
    };
    if TEST.load(Ordering::Relaxed) {
        return Ok(());
    }
    let (key, name) = (w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"), &HSTRING::from(name));
    let done = if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut line: Vec<u16> = HSTRING::from(format!("\"{}\"", exe.display())).to_vec();
        line.push(0);
        // SAFETY: `line` is a UTF-16 string with its end, and its length in bytes is given.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key, name, REG_SZ.0, Some(line.as_ptr().cast()), (line.len() * 2) as u32) }
    } else {
        // SAFETY: both names are constants.
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, name) } {
            ERROR_FILE_NOT_FOUND => return Ok(()),
            r => r,
        }
    };
    done.ok().map_err(|e| e.message())
}

#[cfg(not(windows))]
fn register(_: &str, _: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_are_off_until_switched_on_and_the_start_is_asked_once() {
        let dir = std::env::temp_dir().join(format!("nixdeck-startup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        opened(&dir, true);
        let v = view(&dir);
        assert_eq!((&v["withWindows"], &v["startAll"], &v["canRegister"]), (&json!(false), &json!(false), &json!(false)));
        // A second window on the folder cannot take the lock, so it would start nothing.
        assert!(File::create(dir.join("window.lock")).unwrap().try_lock().is_err());
        save(&dir, true, true, &json!({ "on": true, "after": 7 })).unwrap();
        assert!(start_all_once(&dir) && !start_all_once(&dir));
        assert_eq!(outage(&dir), Settings { on: true, after: 7, ..Default::default() });
        let v = view(&dir);
        assert_eq!((&v["withWindows"], &v["startAll"]), (&json!(true), &json!(true)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes and removes an entry of its own in the user's Run key: run by hand.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn the_run_entry_is_written_and_removed() {
        let name = "NIX Deck startup test";
        let shown = || String::from_utf8_lossy(&std::process::Command::new("reg").args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", name]).output().unwrap().stdout).to_string();
        register(name, true).unwrap();
        let exe = std::env::current_exe().unwrap();
        assert!(shown().contains(&format!("\"{}\"", exe.display())), "{}", shown());
        register(name, false).unwrap();
        assert!(!shown().contains(name));
        register(name, false).unwrap();
    }
}
