//! The visit to a town (town_round.rs), against a small simulated server: SPEC.md section 6,
//! acceptance tests 1 to 27.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use nix_native::{
    cmd::{self, Frame},
    equip::PieceId,
    leveling::GearBuy,
    refs::{self, ItemFields, ItemRef, ObjRef, RefView},
    town::{Ctx, ItemRules, Supply, TownSettings},
    town_round::{Round, VisitEnd},
    wire::Pos,
    world::{Entity, Kind, Pet, Slot, World},
};

#[path = "common/test_data.rs"]
mod test_data;

/// No test here reads or writes files; each has a data folder of its own all the same.
fn data_dirs() {
    test_data::own("town-round");
    // SAFETY: every test in this binary sets the same value.
    unsafe { std::env::set_var("NIX_NAVDATA", "0") };
}

const ME: u32 = 100_003;
const PET: u32 = 500_001;
const PET_REF: u32 = 9001;
// The NPCs of Jangan (towns.json, leveling.json LEVEL_SHOPS) and their gids here.
const SMITH: u32 = 700_001;
const STORAGE: u32 = 700_002;
const VENDOR: u32 = 700_003;
const ARMOR: u32 = 700_004;
const GROCER: u32 = 700_005;
// Items.
const HP_S: u32 = 4;
const HP_L: u32 = 6;
const HP_XL: u32 = 8;
const MP_XL: u32 = 15;
const MP_L: u32 = 13;
const RETURN: u32 = 61;
const SWORD_1: u32 = 71;
const SWORD_8: u32 = 74;
const SHIELD_8: u32 = 254;
const PLAIN_BLADE: u32 = 900_101;
const PLAIN_SWORD: u32 = 900_102;
const MOON: u32 = 900_103;
const RING: u32 = 900_104;
const LOOT: u32 = 900_105;
const FILLER: u32 = 10376; // bolts: always on hand
const ARROW: u32 = 62;
const CURE: u32 = 58;
const CURE_59: u32 = 59;
const HOTAN_VENDOR: u32 = 700_010;
/// A Moon piece the server never lets go across an exchange (CanTrade 0).
const MOON_BOUND: u32 = 900_106;
/// A plain Cleric rod (weapon kind 15) and a worn plain sword for the buff weapon cycle tests.
const ROD: u32 = 900_107;
/// Another plain rod (a different item, so an item rule can name one of them).
const ROD2: u32 = 900_108;

fn jangan(x: f32, z: f32) -> Pos {
    Pos { region: 25000, x, y: 0.0, z }
}

fn npc_at(role: &str) -> (u32, u32, Pos) {
    match role {
        "smith" => (SMITH, 2003, jangan(332.73, 1406.7)),
        "storage" => (STORAGE, 2014, Pos { region: 25000, x: 980.35, y: -32.52, z: 989.19 }),
        "vendor" => (VENDOR, 2005, jangan(1584.08, 1407.29)),
        "armor" => (ARMOR, 2004, jangan(332.17, 1085.23)),
        _ => (GROCER, 2008, jangan(1658.55, 1078.19)),
    }
}

fn item(tf: u32, name: &str, codename: &str, stack: u32) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0; 4], fields: ItemFields { rarity: Some(0), can_sell: Some(1), max_stack: stack, ..Default::default() } }
}

fn gear(tid3: u32, tid4: u32, name: &str, codename: &str, level: i64) -> ItemRef {
    let mut i = item(0x2C | (tid3 << 7) | (tid4 << 11), name, codename, 1);
    i.fields.req_level_type = [1, 0, 0, 0];
    i.fields.required_level = [level, 0, 0, 0];
    i
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(HP_S, item(0x08EC, "HP potion (small)", "ITEM_ETC_HP_POTION_01", 1000));
    r.local.items.insert(HP_L, item(0x08EC, "HP potion (large)", "ITEM_ETC_HP_POTION_03", 1000));
    r.local.items.insert(HP_XL, item(0x08EC, "HP potion (X-Large)", "ITEM_ETC_HP_POTION_05", 1000));
    r.local.items.insert(MP_L, item(0x10EC, "MP potion (large)", "ITEM_ETC_MP_POTION_03", 1000));
    r.local.items.insert(MP_XL, item(0x10EC, "MP potion (X-Large)", "ITEM_ETC_MP_POTION_05", 1000));
    r.local.items.insert(RETURN, item(0x09EC, "Return Scroll", "ITEM_ETC_SCROLL_RETURN_01", 50));
    r.local.items.insert(ARROW, item(0x0E6C, "Arrow", "ITEM_ETC_AMMO_ARROW_01", 1000));
    r.local.items.insert(SWORD_1, gear(6, 2, "sword 1", "ITEM_CH_SWORD_01_A_DEF", 1));
    r.local.items.insert(SWORD_8, gear(6, 2, "sword 8", "ITEM_CH_SWORD_02_A", 8));
    r.local.items.insert(SHIELD_8, gear(4, 1, "shield 8", "ITEM_CH_SHIELD_02_A", 8));
    r.local.items.insert(PLAIN_BLADE, gear(6, 3, "Blade", "ITEM_CH_BLADE_01_A", 1));
    r.local.items.insert(PLAIN_SWORD, gear(6, 2, "Sword", "ITEM_CH_SWORD_01_B", 1));
    let mut moon = gear(1, 3, "Moon chest", "ITEM_CH_M_HEAVY_05_BA_B_RARE", 30);
    moon.fields.rarity = Some(2);
    // No CanTrade, as the live server's references (version 4) send it.
    r.local.items.insert(MOON, moon.clone());
    moon.fields.can_trade = Some(0);
    moon.name = "Bound moon chest".into();
    r.local.items.insert(MOON_BOUND, moon);
    let mut ring = gear(5, 3, "Ring", "ITEM_CH_RING_05_A", 30);
    ring.fields.can_repair = true;
    ring.fields.variance_int_min = Some(60);
    ring.fields.variance_int_max = Some(60);
    r.local.items.insert(RING, ring);
    r.local.items.insert(ROD, gear(6, 15, "Cleric rod", "ITEM_CH_ROD_01_A", 1));
    r.local.items.insert(ROD2, gear(6, 15, "Other rod", "ITEM_CH_ROD_02_A", 1));
    r.local.items.insert(LOOT, gear(6, 3, "Loot blade", "ITEM_CH_BLADE_04_A", 20));
    // Bag filler the rules keep on hand without asking the loot rules: bolts.
    r.local.items.insert(FILLER, item(0x0E6C, "Bolt", "ITEM_ETC_AMMO_BOLT_01", 1000));
    r.local.items.insert(CURE, item(0x096C, "Universal pill", "ITEM_ETC_CURE_ALL_01", 1000));
    r.local.items.insert(CURE_59, item(0x116C, "Special pill", "ITEM_ETC_CURE_RANDOM_01", 1000));
    r.local.objs.insert(PET_REF, ObjRef { kind: "cos".into(), tid_word: 0x1C6 | (4 << 11), name: "Grab pet".into(), level: 1 });
    r
}

