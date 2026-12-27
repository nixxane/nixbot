//! The Item Mall (mall.rs): the catalogue decodes, the buyer opens it, orders one Reverse Return
//! Scroll within the budget, follows the delivery receipt or a refusal, blocks itself after an
//! unconfirmed order until the catalogue answers again, and the town end buys or gives a reason.

use std::time::{Duration, Instant};

use nix_native::{
    mall::{self, Buyer, MallSettings, TownReverse, Want, RESURRECT_REF, REVERSE_REF},
    refs::{self, RefView},
    world::{Slot, World},
};

fn world() -> World {
    let mut w = World::default();
    w.me.gid = 100_003;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w
}

fn settings() -> MallSettings {
    MallSettings { on: true, budget: 1500, reverse: Want { on: true, low: 10, target: 50 }, ..Default::default() }
}

/// A catalogue: the scroll alone (group 7, 90 silk), a mixed package with it (60 silk), and an
/// item the buyer must never order.
fn catalogue(silk: u64) -> Vec<u8> {
    serde_json::json!({
        "tabs": [{"shop": 1, "tab": 2, "category": "Scrolls", "label": "Scrolls"}],
        "offers": [
            {"group": 7, "shop": 1, "tab": 2, "slot": 3, "packageId": 4242, "currencyMask": 2, "name": "Reverse Return Scroll", "description": "", "icon": "a.ddj",
             "silk": 90, "giftSilk": 0, "allowsPoints": false, "purchaseLimit": 99, "itemIds": [REVERSE_REF]},
            {"group": 8, "shop": 1, "tab": 2, "slot": 4, "packageId": 4243, "currencyMask": 2, "name": "Bundle", "description": "", "icon": "b.ddj",
             "silk": 60, "giftSilk": 0, "allowsPoints": false, "purchaseLimit": 99, "itemIds": [REVERSE_REF, 9999]}
        ],
        "silk": silk, "giftSilk": 0, "points": 0
    })
    .to_string()
    .into_bytes()
}

fn delivery() -> Vec<u8> {
    let mut v: serde_json::Value = serde_json::from_slice(&catalogue(1910)).unwrap();
    v["items"] = serde_json::json!([]);
    v.to_string().into_bytes()
}

const BUY: [u8; 16] = [0x18, 7, 0, 1, 2, 3, 1, 0, 0, 0, 0, 0, 0x92, 0x10, 0, 0];

#[test]
fn the_catalogue_decodes_and_the_single_package_wins() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.apply(15, &catalogue(2000), &r);
    let m = w.mall.as_ref().expect("a catalogue");
    assert_eq!((m.offers.len(), m.silk, m.revision), (2, 2000, 1));
    // Only packages of buyable items: the bundle with 9999 is never an offer.
    let o = mall::offer_for(m, REVERSE_REF).unwrap();
    assert_eq!((o.group, o.package_id), (7, 4242));
    assert_eq!(mall::buy(o), (0x706D, BUY.to_vec()));
    w.apply(17, br#"{"silk": 1500, "giftSilk": 0, "points": 3}"#, &r);
    assert_eq!(w.mall.as_ref().unwrap().silk, 1500);
    assert_eq!(w.decode_errors, 0, "{:?}", w.last_errors);
}

#[test]
fn opens_buys_one_and_follows_the_receipt() {
    let r = RefView::new(refs::empty());
    let set = settings();
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 3, ..Default::default() });
    let mut b = Buyer::default();
    let t0 = Instant::now();
    assert_eq!(b.tick(&w, &r, &set, true, false, t0), Some(mall::open()), "no catalogue yet");
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(1)), None, "waits for it");
    w.apply(15, &catalogue(2000), &r);
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(2)), Some((0x706D, BUY.to_vec())), "3 <= low 10: refill");
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(3)), None, "one order at a time");
    // The delivery's rows, then the receipt.
    w.apply(15, &delivery(), &r);
    w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 4, ..Default::default() });
    w.apply(0xB06D, &[1, 0x18, 7, 0, 1, 2, 3, 1, 20, 1, 0], &r);
    assert_eq!(w.mall.as_ref().unwrap().silk, 1910);
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(4)), None);
    assert!(b.log.iter().any(|l| l.contains("Reverse Return Scroll") && !l.contains("buying")), "{:?}", b.log);
    // The next unit, while below the target of 50.
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(7)), Some((0x706D, BUY.to_vec())));
    // Not while busy, and not outside the hunt.
    let mut b2 = Buyer::default();
    assert_eq!(b2.tick(&w, &r, &set, true, true, t0), None);
    assert_eq!(b2.tick(&w, &r, &set, false, false, t0 + Duration::from_secs(5)), None);
}

