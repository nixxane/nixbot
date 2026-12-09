//! Zero-setup leveling: the hunting spot for the character's level, and later the next tier of NPC gear, the masteries and
//! skills, and the move to the next town.
//!
//! Spots come from `leveling.json` (clusters of ordinary monster spawns with their level).
//!
//! The choice (a new spot far away at every level-up, or monsters at the character's own level, cost
//! more than they bring):
//! - The level window is SPOT_BELOW..=SPOT_UNDER under the character (level 12: monsters 8 to 12;
//!   level 1: level 1). Outside it, in this order: monsters at the character's own level, then
//!   up to SPOT_ABOVE above (a new character with nothing at or below its level), then any lower.
//! - Inside the window, spots within SPOT_RADIUS of the hunt's area (of home when the two are not
//!   comparable) come first; farther ones (up to SPOT_REACH_M from home) only when none is in it.
//!   The hunt's area is the hunt centre when it is a field spot of the home town's, else the
//!   character (picks measured from a town after each trip there would jump between far apart
//!   areas; the first pick from a town still measures from the town).
//! - Score: level*400 + min(spawns,12)*40 - area*(1/7.5 + SPOT_AREA_COST) - home/30, so about
//!   3 000 units of walking cost as much as a level: a spot two levels lower and 6 000 units
//!   nearer is even.
//! - Within a rank, spots of SPOT_MIN_SPAWNS spawn points or more come first; smaller ones only
//!   when no such spot is in that rank (the smallest go empty within minutes).
//! - The spot in use is kept until the best choice is at least SPOT_KEEP levels above it, and only
//!   while it is still inside the window. Within SPOT_MIN_STAY of arriving (`staying`, set by the
//!   bot) the clearly better spot waits too; a leveling group's leader whose member is still
//!   walking to the spot (`waiting`) keeps it over the level window as well (bot.rs, groups.rs).
//! - DEATH_SKIP deaths at a spot within DEATH_WINDOW pass over it for the session.
//! - Many characters in one process spread out (or they crowd the same few spots
//!   and clear them for each other): each character's spot is
//!   in a process-wide registry (`claim`, refreshed every few seconds, gone after OCCUPANCY_TTL),
//!   and a spot loses CROWD_PENALTY of score (a level) per other character on it, at most
//!   CROWD_MAX of them. The penalty only reorders spots of the same rank, so it never leaves the
//!   window or the radius for a crowded spot, and with one spot the characters share it.
//! - The bot leaves a spot where nothing was targeted for EMPTY_SPOT (bot.rs), as `advance`, once
//!   SPOT_MIN_STAY has passed since arriving there.
//! - A fleet-wide blocklist (BLOCKED: the Niya Remains' inner and walled-off spots, one never
//!   reached) and the fleet's unreachable spots (`walk_failed`: two characters' failed walks within
//!   an hour skip a spot for every character for a day) are never picked. Both only remove rows,
//!   so the ranks above still find the rim spots, or spots under the window.

use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::wire::Pos;

/// SPOT_REACH_M (metres; the outer limit from home is ten times this in game units) and SPOT_ABOVE.
/// The rest (see the module notes): the window SPOT_BELOW (4) to SPOT_UNDER under the level, the radius from the character in game units,
/// the units of walking that cost a level, and SPOT_KEEP (moved when
/// at least 3 above).
pub const SPOT_REACH_M: f32 = 5000.0;
pub const SPOT_BELOW: u8 = 4;
pub const SPOT_UNDER: u8 = 0;
pub const SPOT_ABOVE: u8 = 2;
pub const SPOT_KEEP: u8 = 3;
/// Spots of this level and up are hunted only from STRONG_SPOT_FROM.
pub const STRONG_SPOT: u8 = 85;
pub const STRONG_SPOT_FROM: u8 = 0;
pub const SPOT_RADIUS: f32 = 8000.0;
pub const SPOT_LEVEL_UNITS: f32 = 3000.0;
/// Three deaths at the same spot within fifteen minutes skip it for the session.
pub const DEATH_SKIP: usize = 3;
pub const DEATH_WINDOW: Duration = Duration::from_secs(900);
/// A spot where no monster was targeted or attacked for this long is passed over (bot.rs). Not
/// too short, or the time goes into walking between small spots.
pub const EMPTY_SPOT: Duration = Duration::from_secs(240);
/// After arriving at a spot it is kept this long before any move (bot.rs), except a death skip,
/// a level-up that puts it out of the window, a blocked or unreachable spot, and the group
/// leader's move.
pub const SPOT_MIN_STAY: Duration = Duration::from_secs(900);
/// Spots with fewer spawn points are picked only when no bigger one is in the same rank
/// (module notes).
pub const SPOT_MIN_SPAWNS: u16 = 4;
/// The distance cost from the hunt's area on top of the walking cost: three spawn points' score (3 x 40) per 5 000 units.
pub const SPOT_AREA_COST: f32 = 3.0 * 40.0 / 5000.0;
/// Crowding: score lost per other character on a spot (a level's worth), counted up to CROWD_MAX.
/// 12 (4 800) is more than the whole score spread inside the window's radius rank (4 levels 1 600,
/// spawns 480, walking up to SPOT_RADIUS about 1 500), so two or three groups of 4 on a spot send
/// the next leader to another one; at 3 (1 200) every leader picked the same best spot.
pub const CROWD_PENALTY: f32 = 400.0;
pub const CROWD_MAX: usize = 12;
/// A claim not refreshed for this long no longer counts (a session that ended without a release).
pub const OCCUPANCY_TTL: Duration = Duration::from_secs(120);

