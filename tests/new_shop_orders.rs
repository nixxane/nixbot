//! SPEC.md section 1: the acceptance tests of the Item Mall orders, driven through `Orders::step`
//! (`Buyer::tick` lives in mall.rs and is not this piece's to write), and the town end through
//! `Buyer::town_reverse`.
//!
//! "90 spent" is seen the only way the ledger shows it: with a budget of 180, how many orders are left.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nix_native::{
    cmd::Frame,
    mall::{self, Buyer, CatalogueRequest, MallSettings, TownReverse, Want, DAMAGE_INC_REF, HP_BAG_REF, RESURRECT_REF, REVERSE_REF},
    mall_orders::{Ask, Block, Ledger, Orders, SharedLedger, Shopping, Step},
    refs::{self, RefView},
    world::{Slot, World},
};
use serde_json::{json, Value};

const BUY: [u8; 16] = [0x18, 7, 0, 1, 2, 3, 1, 0, 0, 0, 0, 0, 0x92, 0x10, 0, 0];
const REVERSE_RECEIPT: [u8; 11] = [1, 0x18, 7, 0, 1, 2, 3, 1, 20, 1, 0];
const RESURRECT_RECEIPT: [u8; 11] = [1, 0x18, 9, 0, 1, 2, 4, 1, 21, 1, 0];

fn order() -> Frame {
    (0x706D, BUY.to_vec())
}

fn is_order(s: &Step) -> bool {
    matches!(s, Step::Send((0x706D, _)))
}

fn is_open(s: &Step) -> bool {
    *s == Step::Send(mall::open())
}

fn offer(group: u16, slot: u8, package: u32, silk: u64, gift: u64, limit: u32, items: &[u32]) -> Value {
    json!({"group": group, "shop": 1, "tab": 2, "slot": slot, "packageId": package, "currencyMask": 2, "name": "x", "description": "", "icon": "a.ddj",
        "silk": silk, "giftSilk": gift, "allowsPoints": false, "purchaseLimit": limit, "itemIds": items})
}

fn reverse_offer(silk: u64) -> Value {
    offer(7, 3, 4242, silk, 0, 99, &[REVERSE_REF])
}

fn resurrect_offer(silk: u64) -> Value {
    offer(9, 4, 19967, silk, 0, 5, &[RESURRECT_REF])
}

fn cat(offers: Vec<Value>, silk: u64, gift: u64) -> Value {
    json!({"tabs": [], "offers": offers, "silk": silk, "giftSilk": gift, "points": 0})
}

fn settings() -> MallSettings {
    MallSettings { on: true, budget: 1500, reverse: Want { on: true, low: 10, target: 50 }, ..Default::default() }
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = 100_003;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w
}

struct Rig {
    w: World,
    o: Orders,
    cat: CatalogueRequest,
    r: RefView,
    set: MallSettings,
    shopping: Shopping,
    t0: Instant,
    /// What the catalogue says, as the mall would send it again.
    catalogue: Value,
    log: Vec<String>,
}

impl Rig {
    fn new(set: MallSettings) -> Rig {
        Rig::on(set, SharedLedger::default(), world())
    }

    fn on(set: MallSettings, ledger: SharedLedger, w: World) -> Rig {
        Rig {
            w,
            o: Orders::new(ledger),
            cat: CatalogueRequest::default(),
            r: RefView::new(refs::empty()),
            set,
            shopping: Shopping::Refills,
            t0: Instant::now(),
            catalogue: cat(vec![reverse_offer(90)], 2000, 0),
            log: vec![],
        }
    }

    /// A rig with scrolls in the bag and the catalogue already here.
    fn ready(set: MallSettings, scrolls: u32) -> Rig {
        let mut g = Rig::new(set);
        g.bag(REVERSE_REF, scrolls, 20);
        g.answer();
        g
    }

    fn at(&self, s: f64) -> Instant {
        self.t0 + Duration::from_secs_f64(s)
    }

    fn bag(&mut self, item: u32, qty: u32, slot: u8) {
        if qty == 0 {
            self.w.bag.remove(&slot);
        } else {
            self.w.bag.insert(slot, Slot { ref_id: item, qty, ..Default::default() });
        }
    }

    fn step(&mut self, s: f64) -> Step {
        let ask = Ask { w: &self.w, refs: &self.r, set: &self.set, shopping: self.shopping, now: self.at(s) };
        let step = self.o.step(&ask, &mut self.cat);
        self.log.extend(self.o.take_log());
        step
    }

    /// The catalogue arrives.
    fn answer(&mut self) {
        self.w.apply(15, self.catalogue.to_string().as_bytes(), &self.r);
    }

    fn set_catalogue(&mut self, c: Value) {
        self.catalogue = c;
        self.answer();
    }

    /// A delivery: the rows (bag slot `slot` now holds `qty` of `item`), then the receipt.
    fn rows(&mut self, item: u32, qty: u32, slot: u8) {
        let mut v = self.catalogue.clone();
        v["items"] = json!([]);
        self.w.apply(15, v.to_string().as_bytes(), &self.r);
        self.bag(item, qty, slot);
    }

    fn receipt(&mut self, bytes: &[u8]) {
        self.w.apply(0xB06D, bytes, &self.r);
    }

    fn deliver(&mut self, qty: u32) {
        self.rows(REVERSE_REF, qty, 20);
        self.receipt(&REVERSE_RECEIPT);
    }

    /// A receipt with no bag change.
    fn deliver_quiet(&mut self) {
        let mut v = self.catalogue.clone();
        v["items"] = json!([]);
        self.w.apply(15, v.to_string().as_bytes(), &self.r);
        self.receipt(&REVERSE_RECEIPT);
    }

    fn refuse(&mut self, code: u8) {
        self.receipt(&[2, code]);
    }

    /// Step every 100 ms from `from` for `secs`, answering catalogue requests and delivering every
    /// order by receipt alone: when the orders sent are (as seconds), and the last step's result.
    fn run(&mut self, from: f64, secs: f64) -> (Vec<f64>, Step) {
        let mut sent = vec![];
        let mut last = Step::Later;
        let mut s = from;
        while s <= from + secs {
            last = self.step(s);
            if is_order(&last) {
                sent.push(s);
                self.deliver_quiet();
            } else if is_open(&last) {
                self.answer();
            }
            s += 0.1;
        }
        (sent, last)
    }

    /// How many more orders this ledger lets out.
    fn orders_left(&mut self, from: f64) -> usize {
        self.run(from, 150.0).0.len()
    }

    /// A new entry into the world as the program sees it at the bot's next step: the bootstrap, then
    /// the spawn's end, where the world tells the game it is ready (the bot does not step before).
    fn enter(&mut self) {
        self.w.bootstrap(&json!({"character": {}}), &self.r);
        self.w.apply(0x330A, &[], &self.r);
        assert!(!self.w.need_ready, "the spawn's end told the game it is ready");
    }

    fn blocked(&self, s: f64) -> Option<Block> {
        self.o.blocked(REVERSE_REF, self.at(s))
    }
}

fn shared() -> SharedLedger {
    Arc::new(Mutex::new(Ledger::default()))
}

// ───────────────────────────── 1 to 6 ─────────────────────────────

#[test]
fn t01_no_catalogue_asks_waits_then_orders() {
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    assert!(is_open(&g.step(0.0)));
    assert_eq!(g.step(1.0), Step::Later);
    g.answer();
    assert_eq!(g.step(2.0), Step::Send(order()));
}

#[test]
fn t02_an_unanswered_catalogue_request_is_followed_by_another() {
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    let mut opens = vec![];
    let mut s = 0.0;
    while s <= 40.0 {
        let step = g.step(s);
        assert!(step == Step::Later || is_open(&step), "{step:?}");
        if is_open(&step) {
            opens.push(s);
        }
        s += 0.1;
    }
    assert!(opens.len() >= 2, "{opens:?}");
    assert_eq!(opens[0], 0.0);
    // Not while the first is out (it lapses after about 10 s), and within half a minute.
    assert!(opens[1] - opens[0] >= 9.9 && opens[1] - opens[0] <= 30.0, "{opens:?}");
}

#[test]
fn t03_the_order_and_the_low_mark() {
    let mut g = Rig::ready(settings(), 3);
    let step = g.step(0.0);
    assert_eq!(step, Step::Send(order()));
    let Step::Send((_, p)) = step else { unreachable!() };
    assert_eq!((p.len(), &p[6..8], &p[8..12]), (16, &[1u8, 0][..], &[0u8; 4][..]), "quantity 1, points 0");
    let mut g = Rig::ready(settings(), 11);
    assert_eq!(g.run(0.0, 20.0).0.len(), 0, "11 in a fresh run: none");
    let mut g = Rig::ready(settings(), 10);
    assert!(is_order(&g.step(0.0)), "10: an order");
}

#[test]
fn t04_a_refill_goes_on_to_the_target_and_stays_there() {
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver(14);
    assert_eq!(g.step(0.5), Step::Later, "the step that settles orders nothing");
    let mut s = 1.0;
    let mut stock = 14;
    let mut orders = 1;
    while s < 400.0 && stock < 50 {
        if is_order(&g.step(s)) {
            orders += 1;
            stock += 11;
            g.deliver(stock);
        }
        s += 0.5;
    }
    assert!(stock >= 50 && orders == 5, "{stock} {orders}");
    assert_eq!(g.run(s, 30.0).0.len(), 0, "at the target: stops");
    // Used some: 49, an order again in the same run.
    g.bag(REVERSE_REF, 49, 20);
    let mut again = false;
    let mut t = s + 31.0;
    while t < s + 61.0 && !again {
        again = is_order(&g.step(t));
        t += 0.1;
    }
    assert!(again, "49: an order again in the same run");
    // A new run at 49: none.
    let mut fresh = Rig::ready(settings(), 49);
    assert_eq!(fresh.run(0.0, 30.0).0.len(), 0);
}

