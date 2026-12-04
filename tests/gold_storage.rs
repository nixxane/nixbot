//! Gold storage (exchange.rs): the storage character takes gold-only offers from this deck's
//! characters and cancels anything else; a depositor at or above the trigger hands its gold down to
//! the keep amount at the end of its town round (several exchanges above u32), never an item, and
//! skips the deposit without parking when the storage character is busy or missing. The game's
//! answers are the OpenSRO server's frames (apps/server internal/game/item/wire/exchange.go),
//! fed through World::apply. Settings files live in a temporary folder (NIXDECK_DATA_DIR).

use std::time::{Duration, Instant};

use nix_native::{
    bot::{Bot, Mode},
    cmd::{self, Frame},
    exchange::{self, GoldSettings, Manifest},
    profile::Profile,
    refs::{self, ItemFields, ItemRef, RefView},
    town::{Supply, TownSettings},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const HP: u32 = 8;
const RETURN: u32 = 61;
/// Test items the town round stores (an item rule "store"): an etc item with a u16 count.
const ELIXIR: u32 = 3001;
const STONE: u32 = 3002;
const ETC_TF: u32 = 0x036C;
/// A store item whose references say it cannot be traded (CanTrade 0).
const BOUND: u32 = 3003;

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("gold-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same values.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        std::env::set_var("NIX_NAVDATA", "0");
    }
}

fn hotan(x: f32, z: f32) -> Pos {
    Pos { region: 23687, x, y: 243.0, z }
}

fn spot() -> Pos {
    Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 }
}

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0, 1, 0, 0], fields: ItemFields { rarity: Some(0), can_sell: Some(1), max_stack: 1000, ..Default::default() } }
}

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(HP, item(0x08EC, "HP potion (X-Large)", "ITEM_ETC_HP_POTION_05"));
    r.local.items.insert(RETURN, item(0x09EC, "Return Scroll", "ITEM_ETC_SCROLL_RETURN_01"));
    r.local.items.insert(ELIXIR, item(ETC_TF, "Test elixir", "ITEM_ETC_TEST_ELIXIR"));
    r.local.items.insert(STONE, item(ETC_TF, "Test stone", "ITEM_ETC_TEST_STONE"));
    let mut bound = item(ETC_TF, "Test bound token", "ITEM_ETC_TEST_BOUND");
    bound.fields.can_trade = Some(0);
    r.local.items.insert(BOUND, bound);
    r
}

/// A CSOItem body of a counted etc item: [u32 ref][u16 count].
fn etc_body(ref_id: u32, qty: u16) -> Vec<u8> {
    let mut b = u32le(ref_id);
    b.extend(qty.to_le_bytes());
    b
}

/// 0x3569 [u32 owner][u8 n] n × ([u8 bag slot] to the owner only)[u8 exchange slot][item].
fn offer_list(owner: u32, rows: &[(Option<u8>, u8, u32, u16)]) -> Vec<u8> {
    let mut p = u32le(owner);
    p.push(rows.len() as u8);
    for (bag, slot, ref_id, qty) in rows {
        if let Some(b) = bag {
            p.push(*b);
        }
        p.push(*slot);
        p.extend(etc_body(*ref_id, *qty));
    }
    p
}

fn player(name: &str, pos: Pos) -> Entity {
    Entity { ref_id: 1907, kind: Kind::Player, pos, name: Some(name.into()), hp: Some(1000), dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None }
}