/// The spot each leveling character of this process uses: character → (spot key, last refresh).
fn registry() -> &'static Mutex<HashMap<String, (String, Instant)>> {
    static R: OnceLock<Mutex<HashMap<String, (String, Instant)>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// The character uses this spot (set or refreshed).
pub fn claim(character: &str, key: &str, now: Instant) {
    if let Ok(mut r) = registry().lock() {
        r.insert(character.to_string(), (key.to_string(), now));
    }
}

/// The character no longer uses a spot (parked, stopped, session over).
pub fn release(character: &str) {
    if let Ok(mut r) = registry().lock() {
        r.remove(character);
    }
}

/// Other characters on this spot, with a claim younger than OCCUPANCY_TTL.
pub fn others(key: &str, character: &str, now: Instant) -> usize {
    others_except(key, character, &[], now)
}

/// `others`, not counting `mates` (the character's leveling party, groups.rs: they hunt there together).
pub fn others_except(key: &str, character: &str, mates: &[String], now: Instant) -> usize {
    let Ok(r) = registry().lock() else { return 0 };
    r.iter()
        .filter(|(c, (k, t))| c.as_str() != character && !mates.iter().any(|m| m == *c) && k == key && now.saturating_duration_since(*t) < OCCUPANCY_TTL)
        .count()
}

/// Spots no character of the fleet is sent to: (region, x, z, why). A leveling.json row matches within
/// BLOCK_MATCH units in x and z of the same region. The Niya Remains' inner spots (around absolute
/// x 246200, z 199450) kill; the rim spots (6881:755,827, 6781:874,1439, 6680:923,1367, 667e:1900,299)
/// stay.
pub const BLOCKED: &[(u16, f32, f32, &str)] = &[
    (0x677f, 730.0, 456.0, "inside the Niya Remains"),
    (0x677f, 1858.0, 892.0, "inside the Niya Remains"),
    (0x6780, 864.0, 1781.0, "inside the Niya Remains"),
    (0x677f, 1847.0, 1864.0, "inside the Niya Remains"),
    (0x6880, 1365.0, 1014.0, "inside the Niya Remains"),
    (0x6780, 1829.0, 715.0, "inside the Niya Remains"),
    (0x667f, 1748.0, 1292.0, "behind the Niya Remains' walls"),
    (0x6880, 54.0, 1323.0, "behind the Niya Remains' walls"),
    (0x6686, 1771.0, 880.0, "never reached"),
];
pub const BLOCK_MATCH: f32 = 30.0;

/// Why the fleet never hunts at this spot (BLOCKED), or None.
pub fn blocked(s: &Spot) -> Option<&'static str> {
    BLOCKED
        .iter()
        .find(|(r, x, z, _)| *r == s.pos.region && (s.pos.x - x).abs() <= BLOCK_MATCH && (s.pos.z - z).abs() <= BLOCK_MATCH)
        .map(|b| b.3)
}