fn settings() -> TownSettings {
    TownSettings { enabled: true, pet_full: true, pet_free: 1, store_sox: true, supplies: vec![Supply { kind: "hp", ref_id: HP_XL, low: 20, target: 300 }], ..Default::default() }
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.level = 30;
    w.me.model_ref = 1907;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.gold = 1_000_000;
    w.me.pos = jangan(969.0, 1369.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(40, Slot { ref_id: RETURN, qty: 10, ..Default::default() });
    w.bag.insert(41, Slot { ref_id: HP_XL, qty: 300, ..Default::default() });
    for role in ["smith", "storage", "vendor", "armor", "accessory"] {
        let (gid, r, pos) = npc_at(role);
        w.ents.insert(gid, Entity { ref_id: r, kind: Kind::Npc, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    }
    w
}

fn offer(tab: u8, slot: u8, ref_id: u32, price: u64, stack: u32, limit: u32, tf: u32) -> String {
    format!(
        r#"{{"tab":{tab},"slot":{slot},"refObjId":{ref_id},"name":"item {ref_id}","price":"{price}","currency":1,"maxStack":{stack},"purchaseLimit":{limit},"contents":[],"previews":[{{"slot":0,"refObjId":{ref_id},"typeFlags":{tf},"name":"x","body":[]}}]}}"#
    )
}

/// How the server takes walking orders.
#[derive(Clone, Copy, PartialEq)]
enum Legs {
    /// The character is where it was sent at once.
    Jump,
    /// Orders are ignored.
    Ignore,
    /// It gains this many units every 10 s toward where it was sent.
    Creep(f32),
}

/// The simulated game around a round.
struct Sim {
    w: World,
    r: RefView,
    s: TownSettings,
    acts: HashMap<u32, (String, String)>,
    round: Round,
    t: Instant,
    t0: Instant,
    log: Vec<String>,
    sent: Vec<(f32, Frame)>,
    legs: Legs,
    creep_at: Instant,
    /// Capabilities granted on select, by gid.
    caps: HashMap<u32, u32>,
    /// Catalogue offers (JSON) by gid; an error text instead.
    shops: HashMap<u32, Vec<String>>,
    shop_error: HashMap<u32, String>,
    /// Merchants that never answer an opening.
    silent_open: HashSet<u32>,
    /// Bag slots whose sale is refused (0xB06D [2][code]); sales never answered.
    refuse_sale: HashSet<u8>,
    sales_silent: bool,
    /// Sale value by item.
    value: HashMap<u32, u64>,
    /// Moves to worn sockets: answered, nothing changes.
    moves_dead: bool,
    /// The warehouse: capacity, items; whether 0x7338 mask 4 opens it.
    room: u8,
    storage_opens: bool,
    repairs_work: bool,
    /// Prices paid, by (tab, slot) of the NPC selected.
    prices: HashMap<(u32, u8, u8), (u32, u64, u32)>,
    /// Purchases are refused (0xB06D [2][code]).
    refuse_buy: bool,
    /// NPCs that never answer a select.
    silent_select: HashSet<u32>,
    /// The catalogue of an NPC names another one.
    catalogue_npc: HashMap<u32, u32>,
    /// Items offered for something other than gold (`sells` after setting this).
    not_gold: HashSet<u32>,
    /// A purchase's answer is immediate but its bag rows come this much later; or the whole of it.
    rows_delay: Option<Duration>,
    answer_delay: Option<Duration>,
    /// Purchases waiting: (when, ref, qty, stack, answers to add).
    later: Vec<(Instant, u32, u32, u32, u64)>,
}

impl Sim {
    fn new(w: World, s: TownSettings) -> Sim {
        data_dirs();
        let t = Instant::now();
        let mut caps = HashMap::new();
        for (role, c) in [("smith", 9u32), ("storage", 4), ("vendor", 1), ("armor", 1), ("accessory", 1)] {
            caps.insert(npc_at(role).0, c);
        }
        Sim {
            w,
            r: refs(),
            s,
            acts: HashMap::new(),
            round: Round::default(),
            t,
            t0: t,
            log: vec![],
            sent: vec![],
            legs: Legs::Jump,
            creep_at: t,
            caps,
            shops: HashMap::new(),
            shop_error: HashMap::new(),
            silent_open: HashSet::new(),
            refuse_sale: HashSet::new(),
            sales_silent: false,
            value: HashMap::new(),
            moves_dead: false,
            room: 150,
            storage_opens: true,
            repairs_work: true,
            prices: HashMap::new(),
            refuse_buy: false,
            silent_select: HashSet::new(),
            catalogue_npc: HashMap::new(),
            not_gold: HashSet::new(),
            rows_delay: None,
            answer_delay: None,
            later: vec![],
        }
    }

    /// The shop of `gid` sells these (tab, slot, ref, price, stack, limit, typeFlags).
    fn sells(&mut self, gid: u32, rows: &[(u8, u8, u32, u64, u32, u32, u32)]) {
        let mut v = vec![];
        for (tab, slot, r, price, stack, limit, tf) in rows {
            let mut o = offer(*tab, *slot, *r, *price, *stack, *limit, *tf);
            if self.not_gold.contains(r) {
                o = o.replace(r#""currency":1"#, r#""currency":2"#);
            }
            v.push(o);
            self.prices.insert((gid, *tab, *slot), (*r, *price, *stack));
        }
        self.shops.insert(gid, v);
    }

    fn elapsed(&self) -> f32 {
        self.t.duration_since(self.t0).as_secs_f32()
    }

    fn ops(&self) -> Vec<u16> {
        self.sent.iter().map(|(_, (op, _))| *op).collect()
    }

    fn count(&self, f: &Frame) -> usize {
        self.sent.iter().filter(|(_, x)| x == f).count()
    }

    /// One tick of the round and the server's answer to what it sent.
    fn tick(&mut self, ms: u64) -> Option<Frame> {
        self.t += Duration::from_millis(ms);
        let due: Vec<_> = self.later.iter().filter(|x| x.0 <= self.t).cloned().collect();
        self.later.retain(|x| x.0 > self.t);
        for (_, r, q, stack, answers) in due {
            put(&mut self.w, r, q, stack);
            self.w.answers += answers;
        }
        if let Legs::Creep(_) = self.legs {
            if self.t.duration_since(self.creep_at) >= Duration::from_secs(10) {
                self.creep_at = self.t;
                self.creep();
            }
        }
        let frame = {
            let c = Ctx { w: &self.w, refs: &self.r, nav: None, s: &self.s, rules: ItemRules { settings: &self.s, by_item: &self.acts }, now: self.t };
            self.round.tick(&c, &mut self.log)
        };
        if let Some(f) = &frame {
            self.sent.push((self.elapsed(), f.clone()));
            self.answer(f.clone());
        }
        frame
    }

    /// Ticks until the visit ends or `secs` pass.
    fn run(&mut self, secs: u64) -> Option<VisitEnd> {
        let end = self.t + Duration::from_secs(secs);
        while self.t < end {
            self.tick(300);
            if let Some(e) = self.round.ended() {
                return Some(e.clone());
            }
        }
        None
    }

    fn creep(&mut self) {
        let Some(to) = self.last_move() else { return };
        let Legs::Creep(step) = self.legs else { return };
        self.w.me.pos = cmd::toward(&self.w.me.pos, &to, step);
    }

    fn last_move(&self) -> Option<Pos> {
        self.sent.iter().rev().find(|(_, (op, _))| *op == 0x0009).map(|(_, (_, p))| Pos {
            region: u16::from_le_bytes([p[6], p[7]]),
            x: i16::from_le_bytes([p[8], p[9]]) as f32,
            y: 0.0,
            z: i16::from_le_bytes([p[12], p[13]]) as f32,
        })
    }

    fn answer(&mut self, (op, p): Frame) {
        let r = &self.r;
        let w = &mut self.w;
        match op {
            0x0009 => {
                if self.legs == Legs::Jump {
                    let to = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: 0.0, z: i16::from_le_bytes([p[12], p[13]]) as f32 };
                    w.me.pos = to;
                }
            }
            0x745A => {
                let gid = u32::from_le_bytes(p[0..4].try_into().unwrap());
                if self.silent_select.contains(&gid) {
                    return;
                }
                let mut g = vec![1];
                g.extend_from_slice(&gid.to_le_bytes());
                g.push(0);
                g.extend_from_slice(&self.caps.get(&gid).copied().unwrap_or(0).to_le_bytes());
                g.push(0);
                w.apply(0xB45A, &g, r);
            }
            0x7338 => {
                let gid = u32::from_le_bytes(p[0..4].try_into().unwrap());
                let mask = u32::from_le_bytes(p[4..8].try_into().unwrap());
                if mask == 4 {
                    if self.storage_opens {
                        let mut a = vec![1];
                        a.extend_from_slice(&4u32.to_le_bytes());
                        w.apply(0xB338, &a, r);
                    }
                } else if self.silent_open.contains(&gid) {
                    // No catalogue.
                } else if let Some(e) = self.shop_error.get(&gid) {
                    let cat = format!(r#"{{"version":1,"npc":{gid},"name":"x","tabs":[],"offers":[],"error":"{e}"}}"#);
                    w.apply(11, cat.as_bytes(), r);
                } else {
                    let offers = self.shops.get(&gid).cloned().unwrap_or_default().join(",");
                    let named = self.catalogue_npc.get(&gid).copied().unwrap_or(gid);
                    let cat = format!(r#"{{"version":1,"npc":{named},"name":"x","tabs":[],"offers":[{offers}]}}"#);
                    w.apply(11, cat.as_bytes(), r);
                }
            }
            0x72C3 => {
                // The list: [capacity][n] (nothing stored).
                if !self.silent_open.contains(&STORAGE) {
                    w.apply(0x321A, &[self.room, 0], r);
                }
            }
            0x74B3 => {
                w.apply(0xB4B3, &[1], r);
            }
            0x706D => match p[0] {
                8 => {
                    let (tab, slot, q) = (p[1], p[2], u16::from_le_bytes([p[3], p[4]]) as u32);
                    let npc = u32::from_le_bytes(p[5..9].try_into().unwrap());
                    let Some((ref_id, price, stack)) = self.prices.get(&(npc, tab, slot)).copied() else { return };
                    if self.refuse_buy {
                        w.apply(0xB06D, &[2, 0x18], r);
                        return;
                    }
                    w.me.gold -= price * q as u64;
                    // Frame 12 and 0xB06D: two answers.
                    match (self.answer_delay, self.rows_delay) {
                        (Some(d), _) => self.later.push((self.t + d, ref_id, q, stack, 2)),
                        (None, Some(d)) => {
                            w.answers += 2;
                            self.later.push((self.t + d, ref_id, q, stack, 0));
                        }
                        (None, None) => {
                            put(w, ref_id, q, stack);
                            w.answers += 2;
                        }
                    }
                }
                9 => {
                    let slot = p[1];
                    if self.sales_silent {
                        return;
                    }
                    if self.refuse_sale.contains(&slot) {
                        w.apply(0xB06D, &[2, 0x1F], r);
                        return;
                    }
                    let q = u16::from_le_bytes([p[2], p[3]]);
                    let ref_id = w.bag.get(&slot).map(|s| s.ref_id).unwrap_or(0);
                    w.me.gold += self.value.get(&ref_id).copied().unwrap_or(10);
                    let mut a = vec![1, 9, slot];
                    a.extend_from_slice(&q.to_le_bytes());
                    w.apply(0xB06D, &a, r);
                }
                0 => {
                    if !self.moves_dead {
                        let mut a = vec![1, 0, p[1], p[2], 0, 0];
                        a.push(0);
                        w.apply(0xB06D, &a, r);
                    } else {
                        w.answers += 1;
                    }
                }
                2 => {
                    let mut a = vec![1, 2, p[1], p[2]];
                    a.push(0);
                    w.apply(0xB06D, &a, r);
                }
                0x1A => {
                    let mut a = vec![1, 0x1A];
                    a.extend_from_slice(&p[1..5]);
                    a.extend_from_slice(&[p[5], p[6]]);
                    w.apply(0xB06D, &a, r);
                }
                _ => {}
            },
            0x746F => {
                w.apply(0xB46F, &[1], r);
                if self.repairs_work {
                    for s in 0..w.equipment_slots {
                        if let Some(x) = w.bag.get_mut(&s) {
                            x.durability = x.durability.map(|_| 60);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Our pickup pet, in view, with these items.
    fn pet(&mut self, capacity: u8, items: &[(u8, u32, u32)]) {
        let bag = items.iter().map(|(k, r, q)| (*k, Slot { ref_id: *r, qty: *q, ..Default::default() })).collect();
        self.w.pets.insert(PET, Pet { ref_id: PET_REF, band: 4, hp: 500, capacity, bag, dead: false, command_mode: None });
        self.w.ents.insert(
            PET,
            Entity { ref_id: PET_REF, kind: Kind::Cos, pos: self.w.me.pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: Some(ME) },
        );
    }

    /// Walking orders sent toward each NPC (by the nearest NPC to the order).
    fn walked_to(&self) -> HashSet<&'static str> {
        let mut out = HashSet::new();
        for (_, (op, p)) in &self.sent {
            if *op != 0x0009 {
                continue;
            }
            let to = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: 0.0, z: i16::from_le_bytes([p[12], p[13]]) as f32 };
            let near = ["smith", "storage", "vendor", "armor", "accessory"].into_iter().min_by(|a, b| {
                let d = |r: &str| npc_at(r).2.dist(&to).unwrap_or(f32::MAX);
                d(a).total_cmp(&d(b))
            });
            out.insert(near.unwrap());
        }
        out
    }

    fn fill_bag(&mut self) {
        for k in self.w.equipment_slots..self.w.inventory_slots {
            self.w.bag.entry(k).or_insert(Slot { ref_id: FILLER, qty: 1, ..Default::default() });
        }
    }
}

/// Bought items into the bag: onto stacks of the item, then into free slots.
fn put(w: &mut World, ref_id: u32, q: u32, stack: u32) {
    let mut left = q;
    let slots: Vec<u8> = w.bag.range(w.equipment_slots..).filter(|(_, s)| s.ref_id == ref_id).map(|(k, _)| *k).collect();
    for k in slots {
        let s = w.bag.get_mut(&k).unwrap();
        let add = left.min(stack.saturating_sub(s.qty));
        s.qty += add;
        left -= add;
    }
    while left > 0 {
        let Some(k) = (w.equipment_slots..w.inventory_slots).find(|k| !w.bag.contains_key(k)) else { break };
        let add = left.min(stack);
        w.bag.insert(k, Slot { ref_id, qty: add, durability: (stack == 1).then_some(20), ..Default::default() });
        left -= add;
    }
}

fn hp_shop(sim: &mut Sim) {
    sim.sells(VENDOR, &[(0, 3, HP_XL, 100, 1000, 1000, 0x08EC), (0, 4, MP_XL, 100, 1000, 1000, 0x10EC)]);
}

// ───────────── 1-3: whether and where it goes ─────────────

/// 1. Jangan, nothing to sell, buy, store or repair, 10 return scrolls: leaves without a single command.
#[test]
fn nothing_to_do_leaves_without_a_command() {
    let mut sim = Sim::new(world(), settings());
    assert_eq!(sim.run(10), Some(VisitEnd::Leave { poor: false }));
    assert!(sim.sent.is_empty(), "{:?}", sim.sent);
    // With 9 scrolls the grocer has business: commands go out.
    let mut w = world();
    w.bag.get_mut(&40).unwrap().qty = 9;
    let mut sim = Sim::new(w, settings());
    sim.tick(300);
    assert!(!sim.sent.is_empty());
}

/// 2. Standing far from every NPC, only mp potions missing: only the potion merchant is walked to.
#[test]
fn only_the_merchant_with_business_is_walked_to() {
    let mut s = settings();
    s.supplies.push(Supply { kind: "mp", ref_id: MP_XL, low: 20, target: 300 });
    let mut w = world();
    w.me.pos = jangan(969.0, 600.0);
    let mut sim = Sim::new(w, s);
    hp_shop(&mut sim);
    assert_eq!(sim.run(120), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(sim.walked_to(), HashSet::from(["vendor"]), "{:?}", sim.sent);
    assert_eq!(nix_native::town::count(&sim.w, MP_XL), 300);
}

/// 3. Not in any town: leaves at once.
#[test]
fn not_in_a_town_leaves_at_once() {
    let mut w = world();
    w.me.pos = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    w.bag.clear();
    let mut sim = Sim::new(w, settings());
    sim.tick(300);
    assert_eq!(sim.round.ended(), Some(&VisitEnd::Leave { poor: false }));
    assert!(sim.sent.is_empty());
}

// ───────────── 4-12: catalogues, sales, the pet, the warehouse ─────────────

/// 4. The smith was used before and its old catalogue is still held; on a second visit nothing is
/// sold before a new catalogue has come.
#[test]
fn an_old_catalogue_does_not_open_the_shop() {
    let mut s = settings();
    s.sell_bag = true;
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    // The smith's catalogue from an earlier visit.
    w.apply(11, format!(r#"{{"version":1,"npc":{SMITH},"name":"x","tabs":[],"offers":[]}}"#).as_bytes(), &refs());
    let mut sim = Sim::new(w, s);
    // This time the catalogue never comes.
    sim.silent_open.insert(SMITH);
    sim.run(120);
    assert!(sim.ops().contains(&0x7338), "{:?}", sim.sent);
    assert!(!sim.ops().contains(&0x706D), "sold on an old catalogue: {:?}", sim.sent);
    assert!(sim.round.left_undone().contains(&"smith"), "{:?}", sim.log);
    // A new catalogue: the sale goes.
    let mut s = settings();
    s.sell_bag = true;
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.run(60);
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 1, "{:?}", sim.log);
}

/// 5. The merchant grants 0x801: it is opened with mask 0x800.
#[test]
fn a_special_trade_opens_with_its_mask() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 100;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.caps.insert(VENDOR, 0x801);
    sim.run(120);
    assert!(sim.count(&cmd::npc_action(VENDOR, 0x800)) >= 1, "{:?}", sim.sent);
    assert_eq!(sim.count(&cmd::npc_action(VENDOR, 1)), 0);
    // Granting 1 only: mask 1.
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 100;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.run(120);
    assert!(sim.count(&cmd::npc_action(VENDOR, 1)) >= 1 && sim.count(&cmd::npc_action(VENDOR, 0x800)) == 0);
}

/// 6. A sale gets no answer: 20 s later the smith is left, no second sale was sent, and potions are
/// still bought.
#[test]
fn an_unanswered_sale_leaves_the_smith() {
    let mut s = settings();
    s.sell_bag = true;
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, s);
    hp_shop(&mut sim);
    sim.sales_silent = true;
    assert_eq!(sim.run(300), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(sim.round.left_undone().contains(&"smith"), "{:?}", sim.log);
    let sales: Vec<f32> = sim.sent.iter().filter(|(_, (op, p))| *op == 0x706D && p[0] == 9).map(|(t, _)| *t).collect();
    assert_eq!(sales.len(), 1, "{:?}", sim.sent);
    // Left within 20 s of the sale.
    let left = sim.sent.iter().find(|(at, f)| *at > sales[0] && *f == cmd::npc_close(SMITH)).map(|(at, _)| *at).unwrap();
    assert!(left - sales[0] <= 20.0, "{sales:?} {left}");
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 300, "{:?}", sim.log);
}

/// 7. The merchant refuses one of three bag items: the other two are sold and the refused one was
/// tried at most 5 times.
#[test]
fn one_refused_sale_does_not_stop_the_others() {
    let mut s = settings();
    s.sell_bag = true;
    let mut w = world();
    for k in [20, 21, 22] {
        w.bag.insert(k, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    }
    let mut sim = Sim::new(w, s);
    sim.refuse_sale.insert(21);
    sim.run(120);
    assert!(!sim.w.bag.contains_key(&20) && !sim.w.bag.contains_key(&22), "{:?}", sim.log);
    assert!(sim.w.bag.contains_key(&21));
    let tries = sim.count(&cmd::shop_sell(21, 1, SMITH));
    assert!((1..=5).contains(&tries), "{tries}");
}

/// 8. Pet holds plain loot, bag selling off, one free slot: loot moves to that slot and is sold
/// from it; the player's own plain sword in the bag is not.
#[test]
fn pet_loot_passes_through_the_free_slot() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    sim.fill_bag();
    sim.w.bag.remove(&44);
    sim.pet(5, &[(0, PLAIN_BLADE, 1), (1, PLAIN_BLADE, 1)]);
    sim.run(120);
    assert!(sim.count(&cmd::pet_to_bag(PET, 0, 44)) == 1 && sim.count(&cmd::pet_to_bag(PET, 1, 44)) == 1, "{:?}", sim.sent);
    assert_eq!(sim.count(&cmd::shop_sell(44, 1, SMITH)), 2, "{:?}", sim.sent);
    assert!(sim.w.pets[&PET].bag.is_empty());
    assert_eq!(sim.w.bag.get(&20).map(|s| s.ref_id), Some(PLAIN_SWORD));
}

/// 9. Pet holds plain loot, bag full, bag selling on, a plain sword in the bag: the sword sells,
/// then the pet's loot.
#[test]
fn a_bag_sale_frees_the_slot_for_pet_loot() {
    let mut s = settings();
    s.sell_bag = true;
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.fill_bag();
    sim.pet(5, &[(0, PLAIN_BLADE, 1)]);
    sim.run(120);
    let sold = sim.sent.iter().position(|(_, f)| *f == cmd::shop_sell(20, 1, SMITH)).expect("the sword sells");
    let moved = sim.sent.iter().position(|(_, f)| *f == cmd::pet_to_bag(PET, 0, 20)).expect("then the loot moves");
    assert!(sold < moved);
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 2, "{:?}", sim.sent);
}

/// 10. Bag full, nothing in it to sell or store: pet loot stays, and the visit ends.
#[test]
fn a_full_bag_leaves_pet_loot_in_the_pet() {
    let mut sim = Sim::new(world(), settings());
    sim.fill_bag();
    sim.pet(5, &[(0, PLAIN_BLADE, 1)]);
    assert_eq!(sim.run(60), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(sim.sent.iter().all(|(_, (op, _))| *op != 0x706D), "{:?}", sim.sent);
    assert_eq!(sim.w.pets[&PET].bag.len(), 1);
}

/// 11. Warehouse with 1 free slot and 2 Moon pieces in the bag: one is stored, the other stays,
/// potions are still bought.
#[test]
fn a_full_warehouse_ends_the_deposits() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.room = 1;
    // A Moon piece in the pet too: with the warehouse full it is not taken out to be stored.
    sim.pet(5, &[(0, MOON, 1)]);
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(sim.w.bag.range(13..).filter(|(_, s)| s.ref_id == MOON).count(), 1, "{:?}", sim.sent);
    assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && p[0] == 0x1A)), "{:?}", sim.sent);
    assert_eq!(sim.w.storage.as_ref().map(|s| s.items.len()), None, "closed afterwards");
    assert!(sim.log.iter().any(|l| l.contains("warehouse is full")), "{:?}", sim.log);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 300);
}

/// 12. Warehouse listed but never opened: left after about 15 s; nothing deposited.
#[test]
fn a_warehouse_that_does_not_open_is_left() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    sim.storage_opens = false;
    let mut listed = None;
    while sim.round.ended().is_none() && sim.elapsed() < 200.0 {
        if let Some((0x72C3, _)) = sim.tick(300) {
            listed.get_or_insert(sim.elapsed());
        }
        if sim.round.left_undone().contains(&"storage") {
            break;
        }
    }
    let left = sim.elapsed() - listed.expect("listed");
    assert!((13.0..=20.0).contains(&left), "{left}");
    assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && p[0] == 2)));
    assert!(sim.w.bag.contains_key(&20));
}