fn world(name: &str, gid: u32, at: Pos, gold: u64) -> World {
    let mut w = World::default();
    w.me.gid = gid;
    w.me.name = name.into();
    w.me.level = 60;
    w.me.hp = 1000;
    w.me.max_hp = 1000;
    w.me.mp = 1000;
    w.me.max_mp = 1000;
    w.me.gold = gold;
    w.me.pos = at;
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(20, Slot { ref_id: HP, qty: 300, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    w
}

fn u32le(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn feed(w: &mut World, r: &RefView, op: u16, p: &[u8]) {
    w.apply(op, p, r);
    assert_eq!(w.decode_errors, 0, "{op:#06x}: {:?}", w.last_errors);
}

fn gold_frame(gold: u64) -> Vec<u8> {
    let mut p = vec![1];
    p.extend_from_slice(&gold.to_le_bytes());
    p.push(0);
    p
}

/// No frame ever moves an item onto (4) or off (5) an exchange table.
fn no_item_moves(sent: &[Frame]) {
    for (op, p) in sent {
        assert!(!(*op == 0x706D && matches!(p.first(), Some(4 | 5))), "an item move into the exchange: {op:#06x} {p:?}");
    }
}

// ───────────────────────────── the storage character ─────────────────────────────

const VAULT_GID: u32 = 500;

struct Keep {
    w: World,
    r: RefView,
    bot: Bot,
    t: Instant,
    sent: Vec<Frame>,
}

impl Keep {
    fn new(name: &str) -> Keep {
        Keep::at(name, hotan(1100.0, 150.0))
    }
    fn at(name: &str, at: Pos) -> Keep {
        temp_data();
        let r = refs();
        let w = world(name, VAULT_GID, at, 50_000_000);
        let mut p = Profile::default();
        p.storage_on = true;
        let mut bot = Bot::new(p, w.me.pos);
        bot.pin_gold_settings(GoldSettings { storage: name.into(), trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: false, keep_free: 12 });
        let mut k = Keep { w, r, bot, t: Instant::now(), sent: vec![] };
        k.tick();
        assert!(k.bot.storage_mode);
        k
    }
    fn tick(&mut self) -> Vec<Frame> {
        self.t += Duration::from_millis(300);
        let out = self.bot.tick(&self.w, &self.r, None, self.t);
        self.sent.extend(out.clone());
        out
    }
    fn feed(&mut self, op: u16, p: &[u8]) {
        feed(&mut self.w, &self.r, op, p);
    }
    /// `who` (gid) in view asks to exchange.
    fn ask(&mut self, who: &str, gid: u32) -> Vec<Frame> {
        self.w.ents.insert(gid, player(who, hotan(1150.0, 150.0)));
        let mut p = vec![1];
        p.extend(u32le(gid));
        self.feed(0x3393, &p);
        self.tick()
    }
    fn items_on(&mut self) {
        let name = self.w.me.name.clone();
        self.bot.pin_gold_settings(GoldSettings { storage: name, trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: true, keep_free: 0 });
    }
    fn open_with(&mut self, gid: u32, gold: u32) {
        self.feed(0x3219, &u32le(gid));
        self.tick();
        let mut p = vec![2];
        p.extend(u32le(gold));
        self.feed(0x30BB, &p);
    }
}

#[test]
fn the_storage_character_takes_an_allowed_gold_offer() {
    let mut k = Keep::new("VaultOk");
    exchange::announce("DepOk", "VaultOk", 5_000_000, k.t);
    assert_eq!(k.ask("DepOk", 601), vec![exchange::answer(true)], "{:?}", k.bot.events);
    k.open_with(601, 5_000_000);
    assert!(k.tick().is_empty(), "nothing before the depositor locks");
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::confirm()]);
    k.feed(0xB095, &[1]);
    assert_eq!(k.tick(), vec![exchange::approve()]);
    // The depositor's approval swaps: both hear 0xB34A [1] and 0x3272, then the gold.
    k.feed(0xB34A, &[1]);
    k.feed(0x3272, &[]);
    k.feed(0x30B3, &gold_frame(55_000_000));
    k.tick();
    assert!(k.bot.events.iter().any(|e| e.contains("received 5,000,000 from DepOk; gold 50,000,000 → 55,000,000")), "{:?}", k.bot.events);
    // It never put anything on its side, nor bought, sold or moved anything.
    assert!(!k.sent.iter().any(|f| f.0 == 0x706D), "{:?}", k.sent);
    assert!(k.bot.status(&k.w, &k.r).starts_with("gold storage"));
}

#[test]
fn the_storage_character_cancels_an_offer_with_an_item() {
    let mut k = Keep::new("VaultItem");
    exchange::announce("DepItem", "VaultItem", 5_000_000, k.t);
    k.ask("DepItem", 602);
    k.open_with(602, 5_000_000);
    // 0x3569 the partner's list: one item (owner gid, count, exchange slot, item). Items are off.
    k.feed(0x3569, &offer_list(602, &[(None, 0, HP, 10)]));
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    k.feed(0x37CF, &[]);
    assert!(!k.tick().contains(&exchange::confirm()), "never a confirm after the cancel");
    assert!(k.bot.events.iter().any(|e| e.contains("cancelled the exchange with DepItem: DepItem offered items")), "{:?}", k.bot.events);
}

#[test]
fn the_storage_character_refuses_a_stranger() {
    let mut k = Keep::new("VaultStr");
    // Not a character of this deck: nothing announced.
    assert_eq!(k.ask("Stranger", 603), vec![exchange::answer(false)]);
    assert!(k.bot.events.iter().any(|e| e.contains("refused an exchange with Stranger")), "{:?}", k.bot.events);
    // A deck character, but not on the allow list.
    k.bot.pin_gold_settings(GoldSettings { storage: "VaultStr".into(), trigger: 2_000_000, keep: 1_000_000, allow: vec!["Someone".into()], items: false, keep_free: 12 });
    exchange::announce("DepNotListed", "VaultStr", 5_000_000, k.t);
    assert_eq!(k.ask("DepNotListed", 604), vec![exchange::answer(false)]);
    assert!(k.bot.events.iter().any(|e| e.contains("DepNotListed is not on the allow list")), "{:?}", k.bot.events);
    // A window it never accepted is cancelled.
    k.open_with(603, 5_000_000);
    assert!(k.sent.contains(&exchange::cancel()), "{:?}", k.sent);
}

#[test]
fn the_storage_character_cancels_a_wrong_amount() {
    let mut k = Keep::new("VaultAmt");
    exchange::announce("DepAmt", "VaultAmt", 5_000_000, k.t);
    k.ask("DepAmt", 605);
    k.open_with(605, 6_000_000);
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    assert!(k.bot.events.iter().any(|e| e.contains("offered 6,000,000 gold, not the 5,000,000 it announced")), "{:?}", k.bot.events);
}

#[test]
fn the_storage_character_cancels_when_its_own_side_is_not_empty() {
    let mut k = Keep::new("VaultOwn");
    exchange::announce("DepOwn", "VaultOwn", 5_000_000, k.t);
    k.ask("DepOwn", 606);
    k.open_with(606, 5_000_000);
    // 0x3569 with its own gid: something on its own side (its bag slot 20).
    k.feed(0x3569, &offer_list(VAULT_GID, &[(Some(20), 0, HP, 300)]));
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    assert!(k.bot.events.iter().any(|e| e.contains("its own side is not empty")), "{:?}", k.bot.events);
    // Its own gold on the table (0xB06D [1][0x0D][u32]) is the same.
    let mut k = Keep::new("VaultOwnGold");
    exchange::announce("DepOwnGold", "VaultOwnGold", 5_000_000, k.t);
    k.ask("DepOwnGold", 607);
    k.open_with(607, 5_000_000);
    let mut p = vec![1, 0x0D];
    p.extend(u32le(10));
    k.feed(0xB06D, &p);
    assert_eq!(k.tick(), vec![exchange::cancel()]);
}

// ───────────────────────────── the depositor ─────────────────────────────

const ME_GID: u32 = 700;

#[derive(Clone, Copy, PartialEq)]
enum Storage {
    /// Accepts, confirms and approves like the storage character does.
    Answers,
    /// Every request: 0xB237 [2][0x1E].
    Busy,
}

/// A town-round depositor (town round on, nothing to buy), the storage character `vault` in view.
fn depositor(name: &str, vault: &str, gold: u64, settings: GoldSettings) -> (World, RefView, Bot) {
    temp_data();
    let r = refs();
    let mut w = world(name, ME_GID, hotan(1138.0, 153.0), gold);
    w.ents.insert(VAULT_GID, player(vault, hotan(1180.0, 160.0)));
    let mut p = Profile::default();
    p.center = Some(spot());
    p.travel = false;
    p.town = TownSettings { enabled: true, revive: true, return_by: "walk".into(), supplies: vec![Supply { kind: "hp", ref_id: HP, low: 20, target: 300 }], ..Default::default() };
    p.mall.walks_back = true;
    let mut bot = Bot::new(p, spot());
    bot.pin_gold_settings(settings);
    (w, r, bot)
}

fn settings(vault: &str, trigger: u64, keep: u64) -> GoldSettings {
    GoldSettings { storage: vault.into(), trigger, keep, allow: vec![], items: false, keep_free: 12 }
}

/// Ticks (300 ms apart) with a fake server: moves land, and the storage character answers as
/// `storage` says. Asserts on every frame that no item goes into an exchange.
fn run(bot: &mut Bot, w: &mut World, r: &RefView, t: &mut Instant, storage: Storage, ticks: usize, stop: impl Fn(&Bot) -> bool) -> Vec<Frame> {
    let mut sent = vec![];
    for _ in 0..ticks {
        *t += Duration::from_millis(300);
        let out = bot.tick(w, r, None, *t);
        no_item_moves(&out);
        for (op, p) in &out {
            if w.exchange.partner.is_some() && *op == 0x706D {
                assert_eq!(p[0], exchange::MOVE_GOLD, "only gold goes onto the table: {p:?}");
            }
            match *op {
                0x0009 => w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: w.me.pos.y, z: i16::from_le_bytes([p[12], p[13]]) as f32 },
                0x7237 if storage == Storage::Busy => feed(w, r, 0xB237, &[2, 0x1E]),
                0x7237 => {
                    let mut a = vec![1];
                    a.extend(u32le(u32::from_le_bytes([p[0], p[1], p[2], p[3]])));
                    feed(w, r, 0xB237, &a);
                }
                0x706D if p[0] == exchange::MOVE_GOLD => {
                    let mut a = vec![1, 0x0D];
                    a.extend_from_slice(&p[1..5]);
                    feed(w, r, 0xB06D, &a);
                }
                0x7095 => {
                    feed(w, r, 0xB095, &[1]);
                    // The storage character checks and locks its (empty) side.
                    feed(w, r, 0x37CF, &[]);
                }
                0x734A => {
                    let amount = w.exchange.own_gold;
                    feed(w, r, 0xB34A, &[1]);
                    feed(w, r, 0x3272, &[]);
                    let g = w.me.gold - amount;
                    feed(w, r, 0x30B3, &gold_frame(g));
                }
                _ => {}
            }
        }
        sent.extend(out);
        if stop(bot) {
            break;
        }
    }
    sent
}

