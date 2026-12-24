//! Every item of the game, for the deck's item filter: the game's published item list
//! (missionPresentation.json) with its English names, so rules can be set without a character in the
//! world. Which name an item without one of its own takes follows bot-lean's lean-wardrobe.js.

use std::{collections::HashMap, sync::Arc};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{assets::Assets, loot};

pub const ITEMS: &str = "/assets/data/missionPresentation.json";
pub const NAMES: &str = "/assets/text/textdataname.en.json";

/// The game's skill table: `{columns: [n, ...], rows: ["id\tgroup\t...", ...]}`, `columns` the numbers of
/// the columns kept from skilldata.txt.
pub const SKILLS: &str = "/assets/data/skillData.json";
/// The skill's id and its icon (`skill\china\cold_shield_a.ddj`) in skilldata.txt.
const SKILL_ID: u32 = 1;
const SKILL_ICON: u32 = 61;

#[derive(Deserialize)]
struct SkillTable {
    columns: Vec<u32>,
    rows: Vec<String>,
}

/// Each skill's icon path as `Fleet::icon` takes it (`skill/china/cold_shield_a`); skills without one are left out.
pub fn skill_icons(table: &[u8]) -> Result<HashMap<u32, Arc<str>>> {
    let t: SkillTable = serde_json::from_slice(table).context("skill table")?;
    let at = |n: u32| t.columns.iter().position(|c| *c == n).with_context(|| format!("the skill table has no column {n}"));
    let (id_at, icon_at) = (at(SKILL_ID)?, at(SKILL_ICON)?);
    // Every level of a skill names the same icon: kept once.
    let mut paths: HashMap<String, Arc<str>> = HashMap::new();
    let mut out = HashMap::new();
    for row in &t.rows {
        let cells: Vec<&str> = row.split('\t').collect();
        let (Some(id), Some(icon)) = (cells.get(id_at).and_then(|c| c.parse().ok()), cells.get(icon_at)) else { continue };
        if !icon.to_ascii_lowercase().ends_with(".ddj") {
            continue;
        }
        let path = crate::alerts::icon_path(icon);
        out.insert(id, paths.entry(path).or_insert_with_key(|p| p.as_str().into()).clone());
    }
    Ok(out)
}

pub async fn load_skill_icons(assets: &Assets) -> Result<HashMap<u32, Arc<str>>> {
    let table = assets.read(SKILLS).await?;
    let icons = tokio::task::spawn_blocking(move || skill_icons(&table)).await??;
    crate::sys::trim_memory();
    Ok(icons)
}

#[derive(Deserialize)]
struct Items {
    #[serde(rename = "itemsByRefObjId")]
    items: HashMap<u32, Item>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    codename: String,
    #[serde(rename = "typeFlags", default)]
    type_flags: u32,
}

#[derive(Deserialize)]
struct Names {
    entries: HashMap<String, String>,
}

/// An item's name: its own, the one without the gender, or a shorter codename's.
fn name(code: &str, names: &HashMap<String, String>) -> String {
    let get = |c: &str| names.get(&format!("SN_{c}")).filter(|n| !n.is_empty()).cloned();
    if code.starts_with("ITEM_ETC_GOLD") {
        return "Gold".into();
    }
    if let Some(n) = get(code) {
        return n;
    }
    let mut short = code.to_string();
    for race in ["ITEM_CH_", "ITEM_EU_"] {
        if let Some(rest) = code.strip_prefix(race).and_then(|r| r.strip_prefix("M_").or(r.strip_prefix("W_"))) {
            short = format!("{race}{rest}");
        }
    }
    loop {
        if let Some(n) = get(&short) {
            return n;
        }
        match short.rfind('_') {
            Some(at) if at > 0 => short.truncate(at),
            _ => return code.into(),
        }
    }
}

/// The item degree in a race's gear codename (`ITEM_CH_SWORD_08_A_RARE`: 8), or 0.
fn degree(code: &str) -> u32 {
    if !code.starts_with("ITEM_CH_") && !code.starts_with("ITEM_EU_") {
        return 0;
    }
    code.split('_').find(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit())).and_then(|p| p.parse().ok()).unwrap_or(0)
}

/// The rows of the deck's item list, by name: `[id, name, codename, kind, seal tier, degree]`.
pub fn build(items: &[u8], names: &[u8]) -> Result<Vec<Value>> {
    let items: Items = serde_json::from_slice(items).context("item list")?;
    let names: Names = serde_json::from_slice(names).context("item names")?;
    let mut rows: Vec<(String, u32, Item)> = items.items.into_iter().filter(|(_, i)| !i.codename.is_empty()).map(|(id, i)| (name(&i.codename, &names.entries), id, i)).collect();
    rows.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
    Ok(rows.into_iter().map(|(name, id, i)| json!([id, name, i.codename, loot::category(i.type_flags), loot::seal_tier(&i.codename), degree(&i.codename)])).collect())
}

pub async fn load(assets: &Assets) -> Result<Vec<Value>> {
    let (items, names) = (assets.read(ITEMS).await?, assets.read(NAMES).await?);
    let rows = tokio::task::spawn_blocking(move || build(&items, &names)).await??;
    crate::sys::trim_memory();
    Ok(rows)
}
