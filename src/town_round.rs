//! One visit to a town: the walk to each NPC with something to do, its shop or storage, the sales,
//! deposits, purchases and repairs there, and how the visit ends.
//!
//! The visit is a small state machine asked for one command at a time. What worked is never taken
//! from an answer (answers carry no request id, `World::answers` only counts): it is read from the
//! bag, the pet, the warehouse, the worn sockets and the durability. Its clock pauses while it is
//! not asked or the character is dead (a death, a teleport), and a reset or a new session
//! (teleport, revive, new entry into the world) drops the NPC's window: it is walked to, selected
//! and opened again, and a command whose outcome is unknown is not sent again.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use crate::{
    cmd::{self, Frame},
    equip::{self, PieceId},
    leveling::GearBuy,
    loot, loot_rules,
    town::{self, Ctx, ItemRules, Service, Supply, Town, LEVELING_POTION_GOLD},
    town_gear::{self, GearShopping},
    town_rules,
    walk::{Follower, Next, Step, Walk},
    wire::Pos,
    world::{Kind, Offer, SessionId, Shop, Slot},
};

/// The NPCs, in the order they are visited: sales first (they pay for the potions and free the bag
/// slots pet loot passes through), then the warehouse, potions, armour and the grocer.
const ORDER: [&str; 5] = ["smith", "storage", "vendor", "armor", "accessory"];
/// Work is done from this far on the ground (the server measures 300 in 3D; nixxane's margin).
const WORK_RANGE: f32 = 190.0;
/// Walking orders about a second apart (nixxane's: a flood is ignored).
const MOVE_EVERY: Duration = Duration::from_secs(1);
/// Nearer to the aim than ever before by this much is progress (jitter is not).
const PROGRESS: f32 = 3.0;
/// Without progress this long, another way (nixxane's 20 s).
const STAGE: Duration = Duration::from_secs(20);
/// Without progress this long in all, the NPC is left. The spec allows 45 to 90 s; a minute lets
/// three ways be tried (straight, sBot's trail, another stand point) for 20 s each.
const NO_PROGRESS: Duration = Duration::from_secs(60);
/// On the way this long, the NPC is left (nixxane's 2 minutes).
const WAY_MAX: Duration = Duration::from_secs(120);
/// No answer to a command, no selection, no window within this: the NPC is left (nixxane's 15 s).
const ANSWER_WAIT: Duration = Duration::from_secs(15);
/// A lost or refused select is sent again after this (a second or more between two).
const SELECT_AGAIN: Duration = Duration::from_secs(2);
/// A target the world named already before the select is taken as selected after this.
const SELECT_SETTLE: Duration = Duration::from_secs(1);
/// An opening without a catalogue or warehouse is asked again after this.
const OPEN_AGAIN: Duration = Duration::from_secs(5);
/// In range, the NPC is not in view for this long: left (nixxane's 15 s, as for a window).
const VIEW_WAIT: Duration = Duration::from_secs(15);
/// An answered command's effect may show this much later (a purchase: frame 12 and 0xB06D).
const EFFECT_WAIT: Duration = Duration::from_millis(1500);
/// An answered command whose effect did not show is sent this many times in all (spec: 2 to 5).
const TRIES: u32 = 3;
/// The window is closed; without a confirmation the walk goes on after this.
const CLOSE_WAIT: Duration = Duration::from_secs(3);
/// Repair all is asked again after this without the durability back, three times in all: 15 s, as
/// nixxane's JS waits (spec: 10 to 25 s). No gold is the usual reason; the visit never waits longer.
const REPAIR_AGAIN: Duration = Duration::from_secs(5);
const REPAIR_TRIES: u32 = 3;
/// Return scrolls kept (nixxane's: each recall mark and each trip uses one).
const RETURN_SCROLLS: u32 = 10;
const RETURN_TYPE: u32 = 0x09EC;
/// The cure (universal pill).
const CURE_REF: u32 = 58;
/// Ticks further apart than this mean the visit was not asked (dead, teleporting): its clock pauses.
const MAX_GAP: Duration = Duration::from_secs(2);
/// An NPC is visited at most this often in one visit (new business after it was done).
const VISITS: u32 = 2;
/// Re-selections after the window was lost, before the NPC is left.
const REOPENS: u32 = 3;

/// How a visit ended.
#[derive(Debug, Clone, PartialEq)]
pub enum VisitEnd {
    /// `poor`: potions are still low for want of gold.
    Leave { poor: bool },
    /// Something it needs cannot be had: it stays in town.
    Stay { why: String },
}

/// A visit under way.
#[derive(Default)]
pub struct Round {
    /// Leveling's purchases for this visit.
    pub gear: GearShopping,
    /// Pieces the game would not equip, for auto-equip (kept by the bot for the session).
    pub refused: HashSet<PieceId>,
    /// The storage character's own warehouse trip: only this NPC, by `keeper_stores`, no staying.
    pub only: Option<&'static str>,
    pub store_all: bool,
    /// The character may leave with potions still low when it lacks the gold for them (leveling: a new
    /// character starts with none and hunts for it).
    pub hunt_when_poor: bool,
    /// Gold storage takes items (GoldSettings.items; decided once per round, bot.rs): what the
    /// warehouse would get stays in the bag for the storage character (`for_keeper`).
    pub to_keeper: bool,
    pub keeper_decided: bool,
    /// Pet loot an earlier round took for the storage character, still in the bag (slot,
    /// reference, count): it counts as pet loot to be stored.
    pub held_for_keeper: Vec<(u8, u32, u32)>,
    /// References the game refused onto an exchange table as untradeable (0x3A) this session
    /// (kept by the bot): they follow the warehouse rule, not held back for the storage character.
    pub untradeable: HashSet<u32>,
    st: Option<State>,
    end: Option<VisitEnd>,
    undone: Vec<&'static str>,
    msg: String,
}

/// One thing to sell, store, buy, repair or wear; what is given up is not tried again this visit.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Thing {
    Sell(u8, u32),
    Store(u8, u32),
    PetMove(u8, u32),
    Supply(&'static str),
    Ammo(u32),
    Scrolls,
    Repair,
    Gear(u32, u8),
    Swap(PieceId),
    /// The warehouse is full.
    StorageFull,
}

/// Why a pet item was moved to the bag: it is then sold or stored by the pet's rule.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Purpose {
    Sell,
    Store,
}

/// What shows that a command worked.
#[derive(Debug, Clone)]
enum Effect {
    /// The bag slot no longer holds this (a sale, a deposit).
    Gone { slot: u8, ref_id: u32, qty: u32 },
    /// The pet's item is in the bag slot.
    Moved { dst: u8, ref_id: u32, purpose: Purpose },
    /// More of the item is carried.
    More { ref_id: u32, before: u32 },
    /// The socket holds the piece. `old`: what was there; `auto`: auto-equip's swap (no second try).
    Worn { socket: u8, piece: PieceId, old: Option<PieceId>, auto: bool },
    /// A worn piece's durability went up.
    Repaired { before: Vec<(u8, u32)> },
}

/// A command sent and not yet judged.
struct Pending {
    thing: Thing,
    effect: Effect,
    what: String,
    sent: Instant,
    answers: u64,
    refusals: u64,
    answered: Option<Instant>,
}

/// What to do next at an NPC.
enum Job {
    /// Business here, judged before the visit (no catalogue yet).
    Visit,
    Send { frame: Frame, thing: Thing, effect: Effect, what: String },
    /// Not possible (not sold here, no room...): said once and given up. `poor`: for want of gold.
    GiveUp { thing: Thing, why: String, poor: bool },
}

fn give_up(thing: Thing, why: String) -> Job {
    Job::GiveUp { thing, why, poor: false }
}

/// The walk to an NPC.
struct Approach {
    aims: Vec<Pos>,
    idx: usize,
    best: f32,
    lost: Duration,
    stage: Duration,
    started: Instant,
    last: Instant,
    last_move: Option<Instant>,
    follower: Follower,
    trail: Option<Walk>,
    trail_tried: bool,
}

