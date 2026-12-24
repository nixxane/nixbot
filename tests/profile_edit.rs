//! Settings edits (profile_edit.rs): the rules accept and refuse, a buff is
//! addressed by its group, and the view applies the bot's defaults.

use nix_native::profile_edit::{apply_edits, view};
use serde_json::{json, Value};

fn e(path: &str, v: Value) -> (String, Value) {
    (path.into(), v)
}

#[test]
fn accepted_edits_land_in_place() {
    let mut p = json!({ "potion": { "hp": { "on": true, "pct": 60 } }, "macro": { "buffs": [{ "id": 10376, "group": 672, "enabled": true }] } });
    apply_edits(&mut p, &[
        e("potion.hp.pct", json!(75)),
        e("potion.vigor.on", json!(true)),
        e("hunt.center", json!({ "regionId": 23664, "x": 200.5, "y": 0.0, "z": 901.0 })),
        e("macro.buffs.672.enabled", json!(false)),
        e("party.title", json!("EVERYONE IS WELCOME")),
        e("mall.budgetSilk", json!(800)),
        e("hunt.classes.giant", json!(false)),
    ])
    .unwrap();
    assert_eq!(p["potion"]["hp"]["pct"], 75);
    assert_eq!(p["potion"]["vigor"]["on"], true);
    assert_eq!(p["hunt"]["center"]["regionId"], 23664);
    assert_eq!(p["macro"]["buffs"][0]["enabled"], false);
    assert_eq!(p["mall"]["budgetSilk"], 800);
}

#[test]
fn refused_edits_change_nothing() {
    let before = json!({ "potion": { "hp": { "pct": 60 } } });
    for bad in [
        vec![e("potion.hp.pct", json!(99))],               // above 95
        vec![e("potion.hp.pct", json!(60.5))],             // not an integer
        vec![e("hunt.radius", json!(10))],                 // below 50
        vec![e("hunt.onDeath", json!("explode"))],
        vec![e("party.title", json!("x".repeat(51)))],
        vec![e("party.mainName", json!("bad\nname"))],
        vec![e("account.password", json!("x"))],           // not an editable path
        vec![e("macro.buffs.999.enabled", json!(true))],   // no such buff
        vec![e("potion.hp.pct", json!(70)), e("potion.mp.pct", json!(200))], // one bad refuses all
    ] {
        let mut p = before.clone();
        assert!(apply_edits(&mut p, &bad).is_err(), "{bad:?}");
        assert_eq!(p, before, "{bad:?}");
    }
    assert!(apply_edits(&mut before.clone(), &[]).is_err());
}

#[test]
fn the_view_shows_the_bots_defaults() {
    let record = json!({ "character": "lanternOak", "profile": { "hunt": { "classes": { "normal": true } }, "macro": { "buffs": [{ "id": 7, "group": 1 }] } } });
    let v = view(&record, &|id| (id == 7).then(|| "Guard".to_string()));
    assert_eq!(v["hunt"]["classes"]["normal"], true);
    assert_eq!(v["hunt"]["classes"]["giant"], false, "a class missing from a set list is off");
    assert_eq!(v["potion"]["hp"]["pct"], 60);
    assert_eq!(v["buffs"][0]["name"], "Guard");
    assert_eq!(v["buffs"][0]["enabled"], true);
    let empty = view(&json!({ "profile": {} }), &|_| None);
    assert_eq!(empty["hunt"]["classes"]["giant"], true, "no classes set: every class");
}

