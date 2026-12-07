//! SPEC.md section 2: profile settings, the record files and backups.

use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

// The functions that write a character's record are not imported: the wrappers below are the only way
// to them in this file, and each makes sure the data folder is this test's own first, so no test can
// touch the player's real profile folder whatever its order.
use nix_native::{
    profile_edit,
    profile_rules::{self, apply, is_name, is_place, is_skill, is_skills, monster_classes, read_backup, replace_file, Answer},
};
use serde_json::{json, Value};

fn own_folder(character: &str) {
    let dir = data_dir();
    let file = profile_edit::file_for(character).expect("the data folder is set");
    assert!(file.starts_with(&dir), "{} is outside the test's folder", file.display());
}

fn import(character: &str, text: &str, file_name: &str) -> anyhow::Result<Value> {
    own_folder(character);
    profile_rules::import(character, text, file_name)
}

fn edit(character: &str, edits: &[(String, Value)], own: &dyn Fn(&str, &Value) -> Answer) -> anyhow::Result<Value> {
    own_folder(character);
    profile_rules::edit(character, edits, own)
}

fn update(character: &str, change: impl FnOnce(&mut Value) -> anyhow::Result<()>) -> anyhow::Result<Value> {
    own_folder(character);
    profile_rules::update(character, change)
}

fn new_leveler(template: &str, character: &str) -> anyhow::Result<()> {
    own_folder(template);
    own_folder(character);
    profile_edit::new_leveler(template, character)
}

fn none(_: &str, _: &Value) -> Answer {
    Answer::NotMine
}

fn set(profile: &mut Value, path: &str, v: Value) -> anyhow::Result<()> {
    apply(profile, &[(path.to_string(), v)], &none)
}

fn ok(path: &str, v: Value) -> bool {
    let mut p = json!({});
    set(&mut p, path, v).is_ok()
}

/// A folder of this test binary; the deck's data folder is pointed at it once.
fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("new-shop-profile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: set once, before any test of this binary reads it (every reader goes through data_dir()).
        unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
        dir
    })
    .clone()
}

fn backup(profile: Value) -> String {
    json!({"app": "sro-bot-lean", "version": "1.2.3", "profile": profile}).to_string()
}

fn record_file(character: &str) -> PathBuf {
    data_dir();
    profile_edit::file_for(character).unwrap()
}

fn read_record(character: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(record_file(character)).unwrap()).unwrap()
}

#[test]
fn each_kind_takes_its_ends_and_refuses_beyond() {
    // whole
    for (v, good) in [(50, true), (2000, true), (49, false), (2001, false)] {
        assert_eq!(ok("hunt.radius", json!(v)), good, "radius {v}");
    }
    for bad in [json!(60.5), json!("60"), json!(true), json!(null), json!([60])] {
        assert!(!ok("hunt.radius", bad.clone()), "{bad}");
    }
    // switch
    assert!(ok("lure.enabled", json!(true)) && ok("lure.enabled", json!(false)));
    assert!(!ok("lure.enabled", json!(1)) && !ok("lure.enabled", json!("true")));
    // one of
    assert!(ok("hunt.onDeath", json!("wait")));
    assert!(!ok("hunt.onDeath", json!("explode")) && !ok("hunt.onDeath", json!("Wait")) && !ok("hunt.onDeath", json!(["stop"])));
    // name: 32 characters, empty, no control characters
    assert!(ok("party.mainName", json!("")) && ok("party.mainName", json!("é".repeat(32))));
    assert!(!ok("party.mainName", json!("é".repeat(33))) && !ok("party.mainName", json!("a\tb")) && !ok("party.mainName", json!("a\u{7f}")));
    // text: characters, not bytes, any characters
    assert!(ok("party.acceptNames", json!("é\n,".repeat(170))) && ok("party.acceptNames", json!("x".repeat(512))));
    assert!(!ok("party.acceptNames", json!("x".repeat(513))) && !ok("potion.restock.town.keep", json!("x".repeat(201))));
    assert!(ok("potion.restock.town.keep", json!("x".repeat(200))));
}

#[test]
fn the_title_counts_utf16_units_and_refuses_controls() {
    assert!(ok("party.title", json!("")));
    assert!(ok("party.title", json!("a".repeat(50))));
    assert!(!ok("party.title", json!("a".repeat(51))));
    assert!(ok("party.title", json!("😀".repeat(25))), "25 characters outside the BMP are 50 units");
    assert!(!ok("party.title", json!("😀".repeat(26))));
    assert!(!ok("party.title", json!("a\tb")));
    assert!(!ok("party.title", json!(5)));
}

