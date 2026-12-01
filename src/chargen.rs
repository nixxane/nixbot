//! Creating characters on a game login, as the game's character screen does (OpenSRO agent API
//! `/character/list`, `/character/name-overlap`, `/character/create`).
//!
//! A login holds at most 4 characters (domain.MaxCharactersPerShardAccount), and the server lets 4
//! sessions of one login play at once (transport MaxSessionsPerAccount). New characters are Chinese:
//! the chosen model (or a random one of the 26 Chinese ones), random height and build, the chosen
//! starter weapon and armour (by default a sword with its shield, and clothes: an INT nuker). Names are random and pronounceable, 2 to 12 letters (the server's `^[A-Za-z0-9_]+$`),
//! and checked as free before each creation.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::client::{sign_in, Api, Login};

/// domain.MaxCharactersPerShardAccount.
pub const MAX_CHARACTERS: usize = 4;

/// loadout.go chinaWeaponKinds, choices 1 to 5.
pub const WEAPONS: [(u8, &str); 5] = [(1, "Sword"), (2, "Blade"), (3, "Spear"), (4, "Glaive"), (5, "Bow")];
/// loadout.go chinaProtectorKinds, choices 1 to 3.
pub const ARMOURS: [(u8, &str); 3] = [(1, "Heavy"), (2, "Light"), (3, "Clothes")];

/// The Chinese models of the server's character-authority catalogue.
pub const MODELS: [&str; 26] = [
    "CHAR_CH_MAN_ADVENTURER", "CHAR_CH_MAN_BOGY", "CHAR_CH_MAN_FIGHTER", "CHAR_CH_MAN_MERCHANT", "CHAR_CH_MAN_MONK",
    "CHAR_CH_MAN_MONKEY", "CHAR_CH_MAN_NECROMANCER", "CHAR_CH_MAN_NOBLEBOY", "CHAR_CH_MAN_PERFORMER", "CHAR_CH_MAN_PRIEST",
    "CHAR_CH_MAN_SCHOLAR", "CHAR_CH_MAN_TATTOO", "CHAR_CH_MAN_WARRIOR", "CHAR_CH_WOMAN_ADVENTURER", "CHAR_CH_WOMAN_ASSASSIN",
    "CHAR_CH_WOMAN_BOGY", "CHAR_CH_WOMAN_FIGHTER", "CHAR_CH_WOMAN_FOX", "CHAR_CH_WOMAN_KANGSI", "CHAR_CH_WOMAN_KISAENG",
    "CHAR_CH_WOMAN_MERCHANT", "CHAR_CH_WOMAN_NECROMENCERB", "CHAR_CH_WOMAN_NECROMENCERW", "CHAR_CH_WOMAN_NOBLEGIRL",
    "CHAR_CH_WOMAN_SCHOLAR", "CHAR_CH_WOMAN_WARRIOR",
];

/// The server's refusal codes (agentapi.go), in words.
pub fn refusal(code: u64) -> String {
    match code {
        0x03 => "the server refused the creation choices".into(),
        0x05 => "the login has no free character slot".into(),
        0x0c => "the name is not allowed".into(),
        0x11 => "the name is taken".into(),
        c => format!("the server refused it (code {c:#04x})"),
    }
}

/// A small random source without a crate: the standard library's randomly keyed hasher, stirred
/// with a counter.
pub struct Dice {
    n: u64,
    key: std::collections::hash_map::RandomState,
}

impl Default for Dice {
    fn default() -> Self {
        Dice { n: 0, key: std::collections::hash_map::RandomState::new() }
    }
}

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        use std::hash::{BuildHasher, Hasher};
        self.n += 1;
        let mut h = self.key.build_hasher();
        h.write_u64(self.n);
        (h.finish() % n.max(1) as u64) as usize
    }
}

