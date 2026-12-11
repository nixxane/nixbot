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
    let list = nix_native::profile_edit::learned_skills(&[1, 2, 3, 4], &r);
    assert_eq!(list.len(), 2, "one per group, no basic attack: {list:?}");
    let spin = list.iter().find(|s| s["group"] == 10).unwrap();
    assert_eq!((spin["id"].as_u64(), spin["attack"].as_bool(), spin["name"].as_str()), (Some(2), Some(true), Some("Spear Spin A 3")));
    let shield = list.iter().find(|s| s["group"] == 20).unwrap();
    assert_eq!((shield["buff"].as_bool(), shield["name"].as_str()), (Some(true), Some("Cleric Shield B 2")));
}

#[test]
fn account_skills_for_pickers_outside_the_deck() {
    use nix_native::profile_edit::{account_skills, learned_skills};
    use nix_native::refs::{self, Reqi, RefView, SkillRef};
    let mut r = RefView::new(refs::empty());
    // As the references read a skill without admit.weaponKinds: any weapon (255).
    let any = || SkillRef { weapon_kinds: [255, 255], ..Default::default() };
    let attack = |group, level, name: &str| SkillRef { group, level, name: name.into(), target_required: true, targets: 4, mp: 30, action_ms: 900, ..any() };
    // An attack in two levels: the highest is offered, with its group (the bot casts the highest learned level of it).
    r.local.skills.insert(101, attack(50, 1, "SKILL_CH_SPEAR_SPIN_A_01"));
    r.local.skills.insert(103, attack(50, 3, "SKILL_CH_SPEAR_SPIN_A_03"));
    // A buff that needs a bow (required items, primary weapon kind 6), one that needs a crossbow (weaponKinds), and one any weapon casts.
    let buff = |group, name: &str| SkillRef { group, level: 2, name: name.into(), duration_ms: 60_000, mp: 40, action_ms: 500, ..any() };
    r.local.skills.insert(201, SkillRef { required_items: Some(Reqi { all: false, pairs: vec![(6, 6)] }), ..buff(60, "SKILL_CH_BOW_BUFF_A_02") });
    r.local.skills.insert(202, SkillRef { weapon_kinds: [12, 255], ..buff(61, "SKILL_EU_CROSSBOW_BUFF_A_02") });
    r.local.skills.insert(203, buff(62, "SKILL_EU_CLERIC_SHIELD_B_02"));
    // The imbue leveling sets (training.rs), though it lasts like a buff.
    r.local.skills.insert(301, SkillRef { group: 70, level: 4, name: "SKILL_CH_LIGHTNING_GIGONGTA_A_04".into(), duration_ms: 3000, mp: 5, action_ms: 0, ..any() });
    // A heal on a party member, a group heal (no target), a resurrection (corpses) and a passive.
    r.local.skills.insert(401, SkillRef { group: 80, level: 5, name: "SKILL_EU_CLERIC_HEAL_A_05".into(), target_required: true, targets: 1 | 16 | 32, mp: 60, action_ms: 800, ..any() });
    r.local.skills.insert(402, SkillRef { group: 81, level: 1, name: "SKILL_EU_CLERIC_GROUPHEAL_A_01".into(), targets: 1 | 32, mp: 90, action_ms: 800, ..any() });
    r.local.skills.insert(403, SkillRef { group: 82, level: 1, name: "SKILL_CH_WATER_RESURRECTION_A_01".into(), target_required: true, targets: 16 | 32 | 128, mp: 200, action_ms: 2000, ..any() });
    r.local.skills.insert(501, SkillRef { group: 90, level: 7, name: "SKILL_CH_SPEAR_PASSIVE_A_07".into(), ..any() });
    // Not offered: the basic attack, and a skill the references don't know.
    r.local.skills.insert(601, SkillRef { group: 99, level: 1, basic_attack: true, target_required: true, targets: 4, ..any() });
    // Two skills without a group are two entries (the bot casts such an entry only as that skill).
    r.local.skills.insert(701, SkillRef { group: 0, level: 1, name: "SKILL_X_ONE".into(), duration_ms: 1000, mp: 1, ..any() });
    r.local.skills.insert(702, SkillRef { group: 0, level: 2, name: "SKILL_X_TWO".into(), duration_ms: 1000, mp: 1, ..any() });

    let learned = learned_skills(&[101, 103, 201, 202, 203, 301, 401, 402, 403, 501, 601, 999_999, 702, 701], &r);
    let deck = learned.iter().find(|s| s["group"] == 50).unwrap();
    assert_eq!((deck["attack"].as_bool(), deck["code"].as_str()), (Some(true), Some("SKILL_CH_SPEAR_SPIN_A_03")), "the deck's fields stay: {deck}");
    let list = account_skills(&learned);
    let ids: Vec<u64> = list.iter().map(|s| s["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, [103, 701, 702, 201, 202, 203, 401, 402, 301, 501, 403], "by kind, then group, level and id: {list:?}");
    let one = |id: u64| list.iter().find(|s| s["id"] == id).unwrap().clone();
    assert_eq!(one(103), json!({ "id": 103, "group": 50, "level": 3, "name": "Spear Spin A 3", "kind": "attack", "weaponKinds": [] }));
    assert_eq!(one(201), json!({ "id": 201, "group": 60, "level": 2, "name": "Bow Buff A 2", "kind": "buff", "weaponKinds": [6] }));
    assert_eq!(one(202)["weaponKinds"], json!([12]));
    assert_eq!(one(203)["weaponKinds"], json!([]));
    assert_eq!(one(301), json!({ "id": 301, "group": 70, "level": 4, "name": "Lightning Gigongta A 4", "kind": "imbue", "weaponKinds": [] }));
    assert_eq!(one(401), json!({ "id": 401, "group": 80, "level": 5, "name": "Cleric Heal A 5", "kind": "heal", "weaponKinds": [] }));
    assert_eq!(one(402)["kind"], "heal");
    assert_eq!(one(403), json!({ "id": 403, "group": 82, "level": 1, "name": "Water Resurrection A 1", "kind": "other", "weaponKinds": [] }));
    assert_eq!(one(501), json!({ "id": 501, "group": 90, "level": 7, "name": "Spear Passive A 7", "kind": "passive", "weaponKinds": [] }));
    assert_eq!((one(701)["group"].as_u64(), one(702)["group"].as_u64()), (Some(0), Some(0)));
    assert!(list.iter().all(|s| s.as_object().unwrap().len() == 6), "only the six fields: {list:?}");
    assert_eq!(account_skills(&learned_skills(&[], &r)), Vec::<Value>::new());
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