#[test]
fn every_limit_in_the_table_accepts_its_two_ends() {
    let mut cases: Vec<(String, i64, i64)> = vec![
        ("hunt.radius".into(), 50, 2000),
        ("potion.hp.pct".into(), 5, 95),
        ("potion.mp.pct".into(), 5, 95),
        ("potion.vigor.hpPct".into(), 0, 95),
        ("potion.vigor.mpPct".into(), 0, 95),
        ("potion.restock.town.petFree".into(), 0, 50),
        ("potion.restock.town.wear.pct".into(), 1, 99),
        ("potion.restock.town.noXp.minutes".into(), 1, 1440),
        ("potion.restock.town.every.minutes".into(), 1, 1440),
        ("party.min".into(), 1, 90),
        ("party.max".into(), 1, 90),
        ("party.purpose".into(), 0, 3),
        ("party.resRadius".into(), 10, 1000),
        ("hunt.waitReviveS".into(), 10, 1800),
        ("hunt.trap.seconds".into(), 10, 120),
        ("lure.holdS".into(), 0, 30),
        ("lure.pauseS".into(), 0, 30),
        ("lure.pauseEveryM".into(), 0, 50),
        ("lure.stopAt".into(), 0, 50),
        ("lure.returnHpPct".into(), 0, 95),
        ("trace.distance".into(), 3, 60),
        ("potion.repairHammer.pct".into(), 1, 99),
    ];
    for k in ["hp", "mp", "vigor", "cure"] {
        cases.push((format!("potion.restock.{k}.low"), 0, 10000));
        cases.push((format!("potion.restock.{k}.target"), 1, 10000));
    }
    for k in ["arrow", "bolt"] {
        cases.push((format!("potion.restock.ammo.{k}.low"), 0, 10000));
        cases.push((format!("potion.restock.ammo.{k}.target"), 1, 10000));
    }
    for (path, lo, hi) in cases {
        assert!(ok(&path, json!(lo)) && ok(&path, json!(hi)), "{path} ends");
        assert!(!ok(&path, json!(lo - 1)) && !ok(&path, json!(hi + 1)), "{path} beyond");
        assert!(!ok(&path, json!(lo as f64 + 0.5)) && !ok(&path, json!(lo.to_string())), "{path} kinds");
    }
    // Every switch of the table.
    let switches = [
        "potion.enabled", "potion.speedScroll", "potion.hp.on", "potion.mp.on", "potion.vigor.on", "potion.cure.on",
        "potion.restock.hp.on", "potion.restock.cure.on", "potion.restock.ammo.arrow.on", "potion.restock.ammo.bolt.on",
        "potion.restock.town.enabled", "potion.restock.town.storeSox", "potion.restock.town.sellStar", "potion.restock.town.sellBag",
        "potion.restock.town.petFull", "potion.restock.town.broken", "potion.restock.town.wear.on", "potion.restock.town.noXp.on",
        "potion.restock.town.every.on", "party.joinMain", "party.autoRecruit", "party.autoAcceptMatching", "party.acceptRes", "party.autoRes",
        "party.expShare", "party.itemShare", "party.levelGroups", "hunt.returnToCenter", "hunt.attack", "hunt.trap.enabled", "lure.enabled",
        "trace.enabled", "trace.fight", "potion.repairHammer.on",
    ];
    for path in switches {
        assert!(ok(path, json!(true)) && ok(path, json!(false)) && !ok(path, json!(1)) && !ok(path, json!("true")), "{path}");
    }
    for c in ["normal", "champion", "giant", "party", "elite", "unique", "titan"] {
        assert!(ok(&format!("hunt.classes.{c}"), json!(true)) && ok(&format!("macro.berserkClasses.{c}"), json!(false)));
    }
    assert!(ok("macro.berserkClasses.giantParty", json!(true)));
    assert!(ok("trace.name", json!("")) && ok("trace.name", json!("Aspen")) && !ok("trace.name", json!("x".repeat(33))));
}

