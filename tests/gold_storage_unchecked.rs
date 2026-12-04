//! Gold storage with items on while the server's release protocol is newer than this build checked
//! (client::protocol_unchecked): trades wait, so the town round treats the items as with items off
//! (the warehouse rule) instead of holding them for the storage character. Its own binary, because the protocol in use
//! is shared by every session of the process (tests/protocol_unchecked.rs). Settings files live in
//! a temporary folder (NIXDECK_DATA_DIR).

use std::time::{Duration, Instant};

use nix_native::{
    bot::Bot,
    client::{protocol_unchecked, use_protocol, RELEASE_PROTOCOL},
    cmd::Frame,
    exchange::{self, GoldSettings},
    profile::Profile,
    refs::{self, ItemFields, ItemRef, RefView},
    town::{Supply, TownSettings},
    wire::Pos,
    world::{Entity, Kind, Slot, World},
};

const HP: u32 = 8;
const RETURN: u32 = 61;
const ELIXIR: u32 = 3001;

fn item(tf: u32, name: &str, codename: &str) -> ItemRef {
    ItemRef { type_flags: tf, name: name.into(), codename: codename.into(), params: [0, 1, 0, 0], fields: ItemFields { rarity: Some(0), can_sell: Some(1), max_stack: 1000, ..Default::default() } }
}

fn hotan(x: f32, z: f32) -> Pos {
    Pos { region: 23687, x, y: 243.0, z }
}

fn spot() -> Pos {
    Pos { region: 23664, x: 200.0, y: 0.0, z: 900.0 }
}

fn u32le(v: u32) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn entity(ref_id: u32, kind: Kind, pos: Pos, name: Option<&str>) -> Entity {
    Entity { ref_id, kind, pos, name: name.map(Into::into), hp: Some(1000), dead: false, rarity: 0, aux: 0, attack_flags: 0, gold: 0, owner: None, owner_gid: None }
}

/// A depositor in Hotan with a stack its item rule stores, the storage character of this process
/// in view (30 free bag slots), and Hotan's warehouse NPC.
fn depositor(name: &str, vault: &str) -> (World, RefView, Bot) {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("gold-unchecked-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the only test in this binary.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        std::env::set_var("NIX_NAVDATA", "0");
    }
    let mut r = RefView::new(refs::empty());
    r.local.items.insert(HP, item(0x08EC, "HP potion (X-Large)", "ITEM_ETC_HP_POTION_05"));
    r.local.items.insert(RETURN, item(0x09EC, "Return Scroll", "ITEM_ETC_SCROLL_RETURN_01"));
    r.local.items.insert(ELIXIR, item(0x036C, "Test elixir", "ITEM_ETC_TEST_ELIXIR"));
    let mut w = World::default();
    w.me.gid = 700;
    w.me.name = name.into();
    w.me.level = 60;
    (w.me.hp, w.me.max_hp, w.me.mp, w.me.max_mp) = (1000, 1000, 1000, 1000);
    w.me.gold = 1_500_000;
    w.me.pos = hotan(1138.0, 153.0);
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w.bag.insert(20, Slot { ref_id: HP, qty: 300, ..Default::default() });
    w.bag.insert(21, Slot { ref_id: RETURN, qty: 3, ..Default::default() });
    w.bag.insert(22, Slot { ref_id: ELIXIR, qty: 5, ..Default::default() });
    w.ents.insert(500, entity(1907, Kind::Player, hotan(1180.0, 160.0), Some(vault)));
    w.ents.insert(900_001, entity(2083, Kind::Npc, Pos { region: 23687, x: 1134.28, y: 243.75, z: 610.79 }, None));
    let mut p = Profile::default();
    p.center = Some(spot());
    p.travel = false;
    p.town = TownSettings { enabled: true, revive: true, return_by: "walk".into(), supplies: vec![Supply { kind: "hp", ref_id: HP, low: 20, target: 300 }], ..Default::default() };
    p.mall.walks_back = true;
    p.pickup.rules.insert(ELIXIR, ("".into(), "store".into()));
    let mut bot = Bot::new(p, spot());
    bot.pin_gold_settings(GoldSettings { storage: vault.into(), trigger: 2_000_000, keep: 1_000_000, allow: vec![], items: true, keep_free: 12 });
    exchange::keeper_alive(vault, None, hotan(1180.0, 160.0), 30, Instant::now() + Duration::from_secs(600));
    (w, r, bot)
}

