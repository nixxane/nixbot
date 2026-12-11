//! Towns: their places and services, the town settings, what is done with which item there, and the
//! counts a trip depends on. The round itself is town_round.rs.
//!

use std::{collections::HashMap, sync::OnceLock, time::Instant};

use serde_json::Value;

use crate::{
    cmd, loot, loot_rules,
    nav::{region_delta, Product},
    refs::{ItemRef, RefView},
    town_rules,
    wire::Pos,
    world::{Kind, Slot, World},
};

// ───────────────────────────── towns ─────────────────────────────

#[derive(Debug, Clone)]
pub struct Service {
    pub ref_id: u32,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct Town {
    pub key: String,
    pub name: String,
    pub arrival: Pos,
    pub services: HashMap<String, Service>,
}

fn pos_of(v: &Value) -> Pos {
    Pos {
        region: v["regionId"].as_u64().unwrap_or(0) as u16,
        x: v["x"].as_f64().unwrap_or(0.0) as f32,
        y: v["y"].as_f64().unwrap_or(0.0) as f32,
        z: v["z"].as_f64().unwrap_or(0.0) as f32,
    }
}

pub fn towns() -> &'static Vec<Town> {
    static T: OnceLock<Vec<Town>> = OnceLock::new();
    T.get_or_init(|| {
        let v: Value = serde_json::from_str(include_str!("towns.json")).expect("towns.json");
        v.as_array()
            .into_iter()
            .flatten()
            .map(|t| Town {
                key: t["key"].as_str().unwrap_or("").into(),
                name: t["name"].as_str().unwrap_or("").into(),
                arrival: pos_of(&t["arrival"]),
                services: t["services"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, s)| (k.clone(), Service { ref_id: s["refObjId"].as_u64().unwrap_or(0) as u32, pos: pos_of(s) }))
                    .collect(),
            })
            .collect()
    })
}

/// The town with every service within 5000; the nearest overall wins.
pub fn detect_town(p: &Pos) -> Option<&'static Town> {
    let mut best: Option<(&Town, f32)> = None;
    for t in towns() {
        let d: Vec<Option<f32>> = t.services.values().map(|s| p.dist(&s.pos)).collect();
        if d.iter().any(|x| x.is_none_or(|v| v > 5000.0)) {
            continue;
        }
        let total: f32 = d.iter().map(|x| x.unwrap()).sum();
        if best.is_none_or(|(_, b)| total < b) {
            best = Some((t, total));
        }
    }
    best.map(|(t, _)| t)
}

/// The NPC of a service among the entities in view (same ref, within 100 of the table position).
pub fn service_npc(w: &World, s: &Service) -> Option<u32> {
    w.ents.iter().find(|(_, e)| e.kind == Kind::Npc && e.ref_id == s.ref_id && e.pos.dist(&s.pos).is_some_and(|d| d < 100.0)).map(|(g, _)| *g)
}

/// 40/60/80 units from the NPC, facing side first.
pub fn stand_points(npc: &Pos, from: &Pos) -> Vec<Pos> {
    let toward = region_delta(npc, from).unwrap_or((1.0, 0.0));
    let base = toward.1.atan2(toward.0);
    let mut out = vec![];
    for d in [40.0f32, 60.0, 80.0] {
        for turn in [0.0f32, 0.8, -0.8, 1.6, -1.6, 2.4, -2.4, std::f32::consts::PI] {
            out.push(cmd::canonical(Pos { region: npc.region, x: npc.x + (base + turn).cos() * d, y: npc.y, z: npc.z + (base + turn).sin() * d }));
        }
    }
    out
}

// ───────────────────────────── settings ─────────────────────────────

#[derive(Debug, Clone)]
pub struct Supply {
    pub kind: &'static str,
    pub ref_id: u32,
    pub low: u32,
    pub target: u32,
}

