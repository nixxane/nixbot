//! Which profile settings may be edited and with what values, the browser backup file, and
//! the profile files on disk.

use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Map, Value};

/// What the caller says to a setting this module does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Not the caller's either.
    NotMine,
    /// The caller's, with a value it takes.
    Yes,
    /// The caller's, with a value it does not take.
    No,
}

/// Most edits in one call (the largest in the program has 21).
const MAX_EDITS: usize = 256;
/// Most skills in one list: more than a character can learn.
const MAX_SKILLS: usize = 1000;
/// Most slot numbers in a list: one byte holds 256 slots.
const MAX_SLOTS: usize = 256;
/// A backup file's size in bytes: the browser bot's 2,000,000 characters, with up to 4 bytes each.
const MAX_BACKUP_BYTES: usize = 8 * 1024 * 1024;
/// A record's `version` and `fileName`, in characters.
const MAX_VERSION: usize = 64;
const MAX_FILE_NAME: usize = 255;

const CLASSES: [&str; 7] = ["normal", "champion", "giant", "party", "elite", "unique", "titan"];

/// The monster classes of `hunt.classes`, as the settings name them.
pub fn monster_classes() -> &'static [&'static str] {
    &CLASSES
}

// ───────────────────────────── kinds of value ─────────────────────────────

#[derive(Clone, Copy)]
enum Kind {
    Switch,
    Whole(i64, i64),
    OneOf(&'static [&'static str]),
    Name,
    Text(usize),
    Title,
    Place,
    Slots,
}

fn whole(v: &Value, lo: i64, hi: i64) -> bool {
    v.as_i64().is_some_and(|n| n >= lo && n <= hi)
}

fn no_control(s: &str) -> bool {
    !s.chars().any(char::is_control)
}

fn finite(v: &Value) -> bool {
    v.is_number() && v.as_f64().is_some_and(f64::is_finite)
}

impl Kind {
    fn accepts(self, v: &Value) -> bool {
        match self {
            Kind::Switch => v.is_boolean(),
            Kind::Whole(lo, hi) => whole(v, lo, hi),
            Kind::OneOf(list) => v.as_str().is_some_and(|s| list.contains(&s)),
            Kind::Name => is_name(v),
            Kind::Text(max) => v.as_str().is_some_and(|s| s.chars().count() <= max),
            Kind::Title => v.as_str().is_some_and(|s| no_control(s) && s.encode_utf16().count() <= 50),
            Kind::Place => is_place(v),
            Kind::Slots => v.as_array().is_some_and(|a| a.len() <= MAX_SLOTS && a.iter().all(|n| whole(n, 0, 255))),
        }
    }
}

/// For the caller's own checks: a place, {regionId, x, z, and y or none}.
pub fn is_place(v: &Value) -> bool {
    let Some(o) = v.as_object() else { return false };
    // Nothing else rides along: a place holds no other data.
    o.keys().all(|k| matches!(k.as_str(), "regionId" | "x" | "z" | "y"))
        && o.get("regionId").is_some_and(|r| whole(r, 0, 65535))
        && o.get("x").is_some_and(finite)
        && o.get("z").is_some_and(finite)
        && o.get("y").is_none_or(finite)
}

/// A character name, or none (empty).
pub fn is_name(v: &Value) -> bool {
    v.as_str().is_some_and(|s| no_control(s) && s.chars().count() <= 32)
}

/// A skill, {id, group, ...}; a list of them.
pub fn is_skill(v: &Value) -> bool {
    v.as_object().is_some_and(|o| ["id", "group"].iter().all(|k| o.get(*k).is_some_and(|n| whole(n, 0, i64::MAX))))
}

pub fn is_skills(v: &Value) -> bool {
    v.as_array().is_some_and(|a| a.len() <= MAX_SKILLS && a.iter().all(is_skill))
}

// ───────────────────────────── the settings ─────────────────────────────

