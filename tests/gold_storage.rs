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
    exchange::{self, GoldSettings},
    profile::Profile,
    refs::{self, ItemFields, ItemRef, RefView},
    town::{Supply, TownSettings},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const HP: u32 = 8;
const RETURN: u32 = 61;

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
    r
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
        temp_data();
        let r = refs();
        let w = world(name, VAULT_GID, hotan(1100.0, 150.0), 50_000_000);
        let mut p = Profile::default();
        p.storage_on = true;
        let mut bot = Bot::new(p, w.me.pos);
        bot.pin_gold_settings(GoldSettings { storage: name.into(), trigger: 2_000_000, keep: 1_000_000, allow: vec![] });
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
    // 0x3569 the partner's list: one item (owner gid, count, exchange slot, item).
    let mut p = u32le(602);
    p.extend([1, 0, 0, 0, 0, 0]);
    k.feed(0x3569, &p);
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
    k.bot.pin_gold_settings(GoldSettings { storage: "VaultStr".into(), trigger: 2_000_000, keep: 1_000_000, allow: vec!["Someone".into()] });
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
    // 0x3569 with its own gid: something on its own side.
    let mut p = u32le(VAULT_GID);
    p.extend([1, 13, 0]);
    k.feed(0x3569, &p);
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
    GoldSettings { storage: vault.into(), trigger, keep, allow: vec![] }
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
    assert_eq!(s, GoldSettings { storage: "Vault".into(), trigger: 2_000_000, keep: 1_000_000, allow: vec!["a".into(), "b".into()] });
    assert!(s.check().is_ok());
    assert!(GoldSettings { keep: 2_000_000, ..s.clone() }.check().is_err());
    let d = GoldSettings::default();
    assert_eq!((d.trigger, d.keep, d.on()), (1_000_000_000, 100_000_000, false));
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
    nix_native::exchange::keeper_alive("VaultSight", None, far, Instant::now() + Duration::from_secs(600));
    let mut t = Instant::now();
    let sent = run(&mut bot, &mut w, &r, &mut t, Storage::Answers, 400, round_over);
    assert!(bot.events.iter().any(|e| e.contains("walking to VaultSight") && e.contains("not in view yet")), "{:?}", bot.events);
    assert!(sent.iter().any(|f| f.0 == 0x0009), "moves toward it: {sent:?}");
    assert!(!matches!(bot.mode, Mode::Parked(_)), "{:?}", bot.mode);
}
