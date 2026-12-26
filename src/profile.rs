//! The bot settings NIX Deck keeps per character (headless\profiles\<hex of name>.json). Only
//! the parts the bot uses are read.

use std::{collections::HashMap, path::PathBuf};

use serde_json::Value;

use crate::{loot::Pickup, town::TownSettings, wire::Pos};

#[derive(Debug, Clone)]
pub struct Profile {
    pub found: bool,
    pub center: Option<Pos>,
    /// The hunt center came with its height; a spot picked on the deck's map has none until the
    /// bot reads the ground there (bot.rs center_level).
    pub center_level: bool,
    pub radius: f32,
    pub chase: f32,
    /// Monster classes to hunt: normal, champion, giant, giantParty, party, elite, unique, titan.
    pub classes: HashMap<String, bool>,
    pub level_min: u32,
    pub level_max: u32,
    pub priority_attackers: bool,
    pub avoid_ks: bool,
    pub target_timeout_s: u64,
    /// Rotation per class: skill (id, group) in order.
    pub rotations: HashMap<String, Vec<(u32, u32)>>,
    pub fallback_to_normal: bool,
    pub normal_attack: bool,
    pub cast_gap_ms: u64,
    /// Buffs: (id, group, refresh seconds before expiry).
    pub buffs: Vec<(u32, u32, u64)>,
    /// macro.imbue (id, group) and macro.imbueBeforeAttack.
    pub imbue: Option<(u32, u32)>,
    pub imbue_before_attack: bool,
    pub hp_pct: Option<u32>,
    pub mp_pct: Option<u32>,
    /// potion.vigor: (HP %, MP %) at or below which a vigor potion goes.
    pub vigor: Option<(u32, u32)>,
    /// potion.cure: cure pills for curable abnormal states.
    pub cure: bool,
    /// potion.speedScroll: the beginner's +100% movement-speed scroll while hunting or walking.
    pub speed_scroll: bool,
    /// statPoints: the player's shares of STR and INT (stat_points.rs).
    pub stat_points: crate::stat_points::StatSettings,
    /// potion.prefer: a preferred item per kind ("hp", "mp", "vigor", "cure").
    pub prefer: HashMap<String, u32>,
    pub potion_delay_ms: u64,
    /// "stop" | "revive" | "wait"
    pub on_death: String,
    pub town_revive: bool,
    /// macro.buffSwap && macro.buffAuto: wear the weapon each buff needs, then the combat weapon again.
    pub buff_swap: bool,
    /// hunt.pickup + items.rules.
    pub pickup: Pickup,
    /// potion.restock.town and the supplies.
    pub town: TownSettings,
    /// hunt.stopNoHpPotion / stopInvFull (used when the town round is off).
    pub stop_no_hp_potion: bool,
    pub stop_inv_full: bool,
    /// The party tab.
    pub party: crate::party::PartySettings,
    /// party.support: heals for the party and the character (support.rs).
    pub support: crate::support::SupportSettings,
    /// Zero-setup leveling (leveling.rs).
    pub leveling: crate::leveling::LevelingSettings,
    /// leveling.home (native): the town key of the return point, once leveling has set it.
    pub home_town: Option<String>,
    /// leveling.recall (native): where the last return scroll was read, the point a reverse return
    /// scroll's "last recall point" (choice 2) goes back to; the bot writes it.
    pub recall: Option<Pos>,
    /// hunt.travel: teleporters and ferries when no walk joins the ends.
    pub travel: bool,
    /// hunt.skipPillars: skip trap, dimension and tomb pillars (non-moving or pillar/trap monsters).
    pub skip_pillars: bool,
    /// hunt.exclude: comma-separated monster names (or codenames) to never target.
    pub exclude: Vec<String>,
    /// The Item Mall buyer.
    pub mall: crate::mall::MallSettings,
    /// pet.attack: orders for the attack pet (pet_attack.rs).
    pub pet_attack: crate::pet_attack::PetAttackSettings,
    /// goldStorage.on (native, exchange.rs): this character is the gold storage character: it stands
    /// in town and takes the other characters' gold by exchange; it never hunts.
    pub storage_on: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            found: false,
            center: None,
            radius: 300.0,
            chase: 700.0,
            classes: HashMap::new(),
            level_min: 0,
            level_max: 0,
            priority_attackers: true,
            avoid_ks: true,
            target_timeout_s: 25,
            rotations: HashMap::new(),
            fallback_to_normal: true,
            normal_attack: true,
            cast_gap_ms: 350,
            buffs: vec![],
            imbue: None,
            imbue_before_attack: false,
            hp_pct: Some(60),
            mp_pct: Some(40),
            vigor: None,
            cure: false,
            speed_scroll: false,
            stat_points: Default::default(),
            prefer: HashMap::new(),
            potion_delay_ms: 350,
            on_death: "revive".into(),
            town_revive: true,
            buff_swap: false,
            pickup: Pickup::default(),
            town: TownSettings::default(),
            stop_no_hp_potion: false,
            stop_inv_full: false,
            party: Default::default(),
            support: Default::default(),
            leveling: Default::default(),
            home_town: None,
            recall: None,
            center_level: true,
            travel: true,
            skip_pillars: false,
            exclude: vec![],
            mall: Default::default(),
            pet_attack: Default::default(),
            storage_on: false,
        }
    }
}

pub fn path_for(character: &str) -> Option<PathBuf> {
    let hexname: String = character.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    // Tests point this at a temporary folder (never the player's own profiles).
    crate::paths::data_dir().map(|d| d.join("headless").join("profiles").join(format!("{hexname}.json")))
}