/// The gold storage character's own warehouse trip: only the warehouse, what it received goes in
/// (not its return scrolls or its potions; what cannot be traded too, its own warehouse needs no
/// CanTrade), and it does not stay for potions.
#[test]
fn the_storage_characters_warehouse_trip_stores_what_it_received() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.insert(22, Slot { ref_id: MOON_BOUND, qty: 1, ..Default::default() });
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.round.only = Some("storage");
    sim.round.store_all = true;
    assert_eq!(sim.run(300), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(!sim.w.bag.contains_key(&20) && !sim.w.bag.contains_key(&21) && !sim.w.bag.contains_key(&22), "{:?}", sim.sent);
    assert!(sim.w.bag.contains_key(&40) && sim.w.bag.contains_key(&41));
    assert_eq!(sim.walked_to(), HashSet::from(["storage"]), "{:?}", sim.sent);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 10);
    assert!(!sim.round.storage_full());
}

/// Its warehouse with one free slot: one piece goes in, and the round says the warehouse is full.
#[test]
fn the_storage_characters_full_warehouse_is_reported() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    sim.room = 1;
    sim.round.only = Some("storage");
    sim.round.store_all = true;
    assert_eq!(sim.run(300), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(sim.w.bag.range(13..).filter(|(_, s)| s.ref_id == MOON).count(), 1);
    assert!(sim.round.storage_full());
}

// ───────────── 13-17: what is bought ─────────────

/// 13. 250 potions in a full stack, target 300, one free slot: nothing bought, that is logged.
#[test]
fn no_room_no_purchase() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 250;
    let mut sim = Sim::new(w, settings());
    sim.fill_bag();
    sim.w.bag.remove(&44);
    sim.sells(VENDOR, &[(0, 3, HP_XL, 100, 250, 1000, 0x08EC)]);
    sim.run(200);
    assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && p[0] == 8)), "{:?}", sim.sent);
    assert!(sim.log.iter().any(|l| l.contains("no room")), "{:?}", sim.log);
}

/// 14. X-Large (item 8) not sold, two smaller sizes are: the dearer is bought, up to the target,
/// counting that size.
#[test]
fn the_dearest_size_sold_stands_in() {
    let mut w = world();
    w.bag.remove(&41);
    let mut sim = Sim::new(w, settings());
    sim.sells(VENDOR, &[(0, 0, HP_S, 10, 1000, 1000, 0x08EC), (0, 1, HP_L, 50, 1000, 1000, 0x08EC)]);
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(nix_native::town::count(&sim.w, HP_L), 300);
    assert_eq!(nix_native::town::count(&sim.w, HP_S), 0);
    assert_eq!(sim.count(&cmd::shop_buy(0, 1, 300, VENDOR)), 1, "{:?}", sim.sent);
}

/// 15. 10 potions wanted at 100 each, 350 gold: 3 are bought.
#[test]
fn gold_buys_what_it_covers() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 290;
    w.me.gold = 350;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.run(200);
    assert_eq!(sim.count(&cmd::shop_buy(0, 3, 3, VENDOR)), 1, "{:?}", sim.sent);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 293);
}

/// 16. Leveling, 30,000 gold, hp and mp wanted, offers at 20, 100 and 900 of each, target 350, none
/// held: the first purchase is 150 of the 100 one, the next 75; mp potions are bought too.
#[test]
fn leveling_buys_the_size_its_gold_carries() {
    let mut s = settings();
    s.leveling = true;
    s.supplies = vec![Supply { kind: "hp", ref_id: HP_XL, low: 20, target: 350 }, Supply { kind: "mp", ref_id: MP_XL, low: 20, target: 350 }];
    let mut w = world();
    w.bag.remove(&41);
    w.me.gold = 30_000;
    let mut sim = Sim::new(w, s);
    sim.r.local.items.insert(3, item(0x10EC, "MP potion (small)", "ITEM_ETC_MP_POTION_01", 1000));
    sim.sells(
        VENDOR,
        &[(0, 0, HP_S, 20, 1000, 1000, 0x08EC), (0, 1, HP_L, 100, 1000, 1000, 0x08EC), (0, 2, HP_XL, 900, 1000, 1000, 0x08EC), (1, 0, 3, 20, 1000, 1000, 0x10EC), (1, 1, MP_L, 100, 1000, 1000, 0x10EC), (1, 2, MP_XL, 900, 1000, 1000, 0x10EC)],
    );
    sim.run(200);
    let buys: Vec<(u8, u8, u16)> = sim.sent.iter().filter(|(_, (op, p))| *op == 0x706D && p[0] == 8).map(|(_, (_, p))| (p[1], p[2], u16::from_le_bytes([p[3], p[4]]))).collect();
    assert_eq!(buys[0], (0, 1, 150), "{buys:?}");
    assert_eq!(buys[1].2, 75, "{buys:?}");
    assert!(nix_native::town::count(&sim.w, MP_L) > 0, "{buys:?}");
}

/// 17. 4 return scrolls held, the grocer sells them in stacks of 50: exactly 6 bought. A potion
/// merchant that sells them too is not asked.
#[test]
fn return_scrolls_come_from_the_grocer_only() {
    let mut w = world();
    w.bag.get_mut(&40).unwrap().qty = 4;
    w.bag.get_mut(&41).unwrap().qty = 100;
    let mut sim = Sim::new(w, settings());
    sim.sells(VENDOR, &[(0, 3, HP_XL, 100, 1000, 1000, 0x08EC), (2, 0, RETURN, 300, 50, 50, 0x09EC)]);
    sim.sells(GROCER, &[(1, 0, RETURN, 300, 50, 50, 0x09EC)]);
    sim.run(200);
    assert_eq!(sim.count(&cmd::shop_buy(1, 0, 6, GROCER)), 1, "{:?}", sim.sent);
    assert!(sim.sent.iter().all(|(_, f)| *f != cmd::shop_buy(2, 0, 6, VENDOR)), "{:?}", sim.sent);
    assert_eq!(nix_native::town::scroll_count(&sim.w, &sim.r, 0x09EC), 10);
}

// ───────────── 18-19: the walk ─────────────

/// 18. The server ignores every walking order: that NPC is left after 45 to 95 s.
#[test]
fn ignored_walking_orders_leave_the_npc_within_a_minute_and_a_half() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.legs = Legs::Ignore;
    while !sim.round.left_undone().contains(&"vendor") && sim.elapsed() < 300.0 {
        sim.tick(300);
    }
    let at = sim.elapsed();
    assert!((45.0..=95.0).contains(&at), "{at}: {:?}", sim.log);
    // Orders about a second apart, never a flood.
    let moves: Vec<f32> = sim.sent.iter().filter(|(_, (op, _))| *op == 0x0009).map(|(t, _)| *t).collect();
    assert!(moves.windows(2).all(|p| p[1] - p[0] >= 0.89), "{moves:?}");
    // Stays, and says which supply.
    assert!(matches!(sim.run(10), Some(VisitEnd::Stay { .. })));
}

/// 19. The character gains 4 units every 10 s and never arrives: left at 2 minutes.
#[test]
fn a_crawl_is_left_at_two_minutes() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.legs = Legs::Creep(4.0);
    while !sim.round.left_undone().contains(&"vendor") && sim.elapsed() < 300.0 {
        sim.tick(300);
    }
    let at = sim.elapsed();
    assert!((115.0..=125.0).contains(&at), "{at}: {:?}", sim.log);
}

// ───────────── 20-21: repairs ─────────────