fn round_over(b: &Bot) -> bool {
    b.events.iter().any(|e| e.ends_with("town: round done"))
}

fn gold_puts(sent: &[Frame]) -> Vec<u32> {
    sent.iter().filter(|f| f.0 == 0x706D && f.1[0] == exchange::MOVE_GOLD).map(|f| u32::from_le_bytes([f.1[1], f.1[2], f.1[3], f.1[4]])).collect()
}

#[test]
fn a_depositor_at_the_trigger_hands_over_gold_above_keep() {
    let (mut w, r, mut bot) = depositor("DepTrig", "VaultTrig", 5_000_000, settings("VaultTrig", 2_000_000, 1_000_000));
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(round_over(&bot), "{:?}", bot.events);
    assert_eq!(gold_puts(&sent), vec![4_000_000], "{:?}", bot.events);
    assert!(sent.contains(&exchange::request(VAULT_GID)));
    assert_eq!(w.me.gold, 1_000_000);
    assert!(bot.events.iter().any(|e| e.contains("deposited 4,000,000 to VaultTrig in 1 exchange; 1,000,000 kept")), "{:?}", bot.events);
    // The round ends after the deposit and the character heads back as usual.
    let deposited = bot.events.iter().position(|e| e.contains("deposited 4,000,000")).unwrap();
    let done = bot.events.iter().position(|e| e.ends_with("town: round done")).unwrap();
    assert!(deposited < done);
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?}", bot.mode);
    // The amount was announced for the storage character to check, and withdrawn after.
    assert_eq!(exchange::announced("DepTrig", "VaultTrig", t), None);
}

#[test]
fn a_depositor_below_the_trigger_keeps_its_gold() {
    let (mut w, r, mut bot) = depositor("DepLow", "VaultLow", 1_999_999, settings("VaultLow", 2_000_000, 1_000_000));
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(round_over(&bot), "{:?}", bot.events);
    assert!(!sent.iter().any(|f| f.0 == 0x7237), "{sent:?}");
    assert_eq!(w.me.gold, 1_999_999);
}

#[test]
fn more_than_u32_gold_takes_several_exchanges() {
    let gold = 10_000_000_000u64;
    let keep = 100_000_000u64;
    let (mut w, r, mut bot) = depositor("DepBig", "VaultBig", gold, settings("VaultBig", 1_000_000_000, keep));
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 600, round_over);
    assert!(round_over(&bot), "{:?}", bot.events);
    let puts = gold_puts(&sent);
    assert_eq!(puts, vec![u32::MAX, u32::MAX, (gold - keep - 2 * u32::MAX as u64) as u32], "{:?}", bot.events);
    assert_eq!(sent.iter().filter(|f| f.0 == 0x7237).count(), 3);
    assert_eq!(w.me.gold, keep);
    assert!(bot.events.iter().any(|e| e.contains("in 3 exchanges")), "{:?}", bot.events);
}

#[test]
fn a_busy_storage_character_skips_the_deposit_without_parking() {
    let (mut w, r, mut bot) = depositor("DepBusy", "VaultBusy", 5_000_000, settings("VaultBusy", 2_000_000, 1_000_000));
    let mut t = Instant::now();
    // 300 ms ticks: the deposit gives up after 3 minutes (600 ticks).
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Busy, 1200, round_over);
    assert!(round_over(&bot), "{:?}", bot.events);
    assert!(sent.iter().filter(|f| f.0 == 0x7237).count() > 1, "tried again while busy");
    assert!(gold_puts(&sent).is_empty());
    assert_eq!(w.me.gold, 5_000_000);
    assert!(bot.events.iter().any(|e| e.contains("no deposit this trip: no answer from VaultBusy within 3 minutes; trying again next town trip")), "{:?}", bot.events);
    assert!(bot.events.iter().filter(|e| e.contains("is busy")).count() == 1, "said once: {:?}", bot.events);
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?}", bot.mode);
}