#[derive(Debug, Clone, Copy)]
enum Phase {
    Walk,
    Arrived { since: Instant },
    /// `stale`: the world already named this target when the select went.
    Select { first: Instant, last: Instant, stale: bool },
    /// Asking for the window; `stage` 1: the warehouse is listed, now opened.
    Open { first: Instant, last: Instant, stage: u8, revision: u32, answers: u64 },
    Work,
    /// Closing; `undone`: the NPC was left.
    Close { since: Instant, undone: bool },
}

/// The NPC being visited.
struct Npc {
    role: &'static str,
    svc: Service,
    phase: Phase,
    gid: Option<u32>,
    walk: Approach,
    pending: Option<Pending>,
    reopens: u32,
    /// Done with it (closed): the next NPC.
    over: bool,
}

/// What a visit keeps between ticks.
struct State {
    town: Town,
    key: (SessionId, u32),
    paused: Duration,
    last_real: Option<Instant>,
    cur: Option<Npc>,
    visits: HashMap<&'static str, u32>,
    given_up: HashSet<Thing>,
    tries: HashMap<Thing, u32>,
    said: HashSet<String>,
    /// The size bought for each supply in this visit.
    sizes: HashMap<&'static str, u32>,
    /// Potions were short of gold at the merchant.
    gold_short: bool,
    /// Bag slots holding an item moved from the pet, and why.
    from_pet: HashMap<u8, (u32, Purpose)>,
    /// A replaced piece to sell back at the NPC where it was replaced.
    sell_back: Option<(PieceId, &'static str)>,
    /// The final close: since when.
    closing: Option<Instant>,
    selected_any: bool,
    /// Another NPC's window held when the visit began: closed first (since when the close went).
    pre_close: Option<(u32, Option<Instant>)>,
    /// Pieces auto-equip took off in this visit: never put on again in it, so a visit ends.
    taken_off: HashSet<PieceId>,
}

impl State {
    fn say(&mut self, log: &mut Vec<String>, line: String) {
        if !line.is_empty() && self.said.insert(line.clone()) {
            log.push(line);
        }
    }

    fn give_up(&mut self, log: &mut Vec<String>, thing: Thing, why: String) {
        self.given_up.insert(thing);
        self.say(log, why);
    }
}

fn npc_name(role: &str) -> &'static str {
    match role {
        "smith" => "blacksmith",
        "storage" => "warehouse",
        "vendor" => "potion merchant",
        "armor" => "armour merchant",
        "accessory" => "grocer",
        _ => "NPC",
    }
}

/// The capability bit an NPC's select must grant for its business.
fn needed_cap(role: &str) -> u32 {
    match role {
        "smith" => 8,
        "storage" => 4,
        _ => 1,
    }
}

fn name_of(c: &Ctx, ref_id: u32) -> String {
    c.refs.item(ref_id).map(|i| i.name.to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("item {ref_id}"))
}

/// The potion lane of a supply (TID4 1 hp, 2 mp, 3 vigor), 0 for the cure.
fn lane(kind: &str) -> u32 {
    match kind {
        "hp" => 1,
        "mp" => 2,
        "vigor" => 3,
        _ => 0,
    }
}

fn offer_tf(c: &Ctx, o: &Offer) -> u32 {
    if o.type_flags != 0 {
        o.type_flags
    } else {
        c.refs.item(o.ref_id).map(|i| i.type_flags).unwrap_or(0)
    }
}

/// Offers for gold that are for us.
fn gold_offers(shop: &Shop) -> impl Iterator<Item = &Offer> {
    shop.offers.iter().filter(|o| o.gold && o.max_stack > 0)
}