#[test]
fn t05_stepped_every_100ms_with_no_answer_sends_once() {
    let mut g = Rig::ready(settings(), 3);
    let mut frames = 0;
    let mut s = 0.0;
    while s <= 9.0 {
        if let Step::Send(_) = g.step(s) {
            frames += 1;
        }
        s += 0.1;
    }
    assert_eq!(frames, 1);
}

#[test]
fn t06_orders_keep_their_pace() {
    for _ in 0..20 {
        let mut g = Rig::ready(settings(), 3);
        let (sent, _) = g.run(0.0, 30.0);
        assert!(sent.len() >= 3, "{sent:?}");
        for pair in sent.windows(2) {
            assert!(pair[1] - pair[0] >= 1.0 - 1e-9, "{sent:?}");
        }
        assert!(sent[1] - sent[0] <= 4.0, "{sent:?}");
        assert_eq!(sent[0], 0.0, "the first of a run does not wait");
    }
}

// ───────────────────────────── 7 to 16 ─────────────────────────────

#[test]
fn t07_the_budget() {
    let set = |budget| MallSettings { budget, ..settings() };
    // 100: one, then none, and the message says budget.
    let mut g = Rig::ready(set(100), 3);
    let (sent, last) = g.run(0.0, 30.0);
    assert_eq!(sent.len(), 1);
    assert!(g.o.status().contains("budget"), "{}", g.o.status());
    assert!(matches!(&last, Step::Cannot(t) if t.contains("budget")), "{last:?}");
    // 90: one. 89: none.
    assert_eq!(Rig::ready(set(90), 3).run(0.0, 30.0).0.len(), 1);
    let mut g = Rig::ready(set(89), 3);
    assert_eq!(g.run(0.0, 30.0).0.len(), 0);
    assert!(g.o.status().contains("budget"));
    // 0: no frame at all, not even the catalogue.
    let mut g = Rig::new(set(0));
    g.bag(REVERSE_REF, 3, 20);
    let mut s = 0.0;
    while s < 40.0 {
        assert_eq!(g.step(s), Step::Later);
        s += 0.5;
    }
}

#[test]
fn t08_delivered_refused_delivered_with_a_budget_of_180() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver_quiet();
    let mut s = 0.1;
    let mut second = None;
    while second.is_none() && s < 20.0 {
        if is_order(&g.step(s)) {
            second = Some(s);
        }
        s += 0.1;
    }
    let second = second.expect("a second order");
    g.refuse(0x80);
    // After the back-off a third goes out, and is delivered.
    let mut third = None;
    let mut s = second + 0.1;
    while third.is_none() && s < 300.0 {
        if is_order(&g.step(s)) {
            third = Some(s);
        }
        s += 0.1;
    }
    assert!(third.expect("a third order") - second >= 30.0, "the refused good rests");
    g.deliver_quiet();
    let (more, last) = g.run(s, 60.0);
    assert!(more.is_empty(), "both deliveries are spent: 180");
    assert!(matches!(last, Step::Cannot(t) if t.contains("budget")));
}

#[test]
fn t09_one_lost_order_costs_90_and_the_mall_answering_lets_one_more_out() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    // Never answered. The mall answers the probe later; then one more order, then no more.
    let (sent, _) = g.run(0.1, 200.0);
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn t10_a_refusal_rests_its_good_and_the_others_go_on() {
    let set = MallSettings { budget: 100_000, resurrect: Want { on: true, low: 5, target: 20 }, ..settings() };
    let mut g = Rig::ready(set, 3);
    g.bag(RESURRECT_REF, 5, 21);
    g.set_catalogue(cat(vec![reverse_offer(90), resurrect_offer(97)], 100_000, 0));
    assert_eq!(g.step(0.0), Step::Send(order()));
    g.refuse(0x80);
    assert_eq!(g.step(1.0), Step::Later);
    assert!(g.log.iter().any(|l| l.starts_with("item mall: ") && l.contains("Reverse Return Scroll") && l.contains("0x80")), "{:?}", g.log);
    assert_eq!(g.blocked(5.0), Some(Block::Refused));
    // The resurrection scrolls, also short, are ordered meanwhile.
    let mut frames = vec![];
    let mut s = 1.1;
    while s <= 10.0 {
        let step = g.step(s);
        if let Step::Send((0x706D, p)) = &step {
            frames.push(p[1]);
            g.rows(RESURRECT_REF, 5 + 11 * frames.len() as u32, 21);
            g.receipt(&RESURRECT_RECEIPT);
        }
        s += 0.1;
    }
    assert!(!frames.is_empty() && frames.iter().all(|g| *g == 9), "{frames:?}");
    // Within about two minutes the scroll is ordered again.
    let mut again = None;
    let mut s = 10.0;
    while again.is_none() && s < 140.0 {
        if let Step::Send((0x706D, p)) = g.step(s) {
            if p[1] == 7 {
                again = Some(s);
            }
        }
        s += 0.1;
    }
    assert!(again.is_some_and(|t| t <= 125.0), "{again:?}");
}

#[test]
fn t11_a_target_change_waits_for_the_next_low_mark() {
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver(35);
    g.step(0.5);
    g.set.reverse.target = 30;
    let mut s = 1.0;
    let mut stock = 35;
    while stock < 50 {
        assert!(s < 100.0);
        if is_order(&g.step(s)) {
            stock += 11;
            g.deliver(stock);
        }
        s += 0.5;
    }
    assert_eq!(stock, 57, "bought on past the new target of 30, up to the old aim of 50 (two packages of 11 from 35)");
    assert_eq!(g.run(s, 20.0).0.len(), 0);
    // At or below low: to 30 from now on.
    g.bag(REVERSE_REF, 9, 20);
    let mut stock = 9;
    let mut orders = 0;
    let mut s = s + 21.0;
    let end = s + 200.0;
    while stock < 30 && s < end {
        if is_order(&g.step(s)) {
            orders += 1;
            stock += 11;
            g.deliver(stock);
        }
        s += 0.5;
    }
    assert_eq!((stock, orders), (31, 2));
    assert_eq!(g.run(s, 20.0).0.len(), 0, "30 reached: no more");
}