#[test]
fn a_storage_character_not_in_view_is_skipped() {
    let (mut w, r, mut bot) = depositor("DepGone", "VaultGone", 5_000_000, settings("VaultGone", 2_000_000, 1_000_000));
    w.ents.clear();
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(round_over(&bot), "{:?}", bot.events);
    assert!(!sent.iter().any(|f| f.0 == 0x7237));
    assert!(bot.events.iter().any(|e| e.contains("VaultGone is not in view (offline or in another town)")), "{:?}", bot.events);
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?}", bot.mode);
}

#[test]
fn a_far_storage_character_is_walked_up_to() {
    let (mut w, r, mut bot) = depositor("DepWalk", "VaultWalk", 3_000_000, settings("VaultWalk", 2_000_000, 1_000_000));
    w.ents.insert(VAULT_GID, player("VaultWalk", hotan(1138.0, 600.0)));
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(bot.events.iter().any(|e| e.contains("walking up to VaultWalk")), "{:?}", bot.events);
    assert!(w.me.pos.dist(&hotan(1138.0, 600.0)).unwrap() <= 150.0);
    assert_eq!(gold_puts(&sent), vec![2_000_000]);
}

#[test]
fn deposit_now_from_the_deck_starts_a_trip_and_deposits_below_the_trigger() {
    // Hunting at the spot: the deck's button sends it to town at once (here by return scroll).
    let (mut w, r, mut bot) = depositor("DepNow", "VaultNow", 1_500_000, settings("VaultNow", 2_000_000, 1_000_000));
    w.me.pos = spot();
    let mut t = Instant::now();
    t += Duration::from_millis(300);
    bot.tick(&w, &r, None, t);
    assert_eq!(bot.mode, Mode::Hunting);
    exchange::ask_deposit("DepNow");
    t += Duration::from_millis(300);
    bot.tick(&w, &r, None, t);
    assert!(matches!(bot.mode, Mode::Recalling { revived: false, .. }), "{:?} {:?}", bot.mode, bot.events);
    assert!(bot.events.iter().any(|e| e.contains("deposit gold with the storage character (asked from the deck)")), "{:?}", bot.events);
    // Already in town: the round deposits down to the keep amount, though below the trigger.
    let (mut w, r, mut bot) = depositor("DepNow2", "VaultNow2", 1_500_000, settings("VaultNow2", 2_000_000, 1_000_000));
    exchange::ask_deposit("DepNow2");
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(round_over(&bot), "{:?}", bot.events);
    assert_eq!(gold_puts(&sent), vec![500_000], "{:?}", bot.events);
    assert_eq!(w.me.gold, 1_000_000);
    assert!(bot.events.iter().any(|e| e.contains("(asked from the deck)")), "{:?}", bot.events);
    // Once: the next round does not deposit again.
    assert!(!exchange::take_ask("DepNow2"));
}

#[test]
fn the_exchange_frames_parse() {
    let r = refs();
    let mut w = world("Parse", 900, hotan(1100.0, 150.0), 0);
    feed(&mut w, &r, 0xB237, &[2, 0x28]);
    assert!(matches!(w.exchange.request_answer, Some((_, Err(0x28)))));
    let mut p = vec![1];
    p.extend(u32le(42));
    feed(&mut w, &r, 0xB237, &p);
    assert_eq!(w.exchange.partner, Some(42));
    feed(&mut w, &r, 0x30BB, &[2, 0x40, 0x42, 0x0F, 0x00]);
    assert_eq!(w.exchange.partner_gold, 1_000_000);
    feed(&mut w, &r, 0xB095, &[2, 0x2B]);
    assert!(matches!(w.exchange.confirm_answer, Some((_, 0x2B))));
    feed(&mut w, &r, 0x3457, &[0x2C]);
    assert_eq!(w.exchange.partner, None);
    assert!(matches!(w.exchange.ended, Some((_, Err(0x2C)))));
    // Party prompts (kind 2) stay party.rs's.
    let mut p = vec![2];
    p.extend(u32le(42));
    p.push(0);
    feed(&mut w, &r, 0x3393, &p);
    assert!(w.exchange.prompt.is_none());
    assert_eq!(w.social.invitation, Some((2, 42)));
    // The only gold frame: [0x0D][u32].
    assert_eq!(exchange::put_gold(7), (0x706D, vec![0x0D, 7, 0, 0, 0]));
    let _ = cmd::revive(1);
}

#[test]
fn settings_round_trip_and_checks() {
    let s = GoldSettings::from_json(&serde_json::json!({ "storage": " Vault ", "trigger": 2000000, "keep": "1000000", "allow": "a, b" }));
    assert_eq!(s, GoldSettings { storage: "Vault".into(), trigger: 2_000_000, keep: 1_000_000, allow: vec!["a".into(), "b".into()], items: false, keep_free: 12 });
    // The items setting: off unless set, and saved with the rest.
    let on = GoldSettings::from_json(&serde_json::json!({ "storage": "Vault", "items": true }));
    assert!(on.items);
    assert_eq!(GoldSettings::from_json(&on.json()), on);
    assert!(s.check().is_ok());
    assert!(GoldSettings { keep: 2_000_000, ..s.clone() }.check().is_err());
    let d = GoldSettings::default();
    assert_eq!((d.trigger, d.keep, d.on(), d.items), (1_000_000_000, 100_000_000, false, false));
    assert!(s.is_storage("vault") && !s.is_storage("other"));
}

#[test]
fn a_storage_character_out_of_sight_in_this_process_is_walked_to() {
    // The game shows only nearby players: the depositor walks to where the storage character of
    // this process says it stands until it comes into view.
    let (mut w, r, mut bot) = depositor("DepSight", "VaultSight", 5_000_000, settings("VaultSight", 2_000_000, 1_000_000));
    w.ents.clear();
    let far = hotan(1138.0, 1400.0);
    // Fresh for the whole run (the test clock runs ahead of the wall clock).
    nix_native::exchange::keeper_alive("VaultSight", None, far, 30, Instant::now() + Duration::from_secs(600));
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(bot.events.iter().any(|e| e.contains("walking to VaultSight") && e.contains("not in view yet")), "{:?}", bot.events);
    assert!(sent.iter().any(|f| f.0 == 0x0009), "moves toward it: {sent:?}");
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?}", bot.mode);
}

// ───────────────────────────── items ─────────────────────────────

fn has(b: &Bot, text: &str) -> bool {
    b.events.iter().any(|e| e.contains(text))
}