/// Carried slots (not worn).
fn carried<'a>(c: &'a Ctx) -> impl Iterator<Item = (u8, &'a Slot)> + 'a {
    c.w.bag.range(c.w.equipment_slots..).map(|(k, s)| (*k, s))
}

/// How many may be bought: what is missing, at most the purchase limit (0: one stack), a u16, and
/// what the stacks there and the free slots hold, keeping one bag slot free.
fn quantity(c: &Ctx, o: &Offer, missing: u32) -> u32 {
    let limit = if o.purchase_limit > 0 { o.purchase_limit } else { o.max_stack };
    let stack = o.max_stack.max(1);
    let partial: u32 = carried(c).filter(|(_, s)| s.ref_id == o.ref_id).map(|(_, s)| stack.saturating_sub(s.qty)).sum();
    let free = town::free_bag_slots(c.w).saturating_sub(1) as u32;
    let room = partial.saturating_add(free.saturating_mul(stack));
    missing.min(limit).min(room).min(u16::MAX as u32)
}

/// Within working range of the NPC (where it stands when in view, else the table's place).
fn arrived(c: &Ctx, svc: &Service) -> bool {
    let at = town::service_npc(c.w, svc).and_then(|g| c.w.ents.get(&g)).map(|e| e.pos).unwrap_or(svc.pos);
    c.w.me.pos.dist(&at).is_some_and(|d| d <= WORK_RANGE)
}

enum Judged {
    Wait,
    Next,
    Leave(String),
}

impl Round {
    /// The next command, if any; one at a time. New log lines go to `log`.
    pub fn tick(&mut self, c: &Ctx, log: &mut Vec<String>) -> Option<Frame> {
        if self.end.is_some() {
            return None;
        }
        let mut st = match self.st.take() {
            Some(st) => st,
            None => {
                let Some(t) = town::detect_town(&c.w.me.pos) else {
                    self.msg = "not in a town: nothing to do".into();
                    log.push("town: not in a town; the visit is over".into());
                    self.end = Some(VisitEnd::Leave { poor: false });
                    return None;
                };
                log.push(format!("town: visiting {}", t.name));
                State {
                    town: town::with_shops(t),
                    key: (c.w.session, c.w.combat.resets),
                    paused: Duration::ZERO,
                    last_real: None,
                    cur: None,
                    visits: HashMap::new(),
                    given_up: HashSet::new(),
                    tries: HashMap::new(),
                    said: HashSet::new(),
                    sizes: HashMap::new(),
                    gold_short: false,
                    // Pet loot an earlier round took for the gold storage character.
                    from_pet: self.held_for_keeper.iter().filter(|(k, r, q)| c.w.bag.get(k).is_some_and(|s| s.ref_id == *r && s.qty.max(1) == *q)).map(|(k, r, _)| (*k, (*r, Purpose::Store))).collect(),
                    sell_back: None,
                    closing: None,
                    selected_any: false,
                    pre_close: c.w.target.filter(|g| c.w.ents.get(g).is_some_and(|e| e.kind == Kind::Npc)).map(|g| (g, None)),
                    taken_off: HashSet::new(),
                }
            }
        };
        // The clock pauses while the visit is not asked, or the character is dead.
        if let Some(last) = st.last_real {
            let gap = c.now.saturating_duration_since(last);
            if gap > MAX_GAP || c.w.me.dead {
                st.paused += gap;
            }
        }
        st.last_real = Some(c.now);
        let now = c.now.checked_sub(st.paused).unwrap_or(c.now);
        if !c.w.me.dead {
            note_buff_keeps(&mut st, c, log);
        }
        let out = if c.w.me.dead { None } else { self.step(&mut st, c, now, log) };
        self.st = Some(st);
        out
    }

    /// The bag items this visit kept back from the warehouse for the gold storage character.
    pub fn for_keeper(&self, c: &Ctx) -> Vec<crate::exchange::Handover> {
        let from_pet = self.st.as_ref().map(|st| &st.from_pet);
        carried(c)
            .filter(|(slot, s)| !self.gear.wants(s.ref_id) && self.tradeable(c, s.ref_id) && stored(c, *slot, from_pet.and_then(|p| p.get(slot)), s))
            .map(|(slot, s)| crate::exchange::Handover { slot, ref_id: s.ref_id, qty: s.qty.max(1), name: name_of(c, s.ref_id) })
            .collect()
    }

    /// Pet loot this visit took into the bag to be stored and still there (slot, reference, count).
    pub fn pet_loot_held(&self, c: &Ctx) -> Vec<(u8, u32, u32)> {
        let Some(st) = self.st.as_ref() else { return vec![] };
        st.from_pet.iter().filter(|(_, (_, p))| *p == Purpose::Store).filter_map(|(k, (r, _))| c.w.bag.get(k).filter(|s| s.ref_id == *r).map(|s| (*k, *r, s.qty.max(1)))).collect()
    }

    /// It may go across an exchange as far as the references tell: only an explicit CanTrade below 1
    /// (action/exchange.go:295) rules it out. Without the field (the live references send none) it is
    /// tried once; refused as untradeable (0x3A), it stays in the bag that trip and the warehouse
    /// takes it from then on (`untradeable`), so a bound item does not pile up in the bag.
    fn tradeable(&self, c: &Ctx, ref_id: u32) -> bool {
        !self.untradeable.contains(&ref_id) && c.refs.item(ref_id).is_some_and(|i| i.fields.can_trade.is_none_or(|v| v >= 1))
    }

    /// Set once the visit is over; `tick` then sends nothing more.
    pub fn ended(&self) -> Option<&VisitEnd> {
        self.end.as_ref()
    }

    /// The warehouse was full in this visit.
    pub fn storage_full(&self) -> bool {
        self.st.as_ref().is_some_and(|st| st.given_up.contains(&Thing::StorageFull))
    }

    /// NPCs left undone, as `Town::services` keys.
    pub fn left_undone(&self) -> &[&'static str] {
        &self.undone
    }

    /// One line on what it is doing.
    pub fn message(&self) -> &str {
        &self.msg
    }

    fn step(&mut self, st: &mut State, c: &Ctx, now: Instant, log: &mut Vec<String>) -> Option<Frame> {
        // A reset or a new session: windows and selections are gone.
        let key = (c.w.session, c.w.combat.resets);
        if key != st.key {
            st.key = key;
            st.closing = None;
            if let Some(mut npc) = st.cur.take() {
                if let Some(p) = npc.pending.take() {
                    // Its outcome is unknown: not sent again.
                    st.given_up.insert(p.thing.clone());
                    log.push(format!("town: the world was reset while {} was under way; it is not sent again", p.what));
                }
                if let Phase::Close { undone, .. } = npc.phase {
                    if !undone {
                        *st.visits.entry(npc.role).or_default() += 1;
                    }
                } else {
                    log.push(format!("town: the world was reset (teleport, revive or new entry); back to the {}", npc_name(npc.role)));
                    npc.phase = Phase::Walk;
                    npc.gid = None;
                    npc.walk = Approach::new(&npc.svc, c, now);
                    st.cur = Some(npc);
                }
            }
            match town::detect_town(&c.w.me.pos) {
                // Outside every town: the visit is over and the bot leaves (no town to stay in).
                None => {
                    log.push(format!("town: no longer in {} nor any town; the visit is over", st.town.name));
                    if let Some(npc) = st.cur.take() {
                        self.undone.push(npc.role);
                    }
                    self.finish(st, c, log, true);
                    return None;
                }
                // In another town: the visit goes on there, with that town's NPCs.
                Some(t) if t.key != st.town.key => {
                    log.push(format!("town: now in {}; the visit goes on there", t.name));
                    st.town = town::with_shops(t);
                    st.cur = None;
                    st.visits.clear();
                    st.sizes.clear();
                    st.sell_back = None;
                    self.undone.clear();
                    // What could not be had in the old town may be had here.
                    st.given_up.clear();
                    st.tries.clear();
                    st.gold_short = false;
                }
                Some(_) => {}
            }
        }
        // Another NPC's window open when the visit starts: closed first.
        if let Some((g, since)) = st.pre_close {
            match since {
                None => {
                    st.pre_close = Some((g, Some(now)));
                    self.msg = "closing a window left open".into();
                    return Some(cmd::npc_close(g));
                }
                Some(t) if c.w.target == Some(g) && now.saturating_duration_since(t) < CLOSE_WAIT => return None,
                Some(_) => st.pre_close = None,
            }
        }
        // The final close.
        if let Some(since) = st.closing {
            if c.w.target.is_none() || now.saturating_duration_since(since) >= CLOSE_WAIT {
                self.finish(st, c, log, false);
            }
            return None;
        }
        if st.cur.is_none() {
            let next = ORDER.iter().copied().find(|role| {
                st.town.services.contains_key(*role) && !self.undone.contains(role) && st.visits.get(role).copied().unwrap_or(0) < VISITS && self.business(st, c, role)
            });
            match next {
                Some(role) => {
                    let svc = st.town.services[role].clone();
                    self.msg = format!("walking to the {}", npc_name(role));
                    st.cur = Some(Npc { role, walk: Approach::new(&svc, c, now), svc, phase: Phase::Walk, gid: None, pending: None, reopens: 0, over: false });
                }
                None => {
                    // Nothing left: the last window closes first.
                    let held = c.w.target.filter(|g| st.selected_any || c.w.ents.get(g).is_some_and(|e| e.kind == Kind::Npc));
                    if let Some(g) = held {
                        st.closing = Some(now);
                        self.msg = "closing the last window".into();
                        return Some(cmd::npc_close(g));
                    }
                    self.finish(st, c, log, false);
                    return None;
                }
            }
        }
        let mut npc = st.cur.take().expect("an NPC");
        let out = self.at_npc(st, &mut npc, c, now, log);
        if npc.over {
            if st.sell_back.as_ref().is_some_and(|(_, r)| *r == npc.role) {
                st.sell_back = None;
            }
        } else {
            st.cur = Some(npc);
        }
        out
    }

    /// The visit is over: stay or leave. `leave`: it leaves whatever is short (not in a town).
    fn finish(&mut self, st: &mut State, c: &Ctx, log: &mut Vec<String>, leave: bool) {
        let s = c.s;
        let wanted = !(s.leveling && c.w.me.gold < LEVELING_POTION_GOLD);
        let low: Vec<(&Supply, u32)> = if wanted { s.supplies.iter().map(|x| (x, counted(st, c, x))).filter(|(x, n)| *n <= x.low).collect() } else { vec![] };
        let poor = !low.is_empty() && st.gold_short;
        if !self.undone.is_empty() {
            let names: Vec<&str> = self.undone.iter().map(|r| npc_name(r)).collect();
            log.push(format!("town: left undone: {}", names.join(", ")));
        }
        let end = if leave || self.only.is_some() || low.is_empty() || s.leveling || (self.hunt_when_poor && poor) {
            if poor {
                log.push("town: potions are still low for want of gold; leaving all the same".into());
            }
            VisitEnd::Leave { poor }
        } else {
            let names: Vec<String> = low.iter().map(|(x, n)| format!("{} ({n} of {}, low mark {})", x.kind, x.target, x.low)).collect();
            let why = format!(
                "town: {} potions still low{}; staying in town: hunting without them would kill it",
                names.join(", "),
                if st.gold_short { " for want of gold" } else { "" }
            );
            log.push(why.clone());
            VisitEnd::Stay { why }
        };
        self.msg = match &end {
            VisitEnd::Leave { .. } => "done; leaving town".into(),
            VisitEnd::Stay { .. } => "done; staying in town for want of potions".into(),
        };
        log.push("town: the visit is over".into());
        self.end = Some(end);
    }

    /// The NPC is left for this visit.
    fn leave(&mut self, st: &mut State, npc: &mut Npc, c: &Ctx, now: Instant, why: &str, log: &mut Vec<String>) -> Option<Frame> {
        st.say(log, format!("town: left the {} for this visit: {why}", npc_name(npc.role)));
        self.undone.push(npc.role);
        npc.pending = None;
        self.close(st, npc, c, now, true)
    }

    /// Done here: the window (if one is held) closes before walking on.
    fn close(&mut self, st: &mut State, npc: &mut Npc, c: &Ctx, now: Instant, undone: bool) -> Option<Frame> {
        npc.phase = Phase::Close { since: now, undone };
        match npc.gid.filter(|g| c.w.target == Some(*g)) {
            Some(g) => Some(cmd::npc_close(g)),
            None => {
                self.closed(st, npc);
                None
            }
        }
    }

    fn closed(&mut self, st: &mut State, npc: &mut Npc) {
        if let Phase::Close { undone: false, .. } = npc.phase {
            *st.visits.entry(npc.role).or_default() += 1;
        }
        npc.over = true;
    }

    fn at_npc(&mut self, st: &mut State, npc: &mut Npc, c: &Ctx, now: Instant, log: &mut Vec<String>) -> Option<Frame> {
        let name = npc_name(npc.role);
        match npc.phase {
            Phase::Walk => {
                if !arrived(c, &npc.svc) {
                    return self.approach(st, npc, c, now, log);
                }
                npc.phase = Phase::Arrived { since: now };
                self.at_npc(st, npc, c, now, log)
            }
            Phase::Arrived { since } => {
                let Some(g) = town::service_npc(c.w, &npc.svc) else {
                    if now.saturating_duration_since(since) >= VIEW_WAIT {
                        return self.leave(st, npc, c, now, "it is not in view", log);
                    }
                    return None;
                };
                npc.gid = Some(g);
                st.selected_any = true;
                // Always selected anew: after a reset the world still names the old target.
                npc.phase = Phase::Select { first: now, last: now, stale: c.w.target == Some(g) };
                self.msg = format!("selecting the {name}");
                Some(cmd::select(g))
            }
            Phase::Select { first, last, stale } => {
                let g = npc.gid.unwrap_or(0);
                // A target that was there before the select counts once its answer had time to come.
                if c.w.target == Some(g) && (!stale || now.saturating_duration_since(last) >= SELECT_SETTLE) {
                    let need = needed_cap(npc.role);
                    if c.w.target_caps & need == 0 {
                        return self.leave(st, npc, c, now, &format!("it does not grant that service (capabilities {:#x})", c.w.target_caps), log);
                    }
                    return self.open(npc, c, now, 0);
                }
                if now.saturating_duration_since(first) >= ANSWER_WAIT {
                    let why = match c.w.select_refusal {
                        Some((_, code)) => format!("it could not be selected (last refusal {code:#04x})"),
                        None => "it could not be selected".into(),
                    };
                    return self.leave(st, npc, c, now, &why, log);
                }
                if c.w.target != Some(g) && now.saturating_duration_since(last) >= SELECT_AGAIN {
                    npc.phase = Phase::Select { first, last: now, stale: false };
                    return Some(cmd::select(g));
                }
                None
            }
            Phase::Open { first, last, stage, revision, answers } => {
                let g = npc.gid.unwrap_or(0);
                if c.w.target != Some(g) {
                    return self.reselect(st, npc, c, now, log);
                }
                if npc.role == "storage" {
                    // A fresh list is not open yet: a warehouse still open from before a reset is stale.
                    if stage == 0 && c.w.storage.as_ref().is_some_and(|s| s.npc == g && !s.open) {
                        return self.open(npc, c, now, 1);
                    }
                    if stage == 1 && c.w.storage.as_ref().is_some_and(|s| s.npc == g && s.open) {
                        npc.phase = Phase::Work;
                        self.msg = format!("at the {name}");
                        return self.at_npc(st, npc, c, now, log);
                    }
                } else {
                    // Only a catalogue that came for this opening and names this NPC counts; a
                    // refusal sets an error on whatever catalogue is there.
                    let shop = c.w.shop.as_ref();
                    let fresh = shop.is_some_and(|s| s.revision > revision && s.npc == g);
                    let refused = shop.is_some_and(|s| s.error.is_some() && s.revision == revision) && c.w.answers > answers;
                    if fresh || refused {
                        if let Some(e) = shop.and_then(|s| s.error.clone()) {
                            return self.leave(st, npc, c, now, &format!("the merchant answered with an error: {e}"), log);
                        }
                        npc.phase = Phase::Work;
                        self.msg = format!("at the {name}");
                        return self.at_npc(st, npc, c, now, log);
                    }
                }
                if now.saturating_duration_since(first) >= ANSWER_WAIT {
                    return self.leave(st, npc, c, now, "its window did not open", log);
                }
                if now.saturating_duration_since(last) >= OPEN_AGAIN {
                    npc.phase = Phase::Open { first, last: now, stage, revision, answers };
                    return Some(open_frame(npc, c, stage));
                }
                None
            }
            Phase::Work => {
                let g = npc.gid.unwrap_or(0);
                if c.w.target != Some(g) && npc.pending.is_none() {
                    return self.reselect(st, npc, c, now, log);
                }
                if npc.role == "vendor" {
                    fix_sizes(st, c, log);
                }
                if npc.pending.is_some() {
                    match self.judge(st, npc, c, now, log) {
                        Judged::Wait => return None,
                        Judged::Leave(why) => return self.leave(st, npc, c, now, &why, log),
                        Judged::Next => {}
                    }
                }
                loop {
                    match self.job(st, npc.role, c, Some(g)) {
                        None | Some(Job::Visit) => {
                            self.msg = format!("done at the {name}");
                            return self.close(st, npc, c, now, false);
                        }
                        Some(Job::GiveUp { thing, why, poor }) => {
                            if poor && matches!(thing, Thing::Supply(_)) {
                                st.gold_short = true;
                            }
                            st.give_up(log, thing, why);
                        }
                        Some(Job::Send { frame, thing, effect, what }) => {
                            *st.tries.entry(thing.clone()).or_default() += 1;
                            self.msg = format!("at the {name}: {what}");
                            npc.pending = Some(Pending { thing, effect, what, sent: now, answers: c.w.answers, refusals: c.w.item_refusals, answered: None });
                            return Some(frame);
                        }
                    }
                }
            }
            Phase::Close { since, .. } => {
                if npc.gid.is_none_or(|g| c.w.target != Some(g)) || now.saturating_duration_since(since) >= CLOSE_WAIT {
                    self.closed(st, npc);
                }
                None
            }
        }
    }

    /// The window was lost (a reset, the server let go): select and open again, a few times.
    fn reselect(&mut self, st: &mut State, npc: &mut Npc, c: &Ctx, now: Instant, log: &mut Vec<String>) -> Option<Frame> {
        npc.reopens += 1;
        if npc.reopens > REOPENS {
            return self.leave(st, npc, c, now, "its window kept closing", log);
        }
        npc.phase = if arrived(c, &npc.svc) { Phase::Arrived { since: now } } else { Phase::Walk };
        self.at_npc(st, npc, c, now, log)
    }

    fn open(&mut self, npc: &mut Npc, c: &Ctx, now: Instant, stage: u8) -> Option<Frame> {
        let revision = c.w.shop.as_ref().map(|s| s.revision).unwrap_or(0);
        let first = match npc.phase {
            Phase::Open { first, .. } => first,
            _ => now,
        };
        npc.phase = Phase::Open { first, last: now, stage, revision, answers: c.w.answers };
        self.msg = format!("opening the {}", npc_name(npc.role));
        Some(open_frame(npc, c, stage))
    }

    /// The walk to the NPC.
    fn approach(&mut self, st: &mut State, npc: &mut Npc, c: &Ctx, now: Instant, log: &mut Vec<String>) -> Option<Frame> {
        let pose = c.w.me.pos;
        let label = npc_name(npc.role);
        let a = &mut npc.walk;
        let dt = now.saturating_duration_since(a.last).min(MAX_GAP);
        a.last = now;
        let planning = a.trail.as_ref().is_some_and(|t| t.planning());
        let d = pose.dist(&a.aims[a.idx]).unwrap_or(f32::INFINITY);
        if d <= a.best - PROGRESS {
            a.best = d;
            a.lost = Duration::ZERO;
            a.stage = Duration::ZERO;
        } else if !planning {
            // Time in which sBot's route is still loading is not lost.
            a.lost += dt;
            a.stage += dt;
        }
        if a.lost >= NO_PROGRESS {
            let why = format!("no way to it ({} s without getting nearer)", a.lost.as_secs());
            return self.leave(st, npc, c, now, &why, log);
        }
        if now.saturating_duration_since(a.started) >= WAY_MAX {
            let why = format!("not reached in {} s", WAY_MAX.as_secs());
            return self.leave(st, npc, c, now, &why, log);
        }
        let a = &mut npc.walk;
        if a.stage >= STAGE {
            a.stage = Duration::ZERO;
            // First sBot's trail to the same aim (when it has data), then other stand points.
            let trail = if a.trail_tried { None } else { Walk::trail_to(a.aims[a.idx], &pose, label, c.now, "no progress on the way to the NPC") };
            a.trail_tried = true;
            match trail {
                Some(t) => {
                    log.push(format!("town: no progress toward the {label}; following sBot's path"));
                    a.trail = Some(t);
                }
                None => {
                    a.trail = None;
                    a.idx = (a.idx + 1) % a.aims.len();
                    a.best = pose.dist(&a.aims[a.idx]).unwrap_or(f32::INFINITY);
                    a.follower = Follower::default();
                    log.push(format!("town: no progress toward the {label}; trying another place beside it"));
                }
            }
        }
        let aim = a.aims[a.idx];
        self.msg = format!("walking to the {label} ({} left)", pose.dist(&npc.svc.pos).map(|d| d.round()).unwrap_or(-1.0));
        if let Some(t) = a.trail.as_mut() {
            let step = t.tick(c.nav, &pose, c.now);
            for n in t.notes.drain(..) {
                log.push(format!("town: {n}"));
            }
            match step {
                Step::Move(p) => {
                    a.last_move = Some(now);
                    return Some(cmd::move_to(0, p));
                }
                Step::Idle => return None,
                // Ended short of the NPC: on as before.
                Step::Done => a.trail = None,
                Step::Stop(why) => {
                    log.push(format!("town: sBot's path to the {label} ended: {why}"));
                    a.trail = None;
                }
            }
        }
        if a.last_move.is_some_and(|t| now.saturating_duration_since(t) < MOVE_EVERY) {
            return None;
        }
        // The collision window's way when it has one; else (town objects on the flat grid, or no
        // window) straight to the aim.
        let to = match c.nav {
            Some(nav) => match a.follower.next(nav, &pose, &aim, 0.0, false, c.now) {
                Next::Point(p) => p,
                Next::Waiting(_) | Next::Error(_) => aim,
            },
            None => aim,
        };
        a.last_move = Some(now);
        Some(cmd::move_to(0, to))
    }

    /// The command under way: done, refused, unanswered.
    fn judge(&mut self, st: &mut State, npc: &mut Npc, c: &Ctx, now: Instant, log: &mut Vec<String>) -> Judged {
        let w = c.w;
        let name = npc_name(npc.role);
        let p = npc.pending.as_mut().expect("pending");
        let shown = match &p.effect {
            Effect::Gone { slot, ref_id, qty } => w.bag.get(slot).is_none_or(|s| s.ref_id != *ref_id || s.qty < *qty),
            Effect::Moved { dst, ref_id, .. } => w.bag.get(dst).is_some_and(|s| s.ref_id == *ref_id),
            Effect::More { ref_id, before, .. } => town::count(w, *ref_id) > *before,
            Effect::Worn { socket, piece, .. } => w.bag.get(socket).is_some_and(|s| PieceId::from(s) == *piece),
            Effect::Repaired { before } => before.iter().any(|(k, d)| w.bag.get(k).and_then(|s| s.durability).is_some_and(|n| n > *d)),
        };
        if shown {
            let p = npc.pending.take().expect("pending");
            self.worked(st, c, p, npc.role, log);
            return Judged::Next;
        }
        // Repairs: asked again a few times, never waited for longer.
        if matches!(p.effect, Effect::Repaired { .. }) {
            if now.saturating_duration_since(p.sent) < REPAIR_AGAIN {
                return Judged::Wait;
            }
            let p = npc.pending.take().expect("pending");
            if st.tries.get(&p.thing).copied().unwrap_or(0) >= REPAIR_TRIES {
                st.give_up(log, p.thing, format!("town: the repairs did not show at the {name} (no gold?); going on without them"));
            }
            return Judged::Next;
        }
        if w.item_refusals > p.refusals {
            let p = npc.pending.take().expect("pending");
            let code = w.last_inventory_error.map(|c| format!(" (code {c:#04x})")).unwrap_or_default();
            // Auto-equip: one try. Anything else: a refusal is a try like an answer without effect,
            // three sends in all.
            if let Effect::Worn { piece, auto: true, .. } = &p.effect {
                self.refused.insert(piece.clone());
                st.give_up(log, p.thing, format!("town: the {name} refused {}{code}; not tried again this session", p.what));
            } else if st.tries.get(&p.thing).copied().unwrap_or(0) >= TRIES {
                st.give_up(log, p.thing, format!("town: the {name} refused {}{code} {TRIES} times; not tried again this visit", p.what));
            }
            return Judged::Next;
        }
        // Answers only count: once the window is gone (its close is an answer too) one is no longer
        // this command's, so only its effect or the wait decides, and it is never sent again.
        if w.answers > p.answers && w.target == npc.gid {
            let at = *p.answered.get_or_insert(now);
            if now.saturating_duration_since(at) < EFFECT_WAIT {
                return Judged::Wait;
            }
            let p = npc.pending.take().expect("pending");
            if let Effect::Worn { piece, auto: true, .. } = &p.effect {
                // Auto-equip: one try; the bot keeps the set for the session.
                self.refused.insert(piece.clone());
                st.give_up(log, p.thing, format!("town: {} did not go on; not tried again this session", p.what));
                return Judged::Next;
            }
            if st.tries.get(&p.thing).copied().unwrap_or(0) >= TRIES {
                st.give_up(log, p.thing, format!("town: {} did not take effect after {TRIES} tries; given up for this visit", p.what));
            }
            return Judged::Next;
        }
        if now.saturating_duration_since(p.sent) >= ANSWER_WAIT {
            // Never sent again: it may have happened.
            let p = npc.pending.take().expect("pending");
            if let Effect::Worn { piece, auto: true, .. } = &p.effect {
                self.refused.insert(piece.clone());
            }
            let why = format!("no answer to {} in {} s", p.what, ANSWER_WAIT.as_secs());
            st.given_up.insert(p.thing);
            return Judged::Leave(why);
        }
        Judged::Wait
    }

    /// A command's effect showed.
    fn worked(&mut self, st: &mut State, c: &Ctx, p: Pending, role: &'static str, log: &mut Vec<String>) {
        let name = npc_name(role);
        // Tries count toward giving a thing up only since it last worked: a later purchase of the
        // same supply gets its three sends too.
        st.tries.remove(&p.thing);
        match p.effect {
            Effect::Gone { slot, .. } => {
                st.from_pet.remove(&slot);
                log.push(format!("town: {} at the {name}", p.what));
            }
            Effect::Moved { dst, ref_id, purpose } => {
                st.from_pet.insert(dst, (ref_id, purpose));
            }
            Effect::More { ref_id, before, .. } => {
                let got = town::count(c.w, ref_id).saturating_sub(before);
                log.push(format!("town: bought {got} {} at the {name}", name_of(c, ref_id)));
            }
            Effect::Worn { socket, piece, old, auto } => {
                log.push(format!("town: now wearing {} (socket {socket}){}", name_of(c, piece.ref_id), if auto { ", better than the old one" } else { "" }));
                let Some(old) = old else { return };
                if auto {
                    st.taken_off.insert(old.clone());
                }
                let back = if auto {
                    town_gear::may_sell_back(c, old.ref_id)
                } else {
                    self.gear.sell_old && c.refs.item(old.ref_id).is_some_and(|i| ItemRules::plain_gear(i) && i.fields.can_sell != Some(0) && matches!(i.fields.rarity, None | Some(0)))
                };
                if back {
                    st.sell_back = Some((old, role));
                }
            }
            Effect::Repaired { .. } => {
                st.given_up.insert(Thing::Repair);
                log.push(format!("town: gear repaired at the {name}"));
            }
        }
    }

    /// There is something to do at this NPC (judged without its catalogue).
    fn business(&self, st: &State, c: &Ctx, role: &str) -> bool {
        self.job(st, role, c, None).is_some()
    }

    /// The next thing to do at an NPC. `gid` None: judged before the visit (any purchase still
    /// wanted counts; the catalogue says later whether it can be had).
    fn job(&self, st: &State, role: &str, c: &Ctx, gid: Option<u32>) -> Option<Job> {
        let shop = gid.and(c.w.shop.as_ref());
        let r: &'static str = ORDER.iter().copied().find(|r| *r == role)?;
        if self.only.is_some_and(|o| o != r) {
            return None;
        }
        match r {
            // A replaced piece is sold back before the next purchase.
            "smith" => self
                .sell_back_job(st, r, c, gid)
                .or_else(|| self.gear_job(st, r, c, gid, shop))
                .or_else(|| self.swap_job(st, c, gid))
                .or_else(|| self.sale_job(st, c, gid))
                .or_else(|| self.ammo_job(st, c, gid, shop))
                .or_else(|| self.repair_job(st, c, gid)),
            "storage" => self.deposit_job(st, c, gid),
            "vendor" => self.supply_job(st, c, gid, shop),
            "armor" => self.sell_back_job(st, r, c, gid).or_else(|| self.gear_job(st, r, c, gid, shop)),
            "accessory" => self.sell_back_job(st, r, c, gid).or_else(|| self.gear_job(st, r, c, gid, shop)).or_else(|| self.scroll_job(st, c, gid, shop)),
            _ => None,
        }
    }

    /// A purchase leveling still has to do: the socket does not hold it, not given up, and one is
    /// carried or the gold covers price and reserve.
    fn gear_to_do(&self, st: &State, c: &Ctx, g: &GearBuy) -> bool {
        !st.given_up.contains(&Thing::Gear(g.ref_id, g.socket))
            && c.w.bag.get(&g.socket).is_none_or(|s| s.ref_id != g.ref_id)
            && (carried(c).any(|(_, s)| s.ref_id == g.ref_id) || g.price.saturating_add(self.gear.reserve) <= c.w.me.gold)
    }

    fn gear_job(&self, st: &State, role: &str, c: &Ctx, gid: Option<u32>, shop: Option<&Shop>) -> Option<Job> {
        let g = self.gear.buys.iter().find(|g| g.role == role && self.gear_to_do(st, c, g))?;
        let Some(npc) = gid else { return Some(Job::Visit) };
        let thing = Thing::Gear(g.ref_id, g.socket);
        let name = name_of(c, g.ref_id);
        // One in the bag (bought now or on an earlier visit) is worn, not bought again.
        if let Some((from, s)) = carried(c).find(|(_, s)| s.ref_id == g.ref_id) {
            return Some(Job::Send {
                frame: cmd::move_item(from, g.socket),
                thing,
                effect: Effect::Worn { socket: g.socket, piece: PieceId::from(s), old: c.w.bag.get(&g.socket).map(PieceId::from), auto: false },
                what: format!("wearing {name}"),
            });
        }
        let Some(o) = shop.and_then(|s| gold_offers(s).find(|o| o.ref_id == g.ref_id)) else {
            return Some(give_up(thing, format!("town: leveling's {name} is not sold by the {}; given up for this visit", npc_name(role))));
        };
        if o.price.saturating_add(self.gear.reserve) > c.w.me.gold {
            return Some(give_up(thing, format!("town: not enough gold for leveling's {name} ({} gold, {} kept back)", o.price, self.gear.reserve)));
        }
        if town::free_bag_slots(c.w) == 0 {
            return Some(give_up(thing, format!("town: no free bag slot for leveling's {name}")));
        }
        Some(Job::Send {
            frame: cmd::shop_buy(o.tab, o.slot, 1, npc),
            thing,
            effect: Effect::More { ref_id: g.ref_id, before: town::count(c.w, g.ref_id) },
            what: format!("buying {name} for {} gold", o.price),
        })
    }

    /// The piece a new one replaced, sold back where it was replaced (its slot found again by the
    /// piece itself: it need not be the slot the new piece left).
    fn sell_back_job(&self, st: &State, role: &str, c: &Ctx, gid: Option<u32>) -> Option<Job> {
        let (piece, at) = st.sell_back.as_ref()?;
        if *at != role {
            return None;
        }
        let (slot, s) = carried(c).find(|(_, s)| PieceId::from(*s) == *piece)?;
        if town_rules::buff_kept(c, slot, s.ref_id) {
            return None;
        }
        let thing = Thing::Sell(slot, piece.ref_id);
        if st.given_up.contains(&thing) {
            return None;
        }
        let Some(npc) = gid else { return Some(Job::Visit) };
        let qty = s.qty.max(1);
        Some(Job::Send {
            frame: cmd::shop_sell(slot, qty.min(u16::MAX as u32) as u16, npc),
            thing,
            effect: Effect::Gone { slot, ref_id: piece.ref_id, qty },
            what: format!("sold back the old {}", name_of(c, piece.ref_id)),
        })
    }

    fn swap_job(&self, st: &State, c: &Ctx, gid: Option<u32>) -> Option<Job> {
        if !c.s.auto_equip {
            return None;
        }
        // Left alone: refused pieces, kept ones, what leveling buys, sockets it still buys for.
        let leave_alone = |socket: u8, p: &Slot| {
            let id = PieceId::from(p);
            self.refused.contains(&id)
                || st.taken_off.contains(&id)
                || st.given_up.contains(&Thing::Swap(id))
                || c.refs.item(p.ref_id).is_none_or(|i| c.rules.kept(p.ref_id, i))
                || self.gear.wants(p.ref_id)
                || town_rules::buff_kept_piece(c, p)
                || self.gear.buys.iter().any(|g| g.socket == socket && self.gear_to_do(st, c, g))
        };
        let sw = equip::next_swap(c.w, c.refs, &leave_alone)?;
        let Some(_) = gid else { return Some(Job::Visit) };
        let s = &c.w.bag[&sw.from];
        let piece = PieceId::from(s);
        Some(Job::Send {
            frame: cmd::move_item(sw.from, sw.socket),
            thing: Thing::Swap(piece.clone()),
            effect: Effect::Worn { socket: sw.socket, piece, old: c.w.bag.get(&sw.socket).map(PieceId::from), auto: true },
            what: format!("wearing the better {}", name_of(c, s.ref_id)),
        })
    }

    /// Bag sales, then pet loot through a free bag slot.
    fn sale_job(&self, st: &State, c: &Ctx, gid: Option<u32>) -> Option<Job> {
        let bag_selling = c.s.sell_bag || c.s.leveling;
        for (slot, s) in carried(c) {
            let thing = Thing::Sell(slot, s.ref_id);
            if st.given_up.contains(&thing) || self.gear.wants(s.ref_id) || town_rules::buff_kept(c, slot, s.ref_id) {
                continue;
            }
            let Some(item) = c.refs.item(s.ref_id) else { continue };
            // Pet loot moved here to be sold is sold by the pet's rule, bag selling on or off.
            let ok = match st.from_pet.get(&slot).filter(|(r, _)| *r == s.ref_id) {
                Some((_, Purpose::Sell)) => c.rules.sellable(s.ref_id, item),
                Some((_, Purpose::Store)) => false,
                None => bag_selling && c.rules.sellable_bag(s.ref_id, item),
            };
            if !ok {
                continue;
            }
            let Some(npc) = gid else { return Some(Job::Visit) };
            let qty = s.qty.max(1);
            return Some(Job::Send {
                frame: cmd::shop_sell(slot, qty.min(u16::MAX as u32) as u16, npc),
                thing,
                effect: Effect::Gone { slot, ref_id: s.ref_id, qty },
                what: format!("sold {qty} {}", item.name),
            });
        }
        self.pet_job(st, c, gid, Purpose::Sell, None)
    }

    /// A pet item to a free bag slot, to be sold or stored from there (the server trades from the
    /// bag only). Without a free slot it waits in the pet.
    /// `trade`: only pet loot that can (true) or cannot (false) go across an exchange.
    fn pet_job(&self, st: &State, c: &Ctx, gid: Option<u32>, purpose: Purpose, trade: Option<bool>) -> Option<Job> {
        let (pet, p, _) = loot::pickup_pet(c.w)?;
        let dst = town::free_bag_slot(c.w)?;
        for (src, s) in &p.bag {
            let thing = Thing::PetMove(*src, s.ref_id);
            if st.given_up.contains(&thing) || trade.is_some_and(|t| t != self.tradeable(c, s.ref_id)) {
                continue;
            }
            let Some(item) = c.refs.item(s.ref_id) else { continue };
            let ok = match purpose {
                Purpose::Sell => c.rules.sellable(s.ref_id, item),
                Purpose::Store => c.rules.eligible(s.ref_id, item),
            };
            if !ok {
                continue;
            }
            let Some(_) = gid else { return Some(Job::Visit) };
            return Some(Job::Send {
                frame: cmd::pet_to_bag(pet, *src, dst),
                thing,
                effect: Effect::Moved { dst, ref_id: s.ref_id, purpose },
                what: format!("taking {} from the pet", item.name),
            });
        }
        None
    }

    fn ammo_job(&self, st: &State, c: &Ctx, gid: Option<u32>, shop: Option<&Shop>) -> Option<Job> {
        for (kind, ref_id, _, target) in &c.s.ammo {
            let thing = Thing::Ammo(*ref_id);
            let have = town::count(c.w, *ref_id);
            if st.given_up.contains(&thing) || have >= *target {
                continue;
            }
            let Some(npc) = gid else { return Some(Job::Visit) };
            let Some(o) = shop.and_then(|s| gold_offers(s).find(|o| o.ref_id == *ref_id)) else {
                return Some(give_up(thing, format!("town: the blacksmith sells no {kind}s")));
            };
            return Some(buy(c, npc, o, thing, *target - have, &format!("{kind}s"), false));
        }
        None
    }

    fn repair_job(&self, st: &State, c: &Ctx, gid: Option<u32>) -> Option<Job> {
        if st.given_up.contains(&Thing::Repair) || !town_rules::repairable(c.w, c.refs) {
            return None;
        }
        let Some(npc) = gid else { return Some(Job::Visit) };
        let before = c.w.bag.range(..c.w.equipment_slots).filter_map(|(k, s)| s.durability.map(|d| (*k, d))).collect();
        Some(Job::Send { frame: cmd::repair_all(npc), thing: Thing::Repair, effect: Effect::Repaired { before }, what: "repairing the gear".into() })
    }

    fn deposit_job(&self, st: &State, c: &Ctx, gid: Option<u32>) -> Option<Job> {
        // Storage waits while the server's protocol is newer than this build checked.
        if st.given_up.contains(&Thing::StorageFull) || crate::client::protocol_unchecked().is_some() {
            return None;
        }
        for (slot, s) in carried(c) {
            let thing = Thing::Store(slot, s.ref_id);
            let ok = if self.store_all { keeper_stores(c, slot, s) } else { stored(c, slot, st.from_pet.get(&slot), s) };
            if st.given_up.contains(&thing) || self.gear.wants(s.ref_id) || !ok {
                continue;
            }
            // Kept back for the gold storage character.
            if self.to_keeper && self.tradeable(c, s.ref_id) {
                continue;
            }
            let Some(item) = c.refs.item(s.ref_id) else { continue };
            let Some(npc) = gid else { return Some(Job::Visit) };
            let Some(room) = c.w.storage.as_ref().and_then(|r| (0..r.capacity).find(|k| !r.items.contains_key(k))) else {
                return Some(give_up(Thing::StorageFull, "town: the warehouse is full; no more deposits this visit".into()));
            };
            let qty = s.qty.max(1);
            return Some(Job::Send {
                frame: cmd::storage_deposit(slot, room, npc),
                thing,
                effect: Effect::Gone { slot, ref_id: s.ref_id, qty },
                what: format!("stored {qty} {}", item.name),
            });
        }
        // Pet loot for the gold storage character needs bag slots, not warehouse room; a slot per
        // supply (and one more) stays free for the merchants after the warehouse.
        if self.to_keeper && town::free_bag_slots(c.w) > c.s.supplies.len() + c.s.ammo.len() + 1 {
            if let Some(job) = self.pet_job(st, c, gid, Purpose::Store, Some(true)) {
                return Some(job);
            }
        }
        // Pet loot only passes through the bag when the warehouse has room for it.
        let room = c.w.storage.as_ref().is_some_and(|r| (0..r.capacity).any(|k| !r.items.contains_key(&k)));
        let job = self.pet_job(st, c, gid, Purpose::Store, self.to_keeper.then_some(false));
        if gid.is_some() && !room && job.is_some() {
            return Some(give_up(Thing::StorageFull, "town: the warehouse is full; no more deposits this visit".into()));
        }
        job
    }

    fn supply_job(&self, st: &State, c: &Ctx, gid: Option<u32>, shop: Option<&Shop>) -> Option<Job> {
        let s = c.s;
        // Leveling: below LEVELING_POTION_GOLD nothing is wanted there, the cure neither (that is no
        // lack of gold).
        let poor_leveler = s.leveling && c.w.me.gold < LEVELING_POTION_GOLD;
        let mut wanted: Vec<(&Supply, u32)> = s
            .supplies
            .iter()
            .filter(|x| !st.given_up.contains(&Thing::Supply(x.kind)) && !poor_leveler)
            .map(|x| (x, counted(st, c, x)))
            .filter(|(x, n)| *n < x.target)
            .collect();
        // The emptiest first, so that one kind does not take all the gold.
        wanted.sort_by(|a, b| (a.1 as f64 / a.0.target.max(1) as f64).total_cmp(&(b.1 as f64 / b.0.target.max(1) as f64)));
        let (x, _) = wanted.first().copied()?;
        let thing = Thing::Supply(x.kind);
        let (Some(npc), Some(shop)) = (gid, shop) else { return Some(Job::Visit) };
        let Some(chosen) = st.sizes.get(x.kind).copied().filter(|r| gold_offers(shop).any(|o| o.ref_id == *r)).or_else(|| choose_size(c, shop, x)) else {
            return Some(give_up(thing, format!("town: the potion merchant sells no {} potions", x.kind)));
        };
        let o = gold_offers(shop).find(|o| o.ref_id == chosen)?;
        let missing = x.target.saturating_sub(count_as(c, x, chosen));
        Some(buy(c, npc, o, thing, missing, &format!("{} potions", x.kind), s.leveling))
    }

    fn scroll_job(&self, st: &State, c: &Ctx, gid: Option<u32>, shop: Option<&Shop>) -> Option<Job> {
        let have = town::scroll_count(c.w, c.refs, RETURN_TYPE);
        if st.given_up.contains(&Thing::Scrolls) || have >= RETURN_SCROLLS {
            return None;
        }
        let (Some(npc), Some(shop)) = (gid, shop) else { return Some(Job::Visit) };
        // Return scrolls (never reverse ones), the cheapest.
        let Some(o) = gold_offers(shop).filter(|o| offer_tf(c, o) & 0xFFFC == RETURN_TYPE).min_by_key(|o| o.price) else {
            return Some(give_up(Thing::Scrolls, "town: the grocer sells no return scrolls".into()));
        };
        Some(buy(c, npc, o, Thing::Scrolls, RETURN_SCROLLS - have, "return scrolls", false))
    }
}


/// Once per item and visit: a bag weapon the round would have sold or stored is kept for the buff weapon cycle.
fn note_buff_keeps(st: &mut State, c: &Ctx, log: &mut Vec<String>) {
    for slot in town_rules::buff_slots(c) {
        let Some(s) = c.w.bag.get(&slot) else { continue };
        let Some(item) = c.refs.item(s.ref_id) else { continue };
        if !town_rules::buff_kept(c, slot, s.ref_id) {
            continue;
        }
        let would_go = ((c.s.sell_bag || c.s.leveling) && c.rules.sellable_bag(s.ref_id, item))
            || town_rules::to_storage(&c.rules, s.ref_id, item, true)
            || c.rules.stone(s.ref_id, item);
        if would_go {
            st.say(log, format!("town: keeping {} for the buff weapon cycle", item.name));
        }
    }
}

/// A bag item goes to the warehouse: the bag's rule, or the reason it was taken from the pet.
fn stored(c: &Ctx, slot: u8, from_pet: Option<&(u32, Purpose)>, s: &Slot) -> bool {
    let Some(item) = c.refs.item(s.ref_id) else { return false };
    if town_rules::buff_kept(c, slot, s.ref_id) {
        return false;
    }
    match from_pet.filter(|(r, _)| *r == s.ref_id) {
        // Pet loot moved to be stored is stored whatever the bag's rule says.
        Some((_, Purpose::Store)) => true,
        Some((_, Purpose::Sell)) => false,
        None => town_rules::to_storage(&c.rules, s.ref_id, item, true) || c.rules.stone(s.ref_id, item),
    }
}

/// The gold storage character's own warehouse rule: everything it carries except what a keep rule
/// protects and the first stack of what it uses itself (town_rules::own_need); the rest came from
/// depositors. No canTrade check: its own warehouse takes untradeable items too. Should the game
/// refuse one, the round's usual rule gives it up for the visit, as any warehouse refusal.
fn keeper_stores(c: &Ctx, slot: u8, s: &Slot) -> bool {
    let Some(item) = c.refs.item(s.ref_id) else { return false };
    if c.rules.kept(s.ref_id, item) || town_rules::buff_kept(c, slot, s.ref_id) {
        return false;
    }
    let first = !c.w.bag.range(c.w.equipment_slots..slot).any(|(_, x)| x.ref_id == s.ref_id);
    !(first && town_rules::own_need(&c.rules, s.ref_id, item))
}

fn open_frame(npc: &Npc, c: &Ctx, stage: u8) -> Frame {
    let g = npc.gid.unwrap_or(0);
    if npc.role == "storage" {
        return if stage == 0 { cmd::storage_list(g) } else { cmd::npc_action(g, 4) };
    }
    // A special trade when the NPC grants it.
    cmd::npc_action(g, if c.w.target_caps & 0x800 != 0 { 0x800 } else { 1 })
}

impl Approach {
    fn new(svc: &Service, c: &Ctx, now: Instant) -> Approach {
        let mut aims = vec![];
        // The profile's saved stand point of this service, if it belongs to this NPC and lies near it.
        let saved = c.s.saved_stands.values().find(|(id, p)| *id == svc.ref_id && p.dist(&svc.pos).is_some_and(|d| d <= WORK_RANGE));
        if let Some((_, p)) = saved {
            aims.push(*p);
        }
        aims.extend(town::stand_points(&svc.pos, &c.w.me.pos));
        let best = c.w.me.pos.dist(&aims[0]).unwrap_or(f32::INFINITY);
        Approach { aims, idx: 0, best, lost: Duration::ZERO, stage: Duration::ZERO, started: now, last: now, last_move: None, follower: Follower::default(), trail: None, trail_tried: false }
    }
}

/// The size bought for each supply, chosen once the merchant's catalogue is there; it stays for the
/// rest of the visit and is what is counted for that supply (nixxane's). Only a supply that is short
/// gets one: a full supply keeps being counted by its own item.
fn fix_sizes(st: &mut State, c: &Ctx, log: &mut Vec<String>) {
    let Some(shop) = c.w.shop.as_ref() else { return };
    for x in &c.s.supplies {
        if st.sizes.contains_key(x.kind) || st.given_up.contains(&Thing::Supply(x.kind)) || counted(st, c, x) >= x.target {
            continue;
        }
        if let Some(r) = choose_size(c, shop, x) {
            if r != x.ref_id && !(c.s.leveling && lane(x.kind) != 0) {
                st.say(log, format!("town: {} is not sold here; buying {} for the {} supply instead", name_of(c, x.ref_id), name_of(c, r), x.kind));
            }
            st.sizes.insert(x.kind, r);
        }
    }
}

/// A supply's count in this visit: every potion of its kind (leveling), or the size bought for it.
fn counted(st: &State, c: &Ctx, x: &Supply) -> u32 {
    match st.sizes.get(x.kind) {
        Some(r) => count_as(c, x, *r),
        None => town::supply_count(c.s, c.w, c.refs, x),
    }
}

fn count_as(c: &Ctx, x: &Supply, chosen: u32) -> u32 {
    if c.s.leveling && lane(x.kind) != 0 {
        town::supply_count(c.s, c.w, c.refs, x)
    } else {
        town::count(c.w, chosen)
    }
}

/// The size bought for a supply: the configured one, else the dearest of its kind (leveling: the
/// dearest of which 60 cost no more than half the gold, else the cheapest).
fn choose_size(c: &Ctx, shop: &Shop, x: &Supply) -> Option<u32> {
    let l = lane(x.kind);
    let configured = if x.kind == "cure" && x.ref_id == 0 { CURE_REF } else { x.ref_id };
    let leveling = c.s.leveling && l != 0;
    // The configured size when it is sold (leveling chooses among all sizes); the cure is its own
    // item (58, a cure potion) with no other size.
    if !leveling || l == 0 {
        if let Some(o) = gold_offers(shop).find(|o| o.ref_id == configured) {
            return Some(o.ref_id);
        }
        if l == 0 {
            // A configured pill that is not sold here: the cure, item 58.
            return gold_offers(shop).find(|o| x.kind == "cure" && o.ref_id == CURE_REF).map(|o| o.ref_id);
        }
    }
    let of_kind: Vec<&Offer> = gold_offers(shop)
        .filter(|o| {
            let tf = offer_tf(c, o);
            o.ref_id == configured || ((tf >> 11) & 31 == l && loot_rules::recovery_potion(tf))
        })
        .collect();
    if leveling {
        let half = c.w.me.gold / 2;
        return of_kind.iter().filter(|o| o.price.saturating_mul(60) <= half).max_by_key(|o| o.price).or_else(|| of_kind.iter().min_by_key(|o| o.price)).map(|o| o.ref_id);
    }
    of_kind.iter().max_by_key(|o| o.price).map(|o| o.ref_id)
}

/// A purchase of up to `missing`, room and gold permitting. `half`: at most half the gold
/// (leveling's potions).
fn buy(c: &Ctx, npc: u32, o: &Offer, thing: Thing, missing: u32, what: &str, half: bool) -> Job {
    let name = if o.name.is_empty() { name_of(c, o.ref_id) } else { o.name.clone() };
    let q = quantity(c, o, missing);
    if q == 0 {
        return give_up(thing, format!("town: no room in the bag for more {what} ({name}); none bought"));
    }
    let budget = if half { c.w.me.gold / 2 } else { c.w.me.gold };
    let afford = budget.checked_div(o.price).unwrap_or(u64::MAX);
    let q = (q as u64).min(afford) as u32;
    if q == 0 {
        return Job::GiveUp { thing, why: format!("town: not enough gold for {what} ({name} at {} each, {} gold)", o.price, c.w.me.gold), poor: true };
    }
    Job::Send {
        frame: cmd::shop_buy(o.tab, o.slot, q as u16, npc),
        thing,
        effect: Effect::More { ref_id: o.ref_id, before: town::count(c.w, o.ref_id) },
        what: format!("buying {q} {name}"),
    }
}