#[derive(Debug, Clone, Default)]
pub struct TownSettings {
    pub enabled: bool,
    pub revive: bool,
    pub return_by: String,
    pub death_return: String,
    pub sell_bag: bool,
    pub store_sox: bool,
    pub sell_star: bool,
    pub store_levels: Vec<(i64, i64)>,
    pub keep: Vec<String>,
    pub pet_full: bool,
    pub pet_free: usize,
    pub broken: bool,
    pub wear_pct: Option<f32>,
    pub no_xp_min: Option<u64>,
    pub every_min: Option<u64>,
    /// arrow / bolt: (ref, low, target).
    pub ammo: Vec<(&'static str, u32, u32, u32)>,
    pub supplies: Vec<Supply>,
    /// Saved, collision-checked stand points per role.
    pub saved_stands: HashMap<String, (u32, Pos)>,
    /// Zero-setup leveling is on: potions are counted by kind (any size), bought in the size the
    /// gold carries with at most half of it, and none is fetched without the gold for them.
    pub leveling: bool,
    /// Better carried gear is worn at the blacksmith; on by default
    /// for leveling characters (leveling.on when the setting is absent).
    pub auto_equip: bool,
    /// The weapon kinds the buff weapon cycle needs (one set per buff skill that asks for a weapon), kept by the bot
    /// from its buff list (`Bot::refresh_buff_weapons`). Empty when buff swapping is off. town_rules.rs `buff_kept`.
    pub buff_weapons: Vec<Vec<u8>>,
}

/// Leveling: below this much gold, potions are neither a reason for a trip nor a stop in town.
pub const LEVELING_POTION_GOLD: u64 = 1000;

impl TownSettings {
    pub fn from_profile(pr: &Value) -> TownSettings {
        let r = &pr["potion"]["restock"];
        let t = &r["town"];
        let b = |v: &Value, d: bool| v.as_bool().unwrap_or(d);
        let mut s = TownSettings {
            enabled: b(&t["enabled"], false),
            leveling: b(&pr["leveling"]["on"], false),
            auto_equip: b(&pr["items"]["autoEquip"], b(&pr["leveling"]["on"], false)),
            revive: b(&t["revive"], true),
            return_by: t["returnBy"].as_str().unwrap_or("reverse").into(),
            death_return: t["deathReturn"].as_str().unwrap_or("recall").into(),
            sell_bag: b(&t["sellBag"], false),
            store_sox: b(&t["storeSox"], true),
            sell_star: b(&t["sellStar"], false),
            keep: t["keep"].as_str().unwrap_or("").to_lowercase().split([',', ';', '\n']).map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
            pet_full: b(&t["petFull"], true),
            pet_free: t["petFree"].as_u64().unwrap_or(1) as usize,
            broken: b(&t["broken"], true),
            wear_pct: b(&t["wear"]["on"], false).then(|| t["wear"]["pct"].as_f64().unwrap_or(15.0) as f32),
            no_xp_min: b(&t["noXp"]["on"], false).then(|| t["noXp"]["minutes"].as_u64().unwrap_or(10)),
            every_min: b(&t["every"]["on"], false).then(|| t["every"]["minutes"].as_u64().unwrap_or(60)),
            ..Default::default()
        };
        for part in t["storeLevels"].as_str().unwrap_or("").split([',', ';', ' ']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (a, z) = part.split_once('-').unwrap_or((part, part));
            if let (Ok(a), Ok(z)) = (a.trim().parse::<i64>(), z.trim().parse::<i64>()) {
                s.store_levels.push((a.min(z), a.max(z)));
            }
        }
        for (kind, default_ref) in [("arrow", 62u32), ("bolt", 10376u32)] {
            let a = &r["ammo"][kind];
            if b(&a["on"], false) {
                s.ammo.push((kind, default_ref, a["low"].as_u64().unwrap_or(200) as u32, a["target"].as_u64().unwrap_or(2000) as u32));
            }
        }
        // Hp/mp default to the X-Large potions (8, 15).
        for (kind, largest) in [("hp", 8u32), ("mp", 15u32), ("vigor", 0), ("cure", 0)] {
            let v = &r[kind];
            if !b(&v["on"], false) {
                continue;
            }
            let configured = v["refObjId"].as_u64().unwrap_or(0) as u32;
            let ref_id = if largest != 0 { largest } else { configured };
            s.supplies.push(Supply { kind, ref_id, low: v["low"].as_u64().unwrap_or(20) as u32, target: v["target"].as_u64().unwrap_or(0) as u32 });
        }
        for role in ["storage", "vendor", "smith"] {
            let p = &t[role];
            if let Some(id) = p["refObjId"].as_u64() {
                if p["regionId"].is_u64() {
                    s.saved_stands.insert(role.into(), (id as u32, pos_of(p)));
                }
            }
        }
        s
    }
}

// ───────────────────────────── item rules ─────────────────────────────

/// The settings and rules by which items are kept, stored or sold (town_rules.rs holds the rest).
pub struct ItemRules<'a> {
    pub settings: &'a TownSettings,
    /// By item: (pick, act), items.rules of the profile.
    pub by_item: &'a HashMap<u32, (String, String)>,
}