/// The fleet's unreachable spots: a spot that UNREACHABLE_CHARS different characters of this process could not walk to within UNREACHABLE_WINDOW
/// is skipped by every character of the process for UNREACHABLE_FOR. In memory only, as groups.rs flags.
pub const UNREACHABLE_CHARS: usize = 2;
pub const UNREACHABLE_WINDOW: Duration = Duration::from_secs(3600);
pub const UNREACHABLE_FOR: Duration = Duration::from_secs(24 * 3600);

#[derive(Default)]
struct Unreachable {
    /// Spot key → the failed walks (character, when) within UNREACHABLE_WINDOW.
    fails: HashMap<String, Vec<(String, Instant)>>,
    /// Spot key → skipped until.
    until: HashMap<String, Instant>,
}

fn unreachable_registry() -> &'static Mutex<Unreachable> {
    static U: OnceLock<Mutex<Unreachable>> = OnceLock::new();
    U.get_or_init(Default::default)
}

/// A character could not walk to this spot. True when that makes it the fleet's unreachable spot
/// (the UNREACHABLE_CHARS-th character within the window): the caller says so once.
pub fn walk_failed(character: &str, key: &str, now: Instant) -> bool {
    let Ok(mut u) = unreachable_registry().lock() else { return false };
    if u.until.get(key).is_some_and(|t| now < *t) {
        return false;
    }
    let list = u.fails.entry(key.to_string()).or_default();
    list.retain(|(c, t)| now.saturating_duration_since(*t) < UNREACHABLE_WINDOW && c != character);
    list.push((character.to_string(), now));
    if list.len() < UNREACHABLE_CHARS {
        return false;
    }
    u.fails.remove(key);
    u.until.insert(key.to_string(), now + UNREACHABLE_FOR);
    true
}

/// The spots every character of this process skips now (walk_failed).
pub fn unreachable(now: Instant) -> HashSet<String> {
    let Ok(mut u) = unreachable_registry().lock() else { return HashSet::new() };
    u.until.retain(|_, t| now < *t);
    u.until.keys().cloned().collect()
}

/// One LEVEL_SPOTS row: where, the monsters' level (and their range), how many spawn points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub pos: Pos,
    pub level: u8,
    pub low: u8,
    pub high: u8,
    pub spawns: u16,
}

/// One LEVEL_GEAR row: the item, which NPC sells it (smith, armor, accessory), its TID3/TID4, race
/// (0 Chinese, 1 European, 3 any), sex (0 female, 1 male, 2 any), required level and price.
#[derive(Debug, Clone, PartialEq)]
pub struct GearRow {
    pub ref_id: u32,
    pub npc: String,
    pub tid3: u8,
    pub tid4: u8,
    pub country: u8,
    pub sex: u8,
    pub level: u8,
    pub price: u64,
}

/// LEVEL_SHOPS: a town's armour or accessory merchant.
#[derive(Debug, Clone, PartialEq)]
pub struct Shop {
    pub town: String,
    pub kind: String,
    pub ref_id: u32,
    pub pos: Pos,
}

pub struct Data {
    pub spots: Vec<Spot>,
    /// (town key, rows): CH Jangan, WC Donwhang, KT Hotan.
    pub gear: Vec<(String, Vec<GearRow>)>,
    pub shops: Vec<Shop>,
}

fn pos(v: &Value) -> Pos {
    let f = |k: &str| v[k].as_f64().unwrap_or(0.0) as f32;
    Pos { region: v["regionId"].as_u64().unwrap_or(0) as u16, x: f("x"), y: f("y"), z: f("z") }
}

pub fn parse(v: &Value) -> Data {
    let n = |r: &Value, i: usize| r[i].as_f64().unwrap_or(0.0);
    let spots = v["spots"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| Spot {
            pos: Pos { region: n(r, 0) as u16, x: n(r, 1) as f32, y: n(r, 2) as f32, z: n(r, 3) as f32 },
            level: n(r, 4) as u8,
            low: n(r, 5) as u8,
            high: n(r, 6) as u8,
            spawns: n(r, 7) as u16,
        })
        .collect();
    let gear = v["gear"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(town, rows)| {
            let rows = rows
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| GearRow {
                    ref_id: n(r, 0) as u32,
                    npc: r[1].as_str().unwrap_or("").to_string(),
                    tid3: n(r, 2) as u8,
                    tid4: n(r, 3) as u8,
                    country: n(r, 4) as u8,
                    sex: n(r, 5) as u8,
                    level: n(r, 6) as u8,
                    price: n(r, 7) as u64,
                })
                .collect();
            (town.clone(), rows)
        })
        .collect();
    let shops = v["shops"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(town, kinds)| {
            kinds.as_object().into_iter().flatten().map(move |(kind, s)| Shop { town: town.clone(), kind: kind.clone(), ref_id: s["refObjId"].as_u64().unwrap_or(0) as u32, pos: pos(s) })
        })
        .collect();
    Data { spots, gear, shops }
}

