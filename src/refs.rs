//! Reference data (objects, items, skills) needed to parse spawn rows and items.
//!
//! The big public references file is parsed once per sha256 and shared by every character
//! (`Arc<Refs>`); each session adds its entry and opcode 14 rows on top (`RefView`), each row
//! shared with every session that got the same one.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use serde_json::Value;
use sha2::{Digest as _, Sha256};

#[derive(Debug, Clone)]
pub struct ObjRef {
    pub kind: Box<str>,
    pub tid_word: u32,
    pub name: Box<str>,
    pub level: u16,
}

#[derive(Debug, Clone)]
pub struct ItemRef {
    pub type_flags: u32,
    pub name: Box<str>,
    /// ITEM_... codename: seal tier (_A_/_B_/_C_ RARE...) and plain gear (ITEM_CH_/ITEM_EU_).
    pub codename: Box<str>,
    /// nativeFields itemParam1_29c, itemParam2_2a0, itemParam3_2a4, itemParam4_2a8
    /// (potions: HP flat, HP %, MP flat, MP %; return scroll: countdown ms, town flag).
    pub params: [i64; 4],
    pub fields: ItemFields,
}

/// The tooltip (nativeFields) values the town round reads.
#[derive(Debug, Clone, Default)]
pub struct ItemFields {
    pub can_sell: Option<i64>,
    /// RefObjCommon CanTrade (token 16): 0 keeps the item off the exchange table (opensro
    /// enterworld/itemrefs.go:409-411, action/exchange.go:295). None: not sent.
    pub can_trade: Option<i64>,
    pub can_repair: bool,
    pub rarity: Option<i64>,
    /// reqLevelType1..4 and requiredLevel, requiredLevel2..4.
    pub req_level_type: [i64; 4],
    pub required_level: [i64; 4],
    pub max_stack: u32,
    pub variance_int_min: Option<i64>,
    pub variance_int_max: Option<i64>,
    /// itemdata Country (0 Chinese, 1 European, 3 either) and ReqGender (0 female, 1 male, 2 either).
    pub country: Option<i64>,
    pub req_gender: Option<i64>,
    /// The tooltip's stat fields auto-equip scores with (equip.rs, STAT_FIELDS order; NaN = absent).
    /// Only items that carry any of them hold the box.
    pub stats: Option<Box<[f64; STAT_FIELDS.len()]>>,
    /// A rental kind (refItemSnapshot `rent`, native _RefRentItem): from protocol 21 every
    /// equipment body of this reference carries an 8-byte rent deadline after its magic options.
    pub rent: bool,
}

/// The tooltip fields read: attack ranges and per-plus (weapons), defence ranges and
/// per-plus (armour, shields), reinforcement ranges and per-plus (accessories).
pub const STAT_FIELDS: [&str; 22] = [
    "varianceIntMin240", "varianceIntMax244", "varianceIntMin248", "varianceIntMax24c", "varianceFloatPerPlus250",
    "varianceIntMin254", "varianceIntMax258", "varianceIntMin25c", "varianceIntMax260", "varianceFloatPerPlus264",
    "varianceFloatMin1c8", "varianceFloatMax1cc", "varianceFloatPerPlus1d0",
    "varianceFloatMin1f4", "varianceFloatMax1f8", "varianceFloatPerPlus1fc",
    "varianceFloatMin1e0", "varianceFloatMax1e4", "varianceFloatPerPlus1e8",
    "varianceFloatMin200", "varianceFloatMax204", "varianceFloatPerPlus208",
];

impl ItemFields {
    /// One STAT_FIELDS value, when the server sent it.
    pub fn stat(&self, name: &str) -> Option<f64> {
        let i = STAT_FIELDS.iter().position(|n| *n == name)?;
        self.stats.as_ref().map(|b| b[i]).filter(|v| v.is_finite())
    }
    /// Sets one STAT_FIELDS value (tests build items this way).
    pub fn set_stat(&mut self, name: &str, v: f64) {
        let Some(i) = STAT_FIELDS.iter().position(|n| *n == name) else { return };
        self.stats.get_or_insert_with(|| Box::new([f64::NAN; STAT_FIELDS.len()]))[i] = v;
    }
}

/// A skill's required items (ui.admit.reqi). Without `all` one matching pair is enough; with it every pair must match.
/// A pair is (item kind, value): kind 6 is the primary weapon and the value its weapon kind (TID4); other kinds are
/// armour, a shield and so on (OpenSRO press-admission.ts reqiCase).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reqi {
    pub all: bool,
    pub pairs: Vec<(u32, u32)>,
}

