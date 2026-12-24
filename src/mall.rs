//! The Item Mall: its catalogue and wallet as the game sends them (client item-mall-catalog.ts,
//! mall.ts, item-mall-wire.ts), and the bot's buyer (mall_orders.rs does the ordering).
//!
//! Parts (the Item Mall's projection and receipts) are ported from OpenSRO (AGPL-3.0-or-later), translated to Rust and changed: NOTICE.md.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{
    cmd::Frame,
    mall_orders::{Ask, Block, Orders, SharedLedger, Shopping, Step},
    refs::RefView,
    world::World,
};

// The X-Large HP/MP bags, the scroll packs, the reverse scroll (Item Mall only).
pub const REVERSE_REF: u32 = 3795;
pub const HP_BAG_REF: u32 = 5912;
pub const MP_BAG_REF: u32 = 5913;
pub const DAMAGE_INC_REF: u32 = 3767;
pub const DAMAGE_ABS_REF: u32 = 3768;
/// ITEM_MALL_RESURRECTION_100P_SCROLL: TID 3/3/13/6, type
/// flags 0x36EC, Param2 100 (HP and MP to 100%), Param3 100 (all the death's XP loss back;
/// opensro resurrectionscroll.go:6-17). Item Mall package PACKAGE_ITEM_MALL_RESURRECTION_100P_SCROLL
/// (refpackageitem 19967, tab MALL_CONSUME_SCROLL), 97 silk for a stack of 11
/// (refpricepolicyofitem, refscrapofpackageitem Data 11; commerce/grant.go GrantPackage).
pub const RESURRECT_REF: u32 = 3783;
/// The Item Mall's pickup pets (tab MALL_PET_B_SILK, 88 silk, 28 days, any race), cheapest found
/// first: ITEM_COS_P_MYOWON, SEOWON, SPOT_RABBIT, RABBIT_SCROLL_SILK, GOLDPIG_SCROLL_SILK, PINKPIG,
/// CAT, BROWNIE (_SCROLL).
pub const PICKUP_PET_REFS: [u32; 8] = [7489, 9265, 10367, 19225, 22619, 22620, 23311, 23313];
/// What an order may deliver (the pets are for leveling characters).
pub const MALL_ITEMS: [u32; 14] = [REVERSE_REF, RESURRECT_REF, HP_BAG_REF, MP_BAG_REF, DAMAGE_INC_REF, DAMAGE_ABS_REF, 7489, 9265, 10367, 19225, 22619, 22620, 23311, 23313];

/// A pickup pet's summoner in the bag (cossummoning.go: TID 3/2/1/2, `tf & 0x7FE == 0xCC`).
pub fn is_pickup_summoner(tf: u32) -> bool {
    tf & 0x7FE == 0xCC && tf >> 11 == 2
}

/// Control frames: 15 catalogue (and a purchase's delivery), 17 wallet push.
pub const CATALOG_CONTROL: u16 = 15;
pub const BALANCE_CONTROL: u16 = 17;