#[test]
fn the_budget_bounds_a_run() {
    let r = RefView::new(refs::empty());
    let set = MallSettings { budget: 100, ..settings() };
    let mut w = world();
    w.apply(15, &catalogue(2000), &r);
    let mut b = Buyer::default();
    let t0 = Instant::now();
    assert!(b.tick(&w, &r, &set, true, false, t0).is_some());
    w.apply(15, &delivery(), &r);
    w.apply(0xB06D, &[1, 0x18, 7, 0, 1, 2, 3, 1, 20, 1, 0], &r);
    b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(1));
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(5)), None, "90 + 90 > 100");
    assert!(b.message().contains("budget"), "{}", b.message());
}

#[test]
fn a_refusal_backs_off_and_a_lost_order_blocks_until_the_mall_answers() {
    let r = RefView::new(refs::empty());
    let set = settings();
    let mut w = world();
    w.apply(15, &catalogue(2000), &r);
    let mut b = Buyer::default();
    let t0 = Instant::now();
    assert!(b.tick(&w, &r, &set, true, false, t0).is_some());
    w.apply(0xB06D, &[2, 0x0D], &r);
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(1)), None);
    assert!(b.log.iter().any(|l| l.contains("Reverse Return Scroll") && l.contains("0x0d")), "{:?}", b.log);
    assert!(!b.reverse_blocked(&set, t0 + Duration::from_secs(10)).is_empty(), "not asked for again at once");
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(10)), None);

    // A lost order: no answer.
    let mut b = Buyer::default();
    let at = |s: u64| t0 + Duration::from_secs(s);
    assert!(b.tick(&w, &r, &set, true, false, t0).is_some());
    for s in 1..=9 {
        assert_eq!(b.tick(&w, &r, &set, true, false, at(s)), None);
    }
    assert!(!b.reverse_blocked(&set, at(9)).contains("blocked"));
    // Some time later it is stopped; a read-only catalogue request goes out; buying resumes once it is
    // answered.
    let mut asked = (10..=16).any(|s| b.tick(&w, &r, &set, true, false, at(s)) == Some(mall::open()));
    assert!(b.reverse_blocked(&set, at(16)).contains("blocked"));
    let mut s = 16;
    while !asked && s < 46 {
        s += 1;
        asked = match b.tick(&w, &r, &set, true, false, at(s)) {
            None => false,
            Some(f) => {
                assert_eq!(f, mall::open(), "nothing is ordered while stopped");
                true
            }
        };
    }
    assert!(asked, "a catalogue request within 30 s");
    w.apply(15, &catalogue(1910), &r);
    let order = (s + 1..=s + 5).find_map(|k| b.tick(&w, &r, &set, true, false, at(k)));
    assert!(b.reverse_blocked(&set, at(s + 5)).is_empty());
    assert_eq!(order, Some((0x706D, BUY.to_vec())));
}