/// The refSkillSnapshot `ui` columns a bot decides with.
#[derive(Debug, Clone, Default)]
pub struct SkillRef {
    pub group: u32,
    pub level: u32,
    pub name: Box<str>,
    pub token: bool,
    pub status: bool,
    pub target_required: bool,
    pub target_self: bool,
    pub ground: bool,
    pub basic_attack: bool,
    pub cooldown_ms: u32,
    pub cooldown_group: u32,
    pub action_ms: u32,
    pub mp: u32,
    pub mp_percent: u32,
    pub duration_ms: u32,
    /// ui.admit.weaponKinds: weapon TID4s the skill needs (255 = any, 1 = bare hands).
    pub weapon_kinds: [u8; 2],
    /// ui.admit.reqi: when present the server judges only these (item kind, value) pairs, not weaponKinds.
    pub required_items: Option<Reqi>,
    /// ui.targets: SKILL_TARGET_* bits (1 self, 4 monster, 128 corpse).
    pub targets: u32,
    /// ui.range: the authored action range (0 = weapon reach).
    pub range: u32,
    /// ui.masteries: the highest mastery level the skill needs (its tier).
    pub mastery_level: u32,
    /// ui.masteries: up to two (mastery id, level) the skill needs (id 0 = none).
    pub masteries: [(u32, u32); 2],
    /// ui.prerequisites: up to three (skill group, level) learned first (group 0 = none).
    pub prerequisites: [(u32, u32); 3],
    /// ui.spCost: the SP to learn this level; ui.trainable: it can be learned at all.
    pub sp_cost: u32,
    pub trainable: bool,
    pub req_str: u32,
    pub req_int: u32,
}

#[derive(Default, Clone)]
pub struct Refs {
    pub objs: HashMap<u32, ObjRef>,
    pub items: HashMap<u32, ItemRef>,
    pub skills: HashMap<u32, SkillRef>,
    /// Item icon paths (.ddj), for the deck's stock files.
    pub icons: HashMap<u32, Box<str>>,
    /// magicOptionSnapshot: paramId → optionName (MATTR_STR, MATTR_INT, ...), to read blues.
    pub magic: HashMap<u32, Box<str>>,
}

fn item_ref(r: &Value) -> ItemRef {
    let f = &r["nativeFields"];
    let p = |k: &str| f.get(k).and_then(Value::as_i64).unwrap_or(0);
    ItemRef {
        type_flags: r.get("typeFlags").and_then(Value::as_u64).unwrap_or(0) as u32,
        name: s(r, "name"),
        codename: s(r, "codename"),
        params: [p("itemParam1_29c"), p("itemParam2_2a0"), p("itemParam3_2a4"), p("itemParam4_2a8")],
        fields: ItemFields {
            can_sell: f.get("canSell").and_then(Value::as_i64),
            can_trade: f.get("canTrade").and_then(Value::as_i64),
            can_repair: f.get("canRepair").and_then(Value::as_i64).unwrap_or(0) != 0,
            rarity: f.get("rarity").and_then(Value::as_i64),
            req_level_type: [p("reqLevelType1"), p("reqLevelType2"), p("reqLevelType3"), p("reqLevelType4")],
            required_level: [p("requiredLevel"), p("requiredLevel2"), p("requiredLevel3"), p("requiredLevel4")],
            max_stack: f.get("maxStack").and_then(Value::as_u64).unwrap_or(0) as u32,
            variance_int_min: f.get("varianceIntMin1c0").and_then(Value::as_i64),
            variance_int_max: f.get("varianceIntMax1c4").and_then(Value::as_i64),
            country: f.get("country").and_then(Value::as_i64),
            req_gender: f.get("reqGender").and_then(Value::as_i64),
            stats: {
                let v: Vec<f64> = STAT_FIELDS.iter().map(|k| f.get(*k).and_then(Value::as_f64).unwrap_or(f64::NAN)).collect();
                v.iter().any(|x| x.is_finite()).then(|| Box::new(<[f64; STAT_FIELDS.len()]>::try_from(v).unwrap()))
            },
            rent: r.get("rent").and_then(Value::as_bool).unwrap_or(false),
        },
    }
}

fn s(v: &Value, k: &str) -> Box<str> {
    v.get(k).and_then(Value::as_str).unwrap_or("").into()
}