// ───────────────────────────── state ─────────────────────────────

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Offer {
    pub group: u16,
    pub shop: u8,
    pub tab: u8,
    pub slot: u8,
    pub package_id: u32,
    pub silk: u64,
    pub gift_silk: u64,
    pub purchase_limit: u32,
    pub item_ids: Vec<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct MallState {
    pub offers: Vec<Offer>,
    pub silk: u64,
    /// Beta silk earned per in-world hour, spent before bought silk (OpenSRO #4133). 0 when the
    /// server doesn't send it.
    pub earned_silk: u64,
    pub gift_silk: u64,
    pub points: u64,
    /// Moves with every answer: a catalogue, a confirmed delivery.
    pub revision: u32,
    /// The server's refusal to open the mall (no catalogue then).
    pub error: Option<String>,
}

fn num(v: &Value) -> u64 {
    v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

/// Control frame 15: the catalogue, a refusal to open, or a purchase's delivery (with `items`,
/// the bag rows, applied by the caller). Returns the delivered rows, if any.
pub fn projection(w: &mut World, p: &[u8]) -> anyhow::Result<Option<Value>> {
    let v: Value = serde_json::from_slice(p)?;
    let revision = w.mall.as_ref().map(|m| m.revision).unwrap_or(0);
    let mut state = MallState {
        silk: num(&v["silk"]),
        earned_silk: num(&v["earnedSilk"]),
        gift_silk: num(&v["giftSilk"]),
        points: num(&v["points"]),
        revision,
        ..Default::default()
    };
    if let Some(e) = v["error"].as_str().filter(|e| !e.is_empty()) {
        state.error = Some(e.to_string());
        state.revision += 1;
        w.mall = Some(state);
        return Ok(None);
    }
    state.offers = v["offers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| Offer {
            group: num(&o["group"]) as u16,
            shop: num(&o["shop"]) as u8,
            tab: num(&o["tab"]) as u8,
            slot: num(&o["slot"]) as u8,
            package_id: num(&o["packageId"]) as u32,
            silk: num(&o["silk"]),
            gift_silk: num(&o["giftSilk"]),
            purchase_limit: num(&o["purchaseLimit"]) as u32,
            item_ids: o["itemIds"].as_array().into_iter().flatten().map(|x| num(x) as u32).collect(),
        })
        .collect();
    match v.get("items").filter(|i| i.is_array()) {
        // A delivery: the new wallet waits for the receipt (0xB06D [1][0x18]).
        Some(items) => {
            w.mall_staged = Some(state);
            Ok(Some(items.clone()))
        }
        None => {
            state.revision += 1;
            w.mall = Some(state);
            Ok(None)
        }
    }
}

/// A purchase's receipt: the offer's address and the quantity of the order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MallReceipt {
    pub group: u16,
    pub shop: u8,
    pub tab: u8,
    pub slot: u8,
    pub quantity: u16,
}

impl MallReceipt {
    /// [1][0x18][u16 group][shop][tab][slot][u8 n][n x u8 bag slot][u16 quantity].
    fn read(p: &[u8]) -> Option<MallReceipt> {
        let rows = *p.get(7)? as usize;
        let q = p.get(8 + rows..10 + rows)?;
        Some(MallReceipt { group: u16::from_le_bytes([p[2], p[3]]), shop: p[4], tab: p[5], slot: p[6], quantity: u16::from_le_bytes([q[0], q[1]]) })
    }
}

/// 0xB06D [1][0x18]: the delivery is confirmed.
pub fn receipt(w: &mut World, p: &[u8]) {
    w.mall_receipts.extend(MallReceipt::read(p));
    let staged = w.mall_staged.take();
    // No catalogue in this stay (a receipt after a new entry): the receipt is kept above, but it makes
    // no mall, so the catalogue is still asked for.
    let Some(current) = w.mall.as_ref() else { return };
    let mut next = staged.unwrap_or_else(|| current.clone());
    // A delivery without offers keeps the catalogue's.
    if next.offers.is_empty() && next.error.is_none() {
        next.offers = current.offers.clone();
        next.error = current.error.clone();
    }
    next.revision = current.revision + 1;
    w.mall = Some(next);
}

impl MallState {
    /// What an order can be paid with: earned silk and bought silk together (OpenSRO's client,
    /// item-mall.ts and mall.ts: `offer.silk <= silk + earnedSilk`; mall-wallet.ts spends earned silk first).
    pub fn spendable_silk(&self) -> u64 {
        self.silk.saturating_add(self.earned_silk)
    }
}

/// Control frame 17: the wallet, while the mall is open.
pub fn balance(w: &mut World, p: &[u8]) -> anyhow::Result<()> {
    let v: Value = serde_json::from_slice(p)?;
    if let Some(m) = w.mall.as_mut() {
        m.silk = num(&v["silk"]);
        // item-mall mall.ts: a push without earnedSilk keeps the figure the client already has.
        if !v["earnedSilk"].is_null() {
            m.earned_silk = num(&v["earnedSilk"]);
        }
        m.gift_silk = num(&v["giftSilk"]);
        m.points = num(&v["points"]);
    }
    Ok(())
}

pub fn open() -> Frame {
    (CATALOG_CONTROL, vec![])
}