impl ItemRules<'_> {
    pub fn act(&self, ref_id: u32) -> Option<&str> {
        self.by_item.get(&ref_id).map(|(_, a)| a.as_str()).filter(|a| !a.is_empty())
    }
    pub(crate) fn name_kept(&self, item: &ItemRef) -> bool {
        let n = item.name.to_lowercase();
        self.settings.keep.iter().any(|k| n.contains(k))
    }
    /// A keep rule (items.rules act "keep") or a kept name: auto-equip never touches it.
    pub fn kept(&self, ref_id: u32, item: &ItemRef) -> bool {
        self.act(ref_id) == Some("keep") || self.name_kept(item)
    }
    pub(crate) fn required_level(item: &ItemRef) -> Option<i64> {
        (0..4).find(|i| item.fields.req_level_type[*i] == 1).map(|i| item.fields.required_level[i])
    }
    pub fn sellable(&self, ref_id: u32, item: &ItemRef) -> bool {
        if item.fields.can_sell == Some(0) || item.type_flags & 124 == 76 {
            return false;
        }
        if let Some(a) = self.act(ref_id) {
            return a == "sell";
        }
        town_rules::may_go(self, ref_id, item) && !town_rules::stored_category(loot::category(item.type_flags))
    }
    pub fn plain_gear(item: &ItemRef) -> bool {
        loot_rules::equipment(item.type_flags)
            && [1, 2, 3, 4, 5, 6, 9, 10, 11, 12].contains(&((item.type_flags >> 7) & 15))
            && (item.codename.starts_with("ITEM_CH_") || item.codename.starts_with("ITEM_EU_"))
    }
    pub fn sellable_bag(&self, ref_id: u32, item: &ItemRef) -> bool {
        !town_rules::on_hand(self, ref_id, item) && self.sellable(ref_id, item) && (self.act(ref_id) == Some("sell") || Self::plain_gear(item))
    }
    fn ruled(&self, ref_id: u32) -> bool {
        self.act(ref_id).is_some_and(|a| a != "store")
    }
    pub fn stone(&self, ref_id: u32, item: &ItemRef) -> bool {
        !self.ruled(ref_id) && town_rules::may_go(self, ref_id, item) && matches!(loot::category(item.type_flags), "magicStones" | "attrStones")
    }
    pub fn eligible(&self, ref_id: u32, item: &ItemRef) -> bool {
        !self.ruled(ref_id) && (town_rules::to_storage(self, ref_id, item, false) || (town_rules::may_go(self, ref_id, item) && town_rules::stored_category(loot::category(item.type_flags))))
    }
}

/// The maximum durability, without durability magic options (not decoded yet): the base from variance.
pub fn max_durability(slot: &Slot, item: &ItemRef) -> Option<u32> {
    let (lo, hi) = (item.fields.variance_int_min?, item.fields.variance_int_max?);
    let v = (slot.variance & 31) as f64;
    Some((((hi - lo) as f64 * v / 31.0 + lo as f64 + 0.5).trunc() as i64).max(0) as u32)
}

pub fn free_bag_slots(w: &World) -> usize {
    (w.equipment_slots..w.inventory_slots).filter(|s| !w.bag.contains_key(s)).count()
}

pub fn free_bag_slot(w: &World) -> Option<u8> {
    (w.equipment_slots..w.inventory_slots).find(|s| !w.bag.contains_key(s))
}

/// Gold storage's free bag slots (exchange.rs): a slot unreadable at entry counts as taken.
pub fn open_slots(w: &World) -> impl Iterator<Item = u8> + '_ {
    (w.equipment_slots..w.inventory_slots).filter(|s| !w.bag.contains_key(s) && !w.unread_slots.contains(s))
}

pub fn count(w: &World, ref_id: u32) -> u32 {
    w.bag.range(w.equipment_slots..).filter(|(_, s)| s.ref_id == ref_id).map(|(_, s)| s.qty).sum()
}

pub fn scroll_count(w: &World, refs: &RefView, ty: u32) -> u32 {
    w.bag
        .range(w.equipment_slots..)
        .filter(|(_, s)| refs.item(s.ref_id).is_some_and(|i| i.type_flags & 0xFFFC == ty))
        .map(|(_, s)| s.qty)
        .sum()
}