#[test]
fn t12_to_t13_other_answers_say_nothing_about_an_open_order() {
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    g.receipt(&[1, 9, 30, 1, 0]);
    g.w.apply(17, br#"{"silk": 1910, "giftSilk": 0, "points": 0}"#, &g.r);
    g.w.apply(17, br#"{"silk": 2500, "giftSilk": 0, "points": 0}"#, &g.r);
    for s in 1..=8 {
        assert_eq!(g.step(s as f64), Step::Later);
        assert!(g.o.open());
    }
    assert!(g.log.iter().all(|l| !l.contains("refused")), "{:?}", g.log);
    assert_eq!(g.blocked(8.0), None);
}

#[test]
fn t14_a_refused_bag_move_then_the_delivery_is_90_in_all() {
    for steps_between in [false, true] {
        let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
        assert!(is_order(&g.step(0.0)));
        g.refuse(0x07);
        if steps_between {
            g.step(1.0);
        }
        g.deliver(50); // at the target: nothing else goes out in this step
        g.step(2.0);
        assert!(!g.o.open());
        assert_eq!(g.blocked(2.0), None);
        // 90 spent, not 180 and not 0.
        g.bag(REVERSE_REF, 3, 20);
        assert_eq!(g.orders_left(200.0), 1, "steps between: {steps_between}");
    }
}

#[test]
fn t15_rows_then_receipt_and_rows_without_receipt() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.rows(REVERSE_REF, 14, 20);
    let mut s = 0.1;
    while s <= 2.1 {
        assert!(!is_order(&g.step(s)), "no second order before the receipt");
        assert!(g.o.open(), "still open at {s}");
        s += 0.1;
    }
    g.receipt(&REVERSE_RECEIPT);
    g.step(2.2);
    assert!(!g.o.open());
    g.bag(REVERSE_REF, 3, 20);
    assert_eq!(g.run(2.3, 150.0).0.len(), 1, "90 spent once");

    // The rows but never the receipt.
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.rows(REVERSE_REF, 14, 20);
    let mut s = 0.1;
    while s <= 15.1 && !g.log.iter().any(|l| l.contains("delivered")) {
        assert!(!is_order(&g.step(s)));
        s += 0.1;
    }
    assert!(g.log.iter().any(|l| l.contains("delivered")), "delivered within 15 s: {:?}", g.log);
    assert!(!g.o.open());
    assert_eq!(g.blocked(s), None, "not stopped");
    // Ordering goes on (the bag is at 14, under the target of 50), and 90 was spent: one more.
    let (sent, _) = g.run(s + 0.1, 100.0);
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn t16_a_receipt_proves_payment_whenever_it_comes() {
    let set = || MallSettings { budget: 180, ..settings() };
    // Order, a refusal taken as one, no more steps, delivery and receipt, a new entry, a step.
    let mut g = Rig::ready(set(), 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(1.0);
    g.deliver(14);
    g.enter();
    g.bag(REVERSE_REF, 3, 20);
    g.step(2.0);
    assert_eq!(g.blocked(2.0), None);
    g.answer();
    assert_eq!(g.orders_left(3.0), 1, "90 spent");

    // The same with the order still open at the receipt: 90 once, not stopped.
    let mut g = Rig::ready(set(), 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver(14);
    g.enter();
    g.bag(REVERSE_REF, 3, 20);
    g.step(2.0);
    assert_eq!(g.blocked(2.0), None, "not stopped");
    g.answer();
    assert_eq!(g.orders_left(3.0), 1);

    // Budget 180: A of 90, a refusal; within 5 s no order of 91 or more for another good.
    let two = |_price: u64| MallSettings { budget: 180, resurrect: Want { on: true, low: 5, target: 20 }, ..settings() };
    let setup = || {
        let mut g = Rig::ready(two(91), 3);
        g.bag(RESURRECT_REF, 5, 21);
        g.set_catalogue(cat(vec![reverse_offer(90), resurrect_offer(91)], 2000, 0));
        assert_eq!(g.step(0.0), Step::Send(order()));
        g.refuse(0x07);
        g
    };
    let mut g = setup();
    let mut s = 0.5;
    while s <= 5.0 {
        let step = g.step(s);
        assert!(!is_order(&step), "{s}: {step:?}");
        s += 0.1;
    }
    // With A's receipt, 90 is left: still no 91.
    g.deliver_quiet();
    let mut s = 5.1;
    while s < 65.0 {
        // The scroll itself (90) fits the 90 left; the 91 one never does.
        assert!(!matches!(g.step(s), Step::Send((0x706D, p)) if p[1] == 9), "{s}");
        s += 0.1;
    }
    // With no receipt for 16 s, 180 is left: the 91 one goes out.
    let mut g = setup();
    g.step(0.5);
    let mut got = false;
    let mut s = 16.0;
    while s <= 30.0 && !got {
        got = matches!(g.step(s), Step::Send((0x706D, p)) if p[1] == 9);
        s += 0.1;
    }
    assert!(got, "180 is left");

    // Order, refusal, then the delivery and receipt after all: 90 spent.
    let mut g = Rig::ready(set(), 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(1.0);
    let mut s = 1.1;
    while s <= 20.0 {
        g.step(s);
        s += 0.1;
    }
    g.deliver_quiet();
    // The receipt shows the refused order was bought (90 spent); the refusal was of something else, so
    // the scroll does not rest: one more fits the 90 left.
    assert!(is_order(&g.step(20.5)));
    g.deliver_quiet();
    assert_eq!(g.orders_left(21.0), 0, "90 and 90 are 180");

    // The same with the next order for the same scroll already out when the receipt comes.
    let mut g = Rig::ready(set(), 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(1.0);
    let mut s = 1.1;
    let mut b = None;
    while b.is_none() && s < 200.0 {
        if is_order(&g.step(s)) {
            b = Some(s);
        }
        s += 0.1;
    }
    assert!(b.is_some(), "B goes out after the back-off");
    g.deliver_quiet(); // A's receipt, while B is open
    g.step(s + 0.1);
    assert!(!g.o.open(), "B is taken as delivered");
    g.deliver_quiet(); // B's own receipt
    let (sent, last) = g.run(s + 0.2, 200.0);
    assert!(sent.is_empty(), "180 spent, two receipts seen: {sent:?}");
    assert!(matches!(last, Step::Cannot(t) if t.contains("budget")));
}

// ───────────────────────────── 17 to 20 ─────────────────────────────

fn lost_order(set: MallSettings) -> Rig {
    let mut g = Rig::ready(set, 3);
    assert!(is_order(&g.step(0.0)));
    g
}

#[test]
fn t17_a_lost_order_stops_all_buying() {
    // Two goods short (the resurrection scrolls too): nothing is ordered for either while stopped.
    let set = MallSettings { resurrect: Want { on: true, low: 5, target: 20 }, budget: 100_000, ..settings() };
    let mut g2 = Rig::new(set);
    g2.bag(REVERSE_REF, 3, 20);
    g2.catalogue = cat(vec![reverse_offer(90), resurrect_offer(97)], 100_000, 0);
    g2.answer();
    assert!(is_order(&g2.step(0.0)));
    let mut opens = vec![];
    let mut s = 0.1;
    while s <= 16.0 {
        let step = g2.step(s);
        assert!(!is_order(&step), "no second order: {s}");
        if is_open(&step) {
            opens.push(s);
        }
        s += 0.1;
    }
    assert_eq!(g2.blocked(16.0), Some(Block::Stopped));
    assert!(g2.o.open() == false);
    // Silent for ten minutes: only catalogue requests, at least 5 s apart; the first within 30 s of the stop.
    let mut s = 16.1;
    while s <= 600.0 {
        let step = g2.step(s);
        assert!(step == Step::Later || is_open(&step), "{step:?}");
        if is_open(&step) {
            opens.push(s);
        }
        s += 0.1;
    }
    assert!(opens[0] <= 30.0 + 16.0, "{opens:?}");
    for pair in opens.windows(2) {
        assert!(pair[1] - pair[0] >= 9.9, "no second request while one is out: {opens:?}");
    }
    assert!(opens.len() >= 20, "{opens:?}");
}

/// A stopped rig whose first probe has gone out.
fn stopped() -> (Rig, f64) {
    let mut g = lost_order(settings());
    let mut s = 0.1;
    loop {
        let step = g.step(s);
        assert!(!is_order(&step));
        if is_open(&step) {
            return (g, s);
        }
        s += 0.1;
        assert!(s < 60.0, "a catalogue request within 30 s of the stop");
    }
}

#[test]
fn t18_a_catalogue_ends_the_stop_and_the_stock_is_counted_afresh() {
    // The scrolls had arrived and the stock is at the target: no order.
    let (mut g, s) = stopped();
    assert_eq!(g.blocked(s), Some(Block::Stopped));
    g.bag(REVERSE_REF, 50, 20);
    g.answer();
    let (sent, _) = g.run(s + 0.1, 30.0);
    assert!(sent.is_empty());
    assert_eq!(g.blocked(s + 31.0), None);
    // Otherwise one order within a few seconds.
    let (mut g, s) = stopped();
    g.answer();
    let mut got = None;
    let mut t = s + 0.1;
    while got.is_none() && t < s + 6.0 {
        if is_order(&g.step(t)) {
            got = Some(t);
        }
        t += 0.1;
    }
    assert!(got.is_some());
    assert_eq!(g.blocked(t), None);
}

#[test]
fn t19_a_wallet_push_does_not_end_the_stop() {
    let (mut g, s) = stopped();
    g.w.apply(17, br#"{"silk": 5000, "giftSilk": 0, "points": 0}"#, &g.r);
    for k in 1..=100 {
        assert!(!is_order(&g.step(s + k as f64 * 0.2)));
    }
    assert_eq!(g.blocked(s + 20.0), Some(Block::Stopped));
}

#[test]
fn t20_a_new_entry_into_the_world_with_an_order_open() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.enter();
    g.bag(REVERSE_REF, 50, 20);
    let mut opens = 0;
    let mut s = 0.1;
    while s <= 60.0 {
        let step = g.step(s);
        assert!(!is_order(&step), "not sent again");
        opens += is_open(&step) as u32;
        if is_open(&step) {
            break;
        }
        s += 0.1;
    }
    assert_eq!(opens, 1, "a probe goes out");
    assert_eq!(g.blocked(s), Some(Block::Stopped));
    // After a catalogue the stock is counted from the new bag (50: nothing), then it goes down.
    g.answer();
    assert_eq!(g.run(s + 0.1, 30.0).0.len(), 0);
    assert_eq!(g.blocked(s + 31.0), None);
    g.bag(REVERSE_REF, 3, 20);
    assert_eq!(g.run(s + 32.0, 100.0).0.len(), 1, "90 was spent");
}

// ───────────────────────────── 21 to 29 ─────────────────────────────

#[test]
fn t21_offers() {
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    g.catalogue = cat(vec![offer(8, 4, 4243, 60, 0, 99, &[REVERSE_REF, 9999]), reverse_offer(90)], 2000, 0);
    g.answer();
    assert_eq!(g.step(0.0), Step::Send(order()), "the scroll alone, not the bundle");
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    g.catalogue = cat(vec![offer(7, 3, 4242, 90, 0, 0, &[REVERSE_REF])], 2000, 0);
    g.answer();
    assert!(matches!(g.step(0.0), Step::Cannot(t) if t == "No Item Mall offer for Reverse Return Scroll right now."));
}

#[test]
fn t22_the_wallet() {
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    g.set_catalogue(cat(vec![reverse_offer(90)], 89, 0));
    assert_eq!(g.step(0.0), Step::Cannot("Not enough silk for Reverse Return Scroll.".into()));
    assert_eq!(g.o.status(), "Not enough silk for Reverse Return Scroll.");
    let mut g = Rig::new(MallSettings { budget: 50, ..settings() });
    g.bag(REVERSE_REF, 3, 20);
    g.set_catalogue(cat(vec![reverse_offer(90)], 89, 0));
    assert_eq!(g.step(0.0), Step::Cannot("Not enough silk for Reverse Return Scroll.".into()), "the wallet's text first");
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    g.set_catalogue(cat(vec![offer(7, 3, 4242, 90, 1, 99, &[REVERSE_REF])], 2000, 0));
    assert_eq!(g.step(0.0), Step::Cannot("Not enough gift silk for Reverse Return Scroll.".into()));
}

#[test]
fn t23_the_bag() {
    let full = |g: &mut Rig| {
        for slot in 13..45 {
            g.bag(1, 1, slot);
        }
    };
    let mut g = Rig::new(settings());
    full(&mut g);
    g.answer();
    assert_eq!(g.step(0.0), Step::Cannot("No free bag slot for Reverse Return Scroll.".into()));
    let mut g = Rig::new(settings());
    full(&mut g);
    g.bag(REVERSE_REF, 3, 20);
    g.answer();
    assert!(is_order(&g.step(0.0)), "a stack of the scroll takes it");
    // A pet always needs a free slot.
    let mut g = Rig::new(MallSettings { pet: true, budget: 500, ..Default::default() });
    full(&mut g);
    g.bag(7489, 1, 20);
    g.set_catalogue(cat(vec![offer(21, 0, 20013, 88, 0, 1, &[7489])], 500, 0));
    assert_eq!(g.step(0.0), Step::Cannot("No free bag slot for pickup pet.".into()));
}

#[test]
fn t24_the_pet_comes_first_and_only_one() {
    let mut r = RefView::new(refs::empty());
    let summoner = refs::ItemRef { type_flags: 0xCC | (2 << 11), name: "Cat".into(), codename: "ITEM_COS_P_CAT_SCROLL".into(), params: [0; 4], fields: Default::default() };
    r.local.items.insert(23311, summoner);
    let pets = cat(vec![offer(20, 0, 25904, 88, 0, 1, &[23311]), offer(21, 1, 20013, 88, 0, 1, &[7489]), reverse_offer(90)], 500, 0);
    let mut g = Rig::new(MallSettings { budget: 88, pet: true, reverse: Want { on: true, low: 10, target: 50 }, ..Default::default() });
    g.r = r;
    g.set_catalogue(pets);
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!("an order") };
    assert_eq!(&p[1..3], &21u16.to_le_bytes(), "the earlier in the list on equal price (Myowon)");
    // Delivered: a summoner is in the bag, and no second pet ever; budget is gone anyway.
    g.bag(23311, 1, 20);
    g.deliver_quiet();
    g.receipt(&[1, 0x18, 21, 0, 1, 2, 1, 1, 20, 1, 0]);
    let (sent, _) = g.run(1.0, 60.0);
    assert!(sent.is_empty(), "{sent:?}");
    assert!(g.log.iter().any(|l| l.contains("pickup pet") && !l.contains("buying")), "{:?}", g.log);
    // With the budget not the limit: still no second pet while the summoner is in the bag.
    g.set.budget = 5000;
    g.set.reverse.on = false;
    let (sent, last) = g.run(70.0, 120.0);
    assert!(sent.is_empty(), "no second pet while a summoner is in the bag: {sent:?}");
    assert_eq!(last, Step::Later);
}

#[test]
fn a_pet_is_the_cheapest_and_on_a_tie_the_earlier_in_the_list() {
    let pets = |prices: [u64; 3]| cat(vec![offer(20, 0, 1, prices[0], 0, 1, &[23311]), offer(21, 1, 2, prices[1], 0, 1, &[9265]), offer(22, 2, 3, prices[2], 0, 1, &[7489])], 5000, 0);
    // Cat (last in the list) 88, Seowon 88, Myowon 90: the cheapest, and of the two the earlier (Seowon, 9265).
    let mut g = Rig::new(MallSettings { budget: 500, pet: true, ..Default::default() });
    g.set_catalogue(pets([88, 88, 90]));
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!() };
    assert_eq!(&p[1..3], &21u16.to_le_bytes());
    // The cheapest alone is the Cat now.
    let mut g = Rig::new(MallSettings { budget: 500, pet: true, ..Default::default() });
    g.set_catalogue(pets([80, 88, 90]));
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!() };
    assert_eq!(&p[1..3], &20u16.to_le_bytes());
    // Dearer offers than the budget allows are not taken instead: the cheapest is over budget, so nothing.
    let mut g = Rig::new(MallSettings { budget: 85, pet: true, ..Default::default() });
    g.set_catalogue(pets([88, 88, 90]));
    assert!(matches!(g.step(0.0), Step::Cannot(t) if t.contains("budget") && t.contains("pickup pet")));
}

#[test]
fn t24b_pet_and_scrolls_both_short_the_pet_first() {
    let mut g = Rig::new(MallSettings { budget: 5000, pet: true, reverse: Want { on: true, low: 10, target: 50 }, ..Default::default() });
    g.bag(REVERSE_REF, 3, 20);
    g.set_catalogue(cat(vec![offer(21, 1, 20013, 88, 0, 1, &[7489]), reverse_offer(90)], 5000, 0));
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!() };
    assert_eq!(&p[1..3], &21u16.to_le_bytes());
}

#[test]
fn t25_walks_back_and_the_general_switch() {
    let mut g = Rig::ready(MallSettings { walks_back: true, ..settings() }, 3);
    assert_eq!(g.run(0.0, 20.0).0.len(), 0, "no reverse scroll while hunting");
    // `on` off: no potion bags (HP bag wanted), reverse and resurrection still.
    let set = MallSettings {
        on: false,
        hp: Want { on: true, low: 10, target: 100 },
        resurrect: Want { on: true, low: 5, target: 20 },
        budget: 100_000,
        ..settings()
    };
    let mut g = Rig::ready(set, 3);
    g.bag(RESURRECT_REF, 5, 21);
    g.set_catalogue(cat(vec![reverse_offer(90), resurrect_offer(97), offer(30, 5, 5912, 40, 0, 99, &[HP_BAG_REF]), offer(31, 6, 3767, 40, 0, 99, &[DAMAGE_INC_REF])], 100_000, 0));
    let (sent, _) = g.run(0.0, 40.0);
    assert!(!sent.is_empty());
    // With `on`, the HP bag goes first of the four, then the scrolls.
    let mut g = Rig::ready(MallSettings { hp: Want { on: true, low: 10, target: 100 }, ..settings() }, 3);
    g.set_catalogue(cat(vec![reverse_offer(90), offer(30, 5, 5912, 40, 0, 99, &[HP_BAG_REF])], 100_000, 0));
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!() };
    assert_eq!(&p[1..3], &30u16.to_le_bytes());
}

#[test]
fn t26_busy_keeps_orders_away_for_a_while() {
    for _ in 0..10 {
        let mut g = Rig::ready(settings(), 3);
        g.o.bag_in_use(g.at(0.0));
        let mut s = 0.0;
        while s < 1.0 {
            assert!(!is_order(&g.step(s)), "{s}");
            s += 0.1;
        }
        assert!(is_order(&g.step(3.0)), "three seconds later one");
    }
}

#[test]
fn t27_a_receipt_during_a_walk_and_probes_while_switched_off() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver_quiet(); // while no step runs
    g.step(60.0);
    assert!(!g.o.open());
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
    assert_eq!(g.blocked(60.0), None, "delivered, not stopped, though 60 s passed");
    assert_eq!(g.run(61.0, 150.0).0.len(), 1, "90 spent");
    // Stopped and switched off: catalogue requests go on.
    let (mut g, s) = stopped();
    g.set = MallSettings::default();
    let mut opens = 0;
    let mut t = s + 0.1;
    while t < s + 200.0 {
        let step = g.step(t);
        assert!(step == Step::Later || is_open(&step));
        opens += is_open(&step) as u32;
        t += 0.1;
    }
    assert!(opens >= 3, "{opens}");
}

