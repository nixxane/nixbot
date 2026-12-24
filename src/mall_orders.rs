//! Ordering from the Item Mall: what is short, one order at a time within the run's silk budget, and
//! what becomes of each order.
//!
//! Choices where the specification leaves them:
//! - Order among the four potion and scroll goods: HP bag, MP bag, damage scroll, resistance scroll.
//! - An order's outcome is taken up at every step, also within the quiet time after `bag_in_use`
//!   (settling sends nothing), but not with buying switched off.
//! - The step that settles an order sends nothing: the next order goes out at a later step.
//! - A refused good rests 30 to 120 s; an order is given up after 9.5 to 15 s; the first catalogue
//!   request of a stop goes out 5 to 10 s after it began (so it fits in the town end's 30 s), then every 5 to 30 s.

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant, SystemTime},
};

use crate::{
    cmd::Frame,
    mall::{
        self, count, free_slots, offer_for, CatalogueRequest, Goods, MallSettings, Offer, Want, DAMAGE_ABS_REF, DAMAGE_INC_REF, HP_BAG_REF, MP_BAG_REF,
        PICKUP_PET_REFS, RESURRECT_REF, REVERSE_REF,
    },
    refs::RefView,
    world::{SessionId, World},
};

/// What to order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shopping {
    /// Everything the settings keep in stock.
    Refills,
    /// Only a Reverse Return Scroll, for the way back from town: one will do.
    OneReverse,
}

/// What an order step looks at.
pub struct Ask<'a> {
    pub w: &'a World,
    pub refs: &'a RefView,
    pub set: &'a MallSettings,
    pub shopping: Shopping,
    pub now: Instant,
}

// ───────────────────────────── time and chance ─────────────────────────────

/// A catalogue request unanswered for this long has lapsed (nixxane's value).
const CATALOGUE_LAPSE: Duration = Duration::from_secs(10);

/// A small generator: the pace of orders needs spread, not secrecy.
struct Rng(u64);

impl Rng {
    fn new() -> Rng {
        static COUNTER: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let seed = nanos ^ COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        Rng(seed | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A time between `lo` and `hi` seconds.
    fn secs(&mut self, lo: f64, hi: f64) -> Duration {
        let u = (self.next() >> 11) as f64 / (1u64 << 53) as f64;
        Duration::from_secs_f64(lo + u * (hi - lo))
    }
}

// ───────────────────────────── goods ─────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Good {
    Pet,
    HpBag,
    MpBag,
    DamageInc,
    DamageAbs,
    Reverse,
    Resurrect,
}

impl Good {
    fn name(self) -> &'static str {
        match self {
            Good::Pet => "pickup pet",
            Good::HpBag => "HP potion bag",
            Good::MpBag => "MP potion bag",
            Good::DamageInc => "20% damage scroll",
            Good::DamageAbs => "20% resistance scroll",
            Good::Reverse => "Reverse Return Scroll",
            Good::Resurrect => "100% resurrection scroll",
        }
    }

    /// The item an order delivers (a pet is one of several).
    fn item(self) -> Option<u32> {
        match self {
            Good::Pet => None,
            Good::HpBag => Some(HP_BAG_REF),
            Good::MpBag => Some(MP_BAG_REF),
            Good::DamageInc => Some(DAMAGE_INC_REF),
            Good::DamageAbs => Some(DAMAGE_ABS_REF),
            Good::Reverse => Some(REVERSE_REF),
            Good::Resurrect => Some(RESURRECT_REF),
        }
    }

    fn of_item(item: u32) -> Option<Good> {
        match item {
            REVERSE_REF => Some(Good::Reverse),
            RESURRECT_REF => Some(Good::Resurrect),
            HP_BAG_REF => Some(Good::HpBag),
            MP_BAG_REF => Some(Good::MpBag),
            DAMAGE_INC_REF => Some(Good::DamageInc),
            DAMAGE_ABS_REF => Some(Good::DamageAbs),
            i if PICKUP_PET_REFS.contains(&i) => Some(Good::Pet),
            _ => None,
        }
    }

    /// What is counted in the bag for it: the HP and MP stock is every potion.
    fn goods(self) -> Goods {
        match self {
            Good::Pet => Goods::PickupPet,
            Good::HpBag => Goods::HpPotions,
            Good::MpBag => Goods::MpPotions,
            other => Goods::Item(other.item().unwrap_or(0)),
        }
    }