/// 20. Repair never takes effect: at most 5 repair requests within 25 s, and the visit ends.
#[test]
fn repairs_that_never_show_do_not_hold_the_visit() {
    let mut w = world();
    let mut sim_refs = refs();
    let mut sword = sim_refs.local.items[&SWORD_8].clone();
    sword.fields.can_repair = true;
    sword.fields.variance_int_min = Some(60);
    sword.fields.variance_int_max = Some(60);
    sim_refs.local.items.insert(SWORD_8, sword);
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(10), ..Default::default() });
    let mut sim = Sim::new(w, settings());
    sim.r = sim_refs;
    sim.repairs_work = false;
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    let at: Vec<f32> = sim.sent.iter().filter(|(_, (op, _))| *op == 0x746F).map(|(t, _)| *t).collect();
    assert!((1..=5).contains(&at.len()), "{at:?}");
    assert!(at.last().unwrap() - at[0] <= 25.0, "{at:?}");
    // Repairs that work: one request.
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(10), ..Default::default() });
    let r = sim.r.clone_items();
    let mut sim = Sim::new(w, settings());
    sim.r = r;
    sim.run(200);
    assert_eq!(sim.ops().iter().filter(|op| **op == 0x746F).count(), 1);
    assert_eq!(sim.w.bag[&6].durability, Some(60));
}

trait CloneItems {
    fn clone_items(&self) -> RefView;
}
impl CloneItems for RefView {
    fn clone_items(&self) -> RefView {
        let mut r = RefView::new(refs::empty());
        r.local.items = self.local.items.clone();
        r.local.objs = self.local.objs.clone();
        r.local.magic = self.local.magic.clone();
        r
    }
}

/// 21. A worn ring with 5 of 60 durability: no repair is sent.
#[test]
fn rings_are_not_sent_for_repair() {
    let mut w = world();
    w.bag.insert(11, Slot { ref_id: RING, qty: 1, durability: Some(5), ..Default::default() });
    let mut sim = Sim::new(w, settings());
    assert_eq!(sim.run(60), Some(VisitEnd::Leave { poor: false }));
    assert!(!sim.ops().contains(&0x746F), "{:?}", sim.sent);
    assert!(sim.sent.is_empty(), "not even walked to the smith: {:?}", sim.sent);
}

// ───────────── 22-24: the end ─────────────

/// 22. Potions low and the merchant cannot be reached, not leveling: stays in town and says which
/// supply.
#[test]
fn unreachable_potions_keep_the_character_in_town() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.legs = Legs::Ignore;
    match sim.run(300) {
        Some(VisitEnd::Stay { why }) => assert!(why.contains("hp"), "{why}"),
        e => panic!("{e:?} {:?}", sim.log),
    }
    assert!(sim.log.iter().any(|l| l.contains("hp") && l.contains("staying in town")), "{:?}", sim.log);
}

/// 22, leveling: it leaves.
#[test]
fn unreachable_potions_do_not_keep_a_leveler() {
    let mut s = settings();
    s.leveling = true;
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, s);
    sim.legs = Legs::Ignore;
    assert!(matches!(sim.run(300), Some(VisitEnd::Leave { .. })), "{:?}", sim.log);
}

/// 23. Gold 0, potions low, `hunt_when_poor`: leaves and reports the want of gold; without it: stays.
#[test]
fn hunt_when_poor_leaves_without_gold() {
    let run = |poor: bool| {
        let mut w = world();
        w.bag.get_mut(&41).unwrap().qty = 10;
        w.me.gold = 0;
        let mut sim = Sim::new(w, settings());
        hp_shop(&mut sim);
        sim.round.hunt_when_poor = poor;
        let end = sim.run(200);
        (end, sim.log)
    };
    let (end, log) = run(true);
    assert_eq!(end, Some(VisitEnd::Leave { poor: true }), "{log:?}");
    assert!(log.iter().any(|l| l.contains("not enough gold")), "{log:?}");
    let (end, log) = run(false);
    match end {
        Some(VisitEnd::Stay { why }) => assert!(why.contains("want of gold"), "{why}"),
        e => panic!("{e:?} {log:?}"),
    }
}

/// 24. The end comes only after the last window was closed (0x74B3 sent).
#[test]
fn the_end_comes_after_the_last_close() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.run(200);
    assert!(sim.round.ended().is_some());
    let (_, last) = sim.sent.last().unwrap();
    assert_eq!(*last, cmd::npc_close(VENDOR), "{:?}", sim.sent);
    // A close that is never confirmed: the visit still ends, a few seconds later.
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    let mut closed_at = None;
    while sim.round.ended().is_none() && sim.elapsed() < 200.0 {
        sim.t += Duration::from_millis(300);
        let c = Ctx { w: &sim.w, refs: &sim.r, nav: None, s: &sim.s, rules: ItemRules { settings: &sim.s, by_item: &sim.acts }, now: sim.t };
        let f = sim.round.tick(&c, &mut sim.log);
        if let Some(f) = f {
            if f.0 == 0x74B3 {
                closed_at.get_or_insert(sim.elapsed());
            } else {
                sim.sent.push((0.0, f.clone()));
                sim.answer(f);
            }
        }
    }
    let at = closed_at.expect("closed");
    assert!(sim.round.ended().is_some() && sim.elapsed() - at <= 10.0, "{at} {}", sim.elapsed());
}

// ───────────── 25: auto-equip and leveling at the smith ─────────────

/// 25. A better sword in the bag whose level is in the store levels: it is worn, not stored, and the
/// old one of the same level is sold at the smith.
#[test]
fn a_better_sword_is_worn_not_stored() {
    let mut r = refs();
    for (id, lo) in [(SWORD_8, 10.0), (PLAIN_SWORD, 10.0)] {
        let i = r.local.items.get_mut(&id).unwrap();
        for (k, v) in [("varianceIntMin240", lo), ("varianceIntMax244", lo + 10.0), ("varianceIntMin248", lo + 10.0), ("varianceIntMax24c", lo + 20.0), ("varianceFloatPerPlus250", 2.0), ("varianceIntMin254", 1.0), ("varianceIntMax258", 2.0), ("varianceIntMin25c", 2.0), ("varianceIntMax260", 3.0), ("varianceFloatPerPlus264", 0.5)] {
            i.fields.set_stat(k, v);
        }
        i.fields.required_level = [8, 0, 0, 0];
        i.fields.country = Some(0);
        i.fields.req_gender = Some(2);
    }
    let mut s = settings();
    s.auto_equip = true;
    s.store_levels = vec![(5, 10)];
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), ..Default::default() });
    w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.r = r;
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(sim.w.bag[&6].variance, 31 << 20, "{:?}", sim.sent);
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 1, "{:?}", sim.sent);
    assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && p[0] == 2)), "nothing stored: {:?}", sim.sent);
}

/// 25a. Pet loot worth 1000 gold, 0 gold, potions wanted: the loot is sold, then potions are bought.
#[test]
fn pet_loot_pays_for_the_potions() {
    let mut w = world();
    w.me.gold = 0;
    w.bag.get_mut(&41).unwrap().qty = 290;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.value.insert(PLAIN_BLADE, 1000);
    sim.pet(5, &[(0, PLAIN_BLADE, 1)]);
    assert_eq!(sim.run(300), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 300);
    let sold = sim.sent.iter().position(|(_, (op, p))| *op == 0x706D && p[0] == 9).unwrap();
    let bought = sim.sent.iter().position(|(_, (op, p))| *op == 0x706D && p[0] == 8).unwrap();
    assert!(sold < bought);
}

/// 25b. A merchant's catalogue carries an error: it is left at once, the log has the reason, the
/// others are visited.
#[test]
fn a_catalogue_error_leaves_that_merchant() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    w.bag.get_mut(&40).unwrap().qty = 5;
    let mut sim = Sim::new(w, settings());
    sim.shop_error.insert(VENDOR, "no trading here today".into());
    sim.sells(GROCER, &[(1, 0, RETURN, 300, 50, 50, 0x09EC)]);
    sim.run(300);
    assert!(sim.round.left_undone().contains(&"vendor"), "{:?}", sim.log);
    assert!(sim.log.iter().any(|l| l.contains("no trading here today")), "{:?}", sim.log);
    let opened = sim.sent.iter().position(|(_, f)| *f == cmd::npc_action(VENDOR, 1)).unwrap();
    assert_eq!(sim.sent[opened + 1].1, cmd::npc_close(VENDOR), "left at once: {:?}", sim.sent);
    assert_eq!(nix_native::town::scroll_count(&sim.w, &sim.r, 0x09EC), 10, "the grocer was visited");
    // A refusal of the opening (0xB338 [2][code]) on an old catalogue: the same.
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.w.apply(11, format!(r#"{{"version":1,"npc":{VENDOR},"name":"x","tabs":[],"offers":[]}}"#).as_bytes(), &refs());
    let mut refused = false;
    while sim.round.ended().is_none() && sim.elapsed() < 200.0 {
        sim.t += Duration::from_millis(300);
        let c = Ctx { w: &sim.w, refs: &sim.r, nav: None, s: &sim.s, rules: ItemRules { settings: &sim.s, by_item: &sim.acts }, now: sim.t };
        if let Some(f) = sim.round.tick(&c, &mut sim.log) {
            sim.sent.push((sim.elapsed(), f.clone()));
            if f.0 == 0x7338 {
                sim.w.apply(0xB338, &[2, 0x0B], &sim.r);
                refused = true;
            } else {
                sim.answer(f);
            }
        }
    }
    assert!(refused && sim.round.left_undone().contains(&"vendor"), "{:?}", sim.log);
    assert!(sim.log.iter().any(|l| l.contains("0x0b")), "{:?}", sim.log);
}

fn smith_sells_sword_8(sim: &mut Sim) {
    sim.sells(SMITH, &[(0, 5, SWORD_8, 3500, 1, 1, 0x2C | (6 << 7) | (2 << 11)), (0, 6, SHIELD_8, 2000, 1, 1, 0x2C | (4 << 7) | (1 << 11))]);
}

/// 25c. Leveling buys a sword of 3500 with 10,000 gold and reserve 5000: bought, worn, the old one
/// sold back.
#[test]
fn leveling_buys_wears_and_sells_back() {
    let mut w = world();
    w.me.gold = 10_000;
    w.bag.insert(6, Slot { ref_id: SWORD_1, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    smith_sells_sword_8(&mut sim);
    sim.round.gear = nix_native::town_gear::GearShopping { buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }], reserve: 5000, sell_old: true };
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(sim.w.bag[&6].ref_id, SWORD_8);
    assert_eq!(sim.count(&cmd::shop_buy(0, 5, 1, SMITH)), 1);
    assert!(!sim.w.bag.values().any(|s| s.ref_id == SWORD_1), "{:?}", sim.sent);
    // 8500 gold is enough without a sale back: it goes.
    let mut w = world();
    w.me.gold = 8500;
    w.bag.insert(6, Slot { ref_id: SWORD_1, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    smith_sells_sword_8(&mut sim);
    sim.round.gear = nix_native::town_gear::GearShopping { buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }], reserve: 5000, sell_old: false };
    sim.run(60);
    assert_eq!(sim.count(&cmd::shop_buy(0, 5, 1, SMITH)), 1, "{:?}", sim.log);
}

/// 25c. With 8000 gold and nothing else to do there, the smith is not visited.
#[test]
fn leveling_without_the_reserve_does_not_visit_the_smith() {
    let mut w = world();
    w.me.gold = 8000;
    w.bag.insert(6, Slot { ref_id: SWORD_1, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    smith_sells_sword_8(&mut sim);
    sim.round.gear = nix_native::town_gear::GearShopping { buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }], reserve: 5000, sell_old: true };
    assert_eq!(sim.run(60), Some(VisitEnd::Leave { poor: false }));
    assert!(sim.sent.is_empty(), "{:?}", sim.sent);
}

/// 25d. Leveling's first piece will not go on: it is given up after a few tries and the second one
/// is still bought.
#[test]
fn a_piece_that_will_not_go_on_is_given_up() {
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_1, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    smith_sells_sword_8(&mut sim);
    sim.moves_dead = true;
    sim.round.gear = nix_native::town_gear::GearShopping {
        buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }, GearBuy { role: "smith", ref_id: SHIELD_8, socket: 7, price: 2000, level: 8, fill: true }],
        reserve: 0,
        sell_old: false,
    };
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    let wears: usize = sim.sent.iter().filter(|(_, (op, p))| *op == 0x706D && p[0] == 0 && p[2] == 6).count();
    assert!((2..=5).contains(&wears), "{wears}: {:?}", sim.sent);
    assert_eq!(sim.count(&cmd::shop_buy(0, 5, 1, SMITH)), 1, "bought once: {:?}", sim.sent);
    assert_eq!(sim.count(&cmd::shop_buy(0, 6, 1, SMITH)), 1, "{:?}", sim.sent);
    assert!(sim.log.iter().any(|l| l.contains("sword 8") && l.contains("given up")), "{:?}", sim.log);
}