#[test]
fn rotations_per_class_and_whole_buff_lists() {
    let mut p = json!({ "macro": { "rotations": { "normal": [] }, "buffs": [] } });
    apply_edits(&mut p, &[
        e("macro.rotations.party", json!([{ "id": 19696, "group": 776 }, { "id": 19781, "group": 786 }])),
        e("macro.buffs", json!([{ "id": 10400, "group": 680, "enabled": true, "mode": "hunt", "refreshS": 3, "gearSet": 0 }])),
    ])
    .unwrap();
    assert_eq!(p["macro"]["rotations"]["party"][1]["group"], 786);
    assert_eq!(p["macro"]["buffs"][0]["refreshS"], 3, "whole entries are kept");
    // Not a rotation the bot reads, or an entry without its group: refused.
    assert!(apply_edits(&mut p, &[e("macro.rotations.titan", json!([]))]).is_err());
    assert!(apply_edits(&mut p, &[e("macro.rotations.normal", json!([{ "id": 1 }]))]).is_err());
    let v = view(&json!({ "profile": p }), &|id| (id == 19696).then(|| "SKILL_CH_SPEAR_SPIN_D_04".to_string()));
    assert_eq!(v["rotations"]["party"][0]["name"], "Spear Spin D 4");
    assert_eq!(v["rotations"]["party"][1]["name"], "", "unknown names are left to the deck");
    assert_eq!(v["buffs"][0]["entry"]["mode"], "hunt");
}

#[test]
fn learned_skills_one_per_group_with_their_use() {
    use nix_native::refs::{self, RefView, SkillRef};
    let mut r = RefView::new(refs::empty());
    let sk = |group, level, name: &str, attack: bool, duration_ms| SkillRef {
        group, level, name: name.into(), target_required: attack, targets: if attack { 4 } else { 1 }, duration_ms, ..Default::default()
    };
    r.local.skills.insert(1, sk(10, 1, "SKILL_CH_SPEAR_SPIN_A_01", true, 0));
    r.local.skills.insert(2, sk(10, 3, "SKILL_CH_SPEAR_SPIN_A_03", true, 0));
    r.local.skills.insert(3, sk(20, 2, "SKILL_EU_CLERIC_SHIELD_B_02", false, 60_000));
    r.local.skills.insert(4, SkillRef { group: 30, level: 1, basic_attack: true, ..Default::default() });
    // A bard's dance: on until ended, no duration.
    r.local.skills.insert(5, SkillRef { status: true, mp: 63, ..sk(40, 1, "SKILL_EU_BARD_DANCEA_CASTER_A_01", false, 0) });
    let list = nix_native::profile_edit::learned_skills(&[1, 2, 3, 4, 5], &r);
    assert_eq!(list.iter().find(|s| s["group"] == 40).unwrap()["buff"], true);
    assert_eq!(list.len(), 3, "one per group, no basic attack: {list:?}");
    let spin = list.iter().find(|s| s["group"] == 10).unwrap();
    assert_eq!((spin["id"].as_u64(), spin["attack"].as_bool(), spin["name"].as_str()), (Some(2), Some(true), Some("Spear Spin A 3")));
    let shield = list.iter().find(|s| s["group"] == 20).unwrap();
    assert_eq!((shield["buff"].as_bool(), shield["name"].as_str()), (Some(true), Some("Cleric Shield B 2")));
}

#[test]
fn the_imbue_is_shown_set_and_taken_off() {
    use nix_native::profile_edit::{apply_edits, view};
    let names = |id: u32| (id == 301).then(|| "SKILL_CH_LIGHTNING_GIGONGTA_A_04".to_string());
    let imbue = |p: &Value| view(&json!({ "profile": p }), &names)["imbue"].clone();
    let mut p = json!({});
    assert_eq!(imbue(&p), json!({ "id": 0, "group": 0, "name": "" }));
    apply_edits(&mut p, &[("macro.imbue".into(), json!({ "id": 301, "group": 70 })), ("macro.imbueBeforeAttack".into(), json!(true))]).unwrap();
    assert_eq!(imbue(&p), json!({ "id": 301, "group": 70, "name": "Lightning Gigongta A 4" }));
    // None is id 0.
    apply_edits(&mut p, &[("macro.imbue".into(), json!({ "id": 0, "group": 0 }))]).unwrap();
    assert_eq!(imbue(&p), json!({ "id": 0, "group": 0, "name": "" }));
}

