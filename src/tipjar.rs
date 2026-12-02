//! The Ko-fi card in the window: shown once, at a good moment, never again after.
//!
//! The moment: the characters have botted 100 hours together (counted here, on this computer, and
//! sent nowhere), or a character reached level 90 while the window watched. Shown once in the
//! window's lifetime on this computer, whichever comes first; never in the headless fleet (only
//! the window calls this). Kept in `tipjar.json` in the data folder.

use std::{collections::HashMap, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The tip jar.
pub const URL: &str = "https://ko-fi.com/nix100";
/// Botted hours (all characters together) before the card.
pub const HOURS: u64 = 100;
/// The level that brings the card when a character reaches it.
const LEVEL: u64 = 90;
/// How often the count is written (seconds of the window's ticks).
const SAVE_EVERY: u64 = 60;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    botted_s: u64,
    /// The card was shown (or turned off): never again.
    #[serde(default)]
    done: bool,
}

/// Why the card shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    Hours,
    Level90,
}

pub struct TipJar {
    path: Option<PathBuf>,
    saved: Saved,
    /// Each character's level when last seen (0: not seen in the world yet).
    levels: HashMap<String, u64>,
    due: Option<Moment>,
    ticks: u64,
}

impl TipJar {
    /// The state in `dir` (the data folder); `None` keeps it in memory only (tests).
    pub fn open(dir: Option<PathBuf>) -> TipJar {
        let path = dir.map(|d| d.join("tipjar.json"));
        let saved = path.as_ref().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        TipJar { path, saved, levels: HashMap::new(), due: None, ticks: 0 }
    }

    /// One second of the window, with its snapshot (fleet.rs: `inWorld`, `accounts[].id`, `.level`).
    pub fn tick(&mut self, snapshot: &Value) {
        if self.saved.done {
            return;
        }
        let in_world = snapshot["inWorld"].as_u64().unwrap_or(0);
        self.saved.botted_s += in_world;
        for a in snapshot["accounts"].as_array().into_iter().flatten() {
            let (Some(id), Some(level)) = (a["id"].as_str(), a["level"].as_u64()) else { continue };
            if level == 0 {
                continue;
            }
            // A character already at 90 when first seen does not count: only reaching it.
            if let Some(before) = self.levels.insert(id.to_string(), level) {
                if before < LEVEL && level >= LEVEL && self.due.is_none() {
                    self.due = Some(Moment::Level90);
                }
            }
        }
        if self.due.is_none() && self.saved.botted_s >= HOURS * 3600 {
            self.due = Some(Moment::Hours);
        }
        self.ticks += 1;
        if self.ticks.is_multiple_of(SAVE_EVERY) {
            self.save();
        }
    }

    /// The card to show now, if any (until `shown`).
    pub fn due(&self) -> Option<Moment> {
        if self.saved.done {
            None
        } else {
            self.due
        }
    }

    /// Botted hours so far (for the card's words).
    pub fn hours(&self) -> u64 {
        self.saved.botted_s / 3600
    }

    /// The card was shown: it never comes back.
    pub fn shown(&mut self) {
        self.saved.done = true;
        self.due = None;
        self.save();
    }

    fn save(&self) {
        if let Some(p) = &self.path {
            if let Ok(b) = serde_json::to_vec(&self.saved) {
                let _ = std::fs::write(p, b);
            }
        }
    }
}