// ───────────── 26-27: auto-equip at the smith ─────────────

fn stat_sword(r: &mut RefView, id: u32) {
    let i = r.local.items.get_mut(&id).unwrap();
    for (k, v) in [("varianceIntMin240", 10.0), ("varianceIntMax244", 20.0), ("varianceIntMin248", 20.0), ("varianceIntMax24c", 30.0), ("varianceFloatPerPlus250", 2.0), ("varianceIntMin254", 1.0), ("varianceIntMax258", 2.0), ("varianceIntMin25c", 2.0), ("varianceIntMax260", 3.0), ("varianceFloatPerPlus264", 0.5)] {
        i.fields.set_stat(k, v);
    }
    i.fields.country = Some(0);
    i.fields.req_gender = Some(2);
}

/// 26. Auto-equip: the game answers the move but swaps nothing: exactly one move, piece in
/// `refused`; the next visit with that set does not try it.
#[test]
fn a_swap_the_game_does_not_make_is_refused_for_the_session() {
    let mut r = refs();
    stat_sword(&mut r, SWORD_8);
    let mut s = settings();
    s.auto_equip = true;
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), ..Default::default() });
    w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
    let mut sim = Sim::new(w, s.clone());
    sim.r = r.clone_items();
    sim.moves_dead = true;
    sim.run(120);
    assert_eq!(sim.count(&cmd::move_item(20, 6)), 1, "{:?}", sim.sent);
    let piece = PieceId::from(&sim.w.bag[&20]);
    assert!(sim.round.refused.contains(&piece));
    // The next visit, with that set.
    let refused = sim.round.refused.clone();
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), ..Default::default() });
    w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.r = r;
    sim.round.refused = refused;
    sim.run(60);
    assert!(sim.sent.is_empty(), "{:?}", sim.sent);
}

/// 27. Same item, better roll, and a third copy in the bag: after the swap the replaced one is what
/// is sold back.
#[test]
fn the_replaced_piece_itself_is_sold_back() {
    let mut r = refs();
    stat_sword(&mut r, SWORD_8);
    let mut s = settings();
    s.auto_equip = true;
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 5 << 20, ..Default::default() });
    // The third copy lies before the better one.
    w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 6 << 20, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.r = r;
    sim.run(120);
    assert_eq!(sim.w.bag[&6].variance, 31 << 20, "{:?}", sim.sent);
    assert_eq!(sim.count(&cmd::shop_sell(21, 1, SMITH)), 1, "{:?}", sim.sent);
    assert_eq!(sim.w.bag.get(&20).map(|s| s.variance), Some(6 << 20), "the third copy stays");
}

// ───────────── death, teleports, reconnects ─────────────

/// Dead mid-visit (the bot stops asking): no clock runs out meanwhile, nothing is sent while dead,
/// and after a revive (a reset) the NPC is selected again.
#[test]
fn a_death_pauses_the_visit_and_a_reset_reselects() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    // Walk up and select.
    while !sim.ops().contains(&0x745A) {
        sim.tick(300);
    }
    // Dead for two minutes (not asked), then revived in place: a reset.
    sim.w.me.dead = true;
    assert_eq!(sim.tick(300), None);
    sim.t += Duration::from_secs(120);
    sim.w.me.dead = false;
    sim.w.combat.resets += 1;
    sim.w.apply(0xB4B3, &[1], &refs());
    let before = sim.sent.len();
    assert_eq!(sim.run(120), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(sim.sent[before..].iter().any(|(_, f)| *f == cmd::select(VENDOR)), "selected again: {:?}", sim.sent);
    assert!(sim.round.left_undone().is_empty(), "{:?}", sim.log);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 300);
}

/// Not asked for two and a half minutes mid-walk (teleporting, dead without a reset): the time is
/// not counted against the walk, which goes on and arrives.
#[test]
fn time_not_asked_is_not_lost_time() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.legs = Legs::Ignore;
    sim.run(30);
    assert!(sim.round.left_undone().is_empty());
    sim.t += Duration::from_secs(150);
    sim.legs = Legs::Jump;
    assert_eq!(sim.run(120), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(sim.round.left_undone().is_empty(), "{:?}", sim.log);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 300);
}

/// A reset while a purchase was under way: it is not sent again (it may have happened).
#[test]
fn a_purchase_lost_in_a_reset_is_not_sent_again() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    loop {
        sim.t += Duration::from_millis(300);
        let c = Ctx { w: &sim.w, refs: &sim.r, nav: None, s: &sim.s, rules: ItemRules { settings: &sim.s, by_item: &sim.acts }, now: sim.t };
        let f = sim.round.tick(&c, &mut sim.log);
        let Some(f) = f else { continue };
        sim.sent.push((0.0, f.clone()));
        if f.0 == 0x706D && f.1[0] == 8 {
            break;
        }
        sim.answer(f);
    }
    // A teleport-like reset before any answer.
    sim.w.combat.resets += 1;
    sim.w.apply(0xB4B3, &[1], &refs());
    sim.run(120);
    assert_eq!(sim.sent.iter().filter(|(_, (op, p))| *op == 0x706D && p[0] == 8).count(), 1, "{:?}", sim.sent);
    assert!(sim.round.ended().is_some());
}

/// Teleported out of every town mid-visit (potions low): the visit is over and the bot leaves; there
/// is no town to stay in.
#[test]
fn leaving_the_town_ends_the_visit() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.legs = Legs::Ignore;
    sim.tick(300);
    sim.w.me.pos = Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 };
    sim.w.combat.resets += 1;
    sim.tick(300);
    assert_eq!(sim.round.ended(), Some(&VisitEnd::Leave { poor: false }), "{:?}", sim.log);
}

// ───────────── review findings and the rules no test noticed ─────────────

/// Purchases sent: (npc, tab, slot, qty).
fn buys(sim: &Sim) -> Vec<(u32, u8, u8, u16)> {
    sim.sent
        .iter()
        .filter(|(_, (op, p))| *op == 0x706D && p[0] == 8)
        .map(|(_, (_, p))| (u32::from_le_bytes(p[5..9].try_into().unwrap()), p[1], p[2], u16::from_le_bytes([p[3], p[4]])))
        .collect()
}

fn count_of(sim: &Sim, r: u32) -> u32 {
    nix_native::town::count(&sim.w, r)
}

/// Without the hp potions (not a supply in `cure_only`: judging them would need the loot rules).
fn no_hp(mut w: World) -> World {
    w.bag.remove(&41);
    w
}

fn cure_only(leveling: bool, ref_id: u32) -> TownSettings {
    TownSettings { enabled: true, leveling, supplies: vec![Supply { kind: "cure", ref_id, low: 10, target: 300 }], ..Default::default() }
}