    fn stock(self, w: &World, refs: &RefView) -> u32 {
        count(w, refs, self.goods())
    }
}

/// An offer's address in the mall.
type Addr = (u16, u8, u8, u8);

fn addr_of(o: &Offer) -> Addr {
    (o.group, o.shop, o.tab, o.slot)
}

// ───────────────────────────── the ledger ─────────────────────────────

/// An order that has gone out and whose outcome is not known.
struct Open {
    good: Good,
    addr: Addr,
    price: u64,
    give_up: Instant,
    stock_before: u32,
    revision: u32,
    refusals: u64,
    /// A receipt for its address has come since it went out.
    receipt_seen: bool,
    /// Delivery rows were already waiting for their receipt when it went out.
    staged_at_send: bool,
    /// `World::ready_sent` when it went out: the game is told "ready" once per entry into the world
    /// (and after a teleport), so a higher count means an entry may have come between two steps, and
    /// revision moves after it prove nothing, since revisions start again at an entry.
    ready_sent: u32,
}

/// An order taken as refused: not spent, but its price is held until `hold_until`, and a receipt for
/// it may still come.
struct Held {
    good: Good,
    addr: Addr,
    price: u64,
    hold_until: Instant,
    /// A step after the hold time found no receipt for it.
    cleared: bool,
}

/// All buying is stopped.
struct Stop {
    /// The mall's revision, and `World::ready_sent`, when the first catalogue request of this stop
    /// went out in this stay.
    baseline: Option<(u32, u32)>,
    next_probe: Instant,
    /// The good whose order was never confirmed.
    good: Good,
}

/// What a run has spent and what is open of it. It outlives the bot that buys (client.rs keeps it).
#[derive(Default)]
pub struct Ledger {
    spent: u64,
    session: Option<SessionId>,
    receipts_read: usize,
    last_revision: Option<u32>,
    /// Receipts counted, and orders spent, for each address, over the whole run.
    receipts: HashMap<Addr, u64>,
    orders_spent: HashMap<Addr, u64>,
    /// Goods whose refused order turned out bought: the bot lifts their back-off.
    bought_after_all: Vec<Good>,
    open: Option<Open>,
    held: Vec<Held>,
    stop: Option<Stop>,
}

pub type SharedLedger = Arc<Mutex<Ledger>>;

enum Outcome {
    Pending,
    Delivered,
    Refused,
    Unconfirmed,
}

impl Ledger {
    fn spend(&mut self, addr: Addr, price: u64) {
        self.spent = self.spent.saturating_add(price);
        let n = self.orders_spent.entry(addr).or_insert(0);
        *n = n.saturating_add(1);
    }

    fn begin_stop(&mut self, now: Instant, rng: &mut Rng, log: &mut Vec<String>, good: Good) {
        if self.stop.is_none() {
            self.stop = Some(Stop { baseline: None, next_probe: now + rng.secs(5.0, 10.0), good });
            log.push(format!("item mall: buying stopped after the unconfirmed {} order, until the mall answers again", good.name()));
        }
    }

    fn unconfirmed(&mut self, now: Instant, rng: &mut Rng, log: &mut Vec<String>, why: &str) {
        if let Some(o) = self.open.take() {
            self.spend(o.addr, o.price);
            log.push(format!("item mall: {} order ({} silk) unconfirmed, {why}: counted as spent, not sent again", o.good.name(), o.price));
            self.begin_stop(now, rng, log, o.good);
        }
    }

    fn delivered(&mut self, log: &mut Vec<String>, arrived: Option<u32>) {
        if let Some(o) = self.open.take() {
            self.spend(o.addr, o.price);
            match arrived {
                Some(n) if n > 0 => log.push(format!("item mall: {} delivered, {n} arrived ({} silk)", o.good.name(), o.price)),
                _ => log.push(format!("item mall: {} delivered ({} silk)", o.good.name(), o.price)),
            }
        }
    }

    /// The silk held against the budget at `now`.
    fn held_silk(&self, now: Instant) -> u64 {
        self.held.iter().filter(|h| now < h.hold_until).fold(0u64, |a, h| a.saturating_add(h.price))
    }