/// The most worn repairable equipped item, in percent.
pub fn wear_pct(w: &World, refs: &RefView) -> Option<f32> {
    w.bag
        .range(..w.equipment_slots)
        .filter_map(|(_, s)| {
            let i = refs.item(s.ref_id)?;
            if !town_rules::smith_repairs(refs, s, i) {
                return None;
            }
            let m = max_durability(s, i).filter(|m| *m > 0)?;
            Some(s.durability? as f32 / m as f32 * 100.0)
        })
        .min_by(f32::total_cmp)
}

pub fn low_supply<'a>(s: &'a TownSettings, w: &World, refs: &RefView) -> Option<&'a Supply> {
    if s.leveling && w.me.gold < LEVELING_POTION_GOLD {
        return None;
    }
    s.supplies.iter().find(|x| supply_count(s, w, refs, x) <= x.low)
}

/// At or under the low mark of something to drink (HP, MP or vigor potions), counted as
/// `low_supply` counts. Cure pills and other supplies alone are not: a potions trip with no return
/// scroll parks the character only when this is true, else it hunts on and the trip waits like any
/// other (trips.rs to_town). A broke leveler that never had cure pills parked for good before.
pub fn short_of_potions(s: &TownSettings, w: &World, refs: &RefView) -> bool {
    if s.leveling && w.me.gold < LEVELING_POTION_GOLD {
        return false;
    }
    s.supplies.iter().filter(|x| matches!(x.kind, "hp" | "mp" | "vigor")).any(|x| supply_count(s, w, refs, x) <= x.low)
}

/// A supply's count: its own item, or (leveling) every potion of its kind.
pub fn supply_count(s: &TownSettings, w: &World, refs: &RefView, x: &Supply) -> u32 {
    let lane = match x.kind {
        "hp" => 1,
        "mp" => 2,
        "vigor" => 3,
        _ => 0,
    };
    if !s.leveling || lane == 0 {
        return count(w, x.ref_id);
    }
    w.bag
        .range(w.equipment_slots..)
        .filter(|(_, b)| refs.item(b.ref_id).is_some_and(|i| loot_rules::recovery_potion(i.type_flags) && i.type_flags >> 11 == lane))
        .map(|(_, b)| b.qty)
        .sum()
}

/// The town with leveling's armour and accessory merchants (LEVEL_SHOPS) as services.
pub fn with_shops(town: &Town) -> Town {
    let mut t = town.clone();
    for s in crate::leveling::data().shops.iter().filter(|s| s.town == town.key) {
        let role = if s.kind == "armor" { "armor" } else { "accessory" };
        t.services.insert(role.to_string(), Service { ref_id: s.ref_id, pos: s.pos });
    }
    t
}

/// What the town pieces look at.
pub struct Ctx<'a> {
    pub w: &'a World,
    pub refs: &'a RefView,
    pub nav: Option<&'a Product>,
    pub s: &'a TownSettings,
    pub rules: ItemRules<'a>,
    pub now: Instant,
}

/// A Reverse Return Scroll.
pub fn is_reverse_scroll(tf: u32) -> bool {
    tf & 0x7C == 0x6C && (tf >> 7) & 15 == 3 && (tf >> 11) & 31 == 3
}

/// A reverse return scroll in the bag: (slot, typeFlags).
pub fn reverse_scroll(w: &World, refs: &RefView) -> Option<(u8, u32)> {
    w.bag.range(w.equipment_slots..).find_map(|(slot, s)| {
        let tf = refs.item(s.ref_id)?.type_flags;
        (s.qty > 0 && is_reverse_scroll(tf)).then_some((*slot, tf))
    })
}

/// A resurrection scroll: TID 3/3/13/6, the family opensro
/// admits for use while dead (itemuse_admission.go:104-106, itemuse.go:168-173): the Item Mall's
/// 60% and 100% scrolls and four quest rewards.
pub fn is_resurrection_scroll(tf: u32) -> bool {
    tf & 0x7C == 0x6C && (tf >> 7) & 15 == 13 && (tf >> 11) & 31 == 6
}

/// A resurrection scroll in the bag: (slot, typeFlags); the 100% one (mall.rs RESURRECT_REF) first.
pub fn resurrection_scroll(w: &World, refs: &RefView) -> Option<(u8, u32)> {
    let rows = || {
        w.bag.range(w.equipment_slots..).filter_map(|(slot, s)| {
            let tf = refs.item(s.ref_id)?.type_flags;
            (s.qty > 0 && is_resurrection_scroll(tf)).then_some((*slot, tf, s.ref_id))
        })
    };
    rows().find(|r| r.2 == crate::mall::RESURRECT_REF).or_else(|| rows().next()).map(|(slot, tf, _)| (slot, tf))
}