fn town_world(r: &RefView) -> World {
    let mut w = world();
    w.apply(15, cat(vec![reverse_offer(90)], 2000, 0).to_string().as_bytes(), r);
    w
}

#[test]
fn t28_the_town_end() {
    let r = RefView::new(refs::empty());
    let t0 = Instant::now();
    let at = |s: f64| t0 + Duration::from_secs_f64(s);
    let set = settings();
    // Wait with the catalogue request, wait with the order, done when it lands.
    let mut w = world();
    let mut b = Buyer::default();
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Wait(Some(mall::open())));
    w.apply(15, cat(vec![reverse_offer(90)], 2000, 0).to_string().as_bytes(), &r);
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, at(1.0)), TownReverse::Wait(Some(order())));
    w.apply(15, json!({"offers": [], "silk": 1910, "giftSilk": 0, "points": 0, "items": []}).to_string().as_bytes(), &r);
    w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 1, ..Default::default() });
    w.apply(0xB06D, &REVERSE_RECEIPT, &r);
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, at(2.0)), TownReverse::Done);

    // No catalogue answer: walk after 30 s.
    let w = world();
    let mut b = Buyer::default();
    assert!(matches!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Wait(Some(_))));
    assert!(matches!(b.town_reverse(&w, &r, &set, t0, false, at(20.0)), TownReverse::Wait(_)));
    assert!(matches!(b.town_reverse(&w, &r, &set, t0, false, at(31.0)), TownReverse::Walk(_)));

    // An order open at 30 s: wait for its outcome.
    let w = town_world(&r);
    let mut b = Buyer::default();
    assert!(matches!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Wait(Some((0x706D, _)))));
    assert!(matches!(b.town_reverse(&w, &r, &set, t0, false, at(31.0)), TownReverse::Wait(None)));

    // No silk: walk at once with the reason.
    let mut w = world();
    w.apply(15, cat(vec![reverse_offer(90)], 50, 0).to_string().as_bytes(), &r);
    let mut b = Buyer::default();
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Walk("Not enough silk for Reverse Return Scroll.".into()));

    // Stopped: probes go on, and it walks with the blocked reason when the 30 s are over.
    let w = town_world(&r);
    let mut b = Buyer::default();
    assert!(matches!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Wait(Some((0x706D, _)))));
    let mut opens = 0;
    let mut s = 0.5;
    let mut result = TownReverse::Done;
    while s <= 45.0 {
        result = b.town_reverse(&w, &r, &set, t0, false, at(s));
        match &result {
            TownReverse::Wait(Some(f)) => {
                assert_eq!(*f, mall::open());
                opens += 1;
            }
            TownReverse::Wait(None) => {}
            TownReverse::Walk(why) => {
                assert!(why.contains("blocked"), "{why}");
                break;
            }
            TownReverse::Done => panic!("done"),
        }
        s += 0.5;
    }
    assert!(matches!(result, TownReverse::Walk(_)), "walks after the 30 s");
    assert!(opens >= 1, "probes went on");
}