/// Finding 1: hp full in X-Large, mp short, the merchant sells hp only in Large: no Large hp. Another
/// size is chosen (and counted) only for a supply that is short.
#[test]
fn another_size_only_for_a_short_supply() {
    let mut s = settings();
    s.supplies.push(Supply { kind: "mp", ref_id: MP_XL, low: 20, target: 300 });
    let mut w = world();
    w.bag.insert(42, Slot { ref_id: MP_XL, qty: 10, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.sells(VENDOR, &[(0, 1, HP_L, 50, 1000, 1000, 0x08EC), (0, 4, MP_XL, 100, 1000, 1000, 0x10EC)]);
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(count_of(&sim, HP_L), 0, "{:?}", buys(&sim));
    assert_eq!(count_of(&sim, MP_XL), 300);
}

/// Finding 2, the cure: while leveling every supply spends at most half of the gold in hand.
#[test]
fn leveling_spends_at_most_half_the_gold_on_the_cure_too() {
    let mut w = world();
    w.me.gold = 5000;
    let mut sim = Sim::new(no_hp(w), cure_only(true, CURE));
    sim.sells(VENDOR, &[(0, 0, CURE, 100, 1000, 1000, 0x096C)]);
    assert!(matches!(sim.run(200), Some(VisitEnd::Leave { .. })), "{:?}", sim.log);
    let b = buys(&sim);
    assert_eq!(b.first().map(|x| x.3), Some(25), "{b:?}");
    let mut gold = 5000u64;
    for (.., q) in &b {
        assert!(*q as u64 * 100 <= gold / 2, "{b:?}");
        gold -= *q as u64 * 100;
    }
    assert!(sim.w.me.gold > 0);
}

/// Finding 2 in full: hp, mp and pills, each purchase at most half the gold.
#[test]
fn leveling_spends_at_most_half_the_gold_on_every_supply() {
    let mut s = cure_only(true, CURE);
    s.supplies.insert(0, Supply { kind: "hp", ref_id: HP_XL, low: 20, target: 300 });
    s.supplies.insert(1, Supply { kind: "mp", ref_id: MP_XL, low: 20, target: 300 });
    let mut w = world();
    w.me.gold = 5000;
    w.bag.insert(41, Slot { ref_id: HP_L, qty: 60, ..Default::default() });
    w.bag.insert(42, Slot { ref_id: MP_L, qty: 60, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.sells(VENDOR, &[(0, 0, HP_L, 10, 1000, 1000, 0x08EC), (0, 1, MP_L, 10, 1000, 1000, 0x10EC), (0, 2, CURE, 100, 1000, 1000, 0x096C)]);
    sim.run(200);
    let mut gold = 5000u64;
    for (_, _, slot, q) in buys(&sim) {
        let price = if slot == 2 { 100 } else { 10 };
        assert!(q as u64 * price <= gold / 2, "{:?}", buys(&sim));
        gold -= q as u64 * price;
    }
    assert!(sim.w.me.gold > 0);
}

/// Finding 3 and the end below 1000 gold: a leveler with 900 gold wants nothing there, leaves, and
/// it is not for want of gold.
#[test]
fn a_leveler_below_1000_gold_wants_nothing() {
    let mut w = world();
    w.me.gold = 900;
    let mut sim = Sim::new(no_hp(w), cure_only(true, CURE));
    sim.sells(VENDOR, &[(0, 0, CURE, 100, 1000, 1000, 0x096C)]);
    assert_eq!(sim.run(60), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(sim.sent.is_empty(), "{:?}", sim.sent);
    // At 1000 it buys.
    let mut w = world();
    w.me.gold = 1000;
    let mut sim = Sim::new(no_hp(w), cure_only(true, CURE));
    sim.sells(VENDOR, &[(0, 0, CURE, 100, 1000, 1000, 0x096C)]);
    sim.run(200);
    assert_eq!(buys(&sim).first().map(|x| x.3), Some(5));
}

/// Finding 5: two armour pieces: bought, worn, the first old piece sold, then the second bought.
#[test]
fn the_replaced_piece_is_sold_back_before_the_next_purchase() {
    const CHEST_OLD: u32 = 900_301;
    const CHEST_NEW: u32 = 900_302;
    const HELM_OLD: u32 = 900_303;
    const HELM_NEW: u32 = 900_304;
    let mut w = world();
    w.bag.insert(1, Slot { ref_id: CHEST_OLD, qty: 1, ..Default::default() });
    w.bag.insert(0, Slot { ref_id: HELM_OLD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    for (id, part, name) in [(CHEST_OLD, 3, "chest 1"), (CHEST_NEW, 3, "chest 8"), (HELM_OLD, 1, "helm 1"), (HELM_NEW, 1, "helm 8")] {
        sim.r.local.items.insert(id, gear(1, part, name, &format!("ITEM_CH_M_CLOTHES_{id}"), 1));
    }
    sim.sells(ARMOR, &[(0, 0, CHEST_NEW, 1000, 1, 1, 0x2C | (1 << 7) | (3 << 11)), (0, 1, HELM_NEW, 1000, 1, 1, 0x2C | (1 << 7) | (1 << 11))]);
    sim.round.gear = nix_native::town_gear::GearShopping {
        buys: vec![GearBuy { role: "armor", ref_id: CHEST_NEW, socket: 1, price: 1000, level: 8, fill: false }, GearBuy { role: "armor", ref_id: HELM_NEW, socket: 0, price: 1000, level: 8, fill: false }],
        reserve: 0,
        sell_old: true,
    };
    sim.run(200);
    let steps: Vec<u8> = sim.sent.iter().filter(|(_, (op, _))| *op == 0x706D).map(|(_, (_, p))| p[0]).collect();
    assert_eq!(steps, vec![8, 0, 9, 8, 0, 9], "{:?}", sim.sent);
    assert!(!sim.w.bag.values().any(|s| s.ref_id == CHEST_OLD || s.ref_id == HELM_OLD));
}

/// Finding 6: a reset that lands the character in another town: the visit goes on there.
#[test]
fn a_reset_into_another_town_goes_on_there() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.legs = Legs::Ignore;
    sim.run(5);
    // Now in Hotan, with its potion merchant in view.
    let at = |x: f32, z: f32| Pos { region: 23687, x, y: 243.0, z };
    sim.w.me.pos = at(1138.0, 153.0);
    sim.w.combat.resets += 1;
    sim.w.ents.insert(HOTAN_VENDOR, Entity { ref_id: 2074, kind: Kind::Npc, pos: at(832.16, 1093.64), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    sim.caps.insert(HOTAN_VENDOR, 1);
    sim.sells(HOTAN_VENDOR, &[(0, 3, HP_XL, 100, 1000, 1000, 0x08EC)]);
    sim.legs = Legs::Jump;
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(buys(&sim).iter().map(|b| b.0).collect::<Vec<_>>(), vec![HOTAN_VENDOR], "{:?}", sim.log);
    assert_eq!(count_of(&sim, HP_XL), 300);
}

/// Finding 8: an NPC in range but not in view is waited for 15 s.
#[test]
fn an_npc_not_in_view_is_waited_for_fifteen_seconds() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    w.ents.remove(&VENDOR);
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    let mut arrived = None;
    while !sim.round.left_undone().contains(&"vendor") && sim.elapsed() < 100.0 {
        sim.tick(300);
        if arrived.is_none() && sim.w.me.pos.dist(&npc_at("vendor").2).is_some_and(|d| d <= 190.0) {
            arrived = Some(sim.elapsed());
        }
    }
    let waited = sim.elapsed() - arrived.expect("arrived");
    assert!((14.5..=16.5).contains(&waited), "{waited}");
}

/// s1: a refused purchase is tried three times in all, then given up.
#[test]
fn a_refused_purchase_is_tried_three_times() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.refuse_buy = true;
    assert!(matches!(sim.run(200), Some(VisitEnd::Stay { .. })), "{:?}", sim.log);
    assert_eq!(buys(&sim).len(), 3, "{:?}", sim.sent);
}

/// s2: another NPC's window open when the visit starts is closed first.
#[test]
fn a_window_left_open_is_closed_first() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    w.target = Some(SMITH);
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.run(200);
    assert_eq!(sim.sent.first().map(|x| x.1.clone()), Some(cmd::npc_close(SMITH)), "{:?}", sim.sent);
    assert_eq!(count_of(&sim, HP_XL), 300);
    // Nothing to do: closed, then it leaves.
    let mut w = world();
    w.target = Some(SMITH);
    let mut sim = Sim::new(w, settings());
    assert_eq!(sim.run(30), Some(VisitEnd::Leave { poor: false }));
    assert_eq!(sim.sent.iter().map(|x| x.1.clone()).collect::<Vec<_>>(), vec![cmd::npc_close(SMITH)]);
}

/// s3: after 0x3369 with the window open (the world still names the target), the NPC is selected
/// again before it is opened.
#[test]
fn after_a_reset_the_npc_is_selected_again_before_it_is_opened() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.silent_open.insert(VENDOR);
    while !sim.ops().contains(&0x7338) {
        sim.tick(300);
    }
    sim.w.combat.resets += 1;
    assert_eq!(sim.w.target, Some(VENDOR));
    sim.silent_open.clear();
    let from = sim.sent.len();
    sim.run(200);
    let after: Vec<u16> = sim.sent[from..].iter().map(|x| x.1 .0).filter(|op| *op == 0x745A || *op == 0x7338).collect();
    assert_eq!(after.first(), Some(&0x745A), "{:?}", sim.sent);
    assert_eq!(count_of(&sim, HP_XL), 300);
}

/// s3, the warehouse: one still open from before the reset is listed again before it is opened.
#[test]
fn after_a_reset_a_stale_warehouse_is_listed_again() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    sim.storage_opens = false;
    while !sim.sent.iter().any(|(_, f)| *f == cmd::npc_action(STORAGE, 4)) {
        sim.tick(300);
    }
    // The warehouse was open, then a reset: the world keeps target and storage.
    sim.w.storage.as_mut().unwrap().open = true;
    sim.w.combat.resets += 1;
    sim.storage_opens = true;
    // The new list never comes: the stale warehouse is not opened.
    sim.silent_open.insert(STORAGE);
    let from = sim.sent.len();
    sim.run(200);
    let after: Vec<Frame> = sim.sent[from..].iter().map(|x| x.1.clone()).filter(|f| f.0 == 0x745A || f.0 == 0x72C3 || f.0 == 0x7338).collect();
    assert_eq!(after.first().map(|f| f.0), Some(0x745A), "{after:?}");
    assert!(after.contains(&cmd::storage_list(STORAGE)), "{after:?}");
    assert!(!after.contains(&cmd::npc_action(STORAGE, 4)), "{after:?}");
    assert!(sim.round.left_undone().contains(&"storage"));
}

/// s5: a piece taken off in this visit is not put on again, whatever its stats then.
#[test]
fn a_piece_taken_off_is_not_put_on_again() {
    const A: u32 = 900_401;
    const B: u32 = 900_402;
    let mut r = refs();
    for (id, lo) in [(A, 10.0), (B, 20.0)] {
        r.local.items.insert(id, gear(6, 2, "sword", "ITEM_CH_SWORD_X", 8));
        let i = r.local.items.get_mut(&id).unwrap();
        for (k, v) in [("varianceIntMin240", lo), ("varianceIntMax244", lo), ("varianceIntMin248", lo), ("varianceIntMax24c", lo), ("varianceFloatPerPlus250", 0.0), ("varianceIntMin254", 0.0), ("varianceIntMax258", 0.0), ("varianceIntMin25c", 0.0), ("varianceIntMax260", 0.0), ("varianceFloatPerPlus264", 0.0)] {
            i.fields.set_stat(k, v);
        }
        i.fields.country = Some(0);
        i.fields.req_gender = Some(2);
    }
    let mut s = settings();
    s.auto_equip = true;
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: A, qty: 1, durability: Some(30), ..Default::default() });
    w.bag.insert(20, Slot { ref_id: B, qty: 1, durability: Some(30), ..Default::default() });
    let mut sim = Sim::new(w, s);
    // The old sword cannot be sold back: it stays in the bag.
    r.local.items.get_mut(&A).unwrap().fields.can_sell = Some(0);
    sim.r = r;
    while sim.count(&cmd::move_item(20, 6)) == 0 && sim.elapsed() < 60.0 {
        sim.tick(300);
    }
    // The taken-off sword turns out better (the references changed): still not put on again.
    for k in ["varianceIntMin240", "varianceIntMax244", "varianceIntMin248", "varianceIntMax24c"] {
        sim.r.local.items.get_mut(&A).unwrap().fields.set_stat(k, 100.0);
    }
    sim.run(600);
    let moves = sim.sent.iter().filter(|(_, (op, p))| *op == 0x706D && p[0] == 0).count();
    assert_eq!(moves, 1, "{:?}", sim.sent);
    assert!(sim.round.ended().is_some());
}

/// s7: the configured cure (59) is not sold, the universal pill (58) is: 58 is bought.
#[test]
fn the_universal_pill_stands_in_for_the_cure() {
    let mut sim = Sim::new(no_hp(world()), cure_only(false, CURE_59));
    sim.sells(VENDOR, &[(0, 0, CURE, 100, 1000, 1000, 0x096C)]);
    // Until the pills are in the bag (judging them afterwards at the warehouse asks the loot rules).
    while count_of(&sim, CURE) < 300 && sim.elapsed() < 200.0 {
        sim.tick(300);
    }
    assert_eq!(buys(&sim), vec![(VENDOR, 0, 0, 300)], "{:?}", sim.log);
}

/// s8: with the warehouse full, no pet item is moved to the bag first; with room it is moved and
/// stored.
#[test]
fn a_full_warehouse_leaves_pet_loot_in_the_pet() {
    let run = |room: u8| {
        let mut sim = Sim::new(world(), settings());
        sim.acts.insert(MOON, ("yes".into(), "store".into()));
        sim.pet(5, &[(0, MOON, 1)]);
        sim.room = room;
        let end = sim.run(200);
        (end, sim)
    };
    let (end, sim) = run(0);
    assert_eq!(end, Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && p[0] == 0x1A)), "{:?}", sim.sent);
    assert_eq!(sim.w.pets[&PET].bag.len(), 1);
    let (_, sim) = run(10);
    assert!(sim.sent.iter().any(|(_, (op, p))| *op == 0x706D && p[0] == 0x1A), "{:?}", sim.sent);
    assert!(sim.sent.iter().any(|(_, (op, p))| *op == 0x706D && p[0] == 2), "{:?}", sim.sent);
}

/// s9: a piece one durability point short is repaired.
#[test]
fn one_point_short_is_repaired() {
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(59), ..Default::default() });
    let mut sim = Sim::new(w, settings());
    let s = sim.r.local.items.get_mut(&SWORD_8).unwrap();
    s.fields.can_repair = true;
    s.fields.variance_int_min = Some(60);
    s.fields.variance_int_max = Some(60);
    sim.run(200);
    assert_eq!(sim.ops().iter().filter(|o| **o == 0x746F).count(), 1, "{:?}", sim.sent);
}

/// What leveling buys is never sold, stored or swapped off; sockets it still buys for are left alone.
#[test]
fn leveling_purchases_are_left_alone() {
    let mut r = refs();
    stat_sword(&mut r, SWORD_8);
    let mut s = settings();
    s.auto_equip = true;
    // A carried SWORD_8 that leveling will wear (in socket 7, at the armour merchant, after the smith
    // and the warehouse): with bag selling on it is not sold, with store levels not stored, and it is
    // not put on as the better sword.
    for (sell_bag, store) in [(true, false), (false, true)] {
        let mut s1 = s.clone();
        s1.sell_bag = sell_bag;
        s1.store_levels = if store { vec![(1, 99)] } else { vec![] };
        let mut w = world();
        w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), ..Default::default() });
        w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
        let mut sim = Sim::new(w, s1);
        sim.r = r.clone_items();
        sim.round.gear.buys = vec![GearBuy { role: "armor", ref_id: SWORD_8, socket: 7, price: 1, level: 8, fill: false }];
        sim.run(200);
        assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && matches!(p[0], 2 | 9) && p[1] == 20)), "{:?}", sim.sent);
        assert_eq!(sim.count(&cmd::move_item(20, 6)), 0, "{:?}", sim.sent);
    }
    // A socket leveling still buys for: the better carried sword is not put on there.
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), ..Default::default() });
    w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
    let mut s2 = s.clone();
    s2.sell_bag = false;
    s2.store_levels = vec![];
    let mut sim = Sim::new(w, s2);
    sim.r = r.clone_items();
    // Bought later in the visit (the grocer comes after the smith) and sold there.
    sim.round.gear.buys = vec![GearBuy { role: "accessory", ref_id: SWORD_1, socket: 6, price: 1, level: 8, fill: false }];
    sim.sells(GROCER, &[(0, 0, SWORD_1, 1, 1, 1, 0x2C | (6 << 7) | (2 << 11))]);
    sim.run(200);
    assert_eq!(sim.count(&cmd::move_item(20, 6)), 0, "{:?}", sim.sent);
    assert_eq!(sim.w.bag[&6].ref_id, SWORD_1, "{:?}", sim.sent);
}

/// Kept pieces in auto-equip: a carried kept piece is not put on, a worn kept one not taken off.
#[test]
fn kept_pieces_are_not_swapped() {
    let mut r = refs();
    stat_sword(&mut r, SWORD_8);
    let mut s = settings();
    s.auto_equip = true;
    for keep_worn in [false, true] {
        let mut w = world();
        w.bag.insert(6, Slot { ref_id: if keep_worn { SWORD_8 } else { PLAIN_SWORD }, qty: 1, durability: Some(30), ..Default::default() });
        w.bag.insert(20, Slot { ref_id: if keep_worn { PLAIN_SWORD } else { SWORD_8 }, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
        let mut r2 = r.clone_items();
        stat_sword(&mut r2, PLAIN_SWORD);
        let mut sim = Sim::new(w, s.clone());
        sim.r = r2;
        // The kept item is SWORD_8, by a keep rule.
        sim.acts.insert(SWORD_8, ("yes".into(), "keep".into()));
        sim.run(120);
        assert_eq!(sim.count(&cmd::move_item(20, 6)), 0, "keep worn {keep_worn}: {:?}", sim.sent);
    }
}

/// Leveling's sell-back: only plain gear, `can_sell` not 0, rarity 0 or unknown.
#[test]
fn leveling_sells_back_only_plain_sellable_common_gear() {
    let run = |f: &dyn Fn(&mut ItemRef)| {
        let mut w = world();
        w.bag.insert(6, Slot { ref_id: SWORD_1, qty: 1, ..Default::default() });
        let mut sim = Sim::new(w, settings());
        f(sim.r.local.items.get_mut(&SWORD_1).unwrap());
        smith_sells_sword_8(&mut sim);
        sim.round.gear = nix_native::town_gear::GearShopping { buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }], reserve: 0, sell_old: true };
        sim.run(200);
        sim.sent.iter().any(|(_, (op, p))| *op == 0x706D && p[0] == 9)
    };
    assert!(run(&|_| {}));
    assert!(!run(&|i| i.fields.rarity = Some(1)), "rarity 1");
    assert!(run(&|i| i.fields.rarity = None), "rarity unknown");
    assert!(!run(&|i| i.codename = "ITEM_ETC_SWORD".into()), "not plain gear");
    assert!(!run(&|i| i.fields.can_sell = Some(0)), "can_sell 0");
}

