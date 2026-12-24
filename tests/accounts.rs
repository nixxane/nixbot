//! Accounts and settings files the deck writes (fleet.rs, profile_edit.rs), all in a temporary
//! folder of the test's own: never the player's own accounts.json or profiles.

use nix_native::{fleet, profile_edit, sys};
use serde_json::{json, Value};

#[path = "common/test_data.rs"]
mod test_data;

/// A row with no Character: once the session reports the character it entered, the row saves it and
/// an import goes under that name (where the bot loads it), not under the label.
#[test]
fn entered_character_is_saved_on_an_unnamed_row() {
    let _dir = test_data::own("entered");
    let input = |label: &str, character: &str| fleet::AccountInput {
        label: label.into(),
        character: character.into(),
        login: "me@example.test".into(),
        password: "pw1".into(),
        ..Default::default()
    };
    let blank = fleet::save_account(&input("Row One", "")).unwrap();
    let named = fleet::save_account(&input("Row Two", "SavedName")).unwrap();
    let character = |id: &str| fleet::saved_accounts().unwrap().into_iter().find(|a| a.id == id).unwrap().character;
    let deck = fleet::Fleet::new("https://example.invalid").unwrap();
    let backup = json!({ "app": "sro-bot-lean", "version": "1.2.227", "profile": { "hunt": { "radius": 400 } } }).to_string();

    deck.profile_import(&blank, &backup, "a.json").unwrap();
    assert!(profile_edit::load_record("Row One").is_ok(), "no character yet: the settings go under the label");
    assert!(profile_edit::load_record("Entered Hero").is_err());

    assert!(fleet::remember_entered(&blank, "Entered Hero").unwrap());
    assert_eq!(character(&blank), "Entered Hero");
    deck.profile_import(&blank, &backup, "b.json").unwrap();
    assert_eq!(profile_edit::load_record("Entered Hero").unwrap()["profile"]["hunt"]["radius"].as_i64(), Some(400), "an import now goes where the bot reads");

    // A row that already names a character, or an unknown row, is left alone.
    assert!(!fleet::remember_entered(&named, "Other Hero").unwrap());
    assert_eq!(character(&named), "SavedName");
    assert!(!fleet::remember_entered(&blank, "Third Hero").unwrap());
    assert_eq!(character(&blank), "Entered Hero");
    assert!(!fleet::remember_entered("nosuchrow00", "Hero").unwrap());
}