/// item-mall-wire.ts mallPurchasePayload: 0x706D [0x18][u16 group][shop][tab][slot][u16 qty]
/// [u32 points][u32 packageId]; one unit, paid in silk.
pub fn buy(o: &Offer) -> Frame {
    let mut p = vec![0x18];
    p.extend_from_slice(&o.group.to_le_bytes());
    p.extend_from_slice(&[o.shop, o.tab, o.slot]);
    p.extend_from_slice(&1u16.to_le_bytes());
    p.extend_from_slice(&0u32.to_le_bytes());
    p.extend_from_slice(&o.package_id.to_le_bytes());
    (0x706D, p)
}

/// The live offer for an item; a package of only this item first, then the
/// cheapest. Silk only, and only packages of items the buyer may order.
pub fn offer_for(m: &MallState, ref_id: u32) -> Option<&Offer> {
    let mut offers: Vec<&Offer> = m
        .offers
        .iter()
        .filter(|o| o.item_ids.contains(&ref_id) && o.silk > 0 && o.purchase_limit >= 1 && o.item_ids.iter().all(|i| MALL_ITEMS.contains(i)))
        .collect();
    let only = |o: &Offer| if o.item_ids.iter().all(|i| *i == ref_id) { 0 } else { 1 };
    offers.sort_by_key(|o| (only(o), o.silk));
    offers.first().copied()
}

// ───────────────────────────── settings ─────────────────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Want {
    pub on: bool,
    pub low: u32,
    pub target: u32,
}

#[derive(Debug, Clone, Default)]
pub struct MallSettings {
    pub on: bool,
    pub budget: u64,
    pub hp: Want,
    pub mp: Want,
    pub damage_inc: Want,
    pub damage_abs: Want,
    pub reverse: Want,
    /// mall.resurrect: 100% resurrection scrolls, used on death to get up
    /// where the character died (bot.rs death branch).
    pub resurrect: Want,
    /// Zero-setup leveling walks back and never uses reverse scrolls.
    pub walks_back: bool,
    /// mall.pet.on: a pickup pet when the bag holds none (one, 88 silk).
    pub pet: bool,
}

impl MallSettings {
    /// The defaults, and the old gold-merchant reverse
    /// switch (potion.restock.reverse.on) turns the Item Mall reverse switch on.
    pub fn from_profile(pr: &Value) -> MallSettings {
        let m = &pr["mall"];
        let want = |k: &str, low: u64, target: u64| Want {
            on: m[k]["on"].as_bool().unwrap_or(false),
            low: m[k]["low"].as_f64().map(|x| x.max(0.0) as u64).unwrap_or(low) as u32,
            target: m[k]["target"].as_f64().map(|x| x.max(0.0) as u64).unwrap_or(target) as u32,
        };
        let mut s = MallSettings {
            on: m["on"].as_bool().unwrap_or(false),
            budget: m["budgetSilk"].as_f64().map(|x| x.max(0.0) as u64).unwrap_or(0),
            hp: want("hp", 10, 1000),
            mp: want("mp", 10, 1000),
            damage_inc: want("damageInc", 5, 20),
            damage_abs: want("damageAbs", 5, 20),
            reverse: want("reverse", 1, 5),
            resurrect: want("resurrect", 5, 20),
            walks_back: pr["leveling"]["on"].as_bool().unwrap_or(false),
            pet: m["pet"]["on"].as_bool().unwrap_or(false),
        };
        if pr["potion"]["restock"]["reverse"]["on"].as_bool() == Some(true) {
            s.reverse.on = true;
        }
        s
    }

    /// A leveling character past leveling.regularFrom (bot.rs regular): the way back of the
    /// player's own characters, in memory only (the profile file is not rewritten). Reverse Return
    /// Scrolls are bought (the profile's own low and target when its switch is on, else 10 and 50),
    /// and 100% resurrection scrolls (likewise, else 5 and 20), and the run's budget covers the
    /// pickup pet and refills of both, unless the profile's is higher.
    /// The general switch (potion bags, scroll packs) stays the profile's.
    pub fn regular(&self) -> MallSettings {
        let mut s = self.clone();
        s.walks_back = false;
        if !s.reverse.on {
            s.reverse = REGULAR_REVERSE;
        }
        if !s.resurrect.on {
            s.resurrect = REGULAR_RESURRECT;
        }
        s.budget = s.budget.max(REGULAR_BUDGET);
        s
    }
}