#[test]
fn the_exchange_item_frames_parse_and_the_swap_fills_the_bag_as_the_server_does() {
    let r = refs();
    let mut w = world("ParseItems", 900, hotan(1100.0, 150.0), 0);
    // Ours to offer at 13 and 14; 15 and 17 free; 16 taken.
    w.bag.insert(13, Slot { ref_id: ELIXIR, qty: 5, ..Default::default() });
    w.bag.insert(14, Slot { ref_id: STONE, qty: 2, ..Default::default() });
    w.bag.insert(16, Slot { ref_id: RETURN, qty: 1, ..Default::default() });
    let mut p = vec![1];
    p.extend(u32le(42));
    feed(&mut w, &r, 0xB237, &p);
    // The command: [4][bag slot] onto the table.
    assert_eq!(exchange::put_item(13), (0x706D, vec![4, 13]));
    // Our list (bag slots ride to the owner only), then the answer [1][4][bag][exchange slot].
    feed(&mut w, &r, 0x3569, &offer_list(900, &[(Some(13), 0, ELIXIR, 5)]));
    feed(&mut w, &r, 0xB06D, &[1, 4, 13, 0]);
    assert!(w.bag.contains_key(&13), "the item stays in the bag until the swap");
    assert_eq!(w.exchange.own_items, 1);
    let o = &w.exchange.own_offer[0];
    assert_eq!((o.bag_slot, o.slot, o.item.ref_id, o.item.qty), (Some(13), 0, ELIXIR, 5));
    feed(&mut w, &r, 0x3569, &offer_list(900, &[(Some(13), 0, ELIXIR, 5), (Some(14), 1, STONE, 2)]));
    // The partner's list has no bag slots; given here out of exchange-slot order.
    feed(&mut w, &r, 0x3569, &offer_list(42, &[(None, 1, STONE, 9), (None, 0, HP, 50)]));
    assert_eq!(w.exchange.partner_items, 2);
    let rows: Vec<_> = w.exchange.partner_offer.iter().map(|o| (o.bag_slot, o.slot, o.item.ref_id, o.item.qty)).collect();
    assert_eq!(rows, vec![(None, 1, STONE, 9), (None, 0, HP, 50)]);
    // The bag is untouched until the swap; an item taken back is answered [1][5][slot].
    assert_eq!(w.bag[&13].ref_id, ELIXIR);
    feed(&mut w, &r, 0xB06D, &[1, 5, 1]);
    // The swap: no bag rows come. The partner's items take the first free slots in exchange-slot
    // order while ours still hold 13 and 14 (exchange slot 0 → 15, 1 → 17), then 13 and 14 empty.
    feed(&mut w, &r, 0xB34A, &[1]);
    feed(&mut w, &r, 0x3272, &[]);
    assert!(matches!(w.exchange.ended, Some((_, Ok(())))));
    assert!(!w.bag.contains_key(&13) && !w.bag.contains_key(&14), "{:?}", w.bag);
    assert_eq!((w.bag[&15].ref_id, w.bag[&15].qty), (HP, 50));
    assert_eq!((w.bag[&17].ref_id, w.bag[&17].qty), (STONE, 9));
    assert_eq!(w.bag[&16].ref_id, RETURN);
    // An item this client has no reference for: the count stands, the list is marked unread.
    let mut p = vec![1];
    p.extend(u32le(42));
    feed(&mut w, &r, 0xB237, &p);
    w.apply(0x3569, &offer_list(42, &[(None, 0, 999_999, 1)]), &r);
    assert_eq!(w.exchange.partner_items, 1);
    assert!(w.exchange.partner_unread());
}

#[test]
fn the_storage_character_takes_announced_items_into_its_first_free_slots() {
    let mut k = Keep::new("VaultTake");
    k.items_on();
    exchange::announce_offer("DepTake", "VaultTake", Manifest { gold: 5_000_000, items: vec![(ELIXIR, 5), (STONE, 7)] }, k.t);
    assert_eq!(k.ask("DepTake", 610), vec![exchange::answer(true)], "{:?}", k.bot.events);
    k.open_with(610, 5_000_000);
    // The depositor puts its items on one at a time: each list is checked as it comes.
    k.feed(0x3569, &offer_list(610, &[(None, 0, ELIXIR, 5)]));
    assert!(k.tick().is_empty(), "{:?}", k.bot.events);
    k.feed(0x3569, &offer_list(610, &[(None, 0, ELIXIR, 5), (None, 1, STONE, 7)]));
    assert!(k.tick().is_empty());
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::confirm()], "{:?}", k.bot.events);
    k.feed(0xB095, &[1]);
    assert_eq!(k.tick(), vec![exchange::approve()]);
    k.feed(0xB34A, &[1]);
    k.feed(0x3272, &[]);
    k.feed(0x30B3, &gold_frame(55_000_000));
    k.tick();
    // Its bag holds 20 and 21: the items took 13 and 14, in exchange-slot order.
    assert_eq!((k.w.bag[&13].ref_id, k.w.bag[&13].qty), (ELIXIR, 5));
    assert_eq!((k.w.bag[&14].ref_id, k.w.bag[&14].qty), (STONE, 7));
    assert!(has(&k.bot, "received 5,000,000 gold and 5 Test elixir, 7 Test stone from DepTake; gold 50,000,000 → 55,000,000"), "{:?}", k.bot.events);
    assert!(!k.sent.iter().any(|f| f.0 == 0x706D), "never puts anything on its side: {:?}", k.sent);
}

#[test]
fn the_storage_character_takes_items_without_gold() {
    let mut k = Keep::new("VaultNoGold");
    k.items_on();
    exchange::announce_offer("DepNoGold", "VaultNoGold", Manifest { gold: 0, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepNoGold", 611);
    k.feed(0x3219, &u32le(611));
    k.tick();
    k.feed(0x3569, &offer_list(611, &[(None, 0, ELIXIR, 5)]));
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::confirm()], "{:?}", k.bot.events);
    k.feed(0xB095, &[1]);
    assert_eq!(k.tick(), vec![exchange::approve()]);
    // No gold moved: no gold frame follows the swap.
    k.feed(0xB34A, &[1]);
    k.feed(0x3272, &[]);
    k.tick();
    assert_eq!(k.w.bag[&13].ref_id, ELIXIR);
    assert!(has(&k.bot, "received 5 Test elixir from DepNoGold"), "{:?}", k.bot.events);
}