#[test]
fn stored_only_and_unknown_settings() {
    assert!(!ok("hunt.onDeath", json!("explode")));
    let mut p = json!({});
    set(&mut p, "lure.enabled", json!(true)).unwrap();
    set(&mut p, "trace.distance", json!(12)).unwrap();
    set(&mut p, "town.lockedSlots.bag", json!([13, 14])).unwrap();
    assert_eq!(p, json!({"lure": {"enabled": true}, "trace": {"distance": 12}, "town": {"lockedSlots": {"bag": [13, 14]}}}));
    assert!(!ok("town.lockedSlots.bag", json!(vec![1; 257])));
    assert!(ok("town.lockedSlots.bag", json!(vec![255; 256])) && ok("town.lockedSlots.pet", json!([])));
    assert!(!ok("town.lockedSlots.bag", json!([256])) && !ok("town.lockedSlots.bag", json!([-1])) && !ok("town.lockedSlots.bag", json!([1.5])));
    assert!(!ok("trace.distance", json!(61)));
    for path in ["hunt.chase", "account.password", "hunt", "hunt.radius.x", "hunt..radius", "Hunt.radius", "xhunt.radius", "", ".", "hunt.radius.", ".hunt.radius", "hunt.classes.giantParty", "hunt.classes", "macro.berserkClasses.Normal"] {
        assert!(!ok(path, json!(100)) && !ok(path, json!(true)) && !ok(path, json!({})), "{path:?} refused as a path");
    }
}

#[test]
fn a_bad_edit_changes_nothing_and_names_its_path() {
    let before = json!({"hunt": {"radius": 100}, "extra": [1, 2]});
    let mut p = before.clone();
    let edits = [("hunt.radius".to_string(), json!(500)), ("potion.hp.pct".to_string(), json!(99))];
    let e = apply(&mut p, &edits, &none).unwrap_err().to_string();
    assert_eq!(p, before);
    assert!(e.contains("potion.hp.pct") && !e.contains("hunt.radius"), "{e}");
    // First good, second an unknown buff group.
    let mut p = json!({"macro": {"buffs": [{"id": 1, "group": 672, "enabled": true}]}});
    let before = p.clone();
    let edits = [("hunt.radius".to_string(), json!(500)), ("macro.buffs.999.enabled".to_string(), json!(false))];
    let e = apply(&mut p, &edits, &none).unwrap_err().to_string();
    assert_eq!(p, before);
    assert!(e.contains("macro.buffs.999.enabled"), "{e}");
    // No buffs list at all.
    let mut p = json!({});
    assert!(set(&mut p, "macro.buffs.672.enabled", json!(true)).is_err());
    assert_eq!(p, json!({}));
}

#[test]
fn missing_and_null_parents_are_made() {
    let mut p = json!({});
    set(&mut p, "potion.hp.pct", json!(70)).unwrap();
    assert_eq!(p, json!({"potion": {"hp": {"pct": 70}}}));
    let mut p = json!({"hunt": null, "keep": 1});
    set(&mut p, "hunt.radius", json!(300)).unwrap();
    assert_eq!(p, json!({"hunt": {"radius": 300}, "keep": 1}));
    // Whatever was there before, siblings stay.
    let mut p = json!({"hunt": {"radius": "wide", "attack": true}, "potion": 5});
    set(&mut p, "hunt.radius", json!(300)).unwrap();
    set(&mut p, "potion.hp.pct", json!(30)).unwrap();
    assert_eq!(p, json!({"hunt": {"radius": 300, "attack": true}, "potion": {"hp": {"pct": 30}}}));
    // Stored values that break a rule do not matter for another setting.
    let mut p = json!({"hunt": {"radius": 99999}});
    set(&mut p, "hunt.attack", json!(false)).unwrap();
}

#[test]
fn buffs_are_found_by_group() {
    let mut p = json!({});
    for bad in ["macro.buffs.x.enabled", "macro.buffs..enabled", "macro.buffs.-1.enabled", "macro.buffs.0672.enabled", "macro.buffs.6.7.enabled", "macro.buffs.672.on", "macro.buffs.672"] {
        assert!(set(&mut p, bad, json!(false)).is_err(), "{bad}");
    }
    assert_eq!(p, json!({}));
    let mut p = json!({});
    let list = json!([{"id": 11, "group": 671, "enabled": true, "note": "x"}, {"id": 12, "group": 672, "enabled": true, "note": "y"}]);
    let own = |path: &str, v: &Value| if path == "macro.buffs" && is_skills(v) { Answer::Yes } else { Answer::NotMine };
    apply(&mut p, &[("macro.buffs".into(), list), ("macro.buffs.672.enabled".into(), json!(false))], &own).unwrap();
    assert_eq!(p["macro"]["buffs"], json!([{"id": 11, "group": 671, "enabled": true, "note": "x"}, {"id": 12, "group": 672, "enabled": false, "note": "y"}]));
    // Needs a switch.
    assert!(set(&mut p, "macro.buffs.672.enabled", json!("no")).is_err());
}