#[test]
fn the_town_end_buys_a_scroll_or_says_why_it_walks() {
    let r = RefView::new(refs::empty());
    let t0 = Instant::now();
    let mut w = world();
    // Buying off: walk.
    let off = MallSettings::default();
    assert!(matches!(Buyer::default().town_reverse(&w, &r, &off, t0, false, t0), TownReverse::Walk(_)));
    // On: open, order one, done once it lands.
    let set = settings();
    let mut b = Buyer::default();
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Wait(Some(mall::open())));
    w.apply(15, &catalogue(2000), &r);
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, t0 + Duration::from_secs(1)), TownReverse::Wait(Some((0x706D, BUY.to_vec()))));
    w.apply(15, &delivery(), &r);
    w.bag.insert(20, Slot { ref_id: REVERSE_REF, qty: 1, ..Default::default() });
    w.apply(0xB06D, &[1, 0x18, 7, 0, 1, 2, 3, 1, 20, 1, 0], &r);
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, t0 + Duration::from_secs(2)), TownReverse::Done);
    // Not enough silk: a reason, at once.
    let mut w = world();
    w.apply(15, &catalogue(50), &r);
    let mut b = Buyer::default();
    assert_eq!(b.town_reverse(&w, &r, &set, t0, false, t0), TownReverse::Walk("Not enough silk for Reverse Return Scroll.".into()));
}

/// A catalogue with two pickup pets (88 silk each).
fn pet_catalogue() -> Vec<u8> {
    serde_json::json!({
        "tabs": [{"shop": 2, "tab": 5, "category": "Pets", "label": "Pets"}],
        "offers": [
            {"group": 20, "shop": 2, "tab": 5, "slot": 0, "packageId": 25904, "currencyMask": 2, "name": "Cat", "description": "", "icon": "c.ddj",
             "silk": 88, "giftSilk": 0, "allowsPoints": false, "purchaseLimit": 1, "itemIds": [23311]},
            {"group": 21, "shop": 2, "tab": 5, "slot": 1, "packageId": 20013, "currencyMask": 2, "name": "Myowon", "description": "", "icon": "m.ddj",
             "silk": 88, "giftSilk": 0, "allowsPoints": false, "purchaseLimit": 1, "itemIds": [7489]}
        ],
        "silk": 500, "giftSilk": 0, "points": 0
    })
    .to_string()
    .into_bytes()
}

#[test]
fn a_leveler_buys_one_pickup_pet() {
    let mut r = RefView::new(refs::empty());
    let summoner = refs::ItemRef { type_flags: 0xCC | (2 << 11), name: "Cat".into(), codename: "ITEM_COS_P_CAT_SCROLL".into(), params: [0; 4], fields: Default::default() };
    r.local.items.insert(23311, summoner);
    let set = MallSettings { budget: 88, pet: true, ..Default::default() };
    let mut w = world();
    w.apply(15, &pet_catalogue(), &r);
    let mut b = Buyer::default();
    let t0 = Instant::now();
    let f = b.tick(&w, &r, &set, true, false, t0).expect("an order");
    assert_eq!(f.0, 0x706D);
    assert_eq!(&f.1[1..3], &21u16.to_le_bytes(), "the cheapest pet, the first in PICKUP_PET_REFS on a tie (Myowon)");
    // Delivered: one in the bag, and no second pet ever.
    w.bag.insert(20, Slot { ref_id: 23311, qty: 1, cos: Some((1, 0)), ..Default::default() });
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(1)), None);
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(10)), None);
    assert!(b.log.iter().any(|l| l.contains("pickup pet") && !l.contains("buying")), "{:?}", b.log);
}

/// A catalogue with the 100% resurrection scroll (PACKAGE_ITEM_MALL_RESURRECTION_100P_SCROLL:
/// 97 silk, a stack of 11).
fn resurrect_catalogue(silk: u64) -> Vec<u8> {
    serde_json::json!({
        "tabs": [{"shop": 1, "tab": 2, "category": "Scrolls", "label": "Scrolls"}],
        "offers": [
            {"group": 9, "shop": 1, "tab": 2, "slot": 4, "packageId": 19967, "currencyMask": 2, "name": "100% resurrection scroll", "description": "", "icon": "r.ddj",
             "silk": 97, "giftSilk": 0, "allowsPoints": false, "purchaseLimit": 5, "itemIds": [RESURRECT_REF]}
        ],
        "silk": silk, "giftSilk": 0, "points": 0
    })
    .to_string()
    .into_bytes()
}

