//! The Item filter tab: which setting decides about a drop, what became of the drops seen, the
//! pickup settings and item rules as edits, the item list, and experience in percent.

use std::time::{Duration, Instant};

use nix_native::{
    catalog,
    drop_log::{DropLog, State},
    levels,
    loot::{Looter, Pickup},
    loot_rules::verdict,
    profile_edit::{apply_edits, view},
    refs::{self, ItemRef, RefView},
    wire::Pos,
    world::{Entity, Kind, World},
};
use serde_json::{json, Value};

const PLAIN: u32 = 10;
const STAR: u32 = 11;
const MOON: u32 = 12;
const HERB: u32 = 16;

fn refs() -> RefView {
    let mut r = RefView::new(refs::empty());
    let eq = (3 << 2) | (1 << 5) | (1 << 7) | (1 << 11);
    for (id, tf, name, code) in [
        (PLAIN, eq, "Iron Sword", "ITEM_CH_SWORD_01"),
        (STAR, eq, "Star Sword", "ITEM_CH_SWORD_08_A_RARE"),
        (MOON, eq, "Moon Sword", "ITEM_CH_SWORD_08_B_RARE"),
        (HERB, 0x8EC, "HP Recovery Herb", "ITEM_ETC_HP_POTION_01"),
    ] {
        r.local.items.insert(id, ItemRef { type_flags: tf, name: name.into(), codename: code.into(), params: [0; 4], fields: Default::default() });
    }
    r
}

fn drop(ref_id: u32) -> Entity {
    let pos = Pos { region: 25256, x: 1003.0, y: 0.0, z: 450.0 };
    Entity { ref_id, kind: Kind::Item, pos, name: None, hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None }
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = 7;
    w.me.pos = Pos { region: 25256, x: 1000.0, y: 0.0, z: 450.0 };
    w.equipment_slots = 13;
    w.inventory_slots = 45;
    w
}

fn pickup(kinds: &[&str]) -> Pickup {
    Pickup { enabled: true, radius: 300.0, retries: 2, kinds: kinds.iter().map(|k| (k.to_string(), true)).collect(), ..Default::default() }
}

#[test]
fn the_setting_that_decides_is_named() {
    let r = refs();
    let mut p = pickup(&["equipment"]);
    assert_eq!(verdict(&p, &r, &drop(PLAIN)), (true, "kind"));
    assert_eq!(verdict(&p, &r, &drop(HERB)), (false, "kind"));
    assert_eq!(verdict(&p, &r, &drop(999)), (false, "unknown"));
    p.sox_only = true;
    p.skip_star = true;
    assert_eq!(verdict(&p, &r, &drop(PLAIN)), (false, "sox"));
    assert_eq!(verdict(&p, &r, &drop(MOON)), (true, "sox"));
    assert_eq!(verdict(&p, &r, &drop(STAR)), (false, "star"));
    p.include = vec!["herb".into()];
    assert_eq!(verdict(&p, &r, &drop(HERB)), (true, "included"));
    p.exclude = vec!["recovery".into()];
    assert_eq!(verdict(&p, &r, &drop(HERB)), (false, "excluded"));
    // A rule for the item itself comes before all of them.
    p.rules.insert(HERB, ("yes".into(), "".into()));
    p.rules.insert(MOON, ("no".into(), "".into()));
    assert_eq!(verdict(&p, &r, &drop(HERB)), (true, "rule"));
    assert_eq!(verdict(&p, &r, &drop(MOON)), (false, "rule"));
}

fn states(log: &DropLog) -> Vec<(u32, State, &'static str)> {
    log.rows().map(|s| (s.ref_id, s.state, s.why)).collect()
}

