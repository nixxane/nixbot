//! What each character holds, for the deck's Inventory and Storage tabs: the bag (worn gear and
//! the bag), the pickup pet's bag and the storage, written to per-character files
//! (`headless\stock\<hex name>.json`). A section not seen this session (the storage, until its
//! window opens) is kept from the file.

use std::{path::PathBuf, time::SystemTime};

use anyhow::Result;
use serde_json::{json, Value};

use crate::{loot::seal_tier, refs::RefView, world::{Slot, World}};

pub fn dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("NIXDECK_DATA_DIR") {
        return Some(PathBuf::from(d).join("headless").join("stock"));
    }
    std::env::var("LOCALAPPDATA").ok().map(|d| PathBuf::from(d).join("NixDeck").join("headless").join("stock"))
}

/// A character's stock file (`<hex name>.json`).
pub fn path_for(character: &str) -> Option<PathBuf> {
    let hex: String = character.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    dir().map(|d| d.join(format!("{hex}.json")))
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// One item row as StockIndex reads it: slot, name, quantity, plus, icon, quality (star/moon/sun).
fn row(slot: u8, s: &Slot, refs: &RefView) -> Value {
    let r = refs.item(s.ref_id);
    let quality = match r.map(|r| seal_tier(&r.codename)).unwrap_or(0) {
        1 => "star",
        2 => "moon",
        3 => "sun",
        _ => "",
    };
    json!({
        "slot": slot,
        "name": r.map(|r| r.name.to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Item {}", s.ref_id)),
        "quantity": s.qty.max(1),
        "plus": s.plus,
        "icon": refs.icon(s.ref_id),
        "quality": quality,
        "refObjId": s.ref_id,
    })
}

/// The bag section: worn gear and bag (slot < equipment is worn), gold, and the pickup pet's bag.
pub fn bag(w: &World, refs: &RefView) -> Value {
    let pet = w.pets.values().find(|p| p.capacity > 0 && !p.dead);
    json!({
        "takenAt": now_ms(),
        "equipment": w.equipment_slots,
        "slots": w.inventory_slots,
        "gold": w.me.gold.to_string(),
        "items": w.bag.iter().map(|(slot, s)| row(*slot, s, refs)).collect::<Vec<_>>(),
        "pet": pet.map(|p| json!({
            "name": refs.obj(p.ref_id).map(|o| o.name.to_string()).unwrap_or_else(|| "Pickup pet".into()),
            "slots": p.capacity,
            "items": p.bag.iter().map(|(slot, s)| row(*slot, s, refs)).collect::<Vec<_>>(),
        })),
    })
}

/// The storage section, once its window has been opened this session.
pub fn storage(w: &World, refs: &RefView) -> Option<Value> {
    let s = w.storage.as_ref()?;
    Some(json!({
        "takenAt": now_ms(),
        "capacity": s.capacity,
        "gold": w.storage_gold.to_string(),
        "items": s.items.iter().map(|(slot, it)| row(*slot, it, refs)).collect::<Vec<_>>(),
    }))
}

/// A cheap fingerprint of what the files hold, so they are written only on a change.
pub fn fingerprint(w: &World) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let slots = |m: &std::collections::BTreeMap<u8, Slot>, h: &mut std::collections::hash_map::DefaultHasher| {
        for (k, s) in m {
            (k, s.ref_id, s.qty, s.plus).hash(h);
        }
    };
    slots(&w.bag, &mut h);
    for p in w.pets.values() {
        slots(&p.bag, &mut h);
    }
    if let Some(s) = &w.storage {
        1u8.hash(&mut h);
        slots(&s.items, &mut h);
    }
    w.me.gold.hash(&mut h);
    h.finish()
}

/// A character's stock file as written (bag, storage), if there is one.
pub fn read(character: &str) -> Option<Value> {
    let file = path_for(character)?;
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok())
}

/// Write the character's stock file: this session's bag, and its storage when seen; the rest is
/// kept from the file. Atomic (a temporary file, then a rename).
pub fn write(character: &str, account: &str, bag: Value, storage: Option<Value>) -> Result<()> {
    let Some(file) = path_for(character) else { return Ok(()) };
    let mut doc: Value = std::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    doc["character"] = json!(character);
    doc["account"] = json!(account);
    doc["bag"] = bag;
    if let Some(s) = storage {
        doc["storage"] = s;
    }
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string(&doc)?)?;
    std::fs::rename(&tmp, &file)?;
    Ok(())
}

fn push_rows(rows: &mut Vec<Value>, character: &str, place: impl Fn(u64) -> &'static str, items: &Value, at: &Value) {
    for i in items.as_array().into_iter().flatten() {
        let slot = i["slot"].as_u64().unwrap_or(0);
        rows.push(json!({ "character": character, "where": place(slot), "slot": slot, "name": i["name"], "quantity": i["quantity"], "plus": i["plus"], "quality": i["quality"], "at": at }));
    }
}

/// Every character's stock rows for the Storage tab: (character, where, slot, name, quantity,
/// plus, quality, seen at ms), and a summary per character.
pub fn load_all() -> Value {
    let mut rows = vec![];
    let mut characters = vec![];
    let Some(dir) = dir() else { return json!({ "rows": rows, "characters": characters }) };
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(doc) = std::fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        let name = doc["character"].as_str().unwrap_or("?").to_string();
        let (storage, bag) = (&doc["storage"], &doc["bag"]);
        if storage.is_object() {
            push_rows(&mut rows, &name, |_| "Storage", &storage["items"], &storage["takenAt"]);
        }
        if bag.is_object() {
            let equipment = bag["equipment"].as_u64().unwrap_or(13);
            push_rows(&mut rows, &name, |slot| if slot < equipment { "Worn" } else { "Bag" }, &bag["items"], &bag["takenAt"]);
            push_rows(&mut rows, &name, |_| "Pet", &bag["pet"]["items"], &bag["takenAt"]);
        }
        characters.push(json!({
            "character": name, "account": doc["account"],
            "storageAt": storage["takenAt"], "storageGold": storage["gold"], "storageUsed": storage["items"].as_array().map(|a| a.len()), "storageCapacity": storage["capacity"],
            "bagAt": bag["takenAt"],
        }));
    }
    json!({ "rows": rows, "characters": characters })
}