#[test]
fn places() {
    let mut p = json!({});
    set(&mut p, "hunt.center", json!({"regionId": 1, "x": 10.5, "z": -3})).unwrap();
    assert_eq!(p["hunt"]["center"], json!({"regionId": 1, "x": 10.5, "z": -3}));
    assert!(p["hunt"]["center"].get("y").is_none(), "stored without y");
    set(&mut p, "hunt.center", json!({"regionId": 65535, "x": 1, "y": 2.5, "z": 3})).unwrap();
    for bad in [
        json!({"regionId": 1, "x": 1, "y": "high", "z": 3}),
        json!({"regionId": 70000, "x": 1, "z": 3}),
        json!({"regionId": -1, "x": 1, "z": 3}),
        json!({"regionId": 1.5, "x": 1, "z": 3}),
        json!({"regionId": 1, "x": "1", "z": 3}),
        json!({"regionId": 1, "x": 1}),
        json!({"regionId": 1, "x": 1, "z": 3, "y": null}),
        json!({"regionId": 1, "x": 1, "z": 3, "password": "x"}),
        json!([1, 2, 3]),
        json!(null),
    ] {
        assert!(!is_place(&bad) && !ok("hunt.center", bad.clone()), "{bad}");
    }
}

#[test]
fn the_callers_own_settings() {
    let own = |path: &str, v: &Value| match path {
        "mall.budgetSilk" if v.as_i64().is_some_and(|n| (0..=1000).contains(&n)) => Answer::Yes,
        "mall.budgetSilk" => Answer::No,
        _ => Answer::NotMine,
    };
    let mut p = json!({});
    apply(&mut p, &[("mall.budgetSilk".into(), json!(500))], &own).unwrap();
    assert_eq!(p["mall"]["budgetSilk"], 500);
    let e = apply(&mut p, &[("mall.budgetSilk".into(), json!(5000))], &own).unwrap_err().to_string();
    assert!(e.contains("mall.budgetSilk"));
    assert_eq!(p["mall"]["budgetSilk"], 500);
    assert!(apply(&mut p, &[("mall.budgetSilk".into(), json!(5))], &none).is_err(), "not passed: refused");
    assert!(apply(&mut p, &[("mall.other".into(), json!(5))], &own).is_err());
}

#[test]
fn all_seven_classes_are_editable() {
    assert_eq!(monster_classes(), ["normal", "champion", "giant", "party", "elite", "unique", "titan"]);
    for c in monster_classes() {
        assert!(ok(&format!("hunt.classes.{c}"), json!(true)), "{c}");
    }
    assert!(!ok("hunt.classes.giantParty", json!(true)));
}

#[test]
fn the_largest_call_passes_and_none_is_an_error() {
    let edits: Vec<(String, Value)> = (0..21).map(|_| ("hunt.radius".to_string(), json!(100))).collect();
    let mut p = json!({});
    apply(&mut p, &edits, &none).unwrap();
    let more: Vec<(String, Value)> = (0..64).map(|_| ("hunt.radius".to_string(), json!(100))).collect();
    apply(&mut p, &more, &none).unwrap();
    assert!(apply(&mut p, &[], &none).is_err());
    // new_leveler's own edits, through the deck's rules: a copy of a template.
    let record = json!({"character": "Tpl", "version": "1", "profile": {"hunt": {"radius": 300}}});
    std::fs::create_dir_all(record_file("TplA").parent().unwrap()).unwrap();
    std::fs::write(record_file("TplA"), record.to_string()).unwrap();
    new_leveler("TplA", "TplB").expect("21 edits pass");
    assert!(record_file("TplB").exists());
}

#[test]
fn skills_are_objects_with_whole_id_and_group() {
    assert!(is_skill(&json!({"id": 0, "group": 0, "extra": [1, {"a": 2}]})));
    for bad in [json!({"id": 1}), json!({"group": 1}), json!({"id": -1, "group": 1}), json!({"id": 1.5, "group": 1}), json!({"id": "1", "group": 1}), json!(5), json!([])] {
        assert!(!is_skill(&bad), "{bad}");
    }
    assert!(is_skills(&json!([])) && is_skills(&json!([{"id": 1, "group": 2}])) && !is_skills(&json!([{"id": 1, "group": 2}, 3])) && !is_skills(&json!({})));
    let many: Vec<Value> = (0..1000).map(|i| json!({"id": i, "group": i})).collect();
    assert!(is_skills(&Value::Array(many.clone())));
    let mut more = many;
    more.push(json!({"id": 1, "group": 1}));
    assert!(!is_skills(&Value::Array(more)), "a page cannot grow the file without end");
    assert!(is_name(&json!("")) && !is_name(&json!(5)));
}