#[test]
fn resurrection_scrolls_are_bought_up_to_the_target_when_low() {
    let r = RefView::new(refs::empty());
    // A regular character: the profile leaves mall.resurrect unset (low 5, target 20).
    let set = MallSettings::from_profile(&serde_json::json!({})).regular();
    assert_eq!(set.resurrect, Want { on: true, low: 5, target: 20 });
    assert!(set.budget >= 1200, "{}", set.budget);
    // The profile's own setting.
    let own = MallSettings::from_profile(&serde_json::json!({"mall": {"resurrect": {"on": true, "low": 2, "target": 8}}}));
    assert_eq!(own.resurrect, Want { on: true, low: 2, target: 8 });
    assert_eq!(own.regular().resurrect, own.resurrect);
    let set = MallSettings { reverse: Want::default(), ..set };
    let mut w = world();
    w.bag.insert(20, Slot { ref_id: RESURRECT_REF, qty: 5, ..Default::default() });
    w.apply(15, &resurrect_catalogue(2000), &r);
    let mut b = Buyer::default();
    let t0 = Instant::now();
    let f = b.tick(&w, &r, &set, true, false, t0).expect("5 <= low 5: an order");
    assert_eq!(f.0, 0x706D);
    assert_eq!(&f.1[1..3], &9u16.to_le_bytes());
    assert_eq!(&f.1[12..16], &19967u32.to_le_bytes());
    assert!(b.log.iter().any(|l| l == "item mall: buying 100% resurrection scroll (97 silk)"), "{:?}", b.log);
    // Delivered (11): 16 is still under 20, one more package.
    w.bag.insert(20, Slot { ref_id: RESURRECT_REF, qty: 16, ..Default::default() });
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(1)), None);
    assert!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(4)).is_some(), "16 < 20: refill on");
    w.bag.insert(20, Slot { ref_id: RESURRECT_REF, qty: 27, ..Default::default() });
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(5)), None);
    // At the target: nothing more.
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(10)), None);
    // A fresh run above the low mark: no order.
    let mut b = Buyer::default();
    w.bag.insert(20, Slot { ref_id: RESURRECT_REF, qty: 6, ..Default::default() });
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(15)), None, "6 > low 5: no refill yet");
    // Off by default for a character that is not regular.
    assert!(!MallSettings::from_profile(&serde_json::json!({})).resurrect.on);
}

/// What the world keeps of mall answers: every receipt's address and quantity, refusals on their own, and
/// a number per world; a new entry clears none of it.
#[test]
fn the_world_keeps_receipts_refusals_and_its_session_number() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.apply(0xB06D, &[1, 0x18, 7, 0, 1, 2, 3, 2, 20, 21, 1, 0], &r);
    w.apply(0xB06D, &[2, 0x0D], &r);
    w.apply(0xB06D, &[1, 0x18, 9, 1, 4, 5, 6, 0, 1, 0], &r);
    // Cut short: no receipt is made up.
    w.apply(0xB06D, &[1, 0x18, 7, 0, 1], &r);
    let addresses: Vec<_> = w.mall_receipts.iter().map(|m| (m.group, m.shop, m.tab, m.slot, m.quantity)).collect();
    assert_eq!(addresses, [(7, 1, 2, 3, 1), (0x0109, 4, 5, 6, 1)]);
    assert_eq!(w.item_refusals, 1);
    let session = w.session;
    w.bootstrap(&serde_json::json!({ "character": {} }), &r);
    assert_eq!((w.mall_receipts.len(), w.item_refusals, w.session), (2, 1, session));
    assert_ne!(World::default().session, session);
}