/// The embedded tables.
pub fn data() -> &'static Data {
    static D: OnceLock<Data> = OnceLock::new();
    D.get_or_init(|| parse(&serde_json::from_str(include_str!("leveling.json")).expect("leveling.json")))
}

/// The leveling settings the bot reads.
#[derive(Debug, Clone, PartialEq)]
pub struct LevelingSettings {
    pub on: bool,
    pub spots: bool,
    pub gear: bool,
    pub accessories: bool,
    pub sell_old: bool,
    pub move_town: bool,
    pub skills: bool,
    pub reserve: u64,
    /// leveling.regularFrom: from this level the way back is the
    /// player's own characters' (reverse return scrolls, from the Item Mall if need be) instead of
    /// zero-setup leveling's walk; 0 never.
    pub regular_from: u32,
}

impl Default for LevelingSettings {
    fn default() -> Self {
        LevelingSettings { on: false, spots: true, gear: true, accessories: true, sell_old: true, move_town: true, skills: true, reserve: 5000, regular_from: 60 }
    }
}

impl LevelingSettings {
    pub fn from_profile(pr: &Value) -> LevelingSettings {
        let l = &pr["leveling"];
        let d = LevelingSettings::default();
        let b = |k: &str, v: bool| l[k].as_bool().unwrap_or(v);
        LevelingSettings {
            on: b("on", d.on),
            spots: b("spots", d.spots),
            gear: b("gear", d.gear),
            accessories: b("accessories", d.accessories),
            sell_old: b("sellOld", d.sell_old),
            move_town: b("move", d.move_town),
            skills: b("skills", d.skills),
            reserve: l["reserve"].as_f64().filter(|r| (0.0..=1e9).contains(r)).map(|r| r as u64).unwrap_or(d.reserve),
            regular_from: l["regularFrom"].as_f64().filter(|r| (0.0..=1000.0).contains(r)).map(|r| r as u32).unwrap_or(d.regular_from),
        }
    }
    pub fn spots_on(&self) -> bool {
        self.on && self.spots
    }
    /// Leveling's regular way back at this (live) level: leveling on and at or above regularFrom.
    /// Regular: from `regularFrom`, or at any level once a spot was set by hand (leveling's spot moves
    /// off).
    pub fn regular_at(&self, level: u32) -> bool {
        self.on && ((self.regular_from > 0 && level >= self.regular_from) || !self.spots)
    }
}

/// A chosen spot, with its key (region:x:z) to skip it for the session.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub spot: Spot,
    pub key: String,
    pub score: f32,
}

/// The town whose return-scroll arrival point is nearest (None in a
/// dungeon or another world).
pub fn town_of(p: &Pos) -> Option<&'static str> {
    crate::town::towns()
        .iter()
        .filter_map(|t| p.dist(&t.arrival).map(|d| (d, t)))
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, t)| t.key.as_str())
}

fn key(s: &Spot) -> String {
    format!("{}:{}:{}", s.pos.region, s.pos.x, s.pos.z)
}

/// The spot state of one character's session.
#[derive(Debug, Default)]
pub struct Spots {
    pub current: Option<Pick>,
    pub skipped: HashSet<String>,
    /// Walks to a chosen spot that gave up, in a row.
    pub walk_fails: u32,
    /// Deaths at the spot in use: (spot key, when), the last DEATH_WINDOW.
    pub deaths: Vec<(String, Instant)>,
    /// Spots skipped for deaths: they stay skipped when the spots start again.
    pub deadly: HashSet<String>,
    /// The fleet's unreachable spots (`unreachable`), set by the bot before each choice.
    pub avoid: HashSet<String>,
    /// The spot arrived at (its key) and when, for SPOT_MIN_STAY (set by the bot on arriving).
    pub arrived: Option<(String, Instant)>,
    /// Within SPOT_MIN_STAY of arriving at the spot in use, or not there yet (set by the bot
    /// before each choice): a clearly better spot waits.
    pub staying: bool,
    /// A leveling group's leader whose member is still walking to the spot (set by the bot before
    /// each choice, groups.rs View::away, for up to LEADER_WAIT after its move): the spot is kept
    /// over a clearly better one and over the level window.
    pub waiting: bool,
    /// Why the last `spot_with` left the spot in use, for the bot's log line (None: none was in use).
    pub why: Option<String>,
}