    /// A new connection: nothing the old one lost will come.
    fn reconnected(&mut self, now: Instant, rng: &mut Rng, log: &mut Vec<String>) {
        if self.open.as_ref().is_some_and(|o| o.receipt_seen) {
            self.delivered(log, None);
        } else {
            self.unconfirmed(now, rng, log, "the connection was lost");
        }
        for h in std::mem::take(&mut self.held) {
            if h.cleared {
                continue;
            }
            self.spend(h.addr, h.price);
            log.push(format!("item mall: {} order ({} silk) taken as refused, its receipt may have been lost: counted as spent", h.good.name(), h.price));
        }
        if let Some(s) = self.stop.as_mut() {
            // The old revision proves nothing in the new world.
            s.baseline = None;
            s.next_probe = s.next_probe.min(now + rng.secs(5.0, 10.0));
        }
    }

    /// Read what the world holds: its number, receipts, and a new entry into it.
    fn sync(&mut self, w: &World, now: Instant, rng: &mut Rng, log: &mut Vec<String>) {
        if self.session != Some(w.session) {
            let fresh = self.session.is_none();
            if !fresh {
                self.reconnected(now, rng, log);
            }
            self.session = Some(w.session);
            // A new run reads none of what came before it; a reconnect reads all of the new world's.
            self.receipts_read = if fresh { w.mall_receipts.len() } else { 0 };
            self.last_revision = None;
            // The new connection's receipts come only from its own orders: counted from nothing.
            self.receipts.clear();
            self.orders_spent.clear();
        }
        // An entry since the first probe (the world told the game it is ready again): revisions start
        // again there, so the old baseline proves nothing.
        if let Some(s) = self.stop.as_mut() {
            if s.baseline.is_some_and(|(_, ready)| ready != w.ready_sent) {
                s.baseline = None;
            }
        }
        let from = self.receipts_read.min(w.mall_receipts.len());
        for r in &w.mall_receipts[from..] {
            self.receipt((r.group, r.shop, r.tab, r.slot), log);
        }
        self.receipts_read = w.mall_receipts.len();

        let revision = w.mall.as_ref().map(|m| m.revision);
        let entered = match (self.last_revision, revision) {
            (Some(_), None) => true,
            (Some(before), Some(after)) => after < before,
            _ => false,
        };
        if entered {
            if self.open.as_ref().is_some_and(|o| o.receipt_seen) {
                self.delivered(log, None);
            } else {
                self.unconfirmed(now, rng, log, "the character entered the world again");
            }
            if let Some(s) = self.stop.as_mut() {
                s.baseline = None;
            }
        }
        self.last_revision = revision;

        for h in &mut self.held {
            if now >= h.hold_until {
                h.cleared = true;
            }
        }
    }

    /// A receipt proves that an order was paid.
    fn receipt(&mut self, addr: Addr, log: &mut Vec<String>) {
        let n = self.receipts.entry(addr).or_insert(0);
        *n = n.saturating_add(1);
        let total = *n;
        if let Some(o) = self.open.as_mut().filter(|o| o.addr == addr && !o.receipt_seen) {
            o.receipt_seen = true;
            return;
        }
        let credited = self.orders_spent.get(&addr).copied().unwrap_or(0) + self.open.as_ref().is_some_and(|o| o.addr == addr && o.receipt_seen) as u64;
        if total <= credited {
            return;
        }
        // One receipt too many: an order taken as refused was bought. The dearest, if there are several.
        let dearest = self.held.iter().enumerate().filter(|(_, h)| h.addr == addr).max_by_key(|(_, h)| h.price).map(|(i, _)| i);
        if let Some(i) = dearest {
            let h = self.held.remove(i);
            self.spend(h.addr, h.price);
            self.bought_after_all.push(h.good);
            log.push(format!("item mall: a receipt came for the {} order taken as refused: counted as spent ({} silk)", h.good.name(), h.price));
        }
    }