/// The kind of value a path takes, if it is one of this module's own settings.
fn rule(parts: &[&str]) -> Option<Kind> {
    use Kind::*;
    const RESTOCK: [&str; 4] = ["hp", "mp", "vigor", "cure"];
    let restock = |k: &str| RESTOCK.contains(&k);
    Some(match parts {
        ["hunt", "center"] => Place,
        ["hunt", "radius"] => Whole(50, 2000),
        ["hunt", "classes", c] if CLASSES.contains(c) => Switch,
        ["hunt", "onDeath"] => OneOf(&["stop", "wait", "revive"]),
        ["hunt", "skipPillars"] => Switch,
        ["hunt", "exclude"] => Text(512),
        ["potion", "enabled" | "speedScroll"] => Switch,
        ["potion", k, "on"] if restock(k) => Switch,
        ["potion", "hp" | "mp", "pct"] => Whole(5, 95),
        ["potion", "vigor", "hpPct" | "mpPct"] => Whole(0, 95),
        ["potion", "restock", k, "on"] if restock(k) => Switch,
        ["potion", "restock", "ammo", "arrow" | "bolt", "on"] => Switch,
        ["potion", "restock", k, "low"] if restock(k) => Whole(0, 10000),
        ["potion", "restock", "ammo", "arrow" | "bolt", "low"] => Whole(0, 10000),
        ["potion", "restock", k, "target"] if restock(k) => Whole(1, 10000),
        ["potion", "restock", "ammo", "arrow" | "bolt", "target"] => Whole(1, 10000),
        ["potion", "restock", "town", "enabled" | "storeSox" | "sellStar" | "sellBag" | "petFull" | "broken"] => Switch,
        ["potion", "restock", "town", "wear" | "noXp" | "every", "on"] => Switch,
        ["potion", "restock", "town", "petFree"] => Whole(0, 50),
        ["potion", "restock", "town", "wear", "pct"] => Whole(1, 99),
        ["potion", "restock", "town", "noXp" | "every", "minutes"] => Whole(1, 1440),
        ["potion", "restock", "town", "keep" | "storeLevels"] => Text(200),
        ["party", "joinMain" | "autoRecruit" | "autoAcceptMatching" | "acceptRes" | "autoRes" | "expShare" | "itemShare" | "levelGroups"] => Switch,
        ["party", "min" | "max"] => Whole(1, crate::party_logic::PARTY_LEVEL_MAX as i64),
        ["party", "purpose"] => Whole(0, 3),
        ["party", "resRadius"] => Whole(10, 1000),
        ["party", "mainName"] => Name,
        ["party", "acceptNames"] => Text(512),
        ["hunt", "returnToCenter" | "attack"] | ["hunt", "trap", "enabled"] | ["lure", "enabled"] | ["trace", "enabled" | "fight"] | ["potion", "repairHammer", "on"] => Switch,
        ["macro", "berserkClasses", c] if CLASSES.contains(c) || *c == "giantParty" => Switch,
        ["hunt", "waitReviveS"] => Whole(10, 1800),
        ["hunt", "trap", "seconds"] => Whole(10, 120),
        ["lure", "holdS" | "pauseS"] => Whole(0, 30),
        ["lure", "pauseEveryM" | "stopAt"] => Whole(0, 50),
        ["lure", "returnHpPct"] => Whole(0, 95),
        ["trace", "distance"] => Whole(3, 60),
        ["trace", "name"] => Name,
        ["potion", "repairHammer", "pct"] => Whole(1, 99),
        ["town", "lockedSlots", "bag" | "pet"] => Slots,
        ["pet", "attack", "on" | "recall"] => Switch,
        ["pet", "attack", "radius"] => Whole(3, 50),
        ["pet", "attack", "timeout"] => Whole(1, 15),
        ["pet", "attack", "resend"] => Whole(3, 30),
        ["party", "title"] => Title,
        ["statPoints", "enabled"] => Switch,
        ["statPoints", "str" | "int"] => Whole(0, 10),
        ["statPoints", "reserve"] => Whole(0, 65535),
        _ => return None,
    })
}

/// `macro.buffs.<group>.enabled`: the group number.
fn buff_group(parts: &[&str]) -> Option<Option<u64>> {
    match parts {
        ["macro", "buffs", g, "enabled"] => {
            let canonical = !g.is_empty() && g.len() <= 10 && g.bytes().all(|b| b.is_ascii_digit()) && (g.len() == 1 || !g.starts_with('0'));
            Some(canonical.then(|| g.parse().unwrap_or(0)))
        }
        _ => None,
    }
}

fn put(profile: &mut Value, parts: &[&str], value: Value) {
    let mut node = profile;
    for part in parts {
        if !node.is_object() {
            *node = Value::Object(Map::new());
        }
        let Some(map) = node.as_object_mut() else { return };
        node = map.entry(part.to_string()).or_insert(Value::Null);
    }
    *node = value;
}