/// A pronounceable name: two or three syllables, capitalised, 4 to 12 letters.
pub fn random_name(d: &mut Dice) -> String {
    const ONSETS: [&str; 24] = ["b", "d", "f", "g", "h", "j", "k", "l", "m", "n", "p", "r", "s", "t", "v", "z", "br", "dr", "kr", "sh", "st", "th", "tr", "ch"];
    const VOWELS: [&str; 10] = ["a", "e", "i", "o", "u", "ai", "ea", "io", "ou", "y"];
    const CODAS: [&str; 10] = ["", "", "", "n", "r", "s", "l", "x", "th", "m"];
    loop {
        let parts = 2 + d.below(2);
        let mut s = String::new();
        for _ in 0..parts {
            s.push_str(ONSETS[d.below(ONSETS.len())]);
            s.push_str(VOWELS[d.below(VOWELS.len())]);
        }
        s.push_str(CODAS[d.below(CODAS.len())]);
        if (4..=12).contains(&s.len()) {
            let mut c = s.chars();
            return c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or(s);
        }
    }
}

/// The default build: a sword (its starter set has a shield) and clothes, for an INT nuker.
pub const DEFAULT_WEAPON: u8 = 1;
pub const DEFAULT_ARMOUR: u8 = 3;

/// The `/character/create` body (createRequest): the model (random when None), a random height and
/// build.
pub fn create_request(name: &str, model: Option<&str>, weapon: u8, armour: u8, d: &mut Dice) -> Value {
    json!({
        "characterName": name,
        "modelCodename": model.unwrap_or(MODELS[d.below(MODELS.len())]),
        "heightIndex": d.below(5),
        "volumeIndex": d.below(5),
        "weaponIndex": weapon,
        "protectorIndex": armour,
        "armorSelected": armour > 0,
        "weaponSelected": true,
    })
}

/// A login's characters (names), after signing in.
pub(crate) async fn characters(api: &Api) -> Result<Vec<String>> {
    let roster = api.call("/character/list", None).await?;
    Ok(roster["characters"].as_array().into_iter().flatten().filter_map(|c| c["name"].as_str().map(str::to_string)).collect())
}

/// Sign in and list the login's characters.
pub async fn list(http: reqwest::Client, login: &Login) -> Result<Vec<String>> {
    let mut api = Api { http, base: login.api.trim_end_matches('/').to_string(), token: None };
    sign_in(&mut api, login, None).await?;
    characters(&api).await
}

/// One creation's outcome: the name made, or why one could not be.
#[derive(Debug, Clone, PartialEq)]
pub enum Made {
    Created(String),
    Failed(String),
}

/// Sign in and create up to `want` characters in the login's free slots. Also returns the
/// characters the login held before. Each name is checked as
/// free first (up to 8 names per character); a refusal of the creation itself ends the run.
pub async fn create(http: reqwest::Client, login: &Login, want: usize, model: Option<&str>, weapon: u8, armour: u8) -> Result<(Vec<String>, Vec<Made>)> {
    if !WEAPONS.iter().any(|(w, _)| *w == weapon) || !ARMOURS.iter().any(|(a, _)| *a == armour) {
        bail!("Pick a weapon and an armour");
    }
    if model.is_some_and(|m| !MODELS.contains(&m)) {
        bail!("Unknown character model");
    }
    let mut api = Api { http, base: login.api.trim_end_matches('/').to_string(), token: None };
    let signed = sign_in(&mut api, login, None).await?;
    let have = characters(&api).await?;
    let free = MAX_CHARACTERS.saturating_sub(have.len());
    let mut d = Dice::default();
    let mut out = vec![];
    for _ in 0..want.min(free) {
        let mut name = None;
        for _ in 0..8 {
            let n = random_name(&mut d);
            let r = api.call("/character/name-overlap", Some(json!({ "characterName": n, "divisionId": signed.division }))).await?;
            if r["nativeResult"].as_u64() == Some(1) {
                name = Some(n);
                break;
            }
        }
        let Some(name) = name else {
            out.push(Made::Failed("no free name after 8 tries".into()));
            break;
        };
        let mut body = create_request(&name, model, weapon, armour, &mut d);
        body["divisionId"] = json!(signed.division);
        let r = api.call("/character/create", Some(body)).await?;
        if r["nativeResult"].as_u64() == Some(1) {
            out.push(Made::Created(r["character"]["name"].as_str().unwrap_or(&name).to_string()));
        } else {
            out.push(Made::Failed(format!("{name}: {}", refusal(r["nativeErrorCode"].as_u64().unwrap_or(0)))));
            break;
        }
    }
    Ok((have, out))
}