    /// What became of the open order, if anything.
    fn settle(&mut self, w: &World, refs: &RefView, now: Instant, rng: &mut Rng, log: &mut Vec<String>) -> Outcome {
        let Some(o) = self.open.as_ref() else { return Outcome::Pending };
        let stock = o.good.stock(w, refs);
        let grown = stock > o.stock_before;
        let time_up = now >= o.give_up;
        let moved = w.mall.as_ref().is_some_and(|m| m.revision > o.revision);
        let rows_waiting = w.mall_staged.is_some() && !o.staged_at_send;
        let arrived = grown.then(|| stock - o.stock_before);
        if !o.receipt_seen && moved && w.ready_sent != o.ready_sent {
            // Revisions start again at an entry: this one proves nothing.
            self.unconfirmed(now, rng, log, "the character entered the world again");
            return Outcome::Unconfirmed;
        }
        // A receipt, or any other move of the revision, or the goods with no delivery waiting for its receipt.
        if o.receipt_seen || moved || (grown && w.mall_staged.is_none()) {
            self.delivered(log, arrived);
            return Outcome::Delivered;
        }
        // Rows came and the receipt follows at once: still open, delivered when its time is up. A refusal
        // answer in between is of something else.
        if grown || rows_waiting {
            if time_up {
                self.delivered(log, arrived);
                return Outcome::Delivered;
            }
            return Outcome::Pending;
        }
        if w.item_refusals > o.refusals {
            let code = w.last_inventory_error.unwrap_or(0);
            if let Some(o) = self.open.take() {
                log.push(format!("item mall: {} order ({} silk) refused ({code:#04x})", o.good.name(), o.price));
                self.held.push(Held { good: o.good, addr: o.addr, price: o.price, hold_until: o.give_up, cleared: false });
            }
            return Outcome::Refused;
        }
        if time_up {
            self.unconfirmed(now, rng, log, "no answer");
            return Outcome::Unconfirmed;
        }
        Outcome::Pending
    }
}

// ───────────────────────────── the orders of one bot ─────────────────────────────

/// What an order step comes to.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Send(Frame),
    /// Nothing now.
    Later,
    /// Nothing, for a reason waiting does not change.
    Cannot(String),
}

/// Why an item cannot be asked for now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// All buying is stopped: an order was never confirmed and the mall has not answered since.
    Stopped,
    /// The mall refused this item and it is too early to ask again.
    Refused,
}

/// The orders of one bot.
pub struct Orders {
    ledger: SharedLedger,
    /// The stock each good is bought up to, once its refill has begun.
    aims: HashMap<Good, u32>,
    refused_until: HashMap<Good, Instant>,
    /// The last order, and how long to wait after it.
    last_order: Option<(Instant, Duration)>,
    /// The bag, a shop or the storage was in use, and how long to keep away.
    busy: Option<(Instant, Duration)>,
    next_catalogue: Option<Instant>,
    log: Vec<String>,
    status: String,
    rng: Rng,
}

impl Default for Orders {
    fn default() -> Orders {
        Orders::new(SharedLedger::default())
    }
}

/// What looking at one good found.
enum Look {
    /// Not short, or not wanted.
    Skip,
    /// Waiting helps: a back-off, a catalogue on its way, a held price.
    Soft,
    /// Waiting does not help.
    Hard(String),
    Ready(Offer, Good),
}

fn lock(l: &SharedLedger) -> MutexGuard<'_, Ledger> {
    l.lock().unwrap_or_else(|e| e.into_inner())
}

impl Orders {
    /// Orders that go on a run's ledger.
    pub fn new(ledger: SharedLedger) -> Orders {
        Orders {
            ledger,
            aims: HashMap::new(),
            refused_until: HashMap::new(),
            last_order: None,
            busy: None,
            next_catalogue: None,
            log: vec![],
            status: String::new(),
            rng: Rng::new(),
        }
    }