fn apply_one(profile: &mut Value, path: &str, value: &Value, own: &dyn Fn(&str, &Value) -> Answer) -> Result<()> {
    let parts: Vec<&str> = path.split('.').collect();
    if path.len() > 200 || parts.iter().any(|p| p.is_empty()) {
        bail!("{path}: not a setting that can be edited");
    }
    if let Some(group) = buff_group(&parts) {
        let Some(group) = group else { bail!("{path}: not a buff group") };
        if !value.is_boolean() {
            bail!("{path}: must be true or false");
        }
        // `get_mut` never panics or makes anything: `macro` may hold any stored value.
        let buff = profile
            .get_mut("macro")
            .and_then(|m| m.get_mut("buffs"))
            .and_then(Value::as_array_mut)
            .and_then(|list| list.iter_mut().find(|b| b.is_object() && b.get("group").and_then(Value::as_u64) == Some(group)))
            .ok_or_else(|| anyhow!("{path}: no buff of group {group} in macro.buffs"))?;
        buff["enabled"] = value.clone();
        return Ok(());
    }
    match rule(&parts) {
        Some(kind) => {
            if !kind.accepts(value) {
                bail!("{path}: a value this setting does not take");
            }
        }
        None => match own(path, value) {
            Answer::Yes => {}
            Answer::No => bail!("{path}: a value this setting does not take"),
            Answer::NotMine => bail!("{path}: not a setting that can be edited"),
        },
    }
    put(profile, &parts, value.clone());
    Ok(())
}

/// Put (path, value) edits into a raw profile. One that is refused refuses them all: the profile is
/// then as before. `macro.buffs.<group>.enabled` names a buff by its skill group. `own`: asked about
/// the settings besides this module's own.
pub fn apply(profile: &mut Value, edits: &[(String, Value)], own: &dyn Fn(&str, &Value) -> Answer) -> Result<()> {
    if edits.is_empty() {
        bail!("no settings to change");
    }
    if edits.len() > MAX_EDITS {
        bail!("too many settings in one change ({}, at most {MAX_EDITS})", edits.len());
    }
    // Work on a copy: a refusal anywhere leaves the profile as it was.
    let mut work = profile.clone();
    for (path, value) in edits {
        apply_one(&mut work, path, value, own)?;
    }
    *profile = work;
    Ok(())
}

// ───────────────────────────── files ─────────────────────────────

/// How long a save waits for another program that holds the file.
const REPLACE_PATIENCE: Duration = Duration::from_secs(4);
const REPLACE_RETRY: Duration = Duration::from_millis(25);

/// Removes the temporary file unless it was renamed away.
struct Temp(Option<PathBuf>);