#[test]
fn edit_keeps_unknown_fields_and_sets_edited_at() {
    let file = record_file("Edit One");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let record = json!({"character": "Edit One", "fileName": "f.json", "version": "9", "importedAt": "2020-01-01T00:00:00.000Z", "mystery": {"a": 1},
        "profile": {"unknown": {"deep": [1, 2]}, "hunt": {"radius": 100}}});
    std::fs::write(&file, record.to_string()).unwrap();
    let out = edit("Edit One", &[("hunt.radius".into(), json!(400))], &none).unwrap();
    let stored = read_record("Edit One");
    assert_eq!(out, stored);
    assert_eq!(stored["profile"]["hunt"]["radius"], 400);
    assert_eq!(stored["profile"]["unknown"], json!({"deep": [1, 2]}));
    assert_eq!((&stored["mystery"], &stored["version"], &stored["importedAt"]), (&json!({"a": 1}), &json!("9"), &json!("2020-01-01T00:00:00.000Z")));
    assert_eq!(stored["editedAt"].as_str().unwrap().len(), 24);
    // A refused edit writes nothing; no record is an error.
    assert!(edit("Edit One", &[("hunt.radius".into(), json!(400)), ("hunt.radius".into(), json!(1))], &none).is_err());
    assert_eq!(read_record("Edit One"), stored);
    assert!(edit("Nobody Here", &[("hunt.radius".into(), json!(400))], &none).is_err());
    assert!(!record_file("Nobody Here").exists());
}

#[test]
fn twenty_threads_edit_one_character() {
    let file = record_file("Busy");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, json!({"character": "Busy", "profile": {"keep": true}}).to_string()).unwrap();
    let paths: Vec<String> = (0..20).map(|i| format!("potion.restock.town.{}", ["enabled", "storeSox", "sellStar", "sellBag", "petFull", "broken"][i % 6])).collect();
    // Twenty different settings: switches by name, numbers by line.
    let mut edits: Vec<(String, Value)> = paths.iter().take(6).map(|p| (p.clone(), json!(true))).collect();
    edits.extend([
        ("hunt.radius", 111), ("party.min", 2), ("party.max", 9), ("party.purpose", 1), ("party.resRadius", 55), ("lure.holdS", 3), ("lure.pauseS", 4),
        ("lure.stopAt", 5), ("trace.distance", 6), ("hunt.waitReviveS", 77), ("hunt.trap.seconds", 88), ("potion.hp.pct", 33), ("potion.mp.pct", 44), ("potion.restock.hp.low", 7),
    ].map(|(p, n)| (p.to_string(), json!(n))));
    assert_eq!(edits.len(), 20);
    let edits = Arc::new(edits);
    let handles: Vec<_> = (0..20)
        .map(|i| {
            let edits = edits.clone();
            std::thread::spawn(move || edit("Busy", &[edits[i].clone()], &none).unwrap())
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let stored = read_record("Busy");
    for (path, v) in edits.iter() {
        let at = path.split('.').fold(&stored["profile"], |n, k| &n[k]);
        assert_eq!(at, v, "{path}");
    }
    assert_eq!(stored["profile"]["keep"], true);
    // Only this character's temporary files: the other tests of this file save to the same folder
    // at the same time.
    let own = file.file_name().unwrap().to_string_lossy().into_owned();
    let left: Vec<String> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp") && n.contains(own.as_str()))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn update_saves_nothing_on_an_error_and_gives_null_for_no_record() {
    let mut seen = None;
    let r = update("Fresh Update", |rec| {
        seen = Some(rec.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!((seen, r), (Some(Value::Null), Value::Null));
    assert!(!record_file("Fresh Update").exists());
    assert!(update("Fresh Update", |rec| {
        *rec = json!({"a": 1});
        anyhow::bail!("no")
    })
    .is_err());
    assert!(!record_file("Fresh Update").exists());
    update("Fresh Update", |rec| {
        *rec = json!({"a": 1});
        Ok(())
    })
    .unwrap();
    assert_eq!(read_record("Fresh Update"), json!({"a": 1}));
}

#[test]
fn a_reader_never_sees_part_of_a_text() {
    let file = data_dir().join("replace").join("a.json");
    replace_file(&file, "{\"n\": 0}").unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (file, stop) = (file.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut reads = 0u32;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                let text = std::fs::read_to_string(&file).expect("the file is always there");
                serde_json::from_str::<Value>(&text).unwrap_or_else(|e| panic!("part of a text: {e}: {text:?}"));
                reads += 1;
            }
            reads
        })
    };
    for n in 1..=100 {
        // Long texts, so a half-written one would show.
        replace_file(&file, &json!({"n": n, "pad": "x".repeat(200_000)}).to_string()).unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(reader.join().unwrap() > 0);
    assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&file).unwrap()).unwrap()["n"], 100);
    // Two saves at once: one of the two, whole; the folder is made; no other file is left.
    let file2 = data_dir().join("replace").join("deeper").join("b.json");
    let hs: Vec<_> = (0..2).map(|i| { let f = file2.clone(); std::thread::spawn(move || replace_file(&f, &format!("{{\"w\": {i}}}")).unwrap()) }).collect();
    for h in hs {
        h.join().unwrap();
    }
    assert!(["{\"w\": 0}", "{\"w\": 1}"].contains(&std::fs::read_to_string(&file2).unwrap().as_str()));
    let names: Vec<_> = std::fs::read_dir(file2.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["b.json"]);
}