/// A run's ledger is one per server and character, and a watchdog restart of the account goes on with it.
#[test]
fn the_ledger_stays_with_its_character() {
    use std::sync::Arc;
    let mut live = nix_native::client::Live::default();
    let first = live.mall_ledger("1", "Aspen");
    assert!(Arc::ptr_eq(&first, &live.mall_ledger("1", "aspen")));
    let mut restarted = nix_native::client::Live::default();
    restarted.take_over_mall(&live);
    assert!(Arc::ptr_eq(&first, &restarted.mall_ledger("1", "Aspen")));
    assert!(!Arc::ptr_eq(&first, &live.mall_ledger("2", "Aspen")), "another server");
    let mut started = nix_native::client::Live::default();
    assert!(!Arc::ptr_eq(&first, &started.mall_ledger("1", "Aspen")), "a new run");
}

/// The catalogue with a wallet of bought and earned silk (OpenSRO #4133).
fn wallet(silk: u64, earned: Option<u64>) -> Vec<u8> {
    let mut v: serde_json::Value = serde_json::from_slice(&catalogue(silk)).unwrap();
    if let Some(e) = earned {
        v["earnedSilk"] = serde_json::json!(e);
    }
    v.to_string().into_bytes()
}

#[test]
fn earned_silk_pays_for_an_order() {
    let r = RefView::new(refs::empty());
    let set = settings();
    let mut w = world();
    w.apply(15, &wallet(12, Some(1040)), &r);
    assert_eq!(w.mall.as_ref().map(|m| (m.silk, m.earned_silk)), Some((12, 1040)));
    let mut b = Buyer::default();
    assert_eq!(b.tick(&w, &r, &set, true, false, Instant::now()), Some((0x706D, BUY.to_vec())), "{:?}", b.log);
}

#[test]
fn a_price_may_need_both_halves_of_the_wallet() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    // The scroll costs 90: 50 + 50 pays, 40 + 40 does not.
    w.apply(15, &wallet(50, Some(50)), &r);
    let mut b = Buyer::default();
    assert_eq!(b.tick(&w, &r, &settings(), true, false, Instant::now()), Some((0x706D, BUY.to_vec())), "{:?}", b.log);
    let mut w = world();
    w.apply(15, &wallet(40, Some(40)), &r);
    let mut b = Buyer::default();
    assert_eq!(b.tick(&w, &r, &settings(), true, false, Instant::now()), None);
    assert!(b.message().contains("Not enough silk"), "{}", b.message());
}

#[test]
fn an_empty_wallet_is_not_enough() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.apply(15, &wallet(0, Some(0)), &r);
    let mut b = Buyer::default();
    assert_eq!(b.tick(&w, &r, &settings(), true, false, Instant::now()), None);
    assert!(b.message().contains("Not enough silk"), "{}", b.message());
}