    pub fn step(&mut self, ask: &Ask, catalogue: &mut CatalogueRequest) -> Step {
        let ledger = self.ledger.clone();
        let mut l = lock(&ledger);
        let (w, now) = (ask.w, ask.now);
        let lapsed = |at: Instant| now.saturating_duration_since(at) >= CATALOGUE_LAPSE;

        l.sync(w, now, &mut self.rng, &mut self.log);
        for good in l.bought_after_all.drain(..) {
            // It was a move that was refused, not the order: the good does not rest.
            self.refused_until.remove(&good);
        }

        // What became of an open order is taken up here, but not with buying switched off.
        let mut settled = false;
        if ask.set.buys() && l.open.is_some() {
            let good = l.open.as_ref().map(|o| o.good);
            match l.settle(w, ask.refs, now, &mut self.rng, &mut self.log) {
                Outcome::Pending => {}
                Outcome::Refused => {
                    settled = true;
                    if let Some(g) = good {
                        self.refused_until.insert(g, now + self.rng.secs(30.0, 120.0));
                    }
                }
                Outcome::Delivered | Outcome::Unconfirmed => settled = true,
            }
        }

        // Stopped: only read-only catalogue requests, until the mall has answered one.
        let answered = l.stop.as_ref().is_some_and(|s| s.baseline.is_some_and(|(b, ready)| ready == w.ready_sent && w.mall.as_ref().is_some_and(|m| m.revision > b)));
        if answered {
            if let Some(s) = l.stop.take() {
                self.log.push(format!("item mall: the mall answered, buying resumed (it was stopped after the unconfirmed {} order)", s.good.name()));
            }
        }
        if let Some(stop) = l.stop.as_mut() {
            self.status = format!("Item Mall buying is stopped after the unconfirmed {} order, until the mall answers.", stop.good.name());
            if now >= stop.next_probe && !catalogue.out(w, lapsed) {
                stop.baseline.get_or_insert((w.mall.as_ref().map(|m| m.revision).unwrap_or(0), w.ready_sent));
                stop.next_probe = now + self.rng.secs(5.0, 30.0);
                return Step::Send(catalogue.send(w, now));
            }
            return Step::Later;
        }

        if !ask.set.buys() {
            self.status.clear();
            return Step::Later;
        }
        if let Some(o) = l.open.as_ref() {
            self.status = format!("Waiting for the Item Mall's answer to the {} order.", o.good.name());
            return Step::Later;
        }
        if settled {
            self.status.clear();
            return Step::Later;
        }

        self.status.clear();
        let catalogue_out = catalogue.out(w, lapsed);
        let mut hard: Option<String> = None;
        let mut soft = false;
        let mut need_catalogue = false;
        let mut ready: Option<(Offer, Good)> = None;
        for (good, want) in self.goods(ask) {
            match self.look(&l, ask, good, want, &mut need_catalogue) {
                Look::Skip => {}
                Look::Soft => soft = true,
                Look::Hard(text) => {
                    hard.get_or_insert(text);
                }
                Look::Ready(offer, good) => {
                    ready = Some((offer, good));
                    break;
                }
            }
        }

        if let Some((offer, good)) = ready {
            let quiet = self.busy.is_some_and(|(at, keep)| now < at + keep);
            let pacing = self.last_order.is_some_and(|(at, gap)| now < at + gap);
            if catalogue_out || quiet || pacing {
                return Step::Later;
            }
            // In the ledger before the frame goes out.
            l.open = Some(Open {
                good,
                addr: addr_of(&offer),
                price: offer.silk,
                give_up: now + self.rng.secs(9.5, 15.0),
                stock_before: good.stock(w, ask.refs),
                revision: w.mall.as_ref().map(|m| m.revision).unwrap_or(0),
                refusals: w.item_refusals,
                receipt_seen: false,
                staged_at_send: w.mall_staged.is_some(),
                ready_sent: w.ready_sent,
            });
            self.last_order = Some((now, self.rng.secs(1.0, 3.5)));
            self.log.push(format!("item mall: buying {} ({} silk)", good.name(), offer.silk));
            return Step::Send(mall::buy(&offer));
        }
        if need_catalogue {
            if !catalogue_out && self.next_catalogue.is_none_or(|t| now >= t) {
                self.next_catalogue = Some(now + self.rng.secs(2.0, 10.0));
                return Step::Send(catalogue.send(w, now));
            }
            return Step::Later;
        }
        match hard {
            Some(text) if !soft => {
                self.status = text.clone();
                Step::Cannot(text)
            }
            Some(text) => {
                self.status = text;
                Step::Later
            }
            None => Step::Later,
        }
    }