/// The regular way back's reverse scroll stock.
pub const REGULAR_REVERSE: Want = Want { on: true, low: 10, target: 50 };
/// The regular characters' 100% resurrection scroll stock.
pub const REGULAR_RESURRECT: Want = Want { on: true, low: 5, target: 20 };
/// Its silk budget per run (one bot session). A package is a stack of 11 (refscrapofpackageitem
/// Data 11): the reverse scroll 14 silk, the resurrection scroll 97, the pickup pet 88. The pet,
/// a reverse refill from 10 to 50 (4 packages, 56) and a resurrection refill from 5 to 20
/// (2 packages, 194) make 338; 1200 leaves room for about eight more resurrection packages in
/// a long session.
pub const REGULAR_BUDGET: u64 = 1200;

// ───────────────────────────── the buyer ─────────────────────────────

/// Something counted in the bag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Goods {
    HpPotions,
    MpPotions,
    Item(u32),
    /// Any pickup pet summoner.
    PickupPet,
}

/// The end of a round in town: wait (with a command, maybe), done (a scroll is in the bag), or
/// a reason the way back is on foot.
#[derive(Debug, Clone, PartialEq)]
pub enum TownReverse {
    Wait(Option<Frame>),
    Done,
    Walk(String),
}

fn is_potion(tf: u32, kind: u32) -> bool {
    tf & 0x7FE == 0xEC && tf >> 11 == kind
}

/// How many of them the bag holds.
pub fn count(w: &World, refs: &RefView, goods: Goods) -> u32 {
    w.bag
        .range(w.equipment_slots..)
        .filter(|(_, s)| match goods {
            Goods::Item(id) => s.ref_id == id,
            Goods::HpPotions => refs.item(s.ref_id).is_some_and(|i| is_potion(i.type_flags, 1)),
            Goods::MpPotions => refs.item(s.ref_id).is_some_and(|i| is_potion(i.type_flags, 2)),
            Goods::PickupPet => refs.item(s.ref_id).is_some_and(|i| is_pickup_summoner(i.type_flags)),
        })
        .map(|(_, s)| s.qty.max(1))
        .sum()
}

pub fn free_slots(w: &World) -> usize {
    (w.equipment_slots..w.inventory_slots).filter(|s| !w.bag.contains_key(s)).count()
}

impl MallSettings {
    /// Anything may be bought at all.
    pub fn buys(&self) -> bool {
        self.budget > 0 && (self.on || self.reverse.on || self.resurrect.on || self.pet)
    }

    /// The reverse scroll stock, the target always above the low mark.
    pub fn reverse_stock(&self) -> Want {
        Want { target: (self.reverse.low + 1).max(self.reverse.target), ..self.reverse }
    }

    /// Likewise for the resurrection scroll.
    pub fn resurrect_stock(&self) -> Want {
        Want { target: (self.resurrect.low + 1).max(self.resurrect.target), ..self.resurrect }
    }
}

/// The game's own catalogue request: it answers once, or the request lapses.
#[derive(Default)]
pub struct CatalogueRequest {
    /// Sent, and the catalogue's revision then.
    sent: Option<(Instant, u32)>,
}

impl CatalogueRequest {
    /// A request is out. `lapsed`: one sent then will not be answered any more.
    pub fn out(&mut self, w: &World, lapsed: impl Fn(Instant) -> bool) -> bool {
        if let Some((at, rev)) = self.sent {
            if w.mall.as_ref().is_some_and(|m| m.revision > rev) || lapsed(at) {
                self.sent = None;
            }
        }
        self.sent.is_some()
    }

    pub fn send(&mut self, w: &World, now: Instant) -> Frame {
        self.sent = Some((now, w.mall.as_ref().map(|m| m.revision).unwrap_or(0)));
        open()
    }
}

/// How long the end of a round in town waits for an order.
const TOWN_WAIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub struct Buyer {
    orders: Orders,
    catalogue: CatalogueRequest,
    /// What the bot logs.
    pub log: Vec<String>,
}

impl Buyer {
    /// A buyer that spends on a run's ledger.
    pub fn new(ledger: SharedLedger) -> Buyer {
        Buyer { orders: Orders::new(ledger), ..Default::default() }
    }

    /// One line on what it is doing.
    pub fn message(&self) -> &str {
        self.orders.status()
    }