#[test]
fn t28b_a_held_price_waits_and_a_receipt_ends_it() {
    let r = RefView::new(refs::empty());
    let t0 = Instant::now();
    let at = |s: f64| t0 + Duration::from_secs_f64(s);
    let make = |receipt: bool| {
        let set = MallSettings { budget: 100, resurrect: Want { on: true, low: 5, target: 20 }, reverse: Want::default(), on: false, ..Default::default() };
        let mut w = world();
        let catalogue = cat(vec![reverse_offer(90), resurrect_offer(90)], 2000, 0);
        w.apply(15, catalogue.to_string().as_bytes(), &r);
        let ledger = shared();
        // The resurrection order, taken as refused 2 s ago.
        let mut o = Orders::new(ledger.clone());
        let mut c = CatalogueRequest::default();
        assert!(matches!(o.step(&Ask { w: &w, refs: &r, set: &set, shopping: Shopping::Refills, now: at(0.0) }, &mut c), Step::Send((0x706D, _))));
        w.apply(0xB06D, &[2, 0x07], &r);
        assert_eq!(o.step(&Ask { w: &w, refs: &r, set: &set, shopping: Shopping::Refills, now: at(2.0) }, &mut c), Step::Later);
        if receipt {
            let mut v = cat(vec![reverse_offer(90), resurrect_offer(90)], 1910, 0);
            v["items"] = json!([]);
            w.apply(15, v.to_string().as_bytes(), &r);
            w.apply(0xB06D, &RESURRECT_RECEIPT[..], &r);
        }
        (w, ledger, set)
    };
    // Scroll price 90, budget 100, 90 held: wait with no frame; once the hold is over the scroll is ordered.
    let (w, ledger, _) = make(false);
    let set = MallSettings { budget: 100, reverse: Want { on: true, low: 10, target: 50 }, ..Default::default() };
    let mut b = Buyer::new(ledger.clone());
    assert_eq!(b.town_reverse(&w, &r, &set, at(2.0), false, at(2.5)), TownReverse::Wait(None));
    assert_eq!(b.town_reverse(&w, &r, &set, at(2.0), false, at(5.0)), TownReverse::Wait(None));
    assert!(matches!(b.town_reverse(&w, &r, &set, at(2.0), false, at(16.0)), TownReverse::Wait(Some((0x706D, _)))), "no receipt by the end of the hold");
    // A receipt for the refused order: the budget text.
    let (w, ledger, _) = make(true);
    let mut b = Buyer::new(ledger);
    assert_eq!(b.town_reverse(&w, &r, &set, at(2.0), false, at(3.0)), TownReverse::Walk("The silk budget for this run is used up: no more Reverse Return Scroll.".into()));
}

#[test]
fn t29_one_reverse() {
    let mut g = Rig::ready(settings(), 1);
    g.shopping = Shopping::OneReverse;
    for s in [0.0, 5.0, 10.0] {
        assert_eq!(g.step(s), Step::Later, "one scroll in the bag: no order, whatever low and target");
    }
    let mut g = Rig::ready(MallSettings { walks_back: true, ..settings() }, 0);
    g.shopping = Shopping::OneReverse;
    assert_eq!(g.step(0.0), Step::Send(order()), "none: one order, though walks_back");
    g.deliver(11);
    g.step(1.0);
    g.shopping = Shopping::Refills;
    g.set.walks_back = false;
    assert_eq!(g.run(2.0, 60.0).0.len(), 0, "11 in the bag: hunting orders nothing");
    g.bag(REVERSE_REF, 10, 20);
    assert!(is_order(&g.step(63.0)), "at 10, a refill again");
}

// ───────────────────────────── 30 to 36: the ledger across bots and worlds ─────────────────────────────

/// A rig on the given ledger and world (a new world gets its catalogue at once).
fn again(ledger: &SharedLedger, w: World, budget: u64, scrolls: u32) -> Rig {
    let mut g = Rig::on(MallSettings { budget, ..settings() }, ledger.clone(), w);
    g.bag(REVERSE_REF, scrolls, 20);
    if g.w.mall.is_none() {
        g.answer();
    }
    g
}