pub fn load(character: &str) -> Profile {
    let mut p = Profile::default();
    let Some(v) = path_for(character).and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return p;
    };
    let pr = &v["profile"];
    p.found = true;
    let h = &pr["hunt"];
    let num = |v: &Value| v.as_f64();
    if let (Some(r), Some(x), Some(z)) = (h["center"]["regionId"].as_u64(), num(&h["center"]["x"]), num(&h["center"]["z"])) {
        p.center = Some(Pos { region: r as u16, x: x as f32, y: num(&h["center"]["y"]).unwrap_or(0.0) as f32, z: z as f32 });
        p.center_level = num(&h["center"]["y"]).is_some();
    }
    p.radius = num(&h["radius"]).unwrap_or(p.radius as f64) as f32;
    p.chase = num(&h["chase"]).unwrap_or(p.chase as f64) as f32;
    if let Some(c) = h["classes"].as_object() {
        p.classes = c.iter().map(|(k, v)| (k.clone(), v.as_bool().unwrap_or(false))).collect();
    }
    p.level_min = h["levelMin"].as_u64().unwrap_or(0) as u32;
    p.level_max = h["levelMax"].as_u64().unwrap_or(0) as u32;
    p.priority_attackers = h["priority"].as_str().map(|s| s == "attackers").unwrap_or(true);
    p.avoid_ks = h["avoidKs"].as_bool().unwrap_or(true);
    p.target_timeout_s = h["targetTimeoutS"].as_u64().unwrap_or(25);
    p.on_death = h["onDeath"].as_str().unwrap_or("stop").to_string();
    let m = &pr["macro"];
    if let Some(r) = m["rotations"].as_object() {
        for (class, list) in r {
            let ids = list
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| Some((e["id"].as_u64()? as u32, e["group"].as_u64().unwrap_or(0) as u32)))
                .collect();
            p.rotations.insert(class.clone(), ids);
        }
    }
    p.fallback_to_normal = m["fallbackToNormal"].as_bool().unwrap_or(true);
    p.normal_attack = m["normalAttack"].as_bool().unwrap_or(true);
    p.cast_gap_ms = m["castGapMs"].as_u64().unwrap_or(350);
    p.buff_swap = m["buffSwap"].as_bool().unwrap_or(false) && m["buffAuto"].as_bool().unwrap_or(true);
    p.buffs = m["buffs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["enabled"].as_bool().unwrap_or(true))
        .filter_map(|b| Some((b["id"].as_u64()? as u32, b["group"].as_u64().unwrap_or(0) as u32, b["refreshS"].as_u64().unwrap_or(3))))
        .collect();
    p.imbue = m["imbue"]["id"].as_u64().filter(|id| *id > 0).map(|id| (id as u32, m["imbue"]["group"].as_u64().unwrap_or(0) as u32));
    p.imbue_before_attack = m["imbueBeforeAttack"].as_bool().unwrap_or(false);
    let po = &pr["potion"];
    let on = |v: &Value| v["on"].as_bool().unwrap_or(false) && po["enabled"].as_bool().unwrap_or(true);
    p.hp_pct = on(&po["hp"]).then(|| po["hp"]["pct"].as_u64().unwrap_or(60) as u32);
    p.mp_pct = on(&po["mp"]).then(|| po["mp"]["pct"].as_u64().unwrap_or(40) as u32);
    p.vigor = on(&po["vigor"]).then(|| (po["vigor"]["hpPct"].as_u64().unwrap_or(0) as u32, po["vigor"]["mpPct"].as_u64().unwrap_or(0) as u32));
    p.cure = on(&po["cure"]);
    p.speed_scroll = po["speedScroll"].as_bool().unwrap_or(false);
    p.stat_points = crate::stat_points::StatSettings::from_profile(pr);
    if let Some(m) = po["prefer"].as_object() {
        p.prefer = m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_u64()? as u32))).collect();
    }
    p.potion_delay_ms = po["delayMs"].as_u64().unwrap_or(350);
    p.town_revive = po["restock"]["town"]["revive"].as_bool().unwrap_or(true);
    p.pickup = Pickup::from_profile(pr);
    p.town = TownSettings::from_profile(pr);
    p.stop_no_hp_potion = h["stopNoHpPotion"].as_bool().unwrap_or(false);
    p.stop_inv_full = h["stopInvFull"].as_bool().unwrap_or(false);
    p.party = crate::party::PartySettings::from_profile(pr);
    p.support = crate::support::SupportSettings::from_profile(pr);
    p.leveling = crate::leveling::LevelingSettings::from_profile(pr);
    p.home_town = pr["leveling"]["home"].as_str().filter(|k| !k.is_empty()).map(str::to_string);
    let rc = &pr["leveling"]["recall"];
    if let (Some(r), Some(x), Some(z)) = (rc["regionId"].as_u64(), num(&rc["x"]), num(&rc["z"])) {
        p.recall = Some(Pos { region: r as u16, x: x as f32, y: num(&rc["y"]).unwrap_or(0.0) as f32, z: z as f32 });
    }
    p.travel = h["travel"].as_bool() != Some(false);
    p.skip_pillars = h["skipPillars"].as_bool().unwrap_or(false);
    p.exclude = h["exclude"]
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .split([',', ';', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    p.mall = crate::mall::MallSettings::from_profile(pr);
    p.pet_attack = crate::pet_attack::PetAttackSettings::from_profile(pr);
    p.storage_on = pr["goldStorage"]["on"].as_bool().unwrap_or(false);
    p
}