/// Auto-equip's sell-back: a sealed old piece is not sold back (may_sell_back), it stays in the bag.
#[test]
fn auto_equip_sells_back_only_what_may_be_sold() {
    let mut r = refs();
    stat_sword(&mut r, SWORD_8);
    r.local.items.get_mut(&SWORD_8).unwrap().codename = "ITEM_CH_SWORD_02_A_RARE".into();
    let mut s = settings();
    s.auto_equip = true;
    s.store_sox = false;
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), ..Default::default() });
    w.bag.insert(20, Slot { ref_id: SWORD_8, qty: 1, durability: Some(30), variance: 31 << 20, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.r = r;
    sim.run(120);
    assert_eq!(sim.count(&cmd::move_item(20, 6)), 1);
    assert!(sim.sent.iter().all(|(_, (op, p))| !(*op == 0x706D && p[0] == 9)), "{:?}", sim.sent);
    assert!(sim.w.bag.contains_key(&20));
}

/// Offers not for gold are not for us.
#[test]
fn offers_not_for_gold_are_not_bought() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.not_gold.insert(HP_XL);
    hp_shop(&mut sim);
    assert!(matches!(sim.run(200), Some(VisitEnd::Stay { .. })), "{:?}", sim.log);
    assert!(buys(&sim).is_empty(), "{:?}", sim.sent);
}

/// The purchase limit caps one purchase; a u16 caps it too.
#[test]
fn purchase_limit_and_u16() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.sells(VENDOR, &[(0, 3, HP_XL, 100, 1000, 100, 0x08EC)]);
    sim.run(200);
    assert_eq!(buys(&sim).iter().map(|b| b.3).collect::<Vec<_>>(), vec![100, 100, 90]);
    // A huge target, stacks of 100000, no limit: 65535 at most.
    let mut s = settings();
    s.supplies[0].target = 200_000;
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, s);
    sim.sells(VENDOR, &[(0, 3, HP_XL, 1, 100_000, 0, 0x08EC)]);
    sim.run(30);
    assert_eq!(buys(&sim).first().map(|b| b.3), Some(u16::MAX));
}

/// No free bag slot for leveling's gear: given up, not bought.
#[test]
fn no_free_slot_no_gear() {
    let mut sim = Sim::new(world(), settings());
    sim.fill_bag();
    smith_sells_sword_8(&mut sim);
    sim.round.gear = nix_native::town_gear::GearShopping { buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }], reserve: 0, sell_old: false };
    assert_eq!(sim.run(120), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(buys(&sim).is_empty(), "{:?}", sim.sent);
    assert!(sim.log.iter().any(|l| l.contains("no free bag slot")), "{:?}", sim.log);
}

/// Of several return scrolls on sale the cheapest is bought (5000, not 10000), whichever comes first.
#[test]
fn the_cheapest_return_scroll() {
    const SPECIAL: u32 = 900_500;
    for (cheap_slot, rows) in [(0u8, [(1u8, 0u8, RETURN, 5000u64), (1, 1, SPECIAL, 10000)]), (1, [(1, 0, SPECIAL, 10000), (1, 1, RETURN, 5000)])] {
        let mut w = world();
        w.bag.get_mut(&40).unwrap().qty = 4;
        let mut sim = Sim::new(w, settings());
        sim.r.local.items.insert(SPECIAL, item(0x09EC, "Special Return Scroll", "ITEM_ETC_SCROLL_RETURN_02", 50));
        let rows: Vec<_> = rows.iter().map(|(t, s, r, p)| (*t, *s, *r, *p, 50, 50, 0x09EC)).collect();
        sim.sells(GROCER, &rows);
        sim.run(200);
        assert_eq!(buys(&sim), vec![(GROCER, 1, cheap_slot, 6)]);
        assert_eq!(count_of(&sim, RETURN), 10);
    }
}

/// s1, late in the visit: a supply bought twice already, then refused, is still sent three times.
#[test]
fn a_late_refused_purchase_is_tried_three_times_too() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    // At most 100 a purchase: three purchases to fill up.
    sim.sells(VENDOR, &[(0, 3, HP_XL, 100, 1000, 100, 0x08EC)]);
    while buys(&sim).len() < 2 && sim.elapsed() < 200.0 {
        sim.tick(300);
    }
    sim.refuse_buy = true;
    assert!(matches!(sim.run(200), Some(VisitEnd::Leave { .. } | VisitEnd::Stay { .. })), "{:?}", sim.log);
    assert_eq!(buys(&sim).len(), 5, "two that worked, three refused: {:?}", buys(&sim));
    assert_eq!(count_of(&sim, HP_XL), 210);
}

/// Given up in one town, tried again in the town the visit goes on in.
#[test]
fn what_was_given_up_in_one_town_is_tried_in_the_next() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    // Jangan's merchant sells no hp: given up there.
    sim.sells(VENDOR, &[]);
    while !sim.log.iter().any(|l| l.contains("sells no hp")) && sim.elapsed() < 200.0 {
        sim.tick(300);
    }
    assert!(sim.round.ended().is_none(), "{:?}", sim.log);
    // A reset lands it in Hotan, whose merchant sells them.
    let at = |x: f32, z: f32| Pos { region: 23687, x, y: 243.0, z };
    sim.w.me.pos = at(1138.0, 153.0);
    sim.w.combat.resets += 1;
    sim.w.ents.insert(HOTAN_VENDOR, Entity { ref_id: 2074, kind: Kind::Npc, pos: at(832.16, 1093.64), name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    sim.caps.insert(HOTAN_VENDOR, 1);
    sim.sells(HOTAN_VENDOR, &[(0, 3, HP_XL, 100, 1000, 1000, 0x08EC)]);
    assert_eq!(sim.run(200), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert_eq!(buys(&sim), vec![(HOTAN_VENDOR, 0, 3, 290)]);
}

/// Leveling counts potions of a kind whatever their size.
#[test]
fn leveling_counts_by_kind() {
    let mut s = settings();
    s.leveling = true;
    let mut w = world();
    w.bag.insert(41, Slot { ref_id: HP_L, qty: 200, ..Default::default() });
    w.bag.insert(42, Slot { ref_id: HP_S, qty: 100, ..Default::default() });
    let mut sim = Sim::new(w, s.clone());
    hp_shop(&mut sim);
    assert_eq!(sim.run(60), Some(VisitEnd::Leave { poor: false }));
    assert!(sim.sent.is_empty(), "{:?}", sim.sent);
    // 200 Large and 50 small: 250 of the kind, so 50 X-Large are bought to reach 300.
    let mut w = world();
    w.bag.insert(41, Slot { ref_id: HP_L, qty: 200, ..Default::default() });
    w.bag.insert(42, Slot { ref_id: HP_S, qty: 50, ..Default::default() });
    let mut sim = Sim::new(w, s);
    hp_shop(&mut sim);
    sim.run(200);
    assert_eq!(buys(&sim), vec![(VENDOR, 0, 3, 50)], "{:?}", sim.log);
}

/// `low` at equality is low: it stays; one above is not.
#[test]
fn low_at_equality_stays() {
    for (have, stays) in [(20, true), (21, false)] {
        let mut w = world();
        w.bag.get_mut(&41).unwrap().qty = have;
        let mut sim = Sim::new(w, settings());
        sim.legs = Legs::Ignore;
        let end = sim.run(300);
        assert_eq!(matches!(end, Some(VisitEnd::Stay { .. })), stays, "{have}: {end:?}");
    }
}

/// What sets `poor`: only potions short for want of gold, not scrolls.
#[test]
fn only_potions_short_of_gold_make_it_poor() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    w.bag.get_mut(&40).unwrap().qty = 4;
    w.me.gold = 100;
    let mut sim = Sim::new(w, settings());
    sim.round.hunt_when_poor = true;
    // The merchant sells no hp (not gold), the grocer's scrolls cost too much.
    sim.sells(VENDOR, &[]);
    sim.sells(GROCER, &[(1, 0, RETURN, 300, 50, 50, 0x09EC)]);
    assert!(matches!(sim.run(300), Some(VisitEnd::Stay { .. })), "{:?}", sim.log);
    assert!(sim.log.iter().any(|l| l.contains("not enough gold for return scrolls")), "{:?}", sim.log);
}

/// A refusal seen on an old catalogue before this opening is no refusal of it.
#[test]
fn an_old_error_is_not_a_refusal() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    w.apply(11, format!(r#"{{"version":1,"npc":{VENDOR},"name":"x","tabs":[],"offers":[],"error":"old"}}"#).as_bytes(), &refs());
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    // The catalogue comes a second after the opening.
    sim.silent_open.insert(VENDOR);
    let mut opened = None;
    while sim.round.ended().is_none() && sim.elapsed() < 200.0 {
        if let Some((0x7338, _)) = sim.tick(300) {
            opened.get_or_insert(sim.elapsed());
        }
        if opened.is_some_and(|t| sim.elapsed() - t >= 1.0) && sim.silent_open.remove(&VENDOR) {
            let offers = sim.shops[&VENDOR].join(",");
            sim.w.apply(11, format!(r#"{{"version":1,"npc":{VENDOR},"name":"x","tabs":[],"offers":[{offers}]}}"#).as_bytes(), &refs());
        }
    }
    assert_eq!(count_of(&sim, HP_XL), 300, "{:?}", sim.log);
}

/// A catalogue naming another NPC does not open this one.
#[test]
fn a_catalogue_of_another_npc_does_not_count() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.catalogue_npc.insert(VENDOR, SMITH);
    sim.run(200);
    assert!(buys(&sim).is_empty(), "{:?}", sim.sent);
    assert!(sim.round.left_undone().contains(&"vendor"));
}

/// The capability: a merchant without bit 1, a smith without bit 8, are left unopened.
#[test]
fn capabilities_are_checked() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.caps.insert(VENDOR, 0x800);
    sim.run(200);
    assert!(!sim.ops().contains(&0x7338) && sim.round.left_undone().contains(&"vendor"), "{:?}", sim.sent);
    let mut sim = Sim::new(world(), settings());
    smith_sells_sword_8(&mut sim);
    sim.caps.insert(SMITH, 1);
    sim.round.gear = nix_native::town_gear::GearShopping { buys: vec![GearBuy { role: "smith", ref_id: SWORD_8, socket: 6, price: 3500, level: 8, fill: false }], reserve: 0, sell_old: false };
    sim.run(200);
    assert!(!sim.ops().contains(&0x7338) && sim.round.left_undone().contains(&"smith"), "{:?}", sim.sent);
}

/// A done NPC is visited again when new business comes up there.
#[test]
fn new_business_brings_it_back() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    let mut drunk = false;
    while sim.round.ended().is_none() && sim.elapsed() < 300.0 {
        if let Some(f) = sim.tick(300) {
            if f == cmd::npc_close(VENDOR) && !drunk {
                drunk = true;
                sim.w.bag.get_mut(&41).unwrap().qty = 10;
            }
        }
    }
    assert_eq!(buys(&sim).len(), 2, "{:?}", sim.sent);
    assert_eq!(count_of(&sim, HP_XL), 300);
}

/// A lost select is sent again no faster than a second apart, and the NPC is left at 15 s.
#[test]
fn selects_are_not_flooded() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.silent_select.insert(VENDOR);
    sim.run(100);
    let at: Vec<f32> = sim.sent.iter().filter(|(_, (op, _))| *op == 0x745A).map(|(t, _)| *t).collect();
    assert!(at.len() >= 2 && at.windows(2).all(|p| p[1] - p[0] >= 0.99), "{at:?}");
    assert!(*at.last().unwrap() - at[0] <= 15.5);
    assert!(sim.round.left_undone().contains(&"vendor"));
}

/// The bag rows of a purchase may come after its answer: it is not bought again.
#[test]
fn an_effect_that_comes_late_is_not_bought_again() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.rows_delay = Some(Duration::from_millis(1000));
    sim.run(200);
    assert_eq!(buys(&sim).len(), 1, "{:?}", sim.sent);
    assert_eq!(count_of(&sim, HP_XL), 300);
}

/// The window lost while a purchase is under way: not sent again; the answer still counts.
#[test]
fn a_target_lost_with_a_command_under_way() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.answer_delay = Some(Duration::from_secs(2));
    while buys(&sim).is_empty() {
        sim.tick(300);
    }
    sim.w.apply(0xB4B3, &[1], &refs());
    sim.run(200);
    assert_eq!(buys(&sim).len(), 1, "{:?}", sim.sent);
    assert_eq!(count_of(&sim, HP_XL), 300);
}