fn first_run(budget: u64) -> (Rig, SharedLedger) {
    let ledger = shared();
    let mut g = again(&ledger, world(), budget, 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver_quiet();
    g.step(0.5);
    (g, ledger)
}

#[test]
fn t30_a_run_goes_on_with_a_new_bot_or_a_new_world_but_not_a_new_ledger() {
    // A new bot, the same ledger and World: one more order, then the budget text.
    let (g, ledger) = first_run(180);
    let w = g.w;
    let mut g2 = again(&ledger, w, 180, 3);
    let (sent, last) = g2.run(0.0, 60.0);
    assert_eq!(sent.len(), 1);
    assert!(matches!(last, Step::Cannot(t) if t.contains("budget")));
    // After a reconnect (a new World and bot).
    let (g, ledger) = first_run(180);
    drop(g);
    let mut g2 = again(&ledger, world(), 180, 3);
    let (sent, last) = g2.run(0.0, 60.0);
    assert_eq!(sent.len(), 1);
    assert!(matches!(last, Step::Cannot(t) if t.contains("budget")));
    // With a new ledger (Start): two.
    let mut g3 = again(&shared(), world(), 180, 3);
    assert_eq!(g3.run(0.0, 60.0).0.len(), 2);
}

#[test]
fn t31_an_open_order_with_a_new_bot_on_the_same_world() {
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    let w = std::mem::replace(&mut g.w, world());
    let mut g2 = again(&ledger, w, 180, 3);
    let mut s = 1.0;
    while s < 5.0 {
        assert_eq!(g2.step(s), Step::Later, "no second order");
        s += 0.1;
    }
    g2.deliver_quiet();
    g2.step(6.0);
    assert!(!g2.o.open());
    assert_eq!(g2.blocked(6.0), None, "not stopped");
    assert_eq!(g2.run(7.0, 100.0).0.len(), 1, "90 spent");
}

#[test]
fn t32_an_open_order_at_a_reconnect() {
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    drop(g);
    let mut g2 = again(&ledger, world(), 180, 3);
    g2.w.mall = None;
    g2.w.mall_staged = None;
    let mut opened = None;
    let mut s = 0.0;
    while s < 60.0 {
        let step = g2.step(s);
        assert!(step == Step::Later || is_open(&step), "only a catalogue request: {step:?}");
        if is_open(&step) {
            opened = Some(s);
            break;
        }
        s += 0.1;
    }
    let s = opened.expect("a probe");
    assert_eq!(g2.blocked(s), Some(Block::Stopped));
    // After the catalogue, buying goes on by the new bag.
    g2.answer();
    let (sent, _) = g2.run(s + 0.1, 8.0);
    assert_eq!(sent.len(), 1, "one order by the new bag (3 scrolls); 90 and 90 are 180");
    // The receipt of that next order settles only that one: 180 in all.
    let (sent, last) = g2.run(s + 10.0, 60.0);
    assert!(sent.is_empty(), "{sent:?}");
    assert!(matches!(last, Step::Cannot(t) if t.contains("budget")));
}

#[test]
fn t33_an_order_sent_and_the_bot_dropped() {
    let ledger = shared();
    {
        let mut g = again(&ledger, world(), 180, 3);
        assert!(is_order(&g.step(0.0)));
    }
    let mut g2 = again(&ledger, world(), 180, 3);
    let (sent, _) = g2.run(0.0, 200.0);
    assert_eq!(sent.len(), 1, "90 was spent by the lost order");
}

#[test]
fn t34_a_refused_order_at_a_reconnect() {
    // 3 s later a reconnect: 90 spent.
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(1.0);
    let mut g2 = again(&ledger, world(), 180, 3);
    assert_eq!(g2.run(3.0, 300.0).0.len(), 1);
    // Steps until the hold was over and no receipt, then a reconnect: 0 spent.
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    let mut s = 1.0;
    while s < 20.0 {
        g.step(s);
        s += 0.5;
    }
    let mut g2 = again(&ledger, world(), 180, 3);
    assert_eq!(g2.run(21.0, 300.0).0.len(), 2, "nothing spent");
    // No step from 3 s on, the receipt unseen in the old world, a reconnect after a minute: 90.
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(3.0);
    let mut g2 = again(&ledger, world(), 180, 3);
    assert_eq!(g2.run(63.0, 300.0).0.len(), 1);
}

#[test]
fn t35_receipts_count_over_reconnects() {
    let ledger = shared();
    let mut g = again(&ledger, world(), 450, 3);
    let (sent, _) = {
        let mut sent = vec![];
        let mut s = 0.0;
        while sent.len() < 2 && s < 60.0 {
            if is_order(&g.step(s)) {
                sent.push(s);
                g.deliver_quiet();
            }
            s += 0.1;
        }
        (sent, ())
    };
    assert_eq!(sent.len(), 2);
    g.step(s_after(&sent));
    let mut g2 = again(&ledger, world(), 450, 3);
    // Three new orders and three receipts: five spent, none left of 450.
    let (sent, last) = g2.run(0.0, 200.0);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(matches!(last, Step::Cannot(t) if t.contains("budget")));
}

fn s_after(sent: &[f64]) -> f64 {
    sent.last().copied().unwrap_or(0.0) + 0.5
}

#[test]
fn t36_a_stop_survives_a_restart_but_not_a_start() {
    // The ledgers come from `Live`, as in client.rs: one per server and character.
    let mut live = nix_native::client::Live::default();
    let ledger = live.mall_ledger("1", "Aspen");
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    let mut s = 0.1;
    while g.blocked(s) != Some(Block::Stopped) {
        g.step(s);
        s += 0.1;
        assert!(s < 20.0);
    }
    // Watchdog restart: a new Live that takes over, a new World and bot: still stopped.
    let mut restarted = nix_native::client::Live::default();
    restarted.take_over_mall(&live);
    let same = restarted.mall_ledger("1", "Aspen");
    assert!(Arc::ptr_eq(&ledger, &same));
    let g2 = again(&same, world(), 180, 3);
    assert_eq!(g2.blocked(0.0), Some(Block::Stopped));
    // A Start: a ledger of its own, not stopped.
    let mut started = nix_native::client::Live::default();
    let g3 = again(&started.mall_ledger("1", "Aspen"), world(), 180, 3);
    assert_eq!(g3.blocked(0.0), None);
    // Another character: its own ledger, not stopped either, and it orders.
    let other = restarted.mall_ledger("1", "Birch");
    assert!(!Arc::ptr_eq(&ledger, &other));
    let mut g4 = again(&other, world(), 180, 3);
    assert_eq!(g4.blocked(0.0), None);
    assert!(is_order(&g4.step(0.0)));
}

#[test]
fn the_log_names_each_event_once() {
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    for s in 1..40 {
        g.step(s as f64);
    }
    let stops = g.log.iter().filter(|l| l.contains("stopped")).count();
    let unconfirmed = g.log.iter().filter(|l| l.contains("unconfirmed") && l.contains("counted as spent")).count();
    assert_eq!((stops, unconfirmed), (1, 1), "{:?}", g.log);
    assert!(g.log.iter().all(|l| l.starts_with("item mall: ")));
    assert_eq!(g.log.iter().filter(|l| l.contains("buying Reverse Return Scroll (90 silk)")).count(), 1);
}

#[test]
fn the_text_of_the_other_goods_holds_their_name() {
    let mut g = Rig::new(MallSettings { on: true, budget: 1500, damage_inc: Want { on: true, low: 5, target: 20 }, ..Default::default() });
    g.set_catalogue(cat(vec![], 2000, 0));
    assert!(matches!(g.step(0.0), Step::Cannot(t) if t.contains("20% damage scroll")));
    let _ = DAMAGE_INC_REF;
}

// ───────────────────────────── FIX.md ─────────────────────────────

/// Steps every 100 ms from `from` until an order goes out; answers catalogue requests.
fn until_order(g: &mut Rig, from: f64, limit: f64) -> f64 {
    let mut s = from;
    while s < from + limit {
        let step = g.step(s);
        if is_order(&step) {
            return s;
        }
        if is_open(&step) {
            g.answer();
        }
        s += 0.1;
    }
    panic!("no order within {limit} s of {from}");
}

#[test]
fn fix_a_receipts_of_a_new_connection_come_only_from_its_own_orders() {
    // An order lost with the old connection (spent at the reconnect), then in the new world a refused
    // order whose receipt comes after all: 90 and 90 are spent, one order is left of 270.
    let ledger = shared();
    let mut g1 = again(&ledger, world(), 270, 3);
    assert!(is_order(&g1.step(0.0)));
    let mut g2 = again(&ledger, world(), 270, 3);
    let b = until_order(&mut g2, 0.0, 60.0);
    g2.refuse(0x07);
    g2.step(b + 0.5);
    g2.deliver_quiet();
    g2.step(b + 1.0);
    assert_eq!(g2.orders_left(b + 2.0), 1, "A and B are spent");

    // The same when the first is a refused order charged at the reconnect.
    let ledger = shared();
    let mut g1 = again(&ledger, world(), 270, 3);
    assert!(is_order(&g1.step(0.0)));
    g1.refuse(0x07);
    g1.step(1.0);
    let mut g2 = again(&ledger, world(), 270, 3);
    let b = until_order(&mut g2, 0.0, 200.0);
    g2.refuse(0x07);
    g2.step(b + 0.5);
    g2.deliver_quiet();
    g2.step(b + 1.0);
    assert_eq!(g2.orders_left(b + 2.0), 1, "the held one charged at the reconnect, and B");
}

#[test]
fn fix_b_rows_after_a_refusal_keep_the_order_open() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.rows(REVERSE_REF, 14, 20);
    assert_eq!(g.step(1.0), Step::Later);
    assert!(g.o.open(), "row 3 wins over row 4: still open");
    assert!(g.log.iter().all(|l| !l.contains("refused")), "{:?}", g.log);
    assert_eq!(g.blocked(1.0), None, "the good does not rest");
    // The receipt never comes: delivered when the time is up, not stopped.
    let mut s = 1.1;
    while g.o.open() && s < 20.0 {
        g.step(s);
        s += 0.1;
    }
    assert!(!g.o.open() && s <= 15.1, "delivered within 15 s: {s}");
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
    assert_eq!(g.blocked(s), None);
    // 90 is spent: one more fits 180, not two (it was not taken as refused and freed).
    assert_eq!(g.run(s + 0.1, 150.0).0.len(), 1);
}

#[test]
fn fix_c_a_higher_revision_after_an_entry_is_not_a_delivery() {
    let mut g = Rig::ready(settings(), 3);
    g.answer(); // revision 2
    assert!(is_order(&g.step(0.0)));
    g.enter();
    g.bag(REVERSE_REF, 3, 20);
    g.answer(); // revision 1 of the new stay
    g.answer(); // 2
    g.answer(); // 3: higher than the order's 2
    g.step(1.0);
    assert!(!g.o.open());
    assert_eq!(g.blocked(1.0), Some(Block::Stopped), "unconfirmed, not delivered");
    assert!(g.log.iter().any(|l| l.contains("unconfirmed") && l.contains("counted as spent")), "{:?}", g.log);
    assert!(g.log.iter().all(|l| !l.contains("delivered")), "{:?}", g.log);
}

#[test]
fn last_1_the_entry_is_seen_from_ready_sent_though_need_ready_is_never_seen() {
    // The program does not step the bot while `need_ready` is true; only the count of "ready" told
    // to the game shows the entry.
    let mut g = Rig::ready(settings(), 3);
    g.answer(); // revision 2
    assert!(is_order(&g.step(0.0)));
    g.enter();
    for _ in 0..3 {
        g.answer(); // 1, 2, 3 in the new stay: higher than the order's 2
    }
    assert!(!g.w.need_ready);
    g.step(1.0);
    assert_eq!(g.blocked(1.0), Some(Block::Stopped), "unconfirmed, not delivered");
    assert!(g.log.iter().all(|l| !l.contains("delivered")), "{:?}", g.log);
    // Without an entry the same moves are a delivery.
    let mut g = Rig::ready(settings(), 3);
    g.answer();
    assert!(is_order(&g.step(0.0)));
    for _ in 0..3 {
        g.answer();
    }
    g.step(1.0);
    assert_eq!(g.blocked(1.0), None);
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
    // An entry with the order's receipt seen: delivered.
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    g.deliver_quiet();
    g.enter();
    g.answer();
    g.answer();
    g.step(1.0);
    assert_eq!(g.blocked(1.0), None);
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
}

#[test]
fn last_1b_a_stop_needs_an_answer_in_the_new_stay() {
    // Stopped, the probe out; an entry; the new stay's catalogues before a probe of ours: still stopped.
    let (mut g, s) = stopped();
    g.enter();
    g.answer();
    g.answer();
    g.answer();
    for k in 1..=20 {
        let step = g.step(s + k as f64 * 0.1);
        assert!(!is_order(&step));
    }
    assert_eq!(g.blocked(s + 2.0), Some(Block::Stopped));
    // Its own probe in the new stay, then an answer: buying resumes.
    let mut t = s + 2.1;
    while !is_open(&g.step(t)) {
        t += 0.1;
        assert!(t < s + 60.0, "a probe in the new stay");
    }
    g.answer();
    g.step(t + 0.1);
    assert_eq!(g.blocked(t + 0.1), None);
}

#[test]
fn last_2_a_receipt_after_a_new_entry_still_lets_the_catalogue_be_asked_for() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.enter();
    g.bag(REVERSE_REF, 3, 20);
    g.receipt(&REVERSE_RECEIPT); // the order's receipt, in the new stay, with no catalogue yet
    assert!(g.w.mall.is_none(), "a receipt makes no catalogue");
    assert_eq!(g.w.mall_receipts.len(), 1);
    let step = g.step(1.0);
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
    assert_eq!(g.blocked(1.0), None, "its receipt came: not stopped");
    // The catalogue is asked for, not "No Item Mall offer".
    let mut asked = is_open(&step);
    let mut s = 1.1;
    while !asked && s < 30.0 {
        let step = g.step(s);
        assert!(!matches!(&step, Step::Cannot(t) if t.contains("No Item Mall offer")), "{step:?}");
        asked = is_open(&step);
        s += 0.1;
    }
    assert!(asked, "the catalogue is asked for in the new stay");
    g.answer();
    assert_eq!(g.orders_left(s + 0.1), 1, "90 spent, one more fits 180");
    // Within one stay a delivery frame without offers keeps the catalogue's.
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    g.w.apply(15, json!({"silk": 1910, "giftSilk": 0, "points": 0, "items": []}).to_string().as_bytes(), &g.r);
    g.receipt(&REVERSE_RECEIPT);
    assert_eq!(g.w.mall.as_ref().map(|m| (m.offers.len(), m.silk)), Some((1, 1910)));
    let mut s = 1.0;
    let mut ordered = false;
    while !ordered && s < 10.0 {
        ordered = is_order(&g.step(s));
        s += 0.1;
    }
    assert!(ordered);
}