#[test]
fn accounts_and_settings_files() {
    let dir = test_data::own("deck");

    // DPAPI round trip with NIX Deck's entropy.
    let sealed = sys::protect("hunter2").unwrap();
    assert_ne!(sealed, "hunter2");
    assert_eq!(sys::unprotect(&sealed).unwrap(), "hunter2");

    // A new account needs a login; one field alone is refused.
    let new = |login: &str, password: &str| fleet::AccountInput { label: "Alt".into(), character: "altChar".into(), login: login.into(), password: password.into(), ..Default::default() };
    assert!(fleet::save_account(&new("", "")).is_err());
    assert!(fleet::save_account(&new("me", "")).is_err());
    let id = fleet::save_account(&new("me@example.test", "pw1")).unwrap();
    assert_eq!(id.len(), 12);
    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(dir.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(rows[0]["LoadBot"], true, "NIX Deck's defaults");
    assert_eq!(sys::unprotect(rows[0]["LoginProtected"].as_str().unwrap()).unwrap(), "me@example.test");

    // An edit with no login keeps the saved one and any field the deck does not know.
    let mut rows2 = rows.clone();
    rows2[0]["BotProfile"] = json!("farm");
    std::fs::write(dir.join("accounts.json"), serde_json::to_string(&rows2).unwrap()).unwrap();
    fleet::save_account(&fleet::AccountInput { id: Some(id.clone()), label: "Alt 2".into(), group: "Farm".into(), ..Default::default() }).unwrap();
    let acc = fleet::saved_accounts().unwrap().into_iter().find(|a| a.id == id).unwrap();
    assert_eq!((acc.label.as_str(), acc.group.as_str(), acc.has_login), ("Alt 2", "Farm", true));
    let raw: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(dir.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(raw[0]["BotProfile"], "farm");
    assert!(dir.join("accounts.json.bak").exists(), "the previous list is kept");

    // Settings: a backup imports, keeping the stored town section; a copy overwrites another.
    let backup = json!({ "app": "sro-bot-lean", "version": "1.2.227", "profile": { "hunt": { "radius": 400 }, "potion": { "hp": { "on": true, "pct": 70 } } } }).to_string();
    assert!(profile_edit::import("altChar", "{}", "x.json").is_err());
    assert!(profile_edit::import("altChar", "not json", "x.json").is_err());
    profile_edit::import("altChar", &backup, "alt.json").unwrap();
    let rec = profile_edit::load_record("altChar").unwrap();
    assert_eq!((rec["version"].as_str(), rec["profile"]["hunt"]["radius"].as_i64()), (Some("1.2.227"), Some(400)));
    profile_edit::edit("altChar", &[("potion.hp.pct".into(), json!(80))]).unwrap();
    profile_edit::copy("altChar", "twinChar").unwrap();
    let twin = profile_edit::load_record("twinChar").unwrap();
    assert_eq!((twin["character"].as_str(), twin["profile"]["potion"]["hp"]["pct"].as_i64()), (Some("twinChar"), Some(80)));
    assert_eq!(twin["fileName"], "copied from altChar");

    // The return-point town is the character's own: a copy keeps the target's, never the source's.
    profile_edit::edit("altChar", &[("leveling.home".into(), json!("WC")), ("hunt.classes.party".into(), json!(true))]).unwrap();
    profile_edit::copy("altChar", "twinChar").unwrap();
    let twin = profile_edit::load_record("twinChar").unwrap();
    assert!(twin["profile"]["leveling"]["home"].is_null(), "no home of its own: none copied");
    assert_eq!(twin["profile"]["hunt"]["classes"]["party"], json!(true), "the settings still copy");
    profile_edit::edit("twinChar", &[("leveling.home".into(), json!("KT"))]).unwrap();
    profile_edit::copy("altChar", "twinChar").unwrap();
    assert_eq!(profile_edit::load_record("twinChar").unwrap()["profile"]["leveling"]["home"], json!("KT"));
    let with_home = json!({ "app": "sro-bot-lean", "version": "1.2.227", "profile": { "leveling": { "on": true, "home": "CH" } } }).to_string();
    profile_edit::import("twinChar", &with_home, "home.json").unwrap();
    assert_eq!(profile_edit::load_record("twinChar").unwrap()["profile"]["leveling"]["home"], json!("KT"), "an import keeps it too");

    // "Create new settings": for a character without any, never over the ones there.
    profile_edit::new_plain("brandNew").unwrap();
    let p = nix_native::profile::load("brandNew");
    assert!(p.found && p.pickup.enabled && p.pickup.sox_only && p.pickup.collector_pet && p.pickup.pet_or_character && p.town.enabled && !p.leveling.on && p.on_death == "revive");
    assert_eq!((p.hp_pct, p.mp_pct, p.classes.get("normal"), p.classes.get("unique"), p.pickup.kinds.get("gold")), (Some(60), Some(40), Some(&true), Some(&false), Some(&true)));
    assert_eq!(p.town.supplies.iter().map(|s| (s.kind, s.low, s.target)).collect::<Vec<_>>(), [("hp", 30, 300), ("mp", 30, 300)]);
    assert!(profile_edit::new_plain("brandNew").is_err() && profile_edit::new_plain("altChar").is_err());

    // The imbue chosen in the settings is the one the bot loads; id 0 is none.
    let imbue = |id: u32, group: u32| {
        profile_edit::edit("altChar", &[("macro.imbue".into(), json!({ "id": id, "group": group })), ("macro.imbueBeforeAttack".into(), json!(true))]).unwrap();
        let p = nix_native::profile::load("altChar");
        (p.imbue, p.imbue_before_attack)
    };
    assert_eq!(imbue(3392, 334), (Some((3392, 334)), true));
    assert_eq!(imbue(0, 0), (None, true));

    // What the target is to keep stays its own; the rest copies.
    let full = |spot: f64, skill: u32, leader: bool, heal: u32, hp: u32| {
        json!({ "app": "sro-bot-lean", "version": "1.2.227", "profile": {
            "hunt": { "center": { "regionId": 1, "x": spot, "y": 0.0, "z": 0.0 } }, "macro": { "buffs": [{ "id": skill, "group": 1 }] },
            "party": { "autoRecruit": leader, "support": { "heal": { "id": heal } } }, "potion": { "hp": { "pct": hp } } } })
        .to_string()
    };
    let part = |keep: &[&str]| {
        profile_edit::import("keepFrom", &full(1.0, 11, true, 111, 70), "a.json").unwrap();
        profile_edit::import("keepTo", &full(2.0, 22, false, 222, 30), "b.json").unwrap();
        profile_edit::copy_keeping("keepFrom", "keepTo", &keep.iter().map(|k| k.to_string()).collect::<Vec<_>>()).unwrap();
        let p = profile_edit::load_record("keepTo").unwrap()["profile"].clone();
        assert_eq!(p["potion"]["hp"]["pct"], 70, "always copied");
        (p["hunt"]["center"]["x"].as_f64().unwrap(), p["macro"]["buffs"][0]["id"].as_u64().unwrap(), p["party"]["autoRecruit"].as_bool().unwrap(), p["party"]["support"]["heal"]["id"].as_u64().unwrap())
    };
    assert_eq!(part(&[]), (1.0, 11, true, 111));
    assert_eq!(part(&["spot"]), (2.0, 11, true, 111));
    assert_eq!(part(&["skills"]), (1.0, 22, true, 222));
    assert_eq!(part(&["party"]), (1.0, 11, false, 111));
    assert_eq!(part(&["spot", "skills", "party"]), (2.0, 22, false, 222));
    assert!(profile_edit::copy_keeping("keepFrom", "keepTo", &["all".to_string()]).is_err());
    // A character without settings does not become a leader when its part in the party is to stay.
    profile_edit::copy_keeping("keepFrom", "keepNew", &["party".to_string()]).unwrap();
    let p = profile_edit::load_record("keepNew").unwrap()["profile"].clone();
    assert!(p["party"]["autoRecruit"].is_null());
    assert_eq!((p["party"]["support"]["heal"]["id"].as_u64(), p["macro"]["buffs"][0]["id"].as_u64()), (Some(111), Some(11)));

    // So is the last return-scroll point (leveling.recall): never the source's, the target's kept.
    let source_recall = json!({ "regionId": 23664, "x": 200.0, "y": 0.0, "z": 900.0 });
    profile_edit::edit("altChar", &[("leveling.recall".into(), source_recall.clone()), ("leveling.regularFrom".into(), json!(55))]).unwrap();
    assert!(profile_edit::edit("altChar", &[("leveling.recall".into(), json!("here"))]).is_err(), "a point, or refused");
    let fresh = json!({ "app": "sro-bot-lean", "version": "1.2.227", "profile": { "leveling": { "on": true } } }).to_string();
    profile_edit::import("freshChar", &fresh, "fresh.json").unwrap();
    profile_edit::copy("altChar", "freshChar").unwrap();
    let fresh = profile_edit::load_record("freshChar").unwrap();
    assert!(fresh["profile"]["leveling"]["recall"].is_null(), "no recall point of its own: none copied");
    assert_eq!(fresh["profile"]["leveling"]["regularFrom"], json!(55), "the setting copies");
    let own_recall = json!({ "regionId": 23687, "x": 1138.0, "y": 243.0, "z": 153.0 });
    profile_edit::edit("twinChar", &[("leveling.recall".into(), own_recall.clone())]).unwrap();
    profile_edit::copy("altChar", "twinChar").unwrap();
    let twin = profile_edit::load_record("twinChar").unwrap();
    assert_eq!(twin["profile"]["leveling"]["recall"], own_recall, "the target's own is kept");
    assert_eq!(twin["profile"]["leveling"]["home"], json!("KT"), "with its home");
    let with_recall = json!({ "app": "sro-bot-lean", "version": "1.2.227", "profile": { "leveling": { "on": true, "recall": source_recall } } }).to_string();
    profile_edit::import("twinChar", &with_recall, "recall.json").unwrap();
    assert_eq!(profile_edit::load_record("twinChar").unwrap()["profile"]["leveling"]["recall"], own_recall, "an import keeps it too");

    // Only the item filter: what to pick up and the single-item rules copy, everything else stays.
    profile_edit::edit("twinChar", &[("potion.hp.pct".into(), json!(55)), ("hunt.radius".into(), json!(250))]).unwrap();
    let mut alt = profile_edit::load_record("altChar").unwrap();
    alt["profile"]["hunt"]["pickup"] = json!({ "enabled": true, "soxOnly": true, "equipment": true, "include": "elixir" });
    alt["profile"]["items"] = json!({ "rules": { "123": { "pick": "yes", "act": "store" } } });
    std::fs::write(profile_edit::file_for("altChar").unwrap(), alt.to_string()).unwrap();
    profile_edit::copy_item_filter("altChar", "twinChar").unwrap();
    let twin = profile_edit::load_record("twinChar").unwrap();
    assert_eq!(twin["profile"]["hunt"]["pickup"], alt["profile"]["hunt"]["pickup"]);
    assert_eq!(twin["profile"]["items"]["rules"], alt["profile"]["items"]["rules"]);
    assert_eq!(twin["profile"]["potion"]["hp"]["pct"], json!(55), "its potions stay");
    assert_eq!(twin["profile"]["hunt"]["radius"], json!(250), "its hunt settings stay");
    assert_eq!(twin["profile"]["leveling"]["recall"], own_recall, "its return point stays");
    let pickup = nix_native::loot::Pickup::from_profile(&twin["profile"]);
    assert!(pickup.enabled && pickup.sox_only && pickup.kinds["equipment"] && pickup.rules.contains_key(&123));
    // A source with no filter: the target's goes too (both on the defaults).
    profile_edit::copy_item_filter("freshChar", "twinChar").unwrap();
    assert!(profile_edit::load_record("twinChar").unwrap()["profile"]["hunt"]["pickup"].is_null());
    assert!(profile_edit::copy_item_filter("altChar", "nobodyChar").is_err(), "no settings yet: refused, nothing made");
    assert!(profile_edit::load_record("nobodyChar").is_err());

    // A spot picked on the map: no height yet; a height that is not a number is still refused.
    profile_edit::edit("twinChar", &[("hunt.center".into(), json!({ "regionId": 23916, "x": 1351.0, "z": 494.0 }))]).unwrap();
    assert!(profile_edit::load_record("twinChar").unwrap()["profile"]["hunt"]["center"]["y"].is_null());
    assert!(profile_edit::edit("twinChar", &[("hunt.center".into(), json!({ "regionId": 23916, "x": 1.0, "y": "high", "z": 2.0 }))]).is_err());

    fleet::remove_account(&id).unwrap();
    assert!(fleet::saved_accounts().unwrap().iter().all(|a| a.id != id));
    let _ = std::fs::remove_dir_all(&dir);
}