/// Working range: from 185 it does not walk, from 200 it does.
#[test]
fn work_starts_within_190() {
    for (d, walks) in [(185.0, false), (200.0, true)] {
        let mut w = world();
        w.bag.get_mut(&41).unwrap().qty = 10;
        let v = npc_at("vendor").2;
        w.me.pos = jangan(v.x - d, v.z);
        let mut sim = Sim::new(w, settings());
        hp_shop(&mut sim);
        sim.run(100);
        assert_eq!(sim.ops().contains(&0x0009), walks, "{d}");
        assert_eq!(count_of(&sim, HP_XL), 300);
    }
}

/// A window that keeps closing is reopened a few times, then the NPC is left.
#[test]
fn a_window_that_keeps_closing_is_left() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    sim.silent_open.insert(VENDOR);
    while sim.round.ended().is_none() && sim.elapsed() < 300.0 {
        if let Some((0x7338, _)) = sim.tick(300) {
            sim.w.apply(0xB4B3, &[1], &refs());
        }
    }
    let selects = sim.ops().iter().filter(|o| **o == 0x745A).count();
    assert!((2..=6).contains(&selects), "{selects}");
    assert!(sim.round.left_undone().contains(&"vendor"));
}

/// The profile's saved stand point: used when it is this NPC's and near it, not another NPC's.
#[test]
fn saved_stand_points_belong_to_their_npc() {
    let p = jangan(1500.0, 1400.0);
    for (r, used) in [(2005u32, true), (2003, false)] {
        let mut s = settings();
        s.saved_stands.insert("vendor".into(), (r, p));
        let mut w = world();
        w.bag.get_mut(&41).unwrap().qty = 10;
        let mut sim = Sim::new(w, s);
        sim.legs = Legs::Ignore;
        sim.tick(300);
        let first = sim.last_move().unwrap();
        assert_eq!(first.dist(&p).unwrap() < 1.0, used, "{r}: {first:?}");
    }
}

/// A worn piece whose maximum durability is 0 or unknown is not sent for repair.
#[test]
fn no_repair_without_a_maximum() {
    for max in [Some(0), None] {
        let mut w = world();
        w.bag.insert(1, Slot { ref_id: MOON, qty: 1, durability: Some(5), ..Default::default() });
        let mut sim = Sim::new(w, settings());
        let i = sim.r.local.items.get_mut(&MOON).unwrap();
        i.fields.can_repair = true;
        i.fields.variance_int_min = max;
        i.fields.variance_int_max = max;
        assert_eq!(sim.run(60), Some(VisitEnd::Leave { poor: false }));
        assert!(sim.sent.is_empty(), "{max:?}: {:?}", sim.sent);
    }
}

/// The last close names the NPC that was selected.
#[test]
fn the_close_names_the_selected_npc() {
    let mut w = world();
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.run(200);
    let closes: Vec<Frame> = sim.sent.iter().filter(|(_, (op, _))| *op == 0x74B3).map(|x| x.1.clone()).collect();
    assert!(!closes.is_empty() && closes.iter().all(|f| *f == cmd::npc_close(VENDOR)), "{closes:?}");
}

// ───────────── gold storage takes items (exchange.rs, GoldSettings.items) ─────────────

/// Kept back for the gold storage character: the tradeable Moon pieces stay in the bag (handed
/// over at the end of the round), the CanTrade 0 one is stored as before, pet loot for the
/// storage character comes into the bag only while a slot per supply (and one more) stays free,
/// and the potions are bought as before.
#[test]
fn kept_back_for_the_storage_character_the_rest_as_before() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: MOON_BOUND, qty: 1, ..Default::default() });
    w.bag.get_mut(&41).unwrap().qty = 10;
    let mut sim = Sim::new(w, settings());
    hp_shop(&mut sim);
    sim.fill_bag();
    for k in 30..34 {
        sim.w.bag.remove(&k);
    }
    sim.pet(5, &[(0, MOON, 1), (1, MOON, 1), (2, MOON, 1), (3, MOON, 1)]);
    sim.round.to_keeper = true;
    assert_eq!(sim.run(300), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    // Only the bound piece went to the warehouse.
    let stored: Vec<u8> = sim.sent.iter().filter(|(_, (op, p))| *op == 0x7034 || (*op == 0x706D && p[0] == 2)).map(|(_, (_, p))| p[1]).collect();
    assert_eq!(stored, vec![21], "{:?}", sim.sent);
    // Five slots free once the bound piece is stored, one supply: two stay free, three pet pieces
    // come over, one stays in the pet.
    let pulls = sim.sent.iter().filter(|(_, (op, p))| *op == 0x706D && p[0] == 0x1A).count();
    assert_eq!(pulls, 3, "{:?}", sim.sent);
    assert_eq!(sim.w.pets[&PET].bag.len(), 1);
    assert_eq!(nix_native::town::free_bag_slots(&sim.w), 2);
    assert_eq!(nix_native::town::count(&sim.w, HP_XL), 300, "the potions as before: {:?}", sim.log);
    let c = Ctx { w: &sim.w, refs: &sim.r, nav: None, s: &sim.s, rules: ItemRules { settings: &sim.s, by_item: &sim.acts }, now: sim.t };
    let mut kept: Vec<u8> = sim.round.for_keeper(&c).iter().map(|h| h.slot).collect();
    kept.sort();
    assert_eq!(kept.len(), 4, "{kept:?}");
    assert_eq!(kept[0], 20);
    assert_eq!(sim.round.pet_loot_held(&c).len(), 3);
}

/// The same round without the storage character: the Moon pieces go to the warehouse.
#[test]
fn without_the_storage_character_the_warehouse_takes_them() {
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: MOON, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: MOON_BOUND, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, settings());
    assert_eq!(sim.run(300), Some(VisitEnd::Leave { poor: false }), "{:?}", sim.log);
    assert!(!sim.w.bag.contains_key(&20) && !sim.w.bag.contains_key(&21), "{:?}", sim.sent);
}

// ───────────── the buff weapon cycle's weapon is kept ─────────────

/// A plain sword worn, the given bag slots hold plain rods; the buffs need a Cleric rod (kind 15).
fn rod_sim(rods: &[u8], buffs: bool, tune: &dyn Fn(&mut TownSettings)) -> Sim {
    let mut s = settings();
    s.sell_bag = true;
    s.buff_weapons = if buffs { vec![vec![15]] } else { vec![] };
    tune(&mut s);
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    for k in rods {
        w.bag.insert(*k, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    }
    let mut sim = Sim::new(w, s);
    assert!(sim.run(200).is_some(), "the visit did not end: {:?}", sim.log);
    sim
}

fn stored_slot(sim: &Sim, slot: u8) -> bool {
    sim.sent.iter().any(|(_, (op, p))| *op == 0x706D && p[0] == 2 && p[1] == slot)
}

/// A plain rod a buff needs is not sold; with no buff needing it, it is sold as before.
#[test]
fn the_buff_weapon_is_not_sold() {
    data_dirs();
    let sim = rod_sim(&[20], true, &|_| {});
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 0, "{:?}", sim.sent);
    assert_eq!(sim.w.bag[&20].ref_id, ROD, "the rod is still in the bag");
    assert!(sim.log.iter().filter(|l| l.contains("keeping Cleric rod for the buff weapon cycle")).count() == 1, "{:?}", sim.log);
    let sim = rod_sim(&[20], false, &|_| {});
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 1, "{:?}", sim.sent);
}

/// Only the rod the cycle would wear is kept; another one is sold.
#[test]
fn only_the_picked_buff_weapon_is_kept() {
    data_dirs();
    let sim = rod_sim(&[20, 21], true, &|_| {});
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 0, "{:?}", sim.sent);
    assert_eq!(sim.count(&cmd::shop_sell(21, 1, SMITH)), 1, "{:?}", sim.sent);
}

/// The worn weapon already casts the buff: nothing is kept for the cycle.
#[test]
fn a_rod_is_sold_when_the_worn_weapon_fits_the_buff() {
    data_dirs();
    let mut s = settings();
    s.sell_bag = true;
    s.buff_weapons = vec![vec![15]];
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    w.bag.insert(20, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, s);
    assert!(sim.run(200).is_some(), "{:?}", sim.log);
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 1, "{:?}", sim.sent);
}

/// The warehouse does not take it either (a level range that would store it).
#[test]
fn the_buff_weapon_is_not_stored() {
    data_dirs();
    let sim = rod_sim(&[20], true, &|s| {
        s.sell_bag = false;
        s.store_levels = vec![(1, 5)];
    });
    assert!(!stored_slot(&sim, 20), "{:?}", sim.sent);
    let sim = rod_sim(&[20], false, &|s| {
        s.sell_bag = false;
        s.store_levels = vec![(1, 5)];
    });
    assert!(stored_slot(&sim, 20), "{:?}", sim.sent);
}

/// An item rule the player set for this very item wins over the automatic keeping.
#[test]
fn an_explicit_item_rule_beats_the_buff_weapon_keeping() {
    data_dirs();
    let mut s = settings();
    s.sell_bag = true;
    s.buff_weapons = vec![vec![15]];
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    w.bag.insert(20, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, s);
    sim.acts.insert(ROD, ("id".into(), "sell".into()));
    assert!(sim.run(200).is_some(), "{:?}", sim.log);
    assert_eq!(sim.count(&cmd::shop_sell(20, 1, SMITH)), 1, "{:?}", sim.sent);
}

/// A rod an item rule stores (or sells) is not the kept one: the plain rod above it is, so a rod stays in the bag.
#[test]
fn the_kept_rod_is_one_no_item_rule_sends_away() {
    data_dirs();
    for act in ["store", "sell"] {
        let mut s = settings();
        s.sell_bag = true;
        s.buff_weapons = vec![vec![15]];
        let mut w = world();
        w.bag.insert(6, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
        w.bag.insert(20, Slot { ref_id: ROD, qty: 1, ..Default::default() });
        w.bag.insert(21, Slot { ref_id: ROD2, qty: 1, ..Default::default() });
        let mut sim = Sim::new(w, s);
        sim.acts.insert(ROD, ("id".into(), act.into()));
        assert!(sim.run(300).is_some(), "{:?}", sim.log);
        assert_eq!(sim.count(&cmd::shop_sell(21, 1, SMITH)), 0, "{act}: {:?}", sim.sent);
        assert_eq!(sim.w.bag[&21].ref_id, ROD2, "{act}: a rod must stay for the cycle");
    }
}

/// The storage character's own warehouse trip stores everything it carries but keeps one rod, and says so once.
#[test]
fn the_storage_character_keeps_one_rod_and_says_so() {
    data_dirs();
    let mut s = settings();
    s.buff_weapons = vec![vec![15]];
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    w.bag.insert(20, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, s);
    hp_shop(&mut sim);
    sim.round.only = Some("storage");
    sim.round.store_all = true;
    assert!(sim.run(300).is_some(), "{:?}", sim.log);
    assert!(sim.w.bag.contains_key(&20) && !sim.w.bag.contains_key(&21), "{:?}", sim.sent);
    assert_eq!(sim.log.iter().filter(|l| l.contains("keeping Cleric rod for the buff weapon cycle")).count(), 1, "{:?}", sim.log);
}

/// What is kept back for the storage character leaves the kept rod out.
#[test]
fn the_kept_rod_is_not_handed_to_the_storage_character() {
    data_dirs();
    let mut s = settings();
    s.buff_weapons = vec![vec![15]];
    s.store_levels = vec![(1, 5)];
    let mut w = world();
    w.bag.insert(6, Slot { ref_id: PLAIN_SWORD, qty: 1, ..Default::default() });
    w.bag.insert(20, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: ROD, qty: 1, ..Default::default() });
    let mut sim = Sim::new(w, s);
    hp_shop(&mut sim);
    sim.round.to_keeper = true;
    assert!(sim.run(300).is_some(), "{:?}", sim.log);
    let c = Ctx { w: &sim.w, refs: &sim.r, nav: None, s: &sim.s, rules: ItemRules { settings: &sim.s, by_item: &sim.acts }, now: sim.t };
    let kept: Vec<u8> = sim.round.for_keeper(&c).iter().map(|h| h.slot).collect();
    assert_eq!(kept, vec![21]);
}

/// The warehouse path says it kept the rod (a level range that would store it), once.
#[test]
fn the_warehouse_path_says_it_kept_the_rod() {
    data_dirs();
    let sim = rod_sim(&[20], true, &|s| {
        s.sell_bag = false;
        s.store_levels = vec![(1, 5)];
    });
    assert_eq!(sim.log.iter().filter(|l| l.contains("keeping Cleric rod for the buff weapon cycle")).count(), 1, "{:?}", sim.log);
}