fn ticking(set: MallSettings) -> (Buyer, World, RefView) {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.me.hp = 100;
    w.me.max_hp = 100;
    w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    w.apply(15, cat(vec![reverse_offer(90)], 2000, 0).to_string().as_bytes(), &r);
    let _ = set;
    (Buyer::default(), w, r)
}

#[test]
fn last_4_tick_does_nothing_while_busy_dead_or_without_a_game_id() {
    let set = settings();
    let t0 = Instant::now();
    let at = |s: f64| t0 + Duration::from_secs_f64(s);
    // Busy: nothing, and no order for a while after it.
    let (mut b, w, r) = ticking(set.clone());
    for k in 0..10 {
        assert_eq!(b.tick(&w, &r, &set, true, true, at(k as f64 * 0.1)), None, "busy");
    }
    let mut s = 0.9;
    let mut first = None;
    while first.is_none() && s < 10.0 {
        if b.tick(&w, &r, &set, true, false, at(s)).is_some_and(|f| f.0 == 0x706D) {
            first = Some(s);
        }
        s += 0.1;
    }
    let first = first.expect("an order after the quiet time");
    assert!(first >= 0.9 + 1.0 - 1e-9 && first <= 0.9 + 3.0 + 0.11, "{first}");
    // Dead: nothing, not even a catalogue request.
    let (mut b, mut w, r) = ticking(set.clone());
    w.mall = None;
    w.me.hp = 0;
    w.me.dead = true;
    for k in 0..50 {
        assert_eq!(b.tick(&w, &r, &set, true, false, at(k as f64 * 0.5)), None, "dead");
    }
    w.me.dead = false;
    w.me.hp = 100;
    assert_eq!(b.tick(&w, &r, &set, true, false, at(30.0)), Some(mall::open()));
    // No game id: nothing.
    let (mut b, mut w, r) = ticking(set.clone());
    w.me.gid = 0;
    for k in 0..50 {
        assert_eq!(b.tick(&w, &r, &set, true, false, at(k as f64 * 0.5)), None, "gid 0");
    }
    w.me.gid = 7;
    assert_eq!(b.tick(&w, &r, &set, true, false, at(30.0)), Some(order()));
    // Not free (a town round, a walk, a scroll): nothing.
    let (mut b, w, r) = ticking(set.clone());
    for k in 0..50 {
        assert_eq!(b.tick(&w, &r, &set, false, false, at(k as f64 * 0.5)), None, "not free");
    }
    assert_eq!(b.tick(&w, &r, &set, true, false, at(30.0)), Some(order()));
    // Busy while an order is open: its outcome is still taken up afterwards, and the log reaches the buyer.
    let (mut b, mut w, r) = ticking(set.clone());
    assert_eq!(b.tick(&w, &r, &set, true, false, at(0.0)), Some(order()));
    assert!(b.log.iter().any(|l| l == "item mall: buying Reverse Return Scroll (90 silk)"), "{:?}", b.log);
    w.apply(0xB06D, &REVERSE_RECEIPT, &r);
    assert_eq!(b.tick(&w, &r, &set, true, true, at(0.5)), None);
    assert!(b.log.iter().all(|l| !l.contains("delivered")), "nothing happens while busy");
    b.tick(&w, &r, &set, true, false, at(1.0));
    assert!(b.log.iter().any(|l| l.contains("delivered")), "{:?}", b.log);
}

/// SPEC 1, acceptance test 4 (O4), through `Buyer::tick` as the bot runs it.
#[test]
fn o4_a_refill_through_tick_goes_on_to_the_target_and_a_new_run_above_low_buys_nothing() {
    let set = settings();
    let t0 = Instant::now();
    let at = |s: f64| t0 + Duration::from_secs_f64(s);
    let (mut b, mut w, r) = ticking(set.clone());
    let mut stock = 3;
    let mut s = 0.0;
    let mut orders = 0;
    let deliver = |w: &mut World, qty: u32| {
        let mut v = cat(vec![reverse_offer(90)], 1910, 0);
        v["items"] = json!([]);
        w.apply(15, v.to_string().as_bytes(), &r);
        w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty, ..Default::default() });
        w.apply(0xB06D, &REVERSE_RECEIPT, &r);
    };
    // The first order (3 <= low 10), delivered to 14: above low, the refill goes on.
    assert_eq!(b.tick(&w, &r, &set, true, false, at(s)), Some(order()));
    orders += 1;
    stock = 14.max(stock);
    deliver(&mut w, stock);
    while stock < 50 && s < 200.0 {
        s += 0.1;
        if b.tick(&w, &r, &set, true, false, at(s)) == Some(order()) {
            orders += 1;
            stock += 11;
            deliver(&mut w, stock);
        }
    }
    assert_eq!((stock, orders), (58, 5), "14, 25, 36, 47, 58: on until 50 or more");
    // Then it stops.
    let end = s + 30.0;
    while s < end {
        s += 0.1;
        assert_eq!(b.tick(&w, &r, &set, true, false, at(s)), None, "at the target");
    }
    // 49: an order again, in the same run.
    w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 49, ..Default::default() });
    let mut again = false;
    let end = s + 10.0;
    while !again && s < end {
        s += 0.1;
        again = b.tick(&w, &r, &set, true, false, at(s)) == Some(order());
    }
    assert!(again, "49 < the aim of 50");
    // A new run at 49: none.
    let (mut fresh, mut w2, r2) = ticking(set.clone());
    w2.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 49, ..Default::default() });
    for k in 0..300 {
        assert_eq!(fresh.tick(&w2, &r2, &set, true, false, at(k as f64 * 0.1)), None);
    }
}

#[test]
fn fix_c2_a_lower_revision_is_a_new_entry() {
    let mut g = Rig::ready(settings(), 3);
    g.answer();
    g.answer(); // revision 3
    assert!(is_order(&g.step(0.0)));
    g.w.mall.as_mut().unwrap().revision = 1;
    g.step(1.0);
    assert!(!g.o.open());
    assert_eq!(g.blocked(1.0), Some(Block::Stopped));
}

#[test]
fn fix_c3_a_revision_move_alone_is_a_delivery() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.answer(); // any other move of the revision
    g.step(1.0);
    assert!(!g.o.open());
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
    assert_eq!(g.blocked(1.0), None);
    assert_eq!(g.run(2.0, 150.0).0.len(), 1, "90 spent");
}

#[test]
fn fix_g_stop_resume_and_status_name_the_good() {
    let (mut g, s) = stopped();
    assert!(g.log.iter().any(|l| l.contains("stopped") && l.contains("Reverse Return Scroll")), "{:?}", g.log);
    assert!(g.o.status().contains("Reverse Return Scroll") && g.o.status().contains("stopped"), "{}", g.o.status());
    g.answer();
    g.step(s + 0.1);
    assert!(g.log.iter().any(|l| l.contains("resumed") && l.contains("Reverse Return Scroll")), "{:?}", g.log);
    assert_eq!(g.log.iter().filter(|l| l.contains("resumed")).count(), 1);
}

#[test]
fn fix_n1_a_held_order_is_not_cleared_before_its_hold_ends() {
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    let mut s = 0.5;
    while s < 9.0 {
        g.step(s); // every step is before the hold's end (at least 9.5 s)
        s += 0.5;
    }
    let mut g2 = again(&ledger, world(), 180, 3);
    assert_eq!(g2.run(10.0, 300.0).0.len(), 1, "90 spent at the reconnect");
}

#[test]
fn fix_n3_a_fresh_ledger_does_not_count_old_receipts() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    g.deliver_quiet(); // a receipt from before this run
    let first = until_order(&mut g, 0.0, 10.0);
    g.refuse(0x07);
    let mut s = first + 0.1;
    while s < first + 30.0 {
        g.step(s);
        s += 0.5;
    }
    // Nothing was bought by this run: two orders still fit.
    assert_eq!(g.run(s, 250.0).0.len(), 2);
}