impl Drop for Temp {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Replace a file's text as a whole: a reader sees the old text or the new one, never a part.
pub fn replace_file(file: &Path, text: &str) -> Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = match file.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot make the folder of {}", file.display()))?;
    let name = file.file_name().ok_or_else(|| anyhow!("{} is not a file name", file.display()))?.to_string_lossy().into_owned();
    // Its own name for every save: two saves at once never share a file, and the name is no profile's.
    let temp = dir.join(format!(".{name}.{}-{}.tmp", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
    let mut guard = Temp(Some(temp.clone()));
    {
        let mut f = std::fs::File::create(&temp).with_context(|| format!("cannot write next to {}", file.display()))?;
        f.write_all(text.as_bytes()).with_context(|| format!("cannot write next to {}", file.display()))?;
        // On disk before it takes the old one's place: no power cut leaves part of a text.
        f.sync_all().with_context(|| format!("cannot write next to {}", file.display()))?;
    }
    let start = Instant::now();
    loop {
        match std::fs::rename(&temp, file) {
            Ok(()) => {
                guard.0 = None;
                #[cfg(unix)]
                if let Ok(d) = std::fs::File::open(&dir) {
                    let _ = d.sync_all();
                }
                return Ok(());
            }
            Err(e) if start.elapsed() >= REPLACE_PATIENCE => return Err(anyhow!("cannot replace {}: {e} (is another program using it?)", file.display())),
            Err(_) => std::thread::sleep(REPLACE_RETRY),
        }
    }
}

/// One lock for each record file: edits of one character queue, others do not wait for them.
fn lock_for(file: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let mut map = LOCKS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    map.entry(file.to_path_buf()).or_default().clone()
}

/// Apply edits to a character's stored record and save it: the new record.
pub fn edit(character: &str, edits: &[(String, Value)], own: &dyn Fn(&str, &Value) -> Answer) -> Result<Value> {
    update(character, |record| {
        // The record as `update` read it (waiting for a file another program holds): the same
        // errors as `profile_edit::load_record`.
        if record.is_null() {
            bail!("{}", crate::profile_edit::no_settings(character));
        }
        let Some(fields) = record.as_object_mut().filter(|o| o.get("profile").is_some_and(Value::is_object)) else {
            bail!("The settings file has no profile");
        };
        let mut profile = fields.remove("profile").unwrap_or(Value::Null);
        let applied = apply(&mut profile, edits, own);
        fields.insert("profile".into(), profile);
        applied?;
        fields.insert("editedAt".into(), Value::String(crate::logfile::iso_now()));
        Ok(())
    })
}

/// Read a file's text, waiting up to the save's patience for another program that holds it.
/// `None`: there is no such file.
/// The bytes as they are: whether they are text is the caller's question (a damaged file is not an
/// error of reading).
fn read_waiting(file: &Path) -> Result<Option<Vec<u8>>> {
    let start = Instant::now();
    loop {
        match std::fs::read(file) {
            Ok(bytes) => return Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if start.elapsed() >= REPLACE_PATIENCE => return Err(anyhow!("cannot read {}: {e} (is another program using it?)", file.display())),
            Err(_) => std::thread::sleep(REPLACE_RETRY),
        }
    }
}

/// Change a character's record (null when it has none) and save it: the new record. No other change of
/// that record gets lost meanwhile; an error from `change` saves nothing.
pub fn update(character: &str, change: impl FnOnce(&mut Value) -> Result<()>) -> Result<Value> {
    update_with(character, false, change)
}

/// `update`; with `replace_damaged`, a record file that is not JSON counts as no record (an import
/// puts a good one in its place).
fn update_with(character: &str, replace_damaged: bool, change: impl FnOnce(&mut Value) -> Result<()>) -> Result<Value> {
    let file = crate::profile_edit::file_for(character)?;
    let lock = lock_for(&file);
    let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut record = match read_waiting(&file)? {
        None => Value::Null,
        // Not UTF-8 is damaged like any text that is not JSON.
        Some(bytes) => match std::str::from_utf8(&bytes).map_err(anyhow::Error::from).and_then(|t| serde_json::from_str::<Value>(t).map_err(anyhow::Error::from)) {
            Ok(v) => v,
            Err(_) if replace_damaged => Value::Null,
            Err(e) => return Err(anyhow!("The settings file {} is not JSON: {e}", file.display())),
        },
    };
    change(&mut record)?;
    if record.is_null() {
        return Ok(record);
    }
    replace_file(&file, &serde_json::to_string_pretty(&record)?)?;
    Ok(record)
}

// ───────────────────────────── backup files ─────────────────────────────

fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// A browser backup file: its version and profile.
pub fn read_backup(text: &str) -> Result<(String, Value)> {
    if text.trim().is_empty() {
        bail!("The file is empty.");
    }
    if text.len() > MAX_BACKUP_BYTES {
        bail!("The file is too large for a settings backup ({} MiB at most).", MAX_BACKUP_BYTES >> 20);
    }
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let v: Value = serde_json::from_str(body).map_err(|_| anyhow!("The file is not JSON. Use the browser bot's Export full backup."))?;
    match v["app"].as_str() {
        Some("sro-bot-lean") => {}
        Some("nixxane-bot") => bail!("This is a settings share, which holds only what differs from the browser bot's defaults. Use Export full backup instead."),
        _ => bail!("This file is not a bot backup. Use the browser bot's Export full backup."),
    }
    if !v["profile"].is_object() {
        bail!("The backup has no profile.");
    }
    let version = match &v["version"] {
        Value::String(s) => cut(s, MAX_VERSION),
        Value::Number(n) => cut(&n.to_string(), MAX_VERSION),
        _ => String::new(),
    };
    Ok((version, v["profile"].clone()))
}

/// A backup file becomes the character's record (a stored town section stays, and what
/// `profile_edit::keep_own_home` keeps): the record.
pub fn import(character: &str, text: &str, file_name: &str) -> Result<Value> {
    let (version, mut profile) = read_backup(text)?;
    update_with(character, true, |record| {
        let before = record.is_object().then(|| record.clone());
        // The stored town section stays if there is one; otherwise the backup's own is kept.
        if let Some(town) = before.as_ref().map(|b| &b["profile"]["town"]).filter(|t| t.is_object()) {
            profile["town"] = town.clone();
        }
        // A backup without a leveling section must not wipe the character's own return points.
        let has_own = before.as_ref().is_some_and(|b| b["profile"]["leveling"]["home"].is_string() || b["profile"]["leveling"]["recall"].is_object());
        if has_own && !profile["leveling"].is_object() {
            profile["leveling"] = json!({});
        }
        crate::profile_edit::keep_own_home(before.as_ref(), &mut profile);
        *record = json!({
            "character": character,
            "fileName": cut(file_name, MAX_FILE_NAME),
            "version": version,
            "importedAt": crate::logfile::iso_now(),
            "profile": profile,
        });
        Ok(())
    })
}