#[test]
fn the_storage_character_cancels_items_it_was_not_told_of() {
    // A foreign item.
    let mut k = Keep::new("VaultForeign");
    k.items_on();
    exchange::announce_offer("DepForeign", "VaultForeign", Manifest { gold: 5_000_000, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepForeign", 612);
    k.open_with(612, 5_000_000);
    k.feed(0x3569, &offer_list(612, &[(None, 0, RETURN, 3)]));
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    assert!(has(&k.bot, "offered Return Scroll (3), which it did not announce"), "{:?}", k.bot.events);
    // The announced item in another quantity is foreign too.
    let mut k = Keep::new("VaultQty");
    k.items_on();
    exchange::announce_offer("DepQty", "VaultQty", Manifest { gold: 5_000_000, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepQty", 613);
    k.open_with(613, 5_000_000);
    k.feed(0x3569, &offer_list(613, &[(None, 0, ELIXIR, 6)]));
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    // One item more than announced.
    let mut k = Keep::new("VaultExtra");
    k.items_on();
    exchange::announce_offer("DepExtra", "VaultExtra", Manifest { gold: 5_000_000, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepExtra", 614);
    k.open_with(614, 5_000_000);
    k.feed(0x3569, &offer_list(614, &[(None, 0, ELIXIR, 5), (None, 1, ELIXIR, 5)]));
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    k.feed(0x37CF, &[]);
    assert!(!k.tick().contains(&exchange::confirm()), "never a confirm after the cancel");
    // One item fewer than announced, found once it locks.
    let mut k = Keep::new("VaultFewer");
    k.items_on();
    exchange::announce_offer("DepFewer", "VaultFewer", Manifest { gold: 5_000_000, items: vec![(ELIXIR, 5), (STONE, 7)] }, k.t);
    k.ask("DepFewer", 615);
    k.open_with(615, 5_000_000);
    k.feed(0x3569, &offer_list(615, &[(None, 0, ELIXIR, 5)]));
    assert!(k.tick().is_empty());
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    assert!(has(&k.bot, "offered 1 item, not the 2 items it announced"), "{:?}", k.bot.events);
    // An item it cannot read.
    let mut k = Keep::new("VaultUnread");
    k.items_on();
    exchange::announce_offer("DepUnread", "VaultUnread", Manifest { gold: 5_000_000, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepUnread", 616);
    k.open_with(616, 5_000_000);
    k.w.apply(0x3569, &offer_list(616, &[(None, 0, 999_999, 5)]), &k.r);
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    assert!(has(&k.bot, "offered an item this character cannot read"), "{:?}", k.bot.events);
}

#[test]
fn the_storage_character_cancels_items_it_has_no_room_for() {
    let mut k = Keep::new("VaultFull");
    k.items_on();
    // Every bag slot taken but one.
    for s in 13..45u8 {
        if s != 30 {
            k.w.bag.entry(s).or_insert(Slot { ref_id: HP, qty: 1, ..Default::default() });
        }
    }
    exchange::announce_offer("DepFull", "VaultFull", Manifest { gold: 0, items: vec![(ELIXIR, 5), (STONE, 7)] }, k.t);
    k.ask("DepFull", 617);
    k.feed(0x3219, &u32le(617));
    k.tick();
    k.feed(0x3569, &offer_list(617, &[(None, 0, ELIXIR, 5), (None, 1, STONE, 7)]));
    k.feed(0x37CF, &[]);
    assert_eq!(k.tick(), vec![exchange::cancel()]);
    assert!(has(&k.bot, "only 1 bag slot free for 2 items"), "{:?}", k.bot.events);
}

#[test]
fn a_bag_slot_unreadable_at_entry_is_not_free() {
    let r = refs();
    let mut w = World::default();
    let mut body = u32le(999_999);
    body.extend([1, 0]);
    let b = serde_json::json!({ "character": { "name": "Entry" }, "equipItems": [
        { "slot": 13, "body": body },
        { "slot": 14, "body": etc_body(ELIXIR, 3) },
    ] });
    w.bootstrap(&b, &r);
    w.equipment_slots = 13;
    w.inventory_slots = 17;
    assert_eq!(w.bag[&14].ref_id, ELIXIR);
    // 13 holds something this client cannot read: 15 and 16 are the free ones, and a swap fills those.
    assert_eq!(nix_native::town::open_slots(&w).count(), 2);
    assert_eq!(nix_native::town::open_slots(&w).next(), Some(15));
    // The town round's own count is as it always was.
    assert_eq!(nix_native::town::free_bag_slots(&w), 3);
}

const WAREHOUSE_GID: u32 = 900_001;

impl Keep {
    /// Items on, its warehouse trip below `keep_free` free slots, the warehouse NPC in view.
    fn items_keep_free(&mut self, keep_free: u64) {
        let name = self.w.me.name.clone();
        self.bot.pin_gold_settings(GoldSettings { storage: name, trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: true, keep_free });
        let pos = Pos { region: 23687, x: 1134.28, y: 243.75, z: 610.79 };
        self.w.ents.insert(WAREHOUSE_GID, Entity { ref_id: 2083, kind: Kind::Npc, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None });
    }
    /// Every bag slot taken (ELIXIR) but `free`: a potion it does not restock at 13, a bound token
    /// at 14, two stacks of return scrolls at 15 and 16.
    fn fill(&mut self, free: u8) {
        for s in 13..45u8 {
            let ref_id = match s {
                13 => HP,
                14 => BOUND,
                15 | 16 => RETURN,
                _ => ELIXIR,
            };
            if s < 45 - free {
                self.w.bag.insert(s, Slot { ref_id, qty: 1, ..Default::default() });
            }
        }
    }
    /// One tick, the server answering its walk and the warehouse (`room` free warehouse slots).
    fn serve(&mut self, room: u8) -> Vec<Frame> {
        let out = self.tick();
        for (op, p) in out.clone() {
            match op {
                0x0009 => self.w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: self.w.me.pos.y, z: i16::from_le_bytes([p[12], p[13]]) as f32 },
                0x745A => {
                    let mut g = vec![1];
                    g.extend_from_slice(&p[0..4]);
                    g.push(0);
                    g.extend(u32le(4));
                    g.push(0);
                    self.feed(0xB45A, &g);
                }
                0x7338 => {
                    let mut a = vec![1];
                    a.extend(u32le(4));
                    self.feed(0xB338, &a);
                }
                0x72C3 => self.feed(0x321A, &[room, 0]),
                0x706D if p[0] == 2 => self.feed(0xB06D, &[1, 2, p[1], p[2], 0]),
                0x74B3 => self.feed(0xB4B3, &[1]),
                _ => {}
            }
        }
        out
    }
    /// Serves until `text` shows in its events.
    fn serve_until(&mut self, room: u8, text: &str) -> Vec<Frame> {
        let mut sent = vec![];
        for _ in 0..2000 {
            sent.extend(self.serve(room));
            if has(&self.bot, text) {
                return sent;
            }
        }
        panic!("no {text:?} in {:?}", self.bot.events);
    }
}

#[test]
fn the_storage_character_takes_what_it_received_to_its_warehouse_and_comes_back() {
    let mut k = Keep::new("VaultTrip");
    k.items_keep_free(12);
    let home = k.w.me.pos;
    k.fill(5);
    k.serve(150);
    assert!(has(&k.bot, "5 free bag slots (fewer than 12); taking what it received to its warehouse"), "{:?}", k.bot.events);
    // Away: depositors are told it is busy, and a request is refused.
    exchange::announce_offer("DepAway", "VaultTrip", Manifest { gold: 0, items: vec![(ELIXIR, 1)] }, k.t);
    k.w.ents.insert(640, player("DepAway", k.w.me.pos));
    let mut p = vec![1];
    p.extend(u32le(640));
    k.feed(0x3393, &p);
    assert!(k.serve(150).contains(&exchange::answer(false)));
    assert!(has(&k.bot, "refused an exchange with DepAway: away at its warehouse"), "{:?}", k.bot.events);
    assert_eq!(exchange::keeper_free("VaultTrip", k.t), Some(0));
    let sent = k.serve_until(150, "back from the warehouse");
    assert!(sent.iter().any(|f| f.0 == 0x706D && f.1[0] == 2), "{sent:?}");
    // Everything it received went in, the potion it does not restock, the second scroll stack and
    // the bound token too (its own warehouse needs no CanTrade); its own return scrolls stayed.
    assert_eq!(k.w.bag.range(13..).map(|(s, x)| (*s, x.ref_id)).collect::<Vec<_>>(), vec![(15, RETURN)]);
    assert!(has(&k.bot, "back from the warehouse with 31 free bag slots; it takes items again"), "{:?}", k.bot.events);
    assert!(has(&k.bot, "stored 26 items at its warehouse (1 HP potion (X-Large), 1 Test bound token, 1 Return Scroll, 23 Test elixir)"), "{:?}", k.bot.events);
    // Back to its point, and open for items again.
    for _ in 0..30 {
        k.serve(150);
    }
    assert!(k.w.me.pos.dist(&home).unwrap() < 41.0, "{:?}", k.w.me.pos);
    assert_eq!(exchange::keeper_free("VaultTrip", k.t), Some(31));
    exchange::announce_offer("DepBack", "VaultTrip", Manifest { gold: 0, items: vec![(ELIXIR, 5)] }, k.t);
    assert_eq!(k.ask("DepBack", 641), vec![exchange::answer(true)], "{:?}", k.bot.events);
}

#[test]
fn the_storage_character_does_not_leave_during_an_exchange() {
    let mut k = Keep::new("VaultStay");
    k.items_keep_free(12);
    exchange::announce_offer("DepStay", "VaultStay", Manifest { gold: 0, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepStay", 642);
    k.feed(0x3219, &u32le(642));
    k.serve(150);
    // Its bag runs low while the exchange is open: it stays.
    k.fill(5);
    for _ in 0..20 {
        let out = k.serve(150);
        assert!(!out.iter().any(|f| f.0 == 0x0009 || f.0 == 0x745A), "{out:?}");
    }
    assert!(!has(&k.bot, "taking what it received"), "{:?}", k.bot.events);
    // The partner cancels: then it goes.
    k.feed(0x3457, &[0x2C]);
    k.serve_until(150, "taking what it received to its warehouse");
}

#[test]
fn a_full_warehouse_stops_the_items_and_the_gold_goes_on() {
    let mut k = Keep::new("VaultWFull");
    k.items_keep_free(12);
    k.fill(5);
    // One warehouse slot: one item goes in, then nothing more.
    k.serve_until(1, "back from the warehouse");
    assert!(has(&k.bot, "back from the warehouse; its bag and its warehouse are full: it takes no items now (gold still)"), "{:?}", k.bot.events);
    for _ in 0..30 {
        k.serve(1);
    }
    // No second trip, and it says it takes no items.
    assert_eq!(k.bot.events.iter().filter(|e| e.contains("taking what it received")).count(), 1);
    assert_eq!(exchange::keeper_free("VaultWFull", k.t), Some(0));
    // An item offer is cancelled.
    exchange::announce_offer("DepWFull", "VaultWFull", Manifest { gold: 0, items: vec![(ELIXIR, 5)] }, k.t);
    k.ask("DepWFull", 643);
    k.feed(0x3219, &u32le(643));
    k.serve(1);
    k.feed(0x3569, &offer_list(643, &[(None, 0, ELIXIR, 5)]));
    k.feed(0x37CF, &[]);
    assert_eq!(k.serve(1), vec![exchange::cancel()]);
    assert!(has(&k.bot, "DepWFull offered items, but its bag and its warehouse are full"), "{:?}", k.bot.events);
    k.feed(0x3457, &[0x2C]);
    k.serve(1);
    // Gold still works.
    exchange::announce("DepWGold", "VaultWFull", 5_000_000, k.t);
    assert_eq!(k.ask("DepWGold", 644), vec![exchange::answer(true)], "{:?}", k.bot.events);
    k.open_with(644, 5_000_000);
    k.feed(0x37CF, &[]);
    assert_eq!(k.serve(1), vec![exchange::confirm()]);
    k.feed(0xB095, &[1]);
    assert_eq!(k.serve(1), vec![exchange::approve()]);
    k.feed(0xB34A, &[1]);
    k.feed(0x3272, &[]);
    k.feed(0x30B3, &gold_frame(55_000_000));
    k.serve(1);
    assert!(has(&k.bot, "received 5,000,000 from DepWGold"), "{:?}", k.bot.events);
}

#[test]
fn with_items_off_the_storage_character_never_goes_to_its_warehouse() {
    let mut k = Keep::new("VaultOff");
    k.items_keep_free(12);
    let name = k.w.me.name.clone();
    k.bot.pin_gold_settings(GoldSettings { storage: name, trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: false, keep_free: 12 });
    k.fill(0);
    for _ in 0..50 {
        let out = k.serve(150);
        assert!(out.is_empty(), "{out:?}");
    }
    assert!(!has(&k.bot, "warehouse") && !has(&k.bot, "bag is full"), "{:?}", k.bot.events);
}

#[test]
fn items_switched_off_during_the_warehouse_trip_end_it_and_gold_goes_on() {
    let mut k = Keep::new("VaultSwitch");
    k.items_keep_free(12);
    k.fill(5);
    // Until the warehouse window is open.
    for _ in 0..200 {
        k.serve(150);
        if k.w.target == Some(WAREHOUSE_GID) {
            break;
        }
    }
    assert_eq!(k.w.target, Some(WAREHOUSE_GID), "{:?}", k.bot.events);
    let name = k.w.me.name.clone();
    k.bot.pin_gold_settings(GoldSettings { storage: name, trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: false, keep_free: 12 });
    let out = k.serve(150);
    assert!(out.contains(&cmd::npc_close(WAREHOUSE_GID)), "{out:?}");
    assert!(has(&k.bot, "items switched off; the warehouse trip ends here"), "{:?}", k.bot.events);
    assert_eq!(exchange::keeper_busy("VaultSwitch", "DepSwitch", k.t), None);
    exchange::announce("DepSwitch", "VaultSwitch", 5_000_000, k.t);
    assert_eq!(k.ask("DepSwitch", 645), vec![exchange::answer(true)], "{:?}", k.bot.events);
}

#[test]
fn a_full_warehouse_is_tried_again_and_items_open_once_it_has_room() {
    let mut k = Keep::new("VaultRetry");
    k.items_keep_free(12);
    k.fill(5);
    k.serve_until(1, "back from the warehouse; its bag and its warehouse are full");
    assert!(has(&k.bot, "Empty its warehouse or its bag by hand; it tries again when the gold storage settings change or at its next login"), "{:?}", k.bot.events);
    // No timer: it stays closed (and gold goes on), with no second trip.
    k.t += Duration::from_secs(3600);
    for _ in 0..100 {
        k.serve(150);
    }
    assert_eq!(k.bot.events.iter().filter(|e| e.contains("taking what it received")).count(), 1, "{:?}", k.bot.events);
    assert_eq!(exchange::keeper_free("VaultRetry", k.t), Some(0));
    // The user empties the warehouse and logs it in again: the new session's bot goes and takes items.
    let p = k.bot.profile.clone();
    k.bot = Bot::new(p, k.w.me.pos);
    k.items_keep_free(12);
    k.serve_until(150, "back from the warehouse with");
    assert!(has(&k.bot, "it takes items again"), "{:?}", k.bot.events);
    for _ in 0..30 {
        k.serve(150);
    }
    assert!(exchange::keeper_free("VaultRetry", k.t).is_some_and(|f| f >= 12));
}

#[test]
fn nothing_it_may_store_keeps_items_closed_and_a_settings_change_tries_again() {
    let mut k = Keep::new("VaultNone");
    k.items_keep_free(12);
    // Only things a keep rule holds back, and five free slots.
    k.bot.profile.pickup.rules.insert(BOUND, ("".into(), "keep".into()));
    for s in 13..40u8 {
        k.w.bag.insert(s, Slot { ref_id: BOUND, qty: 1, ..Default::default() });
    }
    k.serve_until(150, "nothing more of it goes to the warehouse: it takes no items now");
    // No loop.
    k.t += Duration::from_secs(3600);
    for _ in 0..400 {
        k.serve(150);
    }
    assert_eq!(k.bot.events.iter().filter(|e| e.contains("taking what it received")).count(), 1, "{:?}", k.bot.events);
    // A lower threshold in the deck: tried again at once, and five free slots are enough now.
    let name = k.w.me.name.clone();
    k.bot.pin_gold_settings(GoldSettings { storage: name, trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: true, keep_free: 3 });
    k.serve(150);
    assert!(has(&k.bot, "trying its warehouse again (the settings changed)"), "{:?}", k.bot.events);
    k.serve(150);
    assert_eq!(exchange::keeper_free("VaultNone", k.t), Some(5));
}

#[test]
fn an_empty_keep_free_from_the_deck_is_the_default_and_0_stays_0() {
    let d = GoldSettings::default().keep_free;
    assert_eq!(d, 12);
    for v in [serde_json::Value::Null, serde_json::json!(""), serde_json::json!("x")] {
        assert_eq!(GoldSettings::from_json(&serde_json::json!({ "storage": "Vault", "keepFree": v })).keep_free, d, "{v:?}");
    }
    assert_eq!(GoldSettings::from_json(&serde_json::json!({ "storage": "Vault" })).keep_free, d);
    assert_eq!(GoldSettings::from_json(&serde_json::json!({ "storage": "Vault", "keepFree": 0 })).keep_free, 0);
    assert_eq!(GoldSettings::from_json(&serde_json::json!({ "storage": "Vault", "keepFree": 5 })).keep_free, 5);
}

#[test]
fn the_dialog_saving_its_fields_over_the_loaded_settings_keeps_items() {
    // The Gold storage dialog sends what it opened with (gold_settings), the fields it shows
    // changed: items, which it does not show, stays on; an empty free-slot field is the default.
    let saved = GoldSettings { storage: "Vault".into(), items: true, keep_free: 20, ..Default::default() };
    let mut sent = saved.json();
    sent["characters"] = serde_json::json!(["Vault", "CharA"]);
    sent["keep"] = serde_json::json!(5_000_000);
    sent["keepFree"] = serde_json::Value::Null;
    let s = GoldSettings::from_json(&sent);
    assert!(s.items);
    assert_eq!((s.keep, s.keep_free), (5_000_000, 12));
}