#[test]
fn fix_n4_the_dearest_held_order_is_the_one_a_receipt_settles() {
    let mut g = Rig::ready(MallSettings { budget: 230, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(1.0);
    g.set_catalogue(cat(vec![offer(7, 3, 4242, 120, 0, 99, &[REVERSE_REF])], 2000, 0));
    let second = until_order(&mut g, 1.1, 200.0);
    g.refuse(0x07);
    g.step(second + 0.5);
    g.deliver_quiet(); // one receipt for the address: the 120 one was bought
    g.step(second + 1.0);
    let (sent, last) = g.run(second + 2.0, 200.0);
    assert!(sent.is_empty(), "120 spent leaves 110: {sent:?}");
    assert!(matches!(&last, Step::Cannot(t) if t.contains("budget")), "{last:?}");
}

#[test]
fn fix_n5_a_receipt_of_another_address_settles_nothing() {
    let mut g = Rig::ready(MallSettings { budget: 180, ..settings() }, 3);
    assert!(is_order(&g.step(0.0)));
    g.refuse(0x07);
    g.step(1.0);
    g.receipt(&RESURRECT_RECEIPT); // not the scroll's address
    let (sent, _) = g.run(1.1, 250.0);
    assert_eq!(sent.len(), 2, "nothing was spent: {sent:?}");
    // And a held order of another address stays unspent when the scroll's receipt comes.
    let set = MallSettings { budget: 100, on: false, reverse: Want::default(), resurrect: Want { on: true, low: 5, target: 20 }, ..settings() };
    let mut g = Rig::new(set);
    g.bag(RESURRECT_REF, 5, 21);
    g.set_catalogue(cat(vec![reverse_offer(90), resurrect_offer(90)], 2000, 0));
    assert!(matches!(g.step(0.0), Step::Send((0x706D, p)) if p[1] == 9));
    g.refuse(0x07);
    g.step(1.0);
    g.receipt(&REVERSE_RECEIPT);
    // Not spent: after the hold the 90 fits the budget of 100 again.
    let mut s = 1.1;
    let mut ordered = false;
    while s < 250.0 && !ordered {
        ordered = matches!(g.step(s), Step::Send((0x706D, p)) if p[1] == 9);
        s += 0.1;
    }
    assert!(ordered);
}

#[test]
fn fix_n8_an_old_revision_does_not_end_a_stop_in_a_new_world() {
    let ledger = shared();
    let mut g = again(&ledger, world(), 180, 3);
    for _ in 0..4 {
        g.answer(); // revision 5
    }
    assert!(is_order(&g.step(0.0)));
    let mut s = 0.1;
    let mut probed = false;
    while !probed && s < 60.0 {
        probed = is_open(&g.step(s));
        s += 0.1;
    }
    assert!(probed, "the first probe went out at revision 5");
    // A new world whose mall is already at revision 7: higher than the old baseline, but from before any request of ours.
    let mut w2 = world();
    let r = RefView::new(refs::empty());
    for _ in 0..7 {
        w2.apply(15, cat(vec![reverse_offer(90)], 2000, 0).to_string().as_bytes(), &r);
    }
    let mut g2 = again(&ledger, w2, 180, 3);
    let mut t = 0.0;
    while t < 4.0 {
        let step = g2.step(t);
        assert!(!is_order(&step), "{t}");
        assert_eq!(g2.blocked(t), Some(Block::Stopped), "{t}");
        t += 0.1;
    }
    // Its own probe, and its answer, end the stop.
    let mut probed = false;
    while !probed && t < 60.0 {
        probed = is_open(&g2.step(t));
        assert_eq!(g2.blocked(t), Some(Block::Stopped));
        t += 0.1;
    }
    assert!(probed);
    g2.answer();
    g2.step(t);
    assert_eq!(g2.blocked(t), None);
    // The same inside one world: an entry, then catalogues before any probe of the new stay.
    let (mut g, s) = stopped();
    g.enter();
    g.bag(REVERSE_REF, 3, 20);
    g.answer();
    g.answer();
    g.step(s + 0.1);
    assert_eq!(g.blocked(s + 0.1), Some(Block::Stopped), "an answer from before our request in this stay ends nothing");
}

#[test]
fn fix_n9_no_order_while_a_catalogue_request_is_out() {
    let mut g = Rig::ready(settings(), 3);
    let _ = g.cat.send(&g.w, g.at(0.0));
    for s in [0.5, 3.0, 9.0] {
        assert_eq!(g.step(s), Step::Later, "{s}");
    }
    assert!(is_order(&g.step(10.5)), "the request has lapsed");
    // Answered: the request is over.
    let mut g = Rig::ready(settings(), 3);
    let _ = g.cat.send(&g.w, g.at(0.0));
    assert_eq!(g.step(1.0), Step::Later);
    g.answer();
    assert!(is_order(&g.step(2.0)));
}

fn potion_refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    for (id, kind) in [(100u32, 1u32), (101, 2)] {
        let item = refs::ItemRef { type_flags: 0xEC | (kind << 11), name: "Potion".into(), codename: "ITEM_POTION".into(), params: [0; 4], fields: Default::default() };
        r.local.items.insert(id, item);
    }
    r
}

#[test]
fn fix_n10_each_bag_is_ordered_for_its_own_stock_and_counts_every_potion() {
    let both = || MallSettings { on: true, budget: 5000, hp: Want { on: true, low: 10, target: 100 }, mp: Want { on: true, low: 10, target: 100 }, ..Default::default() };
    let offers = || cat(vec![offer(30, 5, 5912, 40, 0, 99, &[HP_BAG_REF]), offer(31, 6, 5913, 40, 0, 99, &[mall::MP_BAG_REF])], 5000, 0);
    let mut g = Rig::new(both());
    g.r = potion_refs();
    g.bag(100, 500, 20); // HP potions that are no mall bags: the stock counts them
    g.set_catalogue(offers());
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!("an order") };
    assert_eq!(&p[1..3], &31u16.to_le_bytes(), "the MP bag, not the HP bag");
    assert!(g.log.iter().any(|l| l.contains("MP potion bag")), "{:?}", g.log);
    // Both short: HP first.
    let mut g = Rig::new(both());
    g.r = potion_refs();
    g.set_catalogue(offers());
    let Step::Send((0x706D, p)) = g.step(0.0) else { panic!("an order") };
    assert_eq!(&p[1..3], &30u16.to_le_bytes());
    // MP potions in the bag are the MP stock.
    let mut g = Rig::new(MallSettings { on: true, budget: 5000, mp: Want { on: true, low: 10, target: 100 }, ..Default::default() });
    g.r = potion_refs();
    g.bag(101, 500, 20);
    g.set_catalogue(offers());
    assert_eq!(g.run(0.0, 20.0).0.len(), 0);
}

#[test]
fn fix_n11_buying_switched_off_orders_and_asks_for_nothing() {
    for set in [
        MallSettings { budget: 1500, ..Default::default() },
        MallSettings { budget: 1500, on: true, ..Default::default() },
        MallSettings { budget: 0, on: true, reverse: Want { on: true, low: 10, target: 50 }, ..Default::default() },
    ] {
        let mut g = Rig::new(set);
        let mut s = 0.0;
        while s < 40.0 {
            assert_eq!(g.step(s), Step::Later, "no catalogue request either: {s}");
            s += 0.5;
        }
        g.bag(REVERSE_REF, 3, 20);
        g.answer();
        assert_eq!(g.run(41.0, 30.0).0.len(), 0);
    }
}

#[test]
fn fix_n13_one_reverse_orders_nothing_else() {
    let set = MallSettings { on: true, budget: 100_000, pet: true, reverse: Want { on: true, low: 10, target: 50 }, resurrect: Want { on: true, low: 5, target: 20 }, ..Default::default() };
    let mut g = Rig::new(set);
    g.shopping = Shopping::OneReverse;
    g.set_catalogue(cat(vec![reverse_offer(90), resurrect_offer(97), offer(21, 1, 20013, 88, 0, 1, &[7489])], 100_000, 0));
    assert_eq!(g.step(0.0), Step::Send(order()), "the scroll, not the pet or the resurrection scrolls");
    g.rows(REVERSE_REF, 1, 20);
    g.receipt(&REVERSE_RECEIPT);
    g.step(1.0);
    let mut s = 1.1;
    while s < 60.0 {
        assert_eq!(g.step(s), Step::Later, "one scroll will do: {s}");
        s += 0.1;
    }
}

#[test]
fn fix_n14_with_buying_off_an_open_order_is_not_settled() {
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    let on = g.set.clone();
    g.set = MallSettings::default();
    g.deliver_quiet();
    for k in 1..=60 {
        assert_eq!(g.step(k as f64 * 0.5), Step::Later);
        assert!(g.o.open(), "not taken up while off");
    }
    g.set = on;
    g.step(31.0);
    assert!(!g.o.open());
    assert!(g.log.iter().any(|l| l.contains("delivered")), "{:?}", g.log);
    assert_eq!(g.blocked(31.0), None);
    // No answer, off past the time: not stopped until it is on again.
    let mut g = Rig::ready(settings(), 3);
    assert!(is_order(&g.step(0.0)));
    let on = g.set.clone();
    g.set = MallSettings::default();
    for k in 1..=60 {
        g.step(k as f64 * 0.5);
    }
    assert!(g.o.open());
    assert_eq!(g.blocked(30.0), None);
    g.set = on;
    g.step(31.0);
    assert_eq!(g.blocked(31.0), Some(Block::Stopped));
}

#[test]
fn fix_n15_a_refused_catalogue_has_no_offers_and_is_not_asked_for_again() {
    let mut g = Rig::new(settings());
    g.bag(REVERSE_REF, 3, 20);
    assert!(is_open(&g.step(0.0)));
    g.w.apply(15, json!({"error": "closed", "silk": 0, "giftSilk": 0, "points": 0}).to_string().as_bytes(), &g.r);
    assert!(g.w.mall.as_ref().is_some_and(|m| m.error.is_some()));
    let mut s = 0.5;
    while s < 120.0 {
        let step = g.step(s);
        assert!(!matches!(step, Step::Send(_)), "no request and no order: {s} {step:?}");
        s += 0.5;
    }
    assert_eq!(g.step(120.0), Step::Cannot("No Item Mall offer for Reverse Return Scroll right now.".into()));
}