#[test]
fn drops_are_followed_from_the_ground_to_the_bag() {
    let (r, looter, t) = (refs(), Looter::default(), Instant::now());
    let (mut w, mut p, mut log) = (world(), pickup(&["equipment"]), DropLog::default());
    w.ents.insert(1, drop(PLAIN));
    w.ents.insert(2, drop(HERB));
    w.ents.insert(3, { let mut d = drop(MOON); d.owner = Some(99); d });
    log.look(&w, &r, &p, &looter, &[], t);
    let mut seen = states(&log);
    seen.sort_by_key(|s| s.0);
    assert_eq!(seen, [(PLAIN, State::Waiting, "kind"), (MOON, State::Left, "owner"), (HERB, State::Left, "kind")]);
    let v = log.version;
    log.look(&w, &r, &p, &looter, &[], t + Duration::from_millis(100));
    assert_eq!(log.version, v, "nothing changed: nothing to send");

    // Picked up; its entity goes a moment later. The herb is wanted after a change of settings.
    p.kinds.insert("potions".into(), true);
    w.ents.get_mut(&3).unwrap().owner = None;
    log.look(&w, &r, &p, &looter, &[1], t + Duration::from_secs(2));
    w.ents.clear();
    log.look(&w, &r, &p, &looter, &[], t + Duration::from_secs(3));
    let mut seen = states(&log);
    seen.sort_by_key(|s| s.0);
    assert_eq!(seen, [(PLAIN, State::Picked, "kind"), (MOON, State::Gone, "kind"), (HERB, State::Gone, "kind")]);

    // The same number again is another drop.
    w.ents.insert(1, drop(HERB));
    log.look(&w, &r, &p, &looter, &[], t + Duration::from_secs(4));
    assert_eq!(log.rows().count(), 4);
    assert_eq!(log.json(&r)[0]["name"], "HP Recovery Herb");
}

#[test]
fn a_full_bag_a_missing_pet_and_the_main_switch_are_reasons() {
    let (r, looter, t) = (refs(), Looter::default(), Instant::now());
    let mut w = world();
    w.ents.insert(1, drop(PLAIN));
    let why = |w: &World, p: &Pickup| {
        let mut log = DropLog::default();
        log.look(w, &r, p, &looter, &[], t);
        let s = states(&log)[0];
        (s.1, s.2)
    };
    let mut p = pickup(&["equipment"]);
    w.inventory_slots = 13;
    assert_eq!(why(&w, &p), (State::Left, "bagFull"));
    p.collector_pet = true;
    assert_eq!(why(&w, &p), (State::Left, "noPet"));
    p.enabled = false;
    assert_eq!(why(&w, &p), (State::Left, "off"));
}

#[test]
fn only_the_latest_drops_are_kept() {
    let (r, looter, p, t) = (refs(), Looter::default(), pickup(&["equipment"]), Instant::now());
    let (mut w, mut log) = (world(), DropLog::default());
    for gid in 0..500 {
        w.ents.clear();
        w.ents.insert(gid, drop(PLAIN));
        log.look(&w, &r, &p, &looter, &[], t);
        log.look(&w, &r, &p, &looter, &[gid], t);
    }
    assert_eq!(log.rows().count(), 200);
    assert!(log.rows().all(|s| s.state == State::Picked));
}

#[test]
fn pickup_settings_and_item_rules_are_saved_and_shown() {
    let e = |p: &str, v: Value| (p.to_string(), v);
    let mut p = json!({ "hunt": { "pickup": { "enabled": false, "soxSound": true } }, "items": { "gear": { "shield": "x" } } });
    apply_edits(&mut p, &[
        e("hunt.pickup.enabled", json!(true)),
        e("hunt.pickup.collector", json!("pet")),
        e("hunt.pickup.gold", json!(true)),
        e("hunt.pickup.potions", json!(true)),
        e("hunt.pickup.by.potions", json!("character")),
        e("hunt.pickup.exclude", json!("arrow, bolt")),
        e("items.rules", json!({ "16": { "pick": "no" }, "12": { "pick": "yes", "act": "store" } })),
    ])
    .unwrap();
    // What this deck does not show stays.
    assert_eq!(p["hunt"]["pickup"]["soxSound"], true);
    assert_eq!(p["items"]["gear"]["shield"], "x");
    let v = view(&json!({ "character": "A", "profile": p }), &|_| None);
    assert_eq!(v["pickup"]["enabled"], true);
    assert_eq!(v["pickup"]["kinds"]["gold"], "pet");
    assert_eq!(v["pickup"]["kinds"]["potions"], "character");
    assert_eq!(v["pickup"]["kinds"]["equipment"], "off");
    assert_eq!(v["itemRules"], json!({ "16": { "pick": "no" }, "12": { "pick": "yes", "act": "store" } }));
    // The bot reads the same.
    let bot = Pickup::from_profile(&p);
    assert!(!verdict(&bot, &refs(), &drop(HERB)).0 && verdict(&bot, &refs(), &drop(MOON)).0);

    let before = p.clone();
    for bad in [
        e("items.rules", json!({ "x": { "pick": "no" } })),
        e("items.rules", json!({ "016": { "pick": "no" } })),
        e("items.rules", json!({ "16": { "pick": "maybe" } })),
        e("items.rules", json!({ "16": {} })),
        e("items.rules", json!([])),
        e("hunt.pickup.jewels", json!(true)),
        e("hunt.pickup.by.gold", json!("friend")),
        e("hunt.pickup.radius", json!(5)),
    ] {
        assert!(apply_edits(&mut p, std::slice::from_ref(&bad)).is_err(), "{bad:?}");
        assert_eq!(p, before);
    }
}