#[test]
fn a_failed_replace_leaves_no_file() {
    let dir = data_dir().join("replace-fail");
    std::fs::create_dir_all(dir.join("target.json")).unwrap(); // a folder where the file should go
    let start = std::time::Instant::now();
    let e = replace_file(&dir.join("target.json"), "text").unwrap_err().to_string();
    assert!(e.contains("target.json"), "{e}");
    assert!(start.elapsed() < std::time::Duration::from_secs(8));
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["target.json"], "no leftover");
}

#[test]
fn backups_import_and_bad_files_change_nothing() {
    let c = "Import One";
    let good = backup(json!({"hunt": {"radius": 250}, "future": {"x": 1}}));
    let rec = import(c, &good, "full.json").unwrap();
    assert_eq!((rec["character"].as_str(), rec["fileName"].as_str(), rec["version"].as_str()), (Some(c), Some("full.json"), Some("1.2.3")));
    assert_eq!(rec["profile"]["future"], json!({"x": 1}));
    assert_eq!(rec["importedAt"].as_str().unwrap().len(), 24);
    assert!(rec.get("editedAt").is_none());
    assert_eq!(read_record(c), rec);

    // A byte order mark; a large one of 2,000,000 characters.
    let bom = format!("\u{feff}{}", backup(json!({"hunt": {"radius": 111}})));
    assert_eq!(import(c, &bom, "bom.json").unwrap()["profile"]["hunt"]["radius"], 111);
    let big_text = "é".repeat(2_000_000 - 200);
    let big = backup(json!({"note": big_text}));
    assert!(big.chars().count() >= 1_999_000);
    assert_eq!(import(c, &big, "big.json").unwrap()["profile"]["note"].as_str().unwrap().len(), big_text.len());
    let stored = import(c, &good, "full.json").unwrap();

    let share = json!({"app": "nixxane-bot", "version": "1", "profile": {}}).to_string();
    let hundred_mib = "x".repeat(100 * 1024 * 1024);
    let bad = [
        String::new(),
        "   \n".into(),
        hundred_mib,
        "not json".into(),
        "[1, 2]".into(),
        "null".into(),
        json!({"app": "other", "profile": {}}).to_string(),
        json!({"profile": {}}).to_string(),
        json!({"app": "sro-bot-lean", "profile": [1]}).to_string(),
        json!({"app": "sro-bot-lean"}).to_string(),
        share.clone(),
    ];
    for text in &bad {
        let e = import(c, text, "bad.json").unwrap_err().to_string();
        assert!(!e.is_empty() && e.len() < 400, "{e}");
        assert_eq!(read_record(c), stored, "unchanged after {e}");
    }
    assert!(import(c, &share, "s.json").unwrap_err().to_string().contains("Export full backup"));
    // A character without a record can import; a missing version is empty; long names are cut at character borders.
    let none_version = json!({"app": "sro-bot-lean", "profile": {}}).to_string();
    let rec = import("No Record Yet", &none_version, &"ü".repeat(1000)).unwrap();
    assert_eq!(rec["version"], "");
    assert_eq!(rec["fileName"].as_str().unwrap().chars().count(), 255);
    let rec = import("No Record Yet", &json!({"app": "sro-bot-lean", "version": "v".repeat(500), "profile": {}}).to_string(), "f").unwrap();
    assert!(rec["version"].as_str().unwrap().len() <= 64);
    assert!(read_backup(&bom).is_ok());
}

