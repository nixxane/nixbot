//! The experience each level takes, from the game's own level table (`/assets/data/levelData.json`):
//! the deck shows a character's experience as a percentage of its level with it.

use std::{collections::HashMap, sync::OnceLock, time::Duration};

use anyhow::{bail, Context, Result};
use serde::Deserialize;

use crate::assets::Assets;

pub const PATH: &str = "/assets/data/levelData.json";

#[derive(Deserialize)]
struct Row {
    #[serde(rename = "expRequired")]
    exp_required: i64,
}

static TABLE: OnceLock<HashMap<u32, u64>> = OnceLock::new();

/// The table's text: level → the experience from it to the next.
pub fn parse(text: &[u8]) -> Result<HashMap<u32, u64>> {
    let rows: HashMap<u32, Row> = serde_json::from_slice(text).context("level table")?;
    let table: HashMap<u32, u64> = rows.into_iter().filter(|(_, r)| r.exp_required > 0).map(|(level, r)| (level, r.exp_required as u64)).collect();
    if table.is_empty() {
        bail!("the level table is empty");
    }
    Ok(table)
}

/// Use this table from now on (the first one given stays).
pub fn set(table: HashMap<u32, u64>) {
    let _ = TABLE.set(table);
}

/// Read the table once per process; a failed read is tried again a few times.
pub async fn load(assets: &Assets) {
    static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _gate = GATE.lock().await;
    for wait in [10, 30, 0] {
        if TABLE.get().is_some() {
            return;
        }
        match assets.read(PATH).await.and_then(|b| parse(&b)) {
            Ok(t) => return set(t),
            Err(e) => eprintln!("level table not loaded, experience shows without a percentage: {e:#}"),
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// The experience from this level to the next, once the table is known.
pub fn required(level: u32) -> Option<u64> {
    TABLE.get()?.get(&level).copied()
}

/// The level and experience after a gain, as the game's client walks its table.
pub fn walk(level: u32, exp: u64, gain: i64) -> Option<(u32, u64)> {
    let (mut level, mut exp) = (level, exp.saturating_add_signed(gain));
    loop {
        let need = required(level)?;
        if exp < need {
            return Some((level, exp));
        }
        exp -= need;
        level += 1;
    }
}