/// The row tables `Refs::add` reads, in the order it reads them (a later table's row wins).
pub const TABLES: [&str; 5] = ["refObjSnapshot", "refItemSnapshot", "items", "magicOptionSnapshot", "refSkillSnapshot"];

/// One parsed row of a TABLES table, with the id it is looked up by.
enum Row<'a> {
    Obj(u32, ObjRef),
    Item(u32, ItemRef),
    Icon(u32, &'a str),
    Magic(u32, &'a str),
    Skill(u32, SkillRef),
}

/// The rows of one table (a TABLES name; others give none), in table order.
fn rows<'a>(key: &str, rows: &'a [Value], mut out: impl FnMut(Row<'a>)) {
    let id = |r: &Value, k: &str| r.get(k).and_then(Value::as_u64).map(|v| v as u32);
    for r in rows {
        match key {
            "refObjSnapshot" => {
                let Some(id) = id(r, "refObjId") else { continue };
                out(Row::Obj(
                    id,
                    ObjRef {
                        kind: s(r, "kind"),
                        tid_word: r.get("tidWord").and_then(Value::as_u64).unwrap_or(0) as u32,
                        name: s(r, "name"),
                        level: r.get("level").and_then(Value::as_u64).unwrap_or(0) as u16,
                    },
                ));
            }
            "refItemSnapshot" => {
                let Some(id) = id(r, "refObjId") else { continue };
                out(Row::Item(id, item_ref(r)));
                if let Some(icon) = r.get("icon").and_then(Value::as_str) {
                    out(Row::Icon(id, icon));
                }
            }
            // Opcode 14 (commerce references): `{version:1, items:[{refObjId, typeFlags, name, ...}]}`,
            // streamed before the spawns and shop rows that need them.
            "items" => {
                let Some(id) = id(r, "refObjId") else { continue };
                out(Row::Item(id, item_ref(r)));
            }
            "magicOptionSnapshot" => {
                let Some(id) = id(r, "paramId") else { continue };
                out(Row::Magic(id, r.get("optionName").and_then(Value::as_str).unwrap_or("")));
            }
            "refSkillSnapshot" => {
                let Some(id) = id(r, "id") else { continue };
                out(Row::Skill(id, skill_ref(r)));
            }
            _ => return,
        }
    }
}

/// ui.admit.reqi: `{all, pairs: [[kind, value], ...]}` (OpenSRO press-admission.ts parsePressAdmit). A row that
/// carries one in another shape still counts as having required items, with no pairs we can read.
fn reqi(v: &Value) -> Option<Reqi> {
    if v.is_null() {
        return None;
    }
    let pair = |p: &Value| Some((p.get(0)?.as_u64()? as u32, p.get(1)?.as_u64()? as u32));
    let pairs: Option<Vec<(u32, u32)>> = v.get("pairs").and_then(Value::as_array).map(|a| a.iter().map(pair).collect::<Option<Vec<_>>>()).unwrap_or(None);
    Some(Reqi { all: v.get("all").and_then(Value::as_bool).unwrap_or(false), pairs: pairs.unwrap_or_default() })
}

fn skill_ref(r: &Value) -> SkillRef {
    let ui = &r["ui"];
    let b = |v: &Value, k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    let n = |k: &str| ui.get(k).or(r.get(k)).and_then(Value::as_u64).unwrap_or(0) as u32;
    SkillRef {
        group: n("group"),
        level: n("level"),
        name: ui.get("name").and_then(Value::as_str).unwrap_or("").into(),
        token: b(r, "token"),
        status: b(r, "status"),
        target_required: b(ui, "targetRequired"),
        target_self: b(ui, "targetSelf"),
        ground: b(ui, "groundTarget"),
        basic_attack: b(ui, "basicAttack"),
        cooldown_ms: n("cooldownMs"),
        cooldown_group: n("cooldownGroup"),
        action_ms: n("actionMs"),
        mp: n("mp"),
        mp_percent: n("mpPercent"),
        duration_ms: r.get("effectDurationMs").and_then(Value::as_u64).unwrap_or(0) as u32,
        weapon_kinds: {
            let k = &ui["admit"]["weaponKinds"];
            [k[0].as_u64().unwrap_or(255) as u8, k[1].as_u64().unwrap_or(255) as u8]
        },
        required_items: reqi(&ui["admit"]["reqi"]),
        targets: n("targets"),
        range: n("range"),
        mastery_level: ui["masteries"].as_array().into_iter().flatten().filter_map(|m| m["Level"].as_u64().or(m["level"].as_u64())).max().unwrap_or(0) as u32,
        masteries: pairs::<2>(&ui["masteries"]),
        prerequisites: pairs::<3>(&ui["prerequisites"]),
        sp_cost: n("spCost"),
        trainable: b(ui, "trainable"),
        req_str: n("reqStr"),
        req_int: n("reqInt"),
    }
}

impl Refs {
    pub fn add(&mut self, v: &Value) {
        for key in TABLES {
            if let Some(rows) = v.get(key).and_then(Value::as_array) {
                self.add_table(key, rows);
            }
        }
    }

    /// One table's rows (a TABLES name; others are ignored).
    pub fn add_table(&mut self, key: &str, table: &[Value]) {
        rows(key, table, |row| match row {
            Row::Obj(id, v) => {
                self.objs.insert(id, v);
            }
            Row::Item(id, v) => {
                self.items.insert(id, v);
            }
            Row::Icon(id, v) => {
                self.icons.insert(id, v.into());
            }
            Row::Magic(id, v) => {
                self.magic.insert(id, v.into());
            }
            Row::Skill(id, v) => {
                self.skills.insert(id, v);
            }
        });
    }

    /// Rows per map: (objs, items, skills, magic, icons).
    pub fn counts(&self) -> [usize; 5] {
        [self.objs.len(), self.items.len(), self.skills.len(), self.magic.len(), self.icons.len()]
    }
}

/// skill-catalog.ts requirements: [{ID, Level}] rows as (id, level) pairs.
fn pairs<const N: usize>(v: &Value) -> [(u32, u32); N] {
    let mut out = [(0, 0); N];
    for (i, r) in v.as_array().into_iter().flatten().take(N).enumerate() {
        let n = |k: &str, k2: &str| r.get(k).or(r.get(k2)).and_then(Value::as_u64).unwrap_or(0) as u32;
        out[i] = (n("ID", "id"), n("Level", "level"));
    }
    out
}

/// A skill's family and tier from its codename: SKILL_CH_LIGHTNING_STORM_D_01 is
/// (CH_LIGHTNING_STORM, 'D').
pub fn family(codename: &str) -> (String, Option<char>) {
    let mut s = codename.trim_start_matches("SN_").trim_start_matches("SKILL_").to_string();
    if let Some(i) = s.rfind('_').filter(|i| s[i + 1..].chars().all(|c| c.is_ascii_digit()) && *i + 1 < s.len()) {
        s.truncate(i);
    }
    let tier = s.rfind('_').and_then(|i| {
        let t = &s[i + 1..];
        (t.len() == 1 && t.chars().all(|c| c.is_ascii_uppercase())).then(|| t.chars().next().unwrap())
    });
    if tier.is_some() {
        let i = s.rfind('_').unwrap();
        s.truncate(i);
    }
    (s, tier)
}


/// The shared references plus one session's own rows: the entry's (bootstrap) tables and the rows
/// streamed later (opcode 14). Those rows are mostly the same for every character of a server (the
/// shop items every entry streams, monsters the references file leaves out), but the tables and
/// frames holding them differ a little per character (the items one character holds, the order
/// frames come in). So each row is shared on its own (`intern`): a view keeps only its ids and a
/// pointer to each row. The maps are filled in arrival order, so a later row wins (opcode 14 rows
/// over the entry's, a later frame over an earlier one). A lookup reads `local`, then those
/// rows, then the references file.
pub struct RefView {
    pub shared: Arc<Refs>,
    pub objs: HashMap<u32, Arc<ObjRef>>,
    pub items: HashMap<u32, Arc<ItemRef>>,
    pub skills: HashMap<u32, Arc<SkillRef>>,
    pub icons: HashMap<u32, Arc<str>>,
    pub magic: HashMap<u32, Arc<str>>,
    /// Rows of this view alone (tests set them here); read first.
    pub local: Refs,
}

impl RefView {
    pub fn new(shared: Arc<Refs>) -> Self {
        Self {
            shared,
            objs: HashMap::new(),
            items: HashMap::new(),
            skills: HashMap::new(),
            icons: HashMap::new(),
            magic: HashMap::new(),
            local: Refs::default(),
        }
    }
    fn find<'a, T: ?Sized>(&'a self, local: impl Fn(&'a Refs) -> Option<&'a T>, own: Option<&'a T>) -> Option<&'a T> {
        local(&self.local).or(own).or_else(|| local(&self.shared))
    }
    pub fn obj(&self, id: u32) -> Option<&ObjRef> {
        self.find(|r| r.objs.get(&id), self.objs.get(&id).map(|a| &**a))
    }
    pub fn item(&self, id: u32) -> Option<&ItemRef> {
        self.find(|r| r.items.get(&id), self.items.get(&id).map(|a| &**a))
    }
    pub fn icon(&self, id: u32) -> Option<&str> {
        self.find(|r| r.icons.get(&id).map(|s| &**s), self.icons.get(&id).map(|a| &**a))
    }
    /// A magic option's name by paramId (MATTR_STR, ...).
    pub fn magic(&self, param_id: u32) -> Option<&str> {
        self.find(|r| r.magic.get(&param_id).map(|s| &**s), self.magic.get(&param_id).map(|a| &**a))
    }
    pub fn skill(&self, id: u32) -> Option<&SkillRef> {
        self.find(|r| r.skills.get(&id), self.skills.get(&id).map(|a| &**a))
    }
    /// Every skill row of every part (an id may repeat: the references file's first).
    pub fn all_skills(&self) -> impl Iterator<Item = (&u32, &SkillRef)> {
        self.shared.skills.iter().chain(self.skills.iter().map(|(k, v)| (k, &**v))).chain(self.local.skills.iter())
    }
    /// How many skill rows `all_skills` gives: it changes when the references grow.
    pub fn skill_rows(&self) -> usize {
        self.shared.skills.len() + self.skills.len() + self.local.skills.len()
    }

    /// The entry's (bootstrap's) reference tables.
    pub fn add_entry(&mut self, bootstrap: &Value) {
        let mut b = Batch::default();
        b.add(bootstrap);
        self.take(b);
    }

    /// One opcode 14 frame (`{version:1, items:[...]}`). False when it is not one (a decode error;
    /// nothing is added).
    pub fn add_stream(&mut self, payload: &[u8]) -> bool {
        let v = match serde_json::from_slice::<Value>(payload) {
            Ok(v) if v["version"] == 1 => v,
            _ => return false,
        };
        let mut b = Batch::default();
        b.add(&v);
        self.take(b);
        true
    }

    /// A batch's rows into this view's maps, in order, each one shared with every view that has
    /// the same row. The rows were parsed and named before, so the lock covers only the lookups.
    fn take(&mut self, b: Batch) {
        let mut p = interner().lock().unwrap();
        for (id, k, v) in b.objs {
            self.objs.insert(id, p.objs.intern(k, || Arc::new(v)));
        }
        for (id, k, v) in b.items {
            self.items.insert(id, p.items.intern(k, || Arc::new(v)));
        }
        for (id, k, v) in b.skills {
            self.skills.insert(id, p.skills.intern(k, || Arc::new(v)));
        }
        for (id, k, v) in b.icons {
            self.icons.insert(id, p.strs.intern(k, || Arc::from(v)));
        }
        for (id, k, v) in b.magic {
            self.magic.insert(id, p.strs.intern(k, || Arc::from(v)));
        }
    }

    /// Rows this view reads besides the references file: (objs, items, skills, magic, icons).
    pub fn own_rows(&self) -> [usize; 5] {
        let l = self.local.counts();
        [self.objs.len() + l[0], self.items.len() + l[1], self.skills.len() + l[2], self.magic.len() + l[3], self.icons.len() + l[4]]
    }

    /// (rows held by someone else too, rows, holders of the most-shared row) over this view's
    /// shared rows. A string may be held twice by one view (two items with one icon).
    pub fn sharing(&self) -> (usize, usize, usize) {
        let counts = self
            .objs
            .values()
            .map(Arc::strong_count)
            .chain(self.items.values().map(Arc::strong_count))
            .chain(self.skills.values().map(Arc::strong_count))
            .chain(self.icons.values().map(Arc::strong_count))
            .chain(self.magic.values().map(Arc::strong_count));
        counts.fold((0, 0, 0), |(shared, all, most), c| (shared + usize::from(c > 1), all + 1, most.max(c)))
    }
}

/// A row's name in the intern pools: the first 128 bits of a sha256.
pub type Key = u128;

/// The name of a parsed row: its kind and every value it keeps (the Debug text, which quotes
/// strings and prints floats exactly). Rows the parse makes equal share one copy even when their
/// JSON differs in columns no one reads, and so do equal rows under two ids.
fn key<T: std::fmt::Debug + ?Sized>(kind: u8, v: &T) -> Key {
    use std::io::Write as _;
    let mut h = HashWriter(Sha256::new());
    h.0.update([kind]);
    // Writing to a hasher cannot fail.
    let _ = write!(h, "{v:?}");
    let d = h.0.finalize();
    u128::from_le_bytes(d[..16].try_into().unwrap())
}

/// One add's rows, parsed and named outside the pools' lock, in arrival order per map.
#[derive(Default)]
struct Batch<'a> {
    objs: Vec<(u32, Key, ObjRef)>,
    items: Vec<(u32, Key, ItemRef)>,
    skills: Vec<(u32, Key, SkillRef)>,
    icons: Vec<(u32, Key, &'a str)>,
    magic: Vec<(u32, Key, &'a str)>,
}

impl<'a> Batch<'a> {
    fn add(&mut self, v: &'a Value) {
        for table in TABLES {
            let Some(table_rows) = v.get(table).and_then(Value::as_array) else { continue };
            rows(table, table_rows, |row| match row {
                Row::Obj(id, v) => self.objs.push((id, key(0, &v), v)),
                Row::Item(id, v) => self.items.push((id, key(1, &v), v)),
                Row::Skill(id, v) => self.skills.push((id, key(2, &v), v)),
                // Icon paths and option names are one pool: a string is a string.
                Row::Icon(id, v) => self.icons.push((id, key(3, v), v)),
                Row::Magic(id, v) => self.magic.push((id, key(3, v), v)),
            });
        }
    }
}

struct HashWriter(Sha256);

impl std::io::Write for HashWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.update(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Rows shared by name: the pool holds them weakly, so the last view's drop frees a row.
pub struct Pool<T: ?Sized> {
    map: HashMap<Key, Weak<T>>,
    /// Entries after the last sweep of dead ones.
    swept: usize,
}

/// A pool sweeps its dead entries once it has this many, and again each time it doubles: a dead
/// entry still keeps its row's own bytes (not what the row points to) until it goes.
const SWEEP_FROM: usize = 4096;

impl<T: ?Sized> Default for Pool<T> {
    fn default() -> Self {
        Self { map: HashMap::new(), swept: 0 }
    }
}

impl<T: ?Sized> Pool<T> {
    /// The row named `key`, made by `make` when no one holds it.
    pub fn intern(&mut self, key: Key, make: impl FnOnce() -> Arc<T>) -> Arc<T> {
        if let Some(v) = self.map.get(&key).and_then(Weak::upgrade) {
            return v;
        }
        let v = make();
        // A dead entry of the same name is replaced here.
        self.map.insert(key, Arc::downgrade(&v));
        if self.map.len() >= (self.swept * 2).max(SWEEP_FROM) {
            self.map.retain(|_, w| w.strong_count() > 0);
            self.swept = self.map.len();
            if self.map.len() * 4 < self.map.capacity() {
                self.map.shrink_to_fit();
            }
        }
        v
    }
    /// (entries, rows someone holds).
    pub fn held(&self) -> (usize, usize) {
        (self.map.len(), self.map.values().filter(|w| w.strong_count() > 0).count())
    }
}

/// The entry and opcode 14 rows of every session in this process, one copy of each.
#[derive(Default)]
pub struct Interner {
    pub objs: Pool<ObjRef>,
    pub items: Pool<ItemRef>,
    pub skills: Pool<SkillRef>,
    /// Icon paths and magic option names.
    pub strs: Pool<str>,
}

pub fn interner() -> &'static Mutex<Interner> {
    static POOLS: OnceLock<Mutex<Interner>> = OnceLock::new();
    POOLS.get_or_init(Default::default)
}

/// (pool entries, rows someone holds): what the shared entry and opcode 14 rows cost this
/// process. Entries count dead ones not yet swept.
pub fn constants_held() -> (usize, usize) {
    let p = interner().lock().unwrap();
    [p.objs.held(), p.items.held(), p.skills.held(), p.strs.held()].into_iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// Parsed references files by sha256, shared across sessions in this process.
pub fn shared_cache() -> &'static Mutex<HashMap<String, Arc<Refs>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Refs>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

pub fn empty() -> Arc<Refs> {
    static EMPTY: OnceLock<Arc<Refs>> = OnceLock::new();
    EMPTY.get_or_init(|| Arc::new(Refs::default())).clone()
}