#[test]
fn the_item_list_has_names_kinds_seals_and_degrees() {
    let items = json!({ "itemsByRefObjId": {
        "1": { "codename": "ITEM_ETC_GOLD_01", "typeFlags": (3 << 2) | (3 << 5) | (5 << 7) },
        "16": { "codename": "ITEM_ETC_HP_POTION_01", "typeFlags": 0x8EC },
        "12": { "codename": "ITEM_CH_W_LIGHT_08_AA_B_RARE", "typeFlags": (3 << 2) | (1 << 5) | (1 << 7) },
        "13": { "codename": "ITEM_XX", "typeFlags": 0 } } });
    let names = json!({ "entries": { "SN_ITEM_ETC_HP_POTION_01": "HP recovery herb", "SN_ITEM_CH_LIGHT_08_AA": "Silk Glove" } });
    let rows = catalog::build(items.to_string().as_bytes(), names.to_string().as_bytes()).unwrap();
    assert_eq!(Value::Array(rows), json!([
        [1, "Gold", "ITEM_ETC_GOLD_01", "gold", 0, 0],
        [16, "HP recovery herb", "ITEM_ETC_HP_POTION_01", "potions", 0, 0],
        [13, "ITEM_XX", "ITEM_XX", "others", 0, 0],
        [12, "Silk Glove", "ITEM_CH_W_LIGHT_08_AA_B_RARE", "equipment", 2, 8]
    ]));
}

#[test]
fn experience_carries_over_a_level_up() {
    levels::set(levels::parse(br#"{"1":{"expRequired":118},"2":{"expRequired":500},"3":{"expRequired":-1}}"#).unwrap());
    assert_eq!((levels::required(1), levels::required(3)), (Some(118), None));
    let r = refs();
    let mut w = world();
    (w.me.level, w.me.exp) = (1, 100);
    let exp = |n: i32| [&9u32.to_le_bytes()[..], &n.to_le_bytes(), &0i32.to_le_bytes(), &[0]].concat();
    // The level-up comes before the experience that made it (100 + 50 - 118).
    w.apply(0x36B0, &7u32.to_le_bytes(), &r);
    w.apply(0x30D2, &exp(50), &r);
    assert_eq!((w.me.level, w.me.exp), (2, 32));
    w.apply(0x30D2, &exp(10), &r);
    assert_eq!((w.me.level, w.me.exp, w.combat.xp_gained), (2, 42, 60));
    assert_eq!(w.summary(&r)["me"]["expNeed"], 500);
    // Another player's level-up is not ours.
    w.apply(0x36B0, &8u32.to_le_bytes(), &r);
    assert_eq!((w.me.level, w.me.exp), (2, 42));
}

/// The real tables, from the game's published packs.
#[tokio::test]
#[ignore = "needs the network"]
async fn the_games_own_tables_are_read() {
    let http = reqwest::Client::new();
    let assets = nix_native::assets::Assets::open(http, "https://opensro.online", None).await.unwrap();
    let table = levels::parse(&assets.read(levels::PATH).await.unwrap()).unwrap();
    assert_eq!(table[&1], 118);
    let rows = catalog::load(&assets).await.unwrap();
    println!("{} levels, {} items, e.g. {}", table.len(), rows.len(), rows[rows.len() / 2]);
    assert!(rows.len() > 10_000);
}

#[test]
fn a_skill_finds_its_icon_in_the_games_table() {
    let table = serde_json::json!({ "columns": [1, 2, 61], "rows": ["104\t251\tskill\\China\\cold_gigongsul_a.ddj", "105\t251\tskill\\China\\cold_gigongsul_a.ddj", "7\t1\txxx", "bad"] });
    let icons = nix_native::catalog::skill_icons(table.to_string().as_bytes()).unwrap();
    assert_eq!(icons.len(), 2, "no icon, no entry");
    assert_eq!(&*icons[&104], "skill/china/cold_gigongsul_a");
    assert!(nix_native::catalog::skill_icons(br#"{"columns":[1,2],"rows":[]}"#).is_err(), "a table without the icons is an error, not no icons");
}