    /// The goods to look at, in order of priority, with what is wanted of each.
    fn goods(&self, ask: &Ask) -> Vec<(Good, Want)> {
        let set = ask.set;
        let one = Want { on: true, low: 0, target: 1 };
        if ask.shopping == Shopping::OneReverse {
            return vec![(Good::Reverse, one)];
        }
        let mut goods = vec![];
        if set.pet {
            goods.push((Good::Pet, one));
        }
        if set.on {
            for (good, want) in [(Good::HpBag, set.hp), (Good::MpBag, set.mp), (Good::DamageInc, set.damage_inc), (Good::DamageAbs, set.damage_abs)] {
                if want.on {
                    goods.push((good, want));
                }
            }
        }
        if set.reverse.on && !set.walks_back {
            goods.push((Good::Reverse, set.reverse_stock()));
        }
        if set.resurrect.on {
            goods.push((Good::Resurrect, set.resurrect_stock()));
        }
        goods
    }

    fn look(&mut self, l: &Ledger, ask: &Ask, good: Good, want: Want, need_catalogue: &mut bool) -> Look {
        let (w, now, set) = (ask.w, ask.now, ask.set);
        let stock = good.stock(w, ask.refs);
        let short = match (good, ask.shopping) {
            (Good::Pet, _) => stock == 0,
            (_, Shopping::OneReverse) => {
                if stock == 0 {
                    // One scroll is the aim now, in place of a refill's.
                    self.aims.insert(good, 1);
                }
                stock == 0
            }
            _ => {
                if stock <= want.low {
                    self.aims.insert(good, want.target);
                }
                self.aims.get(&good).is_some_and(|aim| stock < *aim)
            }
        };
        if !short {
            return Look::Skip;
        }
        if self.refused_until.get(&good).is_some_and(|t| now < *t) {
            return Look::Soft;
        }
        let name = good.name();
        let Some(m) = w.mall.as_ref() else {
            *need_catalogue = true;
            return Look::Soft;
        };
        let offer = if m.error.is_some() {
            None
        } else if good == Good::Pet {
            PICKUP_PET_REFS.iter().enumerate().filter_map(|(i, r)| offer_for(m, *r).map(|o| (o.silk, i, o))).min_by_key(|(silk, i, _)| (*silk, *i)).map(|(_, _, o)| o)
        } else {
            good.item().and_then(|i| offer_for(m, i))
        };
        let Some(offer) = offer else { return Look::Hard(format!("No Item Mall offer for {name} right now.")) };
        if m.gift_silk < offer.gift_silk {
            return Look::Hard(format!("Not enough gift silk for {name}."));
        }
        // Earned silk pays too (OpenSRO item-mall.ts: price <= silk + earnedSilk).
        if m.spendable_silk() < offer.silk {
            return Look::Hard(format!("Not enough silk for {name}."));
        }
        let unspent = set.budget.saturating_sub(l.spent);
        if offer.silk > unspent {
            return Look::Hard(format!("The silk budget for this run is used up: no more {name}."));
        }
        if offer.silk > unspent.saturating_sub(l.held_silk(now)) {
            // Only a held price is in the way: its answer may free it.
            return Look::Soft;
        }
        let room = free_slots(w) > 0 || good.item().is_some_and(|i| count(w, ask.refs, Goods::Item(i)) > 0);
        if !room {
            return Look::Hard(format!("No free bag slot for {name}."));
        }
        Look::Ready(offer.clone(), good)
    }

    /// The character was busy with its bag, a shop or its storage at this time.
    pub fn bag_in_use(&mut self, now: Instant) {
        self.busy = Some((now, self.rng.secs(1.0, 3.0)));
    }

    /// An order has been sent and its outcome is not known yet.
    pub fn open(&self) -> bool {
        lock(&self.ledger).open.is_some()
    }

    pub fn blocked(&self, item: u32, now: Instant) -> Option<Block> {
        if lock(&self.ledger).stop.is_some() {
            return Some(Block::Stopped);
        }
        let good = Good::of_item(item)?;
        self.refused_until.get(&good).filter(|t| now < **t).map(|_| Block::Refused)
    }

    /// The silk this run has spent, an order on its way included.
    pub fn spent(&self) -> u64 {
        let l = lock(&self.ledger);
        l.spent.saturating_add(l.open.as_ref().map_or(0, |o| o.price))
    }

    /// The one-line state.
    pub fn status(&self) -> &str {
        &self.status
    }

    /// The lines for the character's log since the last call, each with `item mall: ` before it.
    pub fn take_log(&mut self) -> Vec<String> {
        std::mem::take(&mut self.log)
    }
}