impl Spots {
    /// With this module's window, radius and distance cost (module notes): the spot for this level near `here` (the character) and home, or None. The
    /// spot in use is kept while it is still the hunt's center and nothing is clearly better.
    pub fn spot(&mut self, spots: &[Spot], level: u8, home: &Pos, here: &Pos, center: &Pos) -> Option<Pick> {
        self.spot_with(spots, level, home, here, center, &|_| 0)
    }

    /// `spot` with the crowding penalty: `occupied(key)` is how many other characters use a spot
    /// (never counting this one).
    pub fn spot_with(&mut self, spots: &[Spot], level: u8, home: &Pos, here: &Pos, center: &Pos, occupied: &dyn Fn(&str) -> usize) -> Option<Pick> {
        let far = SPOT_REACH_M * 10.0;
        let top = level.saturating_sub(SPOT_UNDER).max(1);
        let low = level.saturating_sub(SPOT_BELOW);
        // (rank, small, pick): rank 0 window in the radius, 1 window farther, 2 the character's own level,
        // 3 above it, 4 under the window; the lowest rank wins, then the highest score.
        let mut best: Option<(u8, bool, Pick)> = None;
        // Spots of the return point's town only (the town whose arrival
        // point is nearest). Another town's spots are for after the move there (teleport, return
        // point); walking to them crossed the river from Jangan and stranded characters in it.
        // Only when the home town has no spot at all are the others considered.
        let home_town = town_of(home);
        let own_exists = home_town.is_some() && spots.iter().any(|s| town_of(&s.pos) == home_town);
        // The hunt's area (module notes): the hunt centre when it is a field spot of the home
        // town's, else the character (a first pick from town measures from the town).
        let field = crate::town::detect_town(center).is_none() && town_of(center) == home_town && home.dist(center).is_some_and(|d| d <= far);
        let area = if field { center } else { here };
        for s in spots {
            // The fleet's blocklist (BLOCKED) and unreachable spots (walk_failed) are never picked.
            if s.level > level.saturating_add(SPOT_ABOVE) || self.skipped.contains(&key(s)) || blocked(s).is_some() || self.avoid.contains(&key(s)) {
                continue;
            }
            // The level 85+ spots (Hotan's are the Wing Tribe's) only from STRONG_SPOT_FROM.
            if s.level >= STRONG_SPOT && level < STRONG_SPOT_FROM {
                continue;
            }
            if own_exists && town_of(&s.pos) != home_town {
                continue;
            }
            let Some(dh) = home.dist(&s.pos).filter(|d| *d <= far) else { continue };
            let d = area.dist(&s.pos).unwrap_or(dh);
            let base = s.spawns.min(12) as f32 * 40.0 - d * (400.0 / SPOT_LEVEL_UNITS + SPOT_AREA_COST) - dh / 30.0;
            let (rank, lv) = if s.level > level {
                // A new character with nothing at or below its level: the nearest few levels up.
                (3, -(s.level as f32))
            } else if s.level > top {
                (2, s.level as f32)
            } else if s.level < low {
                (4, s.level as f32)
            } else if d.min(dh) <= SPOT_RADIUS {
                (0, s.level as f32)
            } else {
                (1, s.level as f32)
            };
            let k = key(s);
            let crowd = occupied(&k).min(CROWD_MAX) as f32 * CROWD_PENALTY;
            let p = Pick { spot: *s, key: k, score: lv * 400.0 + base - crowd };
            // The rank first, then a spot of SPOT_MIN_SPAWNS or more, then the score.
            let small = s.spawns < SPOT_MIN_SPAWNS;
            if best.as_ref().is_none_or(|(r, sm, b)| (rank, small) < (*r, *sm) || ((rank, small) == (*r, *sm) && p.score > b.score)) {
                best = Some((rank, small, p));
            }
        }
        let best = best.map(|(_, _, p)| p);
        self.why = None;
        if let Some(cur) = &self.current {
            let same = cur.spot.pos.region == center.region && cur.spot.pos.x == center.x && cur.spot.pos.z == center.z;
            let better = best.as_ref().filter(|b| b.spot.level >= cur.spot.level.saturating_add(SPOT_KEEP));
            let barred = blocked(&cur.spot);
            let unreachable = self.avoid.contains(&cur.key);
            let skipped = self.skipped.contains(&cur.key);
            let window = (low..=top).contains(&cur.spot.level);
            // The minimum stay holds a clearly better spot; the leader waiting for its member
            // holds the level window too. Never a skipped, blocked or unreachable spot.
            let held = (window && (better.is_none() || self.staying || self.waiting)) || (!window && self.waiting);
            if !skipped && barred.is_none() && !unreachable && same && held {
                return Some(cur.clone());
            }
            self.why = Some(if skipped {
                "passed over".to_string()
            } else if let Some(b) = barred {
                format!("blocked: {b}")
            } else if unreachable {
                "unreachable".to_string()
            } else if !same {
                "the hunt centre moved".to_string()
            } else if !window {
                "level window".to_string()
            } else {
                better.map(|b| format!("clearly better: level {}, {} spawns", b.spot.level, b.spot.spawns)).unwrap_or_default()
            });
        }
        if best.is_some() {
            self.current = best.clone();
        }
        best
    }