fn feed(w: &mut World, r: &RefView, op: u16, p: &[u8]) {
    w.apply(op, p, r);
    assert_eq!(w.decode_errors, 0, "{op:#06x}: {:?}", w.last_errors);
}

/// The round, the server answering moves and the warehouse, until it is done; the protocol is an
/// unchecked one for the first `unchecked` ticks.
fn round(bot: &mut Bot, w: &mut World, r: &RefView, unchecked: usize) -> Vec<Frame> {
    let mut t = Instant::now();
    let mut sent = vec![];
    for i in 0..2000 {
        use_protocol(if i < unchecked { RELEASE_PROTOCOL + 1 } else { RELEASE_PROTOCOL });
        t += Duration::from_millis(300);
        let out = bot.tick(w, r, None, t);
        for (op, p) in &out {
            match *op {
                0x0009 => w.me.pos = Pos { region: u16::from_le_bytes([p[6], p[7]]), x: i16::from_le_bytes([p[8], p[9]]) as f32, y: w.me.pos.y, z: i16::from_le_bytes([p[12], p[13]]) as f32 },
                0x745A => {
                    let mut g = vec![1];
                    g.extend_from_slice(&p[0..4]);
                    g.push(0);
                    g.extend(u32le(4));
                    g.push(0);
                    feed(w, r, 0xB45A, &g);
                }
                0x7338 => {
                    let mut a = vec![1];
                    a.extend(u32le(4));
                    feed(w, r, 0xB338, &a);
                }
                0x72C3 => feed(w, r, 0x321A, &[150, 0]),
                0x706D if p[0] == 2 => feed(w, r, 0xB06D, &[1, 2, p[1], p[2], 0]),
                0x74B3 => feed(w, r, 0xB4B3, &[1]),
                _ => {}
            }
        }
        sent.extend(out);
        if bot.events.iter().any(|e| e.ends_with("town: round done")) {
            break;
        }
    }
    use_protocol(RELEASE_PROTOCOL);
    assert!(bot.events.iter().any(|e| e.ends_with("town: round done")), "{:?}", bot.events);
    sent
}

#[test]
fn a_round_that_starts_while_trades_wait_leaves_its_items_to_the_warehouse() {
    assert_eq!(protocol_unchecked(), None);
    // The round starts on an unchecked protocol (the warehouse waits too): it decides then that the
    // items are not the storage character's, so once the warehouse opens again they go there.
    let (mut w, r, mut bot) = depositor("DepUnchecked", "VaultUnchecked");
    let sent = round(&mut bot, &mut w, &r, 2);
    assert_eq!(protocol_unchecked(), None);
    assert!(!sent.iter().any(|f| f.0 == 0x7237), "no exchange: {:?}", bot.events);
    assert!(bot.events.iter().any(|e| e.contains("stored 5 Test elixir")), "{:?}", bot.events);
    assert!(!w.bag.contains_key(&22));
    // The same round on a checked protocol holds the stack back for the storage character.
    let (mut w, r, mut bot) = depositor("DepChecked", "VaultChecked");
    let sent = round(&mut bot, &mut w, &r, 0);
    assert!(!bot.events.iter().any(|e| e.contains("stored 5 Test elixir")), "{:?}", bot.events);
    assert!(sent.iter().any(|f| f.0 == 0x7237), "an exchange asked: {:?}", bot.events);
    assert!(w.bag.contains_key(&22), "no storage character answers here");
}
