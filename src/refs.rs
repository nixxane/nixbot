//! Reference data (objects, items, skills) needed to parse spawn rows and items.
//!
//! The big public references file is parsed once per sha256 and shared by every character
//! (`Arc<Refs>`); each session adds its own small bootstrap rows on top (`RefView`).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use serde_json::Value;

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
    /// ui.admit.reqi: the server judges required items itself; no weapon swap for these.
    pub required_items: bool,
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

#[derive(Default)]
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

impl Refs {
    pub fn add(&mut self, v: &Value) {
        if let Some(rows) = v.get("refObjSnapshot").and_then(Value::as_array) {
            for r in rows {
                let Some(id) = r.get("refObjId").and_then(Value::as_u64) else { continue };
                self.objs.insert(
                    id as u32,
                    ObjRef {
                        kind: s(r, "kind"),
                        tid_word: r.get("tidWord").and_then(Value::as_u64).unwrap_or(0) as u32,
                        name: s(r, "name"),
                        level: r.get("level").and_then(Value::as_u64).unwrap_or(0) as u16,
                    },
                );
            }
        }
        if let Some(rows) = v.get("refItemSnapshot").and_then(Value::as_array) {
            for r in rows {
                let Some(id) = r.get("refObjId").and_then(Value::as_u64) else { continue };
                self.items.insert(id as u32, item_ref(r));
                if let Some(icon) = r.get("icon").and_then(Value::as_str) {
                    self.icons.insert(id as u32, icon.into());
                }
            }
        }
        // Opcode 14 (commerce references): `{version:1, items:[{refObjId, typeFlags, name, ...}]}`,
        // streamed before the spawns and shop rows that need them.
        if let Some(rows) = v.get("items").and_then(Value::as_array) {
            for r in rows {
                let Some(id) = r.get("refObjId").and_then(Value::as_u64) else { continue };
                self.items.insert(id as u32, item_ref(r));
            }
        }
        if let Some(rows) = v.get("magicOptionSnapshot").and_then(Value::as_array) {
            for r in rows {
                let Some(id) = r.get("paramId").and_then(Value::as_u64) else { continue };
                self.magic.insert(id as u32, s(r, "optionName"));
            }
        }
        if let Some(rows) = v.get("refSkillSnapshot").and_then(Value::as_array) {
            for r in rows {
                let Some(id) = r.get("id").and_then(Value::as_u64) else { continue };
                let ui = &r["ui"];
                let b = |v: &Value, k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
                let n = |k: &str| ui.get(k).or(r.get(k)).and_then(Value::as_u64).unwrap_or(0) as u32;
                self.skills.insert(
                    id as u32,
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
                        required_items: ui["admit"].get("reqi").is_some_and(|v| !v.is_null()),
                        targets: n("targets"),
                        range: n("range"),
                        mastery_level: ui["masteries"].as_array().into_iter().flatten().filter_map(|m| m["Level"].as_u64().or(m["level"].as_u64())).max().unwrap_or(0) as u32,
                        masteries: pairs::<2>(&ui["masteries"]),
                        prerequisites: pairs::<3>(&ui["prerequisites"]),
                        sp_cost: n("spCost"),
                        trainable: b(ui, "trainable"),
                        req_str: n("reqStr"),
                        req_int: n("reqInt"),
                    },
                );
            }
        }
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

/// The shared references plus one session's bootstrap rows.
pub struct RefView {
    pub shared: Arc<Refs>,
    pub local: Refs,
}

impl RefView {
    pub fn new(shared: Arc<Refs>) -> Self {
        Self { shared, local: Refs::default() }
    }
    pub fn obj(&self, id: u32) -> Option<&ObjRef> {
        self.local.objs.get(&id).or_else(|| self.shared.objs.get(&id))
    }
    pub fn item(&self, id: u32) -> Option<&ItemRef> {
        self.local.items.get(&id).or_else(|| self.shared.items.get(&id))
    }
    pub fn icon(&self, id: u32) -> Option<&str> {
        self.local.icons.get(&id).or_else(|| self.shared.icons.get(&id)).map(|s| &**s)
    }
    /// A magic option's name by paramId (MATTR_STR, ...).
    pub fn magic(&self, param_id: u32) -> Option<&str> {
        self.local.magic.get(&param_id).or_else(|| self.shared.magic.get(&param_id)).map(|s| &**s)
    }
    pub fn skill(&self, id: u32) -> Option<&SkillRef> {
        self.local.skills.get(&id).or_else(|| self.shared.skills.get(&id))
    }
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