#[test]
fn account_skills_for_pickers_outside_the_deck() {
    use nix_native::profile_edit::{account_skills, learned_skills};
    use nix_native::refs::{self, Reqi, RefView, SkillRef};
    let mut r = RefView::new(refs::empty());
    // As the references read a skill without admit.weaponKinds: any weapon (255).
    let any = || SkillRef { weapon_kinds: [255, 255], ..Default::default() };
    let sk = |group, level, name: &str| SkillRef { group, level, name: name.into(), mp: 30, action_ms: 800, ..any() };
    let attack = |group, level, name: &str| SkillRef { target_required: true, targets: 4, ..sk(group, level, name) };
    // An attack in two levels: the highest is offered, with its group (the bot casts the highest
    // learned level of it). A debuff on a monster lasts, and is an attack all the same.
    r.local.skills.insert(101, attack(50, 1, "SKILL_CH_SPEAR_SPIN_A_01"));
    r.local.skills.insert(103, attack(50, 3, "SKILL_CH_SPEAR_SPIN_A_03"));
    r.local.skills.insert(801, SkillRef { duration_ms: 10_000, ..attack(51, 1, "SKILL_EU_WARLOCK_CURSE_A_01") });
    // A buff that needs a bow (required items, primary weapon kind 6), one that needs a crossbow
    // (weaponKinds), one any weapon casts, and a heal that lasts (a party buff in the deck).
    let buff = |group, name: &str| SkillRef { duration_ms: 60_000, ..sk(group, 2, name) };
    let bow = Some(Reqi { all: false, pairs: vec![(6, 6)] });
    r.local.skills.insert(201, SkillRef { required_items: bow, ..buff(60, "SKILL_CH_BOW_BUFF_A_02") });
    r.local.skills.insert(202, SkillRef { weapon_kinds: [12, 255], ..buff(61, "SKILL_EU_CROSSBOW_BUFF_A_02") });
    r.local.skills.insert(203, buff(62, "SKILL_EU_CLERIC_SHIELD_B_02"));
    r.local.skills.insert(802, SkillRef { target_required: true, targets: 16 | 32, ..buff(63, "SKILL_EU_CLERIC_REGEN_A_02") });
    // The imbue leveling sets (training.rs), though it lasts like a buff.
    r.local.skills.insert(301, SkillRef { duration_ms: 3000, action_ms: 0, ..sk(70, 4, "SKILL_CH_LIGHTNING_GIGONGTA_A_04") });
    // A heal on a party member; a group heal and a teleport (no target: the references can't tell
    // them apart, so neither is a heal, both are `area`); a resurrection (corpses); a passive.
    let friend = |group, level, name: &str| SkillRef { target_required: true, targets: 1 | 16 | 32, ..sk(group, level, name) };
    r.local.skills.insert(401, friend(80, 5, "SKILL_EU_CLERIC_HEAL_A_05"));
    r.local.skills.insert(402, SkillRef { targets: 1 | 32, ..sk(81, 1, "SKILL_EU_CLERIC_GROUPHEAL_A_01") });
    r.local.skills.insert(403, SkillRef { targets: 16 | 32 | 128, ..friend(82, 1, "SKILL_CH_WATER_RESURRECTION_A_01") });
    r.local.skills.insert(803, SkillRef { cooldown_ms: 10_000, ..sk(84, 1, "SKILL_EU_WIZARD_TELEPORT_A_01") });
    r.local.skills.insert(501, SkillRef { group: 90, level: 7, name: "SKILL_CH_SPEAR_PASSIVE_A_07".into(), ..any() });
    // Not offered: the basic attack, and a skill the references don't know.
    r.local.skills.insert(601, SkillRef { basic_attack: true, ..attack(99, 1, "SKILL_BASIC") });
    // Two skills without a group are two entries (the bot casts such an entry only as that skill);
    // a heal without a group is none (a heal slot holding no group casts nothing: support.rs).
    r.local.skills.insert(701, SkillRef { duration_ms: 1000, ..sk(0, 1, "SKILL_X_ONE") });
    r.local.skills.insert(702, SkillRef { duration_ms: 1000, ..sk(0, 2, "SKILL_X_TWO") });
    r.local.skills.insert(804, friend(0, 1, "SKILL_X_HEAL"));

    let learned = learned_skills(&[101, 103, 801, 201, 202, 203, 802, 301, 401, 402, 403, 803, 501, 601, 999_999, 702, 701, 804], &r);
    let deck = learned.iter().find(|s| s["group"] == 50).unwrap();
    assert_eq!((deck["attack"].as_bool(), deck["code"].as_str()), (Some(true), Some("SKILL_CH_SPEAR_SPIN_A_03")), "the deck's fields stay: {deck}");
    let list = account_skills(&learned);
    let ids: Vec<u64> = list.iter().map(|s| s["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, [103, 801, 701, 702, 201, 202, 203, 802, 401, 301, 501, 804, 402, 403, 803], "by kind, then group, level and id: {list:?}");
    let one = |id: u64| list.iter().find(|s| s["id"] == id).unwrap().clone();
    let e = |id, group, level, name, kind, friend, area, weapons: Value| {
        json!({ "id": id, "group": group, "level": level, "name": name, "kind": kind, "friend": friend, "area": area, "weaponKinds": weapons })
    };
    assert_eq!(one(103), e(103, 50, 3, "Spear Spin A 3", "attack", false, false, json!([])));
    assert_eq!(one(801), e(801, 51, 1, "Warlock Curse A 1", "attack", false, false, json!([])));
    assert_eq!(one(201), e(201, 60, 2, "Bow Buff A 2", "buff", false, true, json!([6])));
    assert_eq!(one(202)["weaponKinds"], json!([12]));
    assert_eq!(one(203)["weaponKinds"], json!([]));
    assert_eq!(one(802), e(802, 63, 2, "Cleric Regen A 2", "buff", true, false, json!([])));
    assert_eq!(one(301), e(301, 70, 4, "Lightning Gigongta A 4", "imbue", false, true, json!([])));
    assert_eq!(one(401), e(401, 80, 5, "Cleric Heal A 5", "heal", true, false, json!([])));
    assert_eq!(one(402), e(402, 81, 1, "Cleric Groupheal A 1", "other", false, true, json!([])));
    assert_eq!(one(403), e(403, 82, 1, "Water Resurrection A 1", "other", true, false, json!([])));
    assert_eq!(one(803), e(803, 84, 1, "Wizard Teleport A 1", "other", false, true, json!([])));
    assert_eq!(one(501), e(501, 90, 7, "Spear Passive A 7", "passive", false, true, json!([])));
    assert_eq!(one(804), e(804, 0, 1, "X Heal", "other", true, false, json!([])));
    assert_eq!((one(701)["group"].as_u64(), one(702)["group"].as_u64()), (Some(0), Some(0)));
    assert!(list.iter().all(|s| s.as_object().unwrap().len() == 8), "only the eight fields: {list:?}");
    assert_eq!(account_skills(&learned_skills(&[], &r)), Vec::<Value>::new());
}

#[test]
fn learned_skills_are_made_again_on_a_level_up_in_place_and_on_late_references() {
    use nix_native::profile_edit::{learned_key, learned_skills};
    use nix_native::refs::{self, RefView, SkillRef};
    let mut r = RefView::new(refs::empty());
    let sk = |level| SkillRef { group: 50, level, name: format!("SKILL_CH_SPEAR_SPIN_A_0{level}").into(), ..Default::default() };
    r.local.skills.insert(101, sk(1));
    r.local.skills.insert(102, sk(2));
    let mut learned = vec![7, 101];
    let key = learned_key(&learned, &r);
    assert_eq!(learned_key(&learned, &r), key, "nothing changed, nothing to make");
    // The game replaces the old level with the new one (world.rs): same length, the new id last.
    learned.retain(|k| *k != 101);
    learned.push(102);
    assert_ne!(learned_key(&learned, &r), key, "a level up in place is seen");
    let key = learned_key(&learned, &r);
    // Skill 7 was learned before its reference row arrived: the new row is seen, and offered.
    assert_eq!(learned_skills(&learned, &r).len(), 1);
    r.local.skills.insert(7, SkillRef { group: 60, level: 1, name: "SKILL_CH_SPEAR_BUFF_A_01".into(), ..Default::default() });
    assert_ne!(learned_key(&learned, &r), key, "late references are seen");
    assert_eq!(learned_skills(&learned, &r).len(), 2);
}

#[test]
fn party_buffs_are_accepted_as_the_browser_bot_keeps_them_and_bad_ones_refused() {
    let good = json!([
        { "id": 10400, "group": 700, "only": "", "gear": 0 },
        { "id": 10401, "group": 701, "only": "quietbrook, tallgrass", "gear": "shield" },
    ]);
    let mut p = json!({});
    apply_edits(&mut p, &[e("party.support.buffs", good.clone())]).unwrap();
    assert_eq!(p["party"]["support"]["buffs"], good);
    apply_edits(&mut p, &[e("party.support.buffs", json!([]))]).unwrap();
    assert_eq!(p["party"]["support"]["buffs"], json!([]));

    let many: Vec<Value> = (0..17).map(|i| json!({ "id": i, "group": 700, "only": "", "gear": 0 })).collect();
    let long = "n".repeat(201);
    for bad in [
        json!({ "id": 1, "group": 2 }),
        json!([{ "id": "1", "group": 2, "only": "", "gear": 0 }]),
        json!([{ "id": 1.5, "group": 2, "only": "", "gear": 0 }]),
        json!([{ "id": -1, "group": 2, "only": "", "gear": 0 }]),
        json!([{ "id": 1, "group": 2, "only": 5, "gear": 0 }]),
        json!([{ "id": 1, "group": 2, "only": long, "gear": 0 }]),
        json!([{ "id": 1, "group": 2, "only": "a\nb", "gear": 0 }]),
        json!([{ "id": 1, "group": 2, "only": "", "gear": "head" }]),
        json!([{ "id": 1, "group": 2, "only": "", "gear": 3 }]),
        json!([{ "id": 1, "group": 2, "only": "", "gear": 0, "extra": true }]),
        json!([7]),
        Value::Array(many),
    ] {
        let mut p = json!({});
        assert!(apply_edits(&mut p, &[e("party.support.buffs", bad.clone())]).is_err(), "{bad}");
    }
}

#[test]
fn hunt_skip_pillars_and_exclude_edit_and_view() {
    let empty = view(&json!({ "profile": {} }), &|_| None);
    assert_eq!(empty["hunt"]["skipPillars"], false);
    assert_eq!(empty["hunt"]["exclude"], "");

    let mut p = json!({});
    apply_edits(&mut p, &[
        e("hunt.skipPillars", json!(true)),
        e("hunt.exclude", json!("Dimension Pillar, Goon")),
    ])
    .unwrap();
    assert_eq!(p["hunt"]["skipPillars"], true);
    assert_eq!(p["hunt"]["exclude"], "Dimension Pillar, Goon");

    let v = view(&json!({ "profile": p }), &|_| None);
    assert_eq!(v["hunt"]["skipPillars"], true);
    assert_eq!(v["hunt"]["exclude"], "Dimension Pillar, Goon");

    assert!(apply_edits(&mut p, &[e("hunt.skipPillars", json!("yes"))]).is_err());
    assert!(apply_edits(&mut p, &[e("hunt.exclude", json!(123))]).is_err());
    assert!(apply_edits(&mut p, &[e("hunt.exclude", json!("x".repeat(513)))]).is_err());
}