#[test]
fn import_keeps_the_town_and_the_return_points() {
    let c = "Import Keeper";
    let file = record_file(c);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let old = json!({"character": c, "editedAt": "x", "profile": {
        "town": {"lockedSlots": {"bag": [1]}},
        "leveling": {"home": "CH", "recall": {"regionId": 1, "x": 1, "z": 2}, "on": true},
        "hunt": {"radius": 100}}});
    std::fs::write(&file, old.to_string()).unwrap();
    let from = backup(json!({"town": {"lockedSlots": {"bag": [9]}}, "leveling": {"home": "XX", "recall": {"regionId": 9}, "on": false, "regularFrom": 40}, "hunt": {"radius": 700}}));
    let rec = import(c, &from, "b.json").unwrap();
    assert_eq!(rec["profile"]["town"], old["profile"]["town"]);
    assert_eq!(rec["profile"]["leveling"], json!({"home": "CH", "recall": {"regionId": 1, "x": 1, "z": 2}, "on": false, "regularFrom": 40}));
    assert_eq!(rec["profile"]["hunt"]["radius"], 700);
    assert!(rec.get("editedAt").is_none());
    // A backup without a leveling section does not wipe them either, and its own town is not taken.
    let rec = import(c, &backup(json!({"town": {"x": 1}})), "c.json").unwrap();
    assert_eq!(rec["profile"]["town"], old["profile"]["town"]);
    assert_eq!(rec["profile"]["leveling"], json!({"home": "CH", "recall": {"regionId": 1, "x": 1, "z": 2}}));
    // No town stored: the backup's own is kept (only what is stored stays the character's); a return
    // point of the backup is not taken (`keep_own_home`).
    let c2 = "Import No Town";
    let rec = import(c2, &backup(json!({"town": {"x": 1}, "leveling": {"home": "ZZ"}})), "d.json").unwrap();
    assert_eq!(rec["profile"]["town"], json!({"x": 1}));
    assert!(rec["profile"]["leveling"].get("home").is_none());
}

#[test]
fn import_replaces_a_damaged_record_file() {
    let c = "Damaged Record";
    let file = record_file(c);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    for junk in ["{\"character\": \"x\", \"profile\": ", "", "[1,2", "\u{0}\u{0}"] {
        std::fs::write(&file, junk).unwrap();
        let rec = import(c, &backup(json!({"hunt": {"radius": 123}})), "ok.json").unwrap();
        assert_eq!(rec["profile"]["hunt"]["radius"], 123);
        assert_eq!(read_record(c), rec);
    }
    // Bytes that are not UTF-8 are damaged too: replaced at once, not waited for.
    for junk in [&[0xFFu8, 0xFE, 0x00, 0x7B][..], &[b'{', 0xC3, 0x28, b'}'][..], &[0x80; 64][..]] {
        std::fs::write(&file, junk).unwrap();
        let start = std::time::Instant::now();
        let rec = import(c, &backup(json!({"hunt": {"radius": 77}})), "ok.json").expect("a non-UTF-8 record is replaced");
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(read_record(c), rec);
        // An edit of such a file is an error and changes nothing.
        std::fs::write(&file, junk).unwrap();
        assert!(edit(c, &[("hunt.radius".into(), json!(100))], &none).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), junk);
    }
    // An edit of a damaged file is an error and leaves the file as it is.
    std::fs::write(&file, "{ nope").unwrap();
    assert!(edit(c, &[("hunt.radius".into(), json!(100))], &none).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ nope");
    // A record that is JSON but not an object is replaced too.
    std::fs::write(&file, "[1, 2]").unwrap();
    assert!(import(c, &backup(json!({})), "x.json").is_ok());
}