#[test]
fn earned_silk_is_zero_when_absent_and_a_push_without_it_keeps_it() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.apply(15, &wallet(50, None), &r);
    assert_eq!(w.mall.as_ref().unwrap().earned_silk, 0);
    w.apply(17, br#"{"silk": 50, "giftSilk": 0, "points": 0, "earnedSilk": 700}"#, &r);
    assert_eq!(w.mall.as_ref().unwrap().earned_silk, 700);
    w.apply(17, br#"{"silk": 40, "giftSilk": 0, "points": 0}"#, &r);
    let m = w.mall.as_ref().unwrap();
    assert_eq!((m.silk, m.earned_silk), (40, 700));
    w.apply(17, br#"{"silk": 40, "giftSilk": 0, "points": 0, "earnedSilk": 5}"#, &r);
    assert_eq!(w.mall.as_ref().unwrap().earned_silk, 5);
}

#[test]
fn the_budget_still_limits_with_an_ample_earned_wallet() {
    let r = RefView::new(refs::empty());
    let set = MallSettings { budget: 100, ..settings() };
    let mut w = world();
    w.apply(15, &wallet(0, Some(5000)), &r);
    let mut b = Buyer::default();
    let t0 = Instant::now();
    assert!(b.tick(&w, &r, &set, true, false, t0).is_some());
    w.apply(15, &serde_json::to_vec(&{
        let mut v: serde_json::Value = serde_json::from_slice(&wallet(0, Some(4910))).unwrap();
        v["items"] = serde_json::json!([]);
        v
    }).unwrap(), &r);
    w.apply(0xB06D, &[1, 0x18, 7, 0, 1, 2, 3, 1, 20, 1, 0], &r);
    assert_eq!(w.mall.as_ref().unwrap().earned_silk, 4910, "the delivery's earned silk");
    b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(1));
    assert_eq!(b.tick(&w, &r, &set, true, false, t0 + Duration::from_secs(5)), None, "90 + 90 > 100");
    assert!(b.message().contains("budget"), "{}", b.message());
}

/// The scroll as the game sells it since 2026-12-25: 14 gift silk, no silk (and once more for gold, in a
/// list of its own).
fn gift_catalogue(silk: u64, gift: u64, offers: serde_json::Value) -> Vec<u8> {
    serde_json::json!({
        "tabs": [], "offers": offers, "silk": silk, "earnedSilk": 0, "giftSilk": gift, "points": 0,
        "accessOffers": [{"group": 7, "shop": 1, "tab": 2, "slot": 5, "packageId": 4250, "currencyMask": 0, "silk": 0, "giftSilk": 0, "gold": 6_678_000,
            "allowsPoints": false, "purchaseLimit": 5, "itemIds": [REVERSE_REF]}]
    })
    .to_string()
    .into_bytes()
}

fn offer(slot: u8, package: u32, silk: u64, gift: u64, item: u32) -> serde_json::Value {
    serde_json::json!({"group": 7, "shop": 1, "tab": 2, "slot": slot, "packageId": package, "silk": silk, "giftSilk": gift, "allowsPoints": false, "purchaseLimit": 5, "itemIds": [item]})
}

#[test]
fn a_scroll_sold_for_gift_silk_is_bought_with_it() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.apply(15, &gift_catalogue(0, 1500, serde_json::json!([offer(3, 4242, 0, 14, REVERSE_REF)])), &r);
    let mut b = Buyer::default();
    assert_eq!(b.tick(&w, &r, &settings(), true, false, Instant::now()), Some((0x706D, BUY.to_vec())));
    assert!(b.log.iter().any(|l| l.contains("(14 gift silk)")), "the log names the currency");
}

#[test]
fn gift_silk_counts_against_the_budget_and_must_be_there() {
    let r = RefView::new(refs::empty());
    let try_with = |gift: u64, budget: u64| {
        let mut w = world();
        w.apply(15, &gift_catalogue(5000, gift, serde_json::json!([offer(3, 4242, 0, 14, REVERSE_REF)])), &r);
        let mut b = Buyer::default();
        let sent = b.tick(&w, &r, &MallSettings { budget, ..settings() }, true, false, Instant::now());
        (sent.is_some(), b.message().to_string())
    };
    let (sent, why) = try_with(13, 1500);
    assert!(!sent && why.contains("Not enough gift silk"), "silk does not pay a gift silk price: {why}");
    let (sent, why) = try_with(1500, 13);
    assert!(!sent && why.contains("budget"), "{why}");
    assert!(try_with(14, 14).0);
}

#[test]
fn of_two_currencies_the_one_the_wallet_covers_wins() {
    let r = RefView::new(refs::empty());
    let pick = |silk: u64, gift: u64| {
        let mut w = world();
        w.apply(15, &gift_catalogue(silk, gift, serde_json::json!([offer(3, 4242, 10, 0, REVERSE_REF), offer(4, 4243, 0, 14, REVERSE_REF)])), &r);
        mall::offer_for(w.mall.as_ref().unwrap(), REVERSE_REF).unwrap().package_id
    };
    assert_eq!(pick(0, 1500), 4243, "no silk: the gift silk offer");
    assert_eq!(pick(500, 0), 4242);
    assert_eq!(pick(500, 1500), 4242, "both: the cheaper one");
    assert_eq!(pick(0, 0), 4242, "neither: the cheapest, as before");
}