    /// What the deck's Item Mall settings show: the run's silk, what holds the buying up, and, once the
    /// mall was opened, the wallet and each good's price per package.
    pub fn json(&self, w: &World) -> Value {
        let mut out = json!({ "spent": self.orders.spent(), "note": self.message() });
        if let Some(m) = w.mall.as_ref().filter(|m| m.error.is_none()) {
            out["silk"] = json!(m.spendable_silk());
            let price = |id: u32| offer_for(m, id).map(|o| o.silk);
            let pet = PICKUP_PET_REFS.iter().filter_map(|id| price(*id)).min();
            let goods = [("reverse", price(REVERSE_REF)), ("hp", price(HP_BAG_REF)), ("mp", price(MP_BAG_REF)), ("damageInc", price(DAMAGE_INC_REF)), ("damageAbs", price(DAMAGE_ABS_REF)), ("pet", pet)];
            out["prices"] = goods.into_iter().filter_map(|(k, p)| Some((k.to_string(), json!(p?)))).collect::<serde_json::Map<_, _>>().into();
        }
        out
    }

    fn step(&mut self, w: &World, refs: &RefView, set: &MallSettings, shopping: Shopping, now: Instant) -> Step {
        let step = self.orders.step(&Ask { w, refs, set, shopping, now }, &mut self.catalogue);
        self.log.extend(self.orders.take_log());
        step
    }

    /// Why a Reverse Return Scroll cannot be ordered now, or "".
    pub fn reverse_blocked(&self, set: &MallSettings, now: Instant) -> String {
        if !set.reverse.on {
            return "Reverse Return Scroll buying is off.".into();
        }
        if set.budget == 0 {
            return "Set an Item Mall silk budget to buy Reverse Return Scrolls.".into();
        }
        match self.orders.blocked(REVERSE_REF, now) {
            Some(Block::Stopped) => "Item Mall buying is blocked after an unconfirmed order.".into(),
            Some(Block::Refused) => "The Item Mall refused the last Reverse Return Scroll order.".into(),
            None => String::new(),
        }
    }

    /// Tops up while hunting. `free`: hunting with no town round, walk or scroll under way; `busy`: an
    /// inventory transaction, a shop or the storage is open.
    pub fn tick(&mut self, w: &World, refs: &RefView, set: &MallSettings, free: bool, busy: bool, now: Instant) -> Option<Frame> {
        if busy {
            self.orders.bag_in_use(now);
            return None;
        }
        if !free || w.me.dead || w.me.gid == 0 {
            return None;
        }
        match self.step(w, refs, set, Shopping::Refills, now) {
            Step::Send(f) => Some(f),
            _ => None,
        }
    }

    /// The end of a round in town with no reverse scroll; one is ordered.
    pub fn town_reverse(&mut self, w: &World, refs: &RefView, set: &MallSettings, started: Instant, busy: bool, now: Instant) -> TownReverse {
        let have = || count(w, refs, Goods::Item(REVERSE_REF)) > 0;
        if have() && !self.orders.open() {
            return TownReverse::Done;
        }
        let blocked = self.reverse_blocked(set, now);
        let stopped = self.orders.blocked(REVERSE_REF, now) == Some(Block::Stopped);
        if !blocked.is_empty() && !stopped {
            return if have() { TownReverse::Done } else { TownReverse::Walk(blocked) };
        }
        if now.saturating_duration_since(started) > TOWN_WAIT && !self.orders.open() {
            return TownReverse::Walk(if blocked.is_empty() { "The Item Mall did not deliver a Reverse Return Scroll in time.".into() } else { blocked });
        }
        if w.me.dead || busy || w.combat.teleporting {
            self.orders.bag_in_use(now);
            return TownReverse::Wait(None);
        }
        let step = self.step(w, refs, set, Shopping::OneReverse, now);
        if have() && !self.orders.open() {
            return TownReverse::Done;
        }
        match step {
            Step::Send(f) => TownReverse::Wait(Some(f)),
            // A hard reason (no offer, budget, wallet, bag) does not change by waiting.
            Step::Cannot(why) if !self.orders.open() => TownReverse::Walk(why),
            _ => TownReverse::Wait(None),
        }
    }
}