#[test]
fn edits_under_a_macro_that_is_not_an_object_are_errors_not_panics() {
    for stored in [json!("text"), json!(5), json!(true), json!([1, 2]), json!(null), json!({"buffs": "x"}), json!({"buffs": [1, "a", null]}), json!({"buffs": {"a": 1}})] {
        let mut p = json!({"macro": stored.clone(), "keep": 1});
        let before = p.clone();
        assert!(set(&mut p, "macro.buffs.672.enabled", json!(true)).is_err(), "{stored}");
        assert_eq!(p, before, "{stored}");
        // Other edits under or beside it: no panic.
        let own = |path: &str, v: &Value| if path == "macro.buffs" && is_skills(v) { Answer::Yes } else { Answer::NotMine };
        let _ = apply(&mut p, &[("macro.berserkClasses.giant".into(), json!(true))], &own);
        let _ = apply(&mut p, &[("macro.buffs".into(), json!([{"id": 1, "group": 672}])), ("macro.buffs.672.enabled".into(), json!(false))], &own);
    }
    // Other shapes at the root and below: never a panic.
    for root in [json!(null), json!("s"), json!(3), json!([1]), json!({"hunt": "x"}), json!({"potion": [1]}), json!({"town": 5})] {
        for path in ["hunt.radius", "potion.restock.hp.low", "town.lockedSlots.bag", "macro.buffs.1.enabled", "party.title"] {
            let mut p = root.clone();
            let _ = set(&mut p, path, json!(100));
        }
    }
    // A record whose profile or whole is not an object is an error for `edit`.
    let c = "Odd Record";
    let file = record_file(c);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    for text in ["[1]", "5", "{\"profile\": 5}", "{\"profile\": [1]}", "null", "{}"] {
        std::fs::write(&file, text).unwrap();
        assert!(edit(c, &[("hunt.radius".into(), json!(100))], &none).is_err(), "{text}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
}

#[cfg(unix)]
#[test]
fn a_record_file_locked_for_a_moment_does_not_fail_an_edit() {
    use std::os::unix::fs::PermissionsExt;
    let c = "Locked Record";
    let file = record_file(c);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, json!({"character": c, "profile": {"keep": true}}).to_string()).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unlock = {
        let file = file.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(600));
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        })
    };
    let result = edit(c, &[("hunt.radius".into(), json!(321))], &none);
    unlock.join().unwrap();
    let rec = result.expect("the read waited for the file");
    assert_eq!(rec["profile"]["hunt"]["radius"], 321);
    assert_eq!(rec["profile"]["keep"], true);
    assert_eq!(read_record(c)["profile"]["hunt"]["radius"], 321);
}

#[test]
fn a_rename_that_fails_for_a_moment_is_tried_again() {
    let dir = data_dir().join("rename-retry");
    let target = dir.join("t.json");
    // A folder where the file goes makes the rename fail until it is gone.
    std::fs::create_dir_all(&target).unwrap();
    let remove = {
        let target = target.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            std::fs::remove_dir(&target).unwrap();
        })
    };
    replace_file(&target, "{\"late\": true}").expect("tried again until it worked");
    remove.join().unwrap();
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"late\": true}");
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["t.json"]);
}

/// SPEC 2, acceptance test 4 (O40 in one numbering): two edits, the second bad: nothing changed, the
/// error names the second path. In memory and on disk, for several ways of being bad.
#[test]
fn o40_two_edits_the_second_bad_change_nothing_and_name_the_second_path() {
    let base = json!({"hunt": {"radius": 100, "center": {"regionId": 1, "x": 1, "z": 2}}, "potion": {"hp": {"pct": 50}}, "other": [1]});
    let seconds: [(&str, Value); 5] = [
        ("potion.hp.pct", json!(96)),
        ("potion.hp.pct", json!("60")),
        ("hunt.chase", json!(true)),
        ("Hunt.radius", json!(100)),
        ("macro.buffs.1.enabled", json!(true)),
    ];
    for (second, value) in seconds.iter() {
        let mut p = base.clone();
        let edits = vec![("hunt.radius".to_string(), json!(700)), (second.to_string(), value.clone())];
        let e = apply(&mut p, &edits, &none).unwrap_err().to_string();
        assert_eq!(p, base, "{second}");
        assert!(e.contains(second) && !e.contains("hunt.radius:"), "{second}: {e}");
    }
    // On disk: the file is the same bytes after the refused call.
    let c = "Two Edits";
    let file = record_file(c);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text = json!({"character": c, "profile": base}).to_string();
    std::fs::write(&file, &text).unwrap();
    let e = edit(c, &[("hunt.radius".into(), json!(700)), ("potion.hp.pct".into(), json!(4))], &none).unwrap_err().to_string();
    assert!(e.contains("potion.hp.pct"), "{e}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
}

#[test]
fn the_edit_cap() {
    let edit_n = |n: usize| -> Vec<(String, Value)> { (0..n).map(|_| ("hunt.radius".to_string(), json!(100))).collect() };
    let mut p = json!({});
    apply(&mut p, &edit_n(256), &none).expect("256 pass");
    let before = p.clone();
    let e = apply(&mut p, &edit_n(257), &none).unwrap_err().to_string();
    assert!(!e.is_empty());
    assert_eq!(p, before);
    apply(&mut p, &edit_n(21), &none).unwrap();
}