    /// Pass over the spot in use for this session and take the next best one
    /// (no XP there, the walk to it gave up, or deaths). None when there is no other.
    pub fn advance(&mut self, spots: &[Spot], level: u8, home: &Pos, here: &Pos, center: &Pos) -> Option<Pick> {
        self.advance_with(spots, level, home, here, center, &|_| 0)
    }

    /// `advance` with the crowding penalty (`spot_with`).
    pub fn advance_with(&mut self, spots: &[Spot], level: u8, home: &Pos, here: &Pos, center: &Pos, occupied: &dyn Fn(&str) -> usize) -> Option<Pick> {
        let cur = self.current.take();
        if let Some(c) = &cur {
            self.skipped.insert(c.key.clone());
        }
        let next = self.spot_with(spots, level, home, here, center, occupied)?;
        if cur.is_some_and(|c| c.key == next.key) {
            return None;
        }
        Some(next)
    }

    /// A death at the spot in use: the DEATH_SKIP-th within DEATH_WINDOW
    /// skips the spot for the session and returns it; the caller then advances.
    pub fn died(&mut self, now: Instant) -> Option<Pick> {
        let cur = self.current.clone()?;
        self.deaths.retain(|(_, t)| now.saturating_duration_since(*t) < DEATH_WINDOW);
        self.deaths.push((cur.key.clone(), now));
        if self.deaths.iter().filter(|(k, _)| *k == cur.key).count() < DEATH_SKIP {
            return None;
        }
        self.deaths.retain(|(k, _)| *k != cur.key);
        self.skipped.insert(cur.key.clone());
        self.deadly.insert(cur.key.clone());
        Some(cur)
    }

    /// The spots start again (walks kept failing, a new home town); spots skipped for deaths stay.
    pub fn restart(&mut self) {
        let deadly = std::mem::take(&mut self.deadly);
        let avoid = std::mem::take(&mut self.avoid);
        *self = Spots { skipped: deadly.clone(), deadly, avoid, ..Default::default() };
    }
}

// ───────────────────────────── gear ─────────────────────────────

pub const GEAR_MAX_PLUS: u8 = 3;
pub const TIER_GAP: u8 = 3;
pub const WEAPON_SOCKET: u8 = 6;
pub const SHIELD_SOCKET: u8 = 7;

/// Race and sex from the character's own model (characterdata CHAR_CH_MAN 1907-1919, CHAR_CH_WOMAN
/// 1920-1932, CHAR_EU_MAN 14717-14729, CHAR_EU_WOMAN 14730-14742): (country 0/1, sex 1 man / 0 woman).
pub fn who(model_ref: u32) -> Option<(u8, u8)> {
    match model_ref {
        1907..=1919 => Some((0, 1)),
        1920..=1932 => Some((0, 0)),
        14717..=14729 => Some((1, 1)),
        14730..=14742 => Some((1, 0)),
        _ => None,
    }
}

/// One purchase: the NPC (smith, armor, accessory), the item, the socket it goes to, its price and
/// required level; `fill` for an empty socket (fills never start a trip on their own).
#[derive(Debug, Clone, PartialEq)]
pub struct GearBuy {
    pub role: &'static str,
    pub ref_id: u32,
    pub socket: u8,
    pub price: u64,
    pub level: u8,
    pub fill: bool,
}

fn role_of(npc: &str) -> &'static str {
    match npc {
        "armor" => "armor",
        "accessory" => "accessory",
        _ => "smith",
    }
}

/// A gear row by item, across every town (for the level of a worn piece with no tooltip level).
fn row_of(data: &Data, ref_id: u32) -> Option<&GearRow> {
    data.gear.iter().flat_map(|(_, rows)| rows.iter()).find(|r| r.ref_id == ref_id)
}

fn tids(tf: u32) -> (u8, u8) {
    (((tf >> 7) & 15) as u8, ((tf >> 11) & 31) as u8)
}

/// What is worn in a socket, with its required level, when leveling may replace it (at most +3 and a known level).
fn worn(w: &crate::world::World, refs: &crate::refs::RefView, data: &Data, socket: u8) -> Option<(u32, u8, u8, Option<u8>)> {
    let s = w.bag.get(&socket)?;
    let i = refs.item(s.ref_id)?;
    let (t3, t4) = tids(i.type_flags);
    // Starter gear (the sword, shield and garments a character is made with) names no level and is
    // in no shop: level 0, so the town's first piece of the same kind replaces it.
    let starter = || (i.codename.starts_with("ITEM_CH_") || i.codename.starts_with("ITEM_EU_")).then_some(0);
    let req = (0..4)
        .find(|k| i.fields.req_level_type[*k] == 1)
        .map(|k| i.fields.required_level[k] as u8)
        .or_else(|| row_of(data, s.ref_id).map(|r| r.level))
        .or_else(starter);
    let replaceable = s.plus <= GEAR_MAX_PLUS;
    Some((s.ref_id, t3, t4, req.filter(|_| replaceable)))
}

/// This town's best piece per kind for the character's level, race and sex;
/// a worn piece is replaced by a higher one of the same kind (same weapon type, same armour material
/// and part), an empty armour, shield or accessory socket is filled, the weapon socket never.
/// In order weapon, shield, armour, accessories, within `budget` gold.
/// Agreeing with auto-equip (equip.rs): a replacement is skipped when the worn piece, or (`carried`,
/// auto-equip on: its keep-rule check) a carried piece auto-equip would wear there, is at least as
/// good as the NPC piece (equip.rs beats_npc: stats when the NPC piece's references carry them,
/// else required level).
#[allow(clippy::too_many_arguments)]
pub fn gear_plan(
    data: &Data,
    town: &str,
    w: &crate::world::World,
    refs: &crate::refs::RefView,
    level: u8,
    who: (u8, u8),
    accessories: bool,
    budget: u64,
    carried: Option<&dyn Fn(u32, &crate::refs::ItemRef) -> bool>,
) -> Vec<GearBuy> {
    let Some((_, rows)) = data.gear.iter().find(|(t, _)| t == town) else { return vec![] };
    let (country, sex) = who;
    let mine = |r: &&GearRow| (r.country == country || r.country == 3) && (r.sex == 2 || r.sex == sex) && r.level <= level;
    let best = |t3: u8, t4: u8| -> Option<&GearRow> {
        rows.iter().filter(mine).filter(|r| r.tid3 == t3 && r.tid4 == t4).max_by_key(|r| (r.level, r.price))
    };
    let mut plan = vec![];
    let mut consider = |socket: u8, t3: u8, t4: u8, fill_ok: bool| {
        let Some(r) = best(t3, t4) else { return };
        match worn(w, refs, data, socket) {
            Some((_, _, _, Some(req))) if r.level > req && !crate::equip::beats_npc(w, refs, socket, r.ref_id, r.level, carried) => plan.push(GearBuy { role: role_of(&r.npc), ref_id: r.ref_id, socket, price: r.price, level: r.level, fill: false }),
            None if fill_ok => plan.push(GearBuy { role: role_of(&r.npc), ref_id: r.ref_id, socket, price: r.price, level: r.level, fill: true }),
            _ => {}
        }
    };
    // Weapon: the same type as the worn one (never a fill).
    let weapon = worn(w, refs, data, WEAPON_SOCKET);
    if let Some((_, 6, t4, _)) = weapon {
        consider(WEAPON_SOCKET, 6, t4, false);
    }
    // Shield: replaced like armour; filled beside a one-handed sword or blade (Chinese 2, 3).
    let shield_ok = matches!(weapon, Some((_, 6, 2 | 3, _)));
    let shield_t4 = worn(w, refs, data, SHIELD_SOCKET).filter(|x| x.1 == 4).map(|x| x.2).unwrap_or(if country == 0 { 1 } else { 2 });
    if shield_ok || worn(w, refs, data, SHIELD_SOCKET).is_some_and(|x| x.1 == 4) {
        consider(SHIELD_SOCKET, 4, shield_t4, shield_ok);
    }
    // Armour: the material most worn parts have; each part to its socket.
    let mut counts: std::collections::HashMap<u8, u32> = Default::default();
    for socket in 0..6u8 {
        if let Some((_, t3, _, _)) = worn(w, refs, data, socket) {
            if (1..=3).contains(&t3) || (9..=11).contains(&t3) {
                *counts.entry(t3).or_default() += 1;
            }
        }
    }
    if let Some(material) = counts.into_iter().max_by_key(|(t, n)| (*n, *t)).map(|(t, _)| t) {
        // TID4 → socket: 1 helmet 0, 2 shoulders 2, 3 chest 1, 4 legs 4, 5 gloves 3, 6 boots 5.
        for (part, socket) in [(1u8, 0u8), (2, 2), (3, 1), (4, 4), (5, 3), (6, 5)] {
            consider(socket, material, part, true);
        }
    }
    if accessories {
        let t3 = if country == 0 { 5 } else { 12 };
        for (part, socket) in [(1u8, 9u8), (2, 10), (3, 11), (3, 12)] {
            consider(socket, t3, part, true);
        }
    }
    let mut left = budget;
    plan.retain(|g| {
        if g.price > left {
            return false;
        }
        left -= g.price;
        true
    });
    plan
}

/// Not a trip for any affordable replacement: for a set of gear, two or three items. A gear trip starts only
/// when the plan holds GEAR_TRIP_PIECES pieces (replacements and fills of empty sockets alike), or
/// the weapon and at least one other piece. Pieces are still bought on any trip made anyway.
pub const GEAR_TRIP_PIECES: usize = 3;

/// Whether this plan (already within gold minus the reserve) is worth a trip of its own.
pub fn gear_trip(plan: &[GearBuy]) -> bool {
    let weapon = plan.iter().any(|g| g.socket == WEAPON_SOCKET && !g.fill);
    plan.len() >= GEAR_TRIP_PIECES || (weapon && plan.len() >= 2)
}

/// The next tier is still opening (a piece unlocks within TIER_GAP
/// levels of the last one that did), so a trip waits and buys the whole tier at once.
pub fn unlocking(data: &Data, town: &str, level: u8, who: (u8, u8)) -> bool {
    let Some((_, rows)) = data.gear.iter().find(|(t, _)| t == town) else { return false };
    let mut levels: Vec<u8> = rows.iter().filter(|r| (r.country == who.0 || r.country == 3) && (r.sex == 2 || r.sex == who.1)).map(|r| r.level).collect();
    levels.sort();
    levels.dedup();
    let last = levels.iter().rev().find(|l| **l <= level).copied();
    let next = levels.iter().find(|l| **l > level).copied();
    matches!((last, next), (Some(a), Some(b)) if b - a < TIER_GAP)
}

/// The town after `home` whose gear is next for the level: the town
/// whose lowest piece above the home town's highest is at or below the level, the lowest such.
pub fn next_town(data: &Data, home: &str, level: u8, who: (u8, u8)) -> Option<String> {
    let mine = |r: &GearRow| (r.country == who.0 || r.country == 3) && (r.sex == 2 || r.sex == who.1);
    let home_max = data.gear.iter().find(|(t, _)| t == home).map(|(_, rows)| rows.iter().filter(|r| mine(r)).map(|r| r.level).max().unwrap_or(0)).unwrap_or(0);
    data.gear
        .iter()
        .filter(|(t, _)| t != home)
        .filter_map(|(t, rows)| rows.iter().filter(|r| mine(r) && r.level > home_max && r.level <= level).map(|r| r.level).min().map(|l| (l, t.clone())))
        .min()
        .map(|(_, t)| t)
}
