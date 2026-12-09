//! Character creation (chargen.rs) against a stand-in for the game's HTTP API, and the deck rows
//! it adds (fleet.rs), in a temporary folder of each test's own: never the player's own accounts.

use std::sync::{Arc, Mutex};

use nix_native::{
    chargen::{self, Dice, Made},
    client::Login,
    fleet, sys,
};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[test]
fn names_are_pronounceable_and_fit_the_server() {
    let mut d = Dice::default();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..500 {
        let n = chargen::random_name(&mut d);
        assert!((4..=12).contains(&n.len()), "{n}");
        assert!(n.chars().all(|c| c.is_ascii_alphabetic()), "{n}");
        assert!(n.chars().next().unwrap().is_ascii_uppercase(), "{n}");
        seen.insert(n);
    }
    assert!(seen.len() > 450, "names repeat too often: {}", seen.len());
}

#[test]
fn requests_pass_the_server_creation_rules() {
    // loadout.go CharacterCreationValid for China: a model of the catalogue, height and volume
    // 0..4, weapon 1..5 selected, protector 1..3 with armorSelected.
    let mut d = Dice::default();
    for (w, _) in chargen::WEAPONS {
        for (a, _) in chargen::ARMOURS {
            let r = chargen::create_request("Velmarin", None, w, a, &mut d);
            assert!(chargen::MODELS.contains(&r["modelCodename"].as_str().unwrap()));
            assert!(r["heightIndex"].as_u64().unwrap() <= 4 && r["volumeIndex"].as_u64().unwrap() <= 4);
            assert_eq!((r["weaponIndex"].as_u64(), r["protectorIndex"].as_u64()), (Some(w as u64), Some(a as u64)));
            assert_eq!((r["armorSelected"].as_bool(), r["weaponSelected"].as_bool()), (Some(true), Some(true)));
        }
    }
    // A chosen model is kept; the default build is a sword (with its shield) in clothes.
    let r = chargen::create_request("Velmarin", Some("CHAR_CH_WOMAN_FOX"), chargen::DEFAULT_WEAPON, chargen::DEFAULT_ARMOUR, &mut d);
    assert_eq!((r["modelCodename"].as_str(), r["weaponIndex"].as_u64(), r["protectorIndex"].as_u64()), (Some("CHAR_CH_WOMAN_FOX"), Some(1), Some(3)));
}

/// One request the stand-in saw: path, bearer token, JSON body.
type Seen = Arc<Mutex<Vec<(String, String, Value)>>>;

/// The game's title and character API, enough for a creation: one server, a login, a roster with
/// `existing` characters, the first name taken, every creation accepted.
async fn stand_in(existing: Vec<&'static str>) -> (String, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        let mut overlaps = 0;
        let mut busy = 0;
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let mut buf = vec![];
            let mut chunk = [0u8; 4096];
            let (head, body) = loop {
                let n = sock.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..i]).to_string();
                    let len: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    while buf.len() < i + 4 + len {
                        let n = sock.read(&mut chunk).await.unwrap();
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    break (head, buf[i + 4..i + 4 + len].to_vec());
                }
            };
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let token = head.lines().find_map(|l| l.strip_prefix("authorization: Bearer ").or(l.strip_prefix("Authorization: Bearer "))).unwrap_or("").to_string();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            log.lock().unwrap().push((path.clone(), token, body.clone()));
            let reply = match path.as_str() {
                "/title/servers" => json!([{ "id": "s1", "name": "Main", "operating": true }]),
                // The server's login budget spent once: 429, then accepted.
                "/title/login" if body["password"] == "busy" && busy == 0 => {
                    busy += 1;
                    let text = r#"{"ok":false,"code":"RATE_LIMITED","message":"Too many login attempts.","nativeTitleStatus":5}"#;
                    let resp = format!("HTTP/1.1 429 Too Many Requests
retry-after: 6
content-type: application/json
content-length: {}
connection: close

{text}", text.len());
                    let _ = sock.write_all(resp.as_bytes()).await;
                    continue;
                }
                "/title/login" if body["password"] == "pw" || body["password"] == "busy" => json!({ "ok": true, "sessionToken": "tok", "divisionId": "d1", "transportUrl": "" }),
                "/title/login" => json!({ "ok": false, "code": 401, "message": "wrong password" }),
                "/character/list" => json!({ "characters": existing.iter().map(|n| json!({ "name": n })).collect::<Vec<_>>() }),
                "/character/name-overlap" => {
                    overlaps += 1;
                    if overlaps == 1 { json!({ "action": 4, "nativeResult": 0, "nativeErrorCode": 0x11 }) } else { json!({ "action": 4, "nativeResult": 1 }) }
                }
                "/character/create" => json!({ "action": 1, "nativeResult": 1, "character": { "name": body["characterName"] } }),
                _ => json!({}),
            };
            let text = reply.to_string();
            let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}", text.len());
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    (base, seen)
}

fn login(api: &str, password: &str) -> Login {
    Login { label: "main".into(), api: api.into(), id: "me".into(), password: password.into(), server: String::new(), character: String::new(), hunt: false, town_now: false, stop: None, on_entered: None }
}

#[tokio::test]
async fn fills_the_free_slots_with_checked_names() {
    let (api, seen) = stand_in(vec!["cedarMoss"]).await;
    let http = reqwest::Client::new();
    assert_eq!(chargen::list(http.clone(), &login(&api, "pw")).await.unwrap(), vec!["cedarMoss"]);
    // Asked for 5: the login has 3 free slots.
    let (before, made) = chargen::create(http.clone(), &login(&api, "pw"), 5, None, 4, 2).await.unwrap();
    assert_eq!(before, vec!["cedarMoss"]);
    assert_eq!(made.len(), 3, "{made:?}");
    assert!(made.iter().all(|m| matches!(m, Made::Created(_))), "{made:?}");
    let seen = seen.lock().unwrap();
    let creates: Vec<&Value> = seen.iter().filter(|(p, ..)| p == "/character/create").map(|(_, _, b)| b).collect();
    assert_eq!(creates.len(), 3);
    for b in &creates {
        assert_eq!((b["weaponIndex"].as_u64(), b["protectorIndex"].as_u64(), b["divisionId"].as_str()), (Some(4), Some(2), Some("d1")));
    }
    // The first name was taken: four name checks for three characters, each signed in.
    assert_eq!(seen.iter().filter(|(p, ..)| p == "/character/name-overlap").count(), 4);
    assert!(seen.iter().filter(|(p, ..)| p.starts_with("/character/")).all(|(_, t, _)| t == "tok"));
    // A refused login creates nothing; a bad choice is refused before signing in.
    drop(seen);
    assert!(chargen::create(http.clone(), &login(&api, "nope"), 1, None, 4, 2).await.unwrap_err().to_string().contains("login refused"));
    assert!(chargen::create(http.clone(), &login(&api, "pw"), 1, None, 9, 2).await.is_err());
    assert!(chargen::create(http, &login(&api, "pw"), 1, Some("CHAR_EU_MAN_X"), 1, 3).await.is_err());
}

#[tokio::test]
async fn a_busy_server_is_waited_out() {
    let (api, seen) = stand_in(vec!["cedarMoss"]).await;
    let t0 = std::time::Instant::now();
    assert_eq!(chargen::list(reqwest::Client::new(), &login(&api, "busy")).await.unwrap(), vec!["cedarMoss"]);
    assert!(t0.elapsed() >= std::time::Duration::from_secs(6), "waited the server's Retry-After");
    assert_eq!(seen.lock().unwrap().iter().filter(|(p, ..)| p == "/title/login").count(), 2);
}

#[tokio::test]
async fn a_full_login_creates_nothing() {
    let (api, seen) = stand_in(vec!["a1", "a2", "a3", "a4"]).await;
    let (_, made) = chargen::create(reqwest::Client::new(), &login(&api, "pw"), 4, None, 5, 3).await.unwrap();
    assert!(made.is_empty());
    assert!(!seen.lock().unwrap().iter().any(|(p, ..)| p == "/character/create"));
}

#[path = "common/test_data.rs"]
mod test_data;

#[test]
fn new_rows_share_the_login_and_logins_group_the_rows() {
    let dir = test_data::own("chargen");
    let add = |label: &str, login: &str| fleet::save_account(&fleet::AccountInput { label: label.into(), character: label.into(), login: login.into(), password: "pw".into(), ..Default::default() }).unwrap();
    let a = add("cedarMoss", "Login1");
    add("hollowfern", "login2");
    add("Torbelaine", "LOGIN1 ");
    let groups = fleet::logins_of(&fleet::saved_accounts().unwrap());
    let labels: Vec<Vec<String>> = groups.iter().map(|g| g.iter().map(|x| x.label.clone()).collect()).collect();
    assert_eq!(labels, vec![vec!["cedarMoss".to_string(), "Torbelaine".to_string()], vec!["hollowfern".to_string()]]);

    let ids = fleet::add_character_rows(&a, &["Quendolan".into(), "Velmarin".into()], "Leveling").unwrap();
    assert_eq!(ids.len(), 2);
    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(dir.join("accounts.json")).unwrap()).unwrap();
    let new = rows.iter().find(|r| r["Character"] == "Velmarin").unwrap();
    assert_eq!((new["Label"].as_str(), new["Group"].as_str()), (Some("Velmarin"), Some("Leveling")));
    assert_eq!(sys::unprotect(new["LoginProtected"].as_str().unwrap()).unwrap(), "Login1");
    assert_eq!(fleet::logins_of(&fleet::saved_accounts().unwrap())[0].len(), 4);

    // The new character's bot settings: the template's, leveling on from Jangan, no party or mall.
    let template = json!({ "character": "pebbleMint", "profile": {
        "hunt": { "center": { "regionId": 23687, "x": 1.0, "y": 0.0, "z": 2.0 }, "radius": 600, "pickup": { "enabled": true, "gold": true, "collector": "pet", "by": { "gold": "pet" } } },
        "potion": { "hp": { "on": true, "pct": 72 } },
        "party": { "joinMain": true, "mainName": "amberDusk" },
        "mall": { "on": true, "budgetSilk": 500 },
        "macro": { "rotations": { "normal": [{ "id": 19696, "group": 776 }] }, "buffs": [{ "id": 3409, "group": 335 }] } } });
    let file = nix_native::profile::path_for("pebbleMint").unwrap();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, template.to_string()).unwrap();
    nix_native::profile_edit::new_leveler("pebbleMint", "Velmarin").unwrap();
    let p = nix_native::profile::load("Velmarin");
    assert!(p.found && p.leveling.on);
    assert_eq!(p.home_town.as_deref(), Some("CH"));
    assert_eq!(p.hp_pct, Some(72), "the template's potions");
    // Starts at the level 1 spot near Jangan (not at the return point inside the town).
    let jangan = nix_native::town::towns().iter().find(|t| t.key == "CH").unwrap().arrival;
    let center = p.center.unwrap();
    assert!(center.region != 23687 && jangan.dist(&center).is_some_and(|d| d > 0.0 && d < 50_000.0), "{center:?}");
    assert!(!p.party.join_main && !p.mall.on);
    assert!(p.buffs.is_empty() && p.rotations.values().all(|r| r.is_empty()));
    assert!(p.pickup.collector_pet && p.pickup.pet_or_character, "the pet collects once out; the character until then");
    assert!(p.mall.pet && p.mall.budget == 88 && !p.mall.on && p.speed_scroll);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A fresh account: a login with no character yet, saved in the deck without one, and no character
/// anywhere in the deck whose bot settings could be copied. Its first characters are made with the
/// default settings, and its own row enters the first of them.
#[tokio::test]
async fn a_login_without_characters_gets_its_first_ones() {
    let (api, seen) = stand_in(vec![]).await;
    let dir = test_data::own("chargen-first");
    let id = fleet::save_account(&fleet::AccountInput { label: "freshStart".into(), login: "Login9".into(), password: "pw".into(), ..Default::default() }).unwrap();
    let deck = fleet::Fleet::new(&api).unwrap();

    // The dialog: the login signs in and shows four free slots, no error.
    let logins = deck.game_login(&id).await.unwrap();
    assert_eq!((logins[0]["free"].as_u64(), logins[0]["error"].is_null()), (Some(4), true), "{logins}");
    assert!(logins[0]["characters"].as_array().unwrap().is_empty());

    // No template: the bot's default settings.
    let r = deck.create_characters(&id, 2, "", 1, 3, "Leveling", "").await.unwrap();
    let made: Vec<String> = r["created"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();
    assert_eq!((made.len(), r["failed"].as_array().map(Vec::len)), (2, Some(0)), "{r}");
    assert_eq!(seen.lock().unwrap().iter().filter(|(p, ..)| p == "/character/create").count(), 2);

    // The account's own row enters the first; one new row for the second, on the same login.
    let rows = fleet::saved_accounts().unwrap();
    assert_eq!(rows.len(), 2);
    let own = rows.iter().find(|a| a.id == id).unwrap();
    assert_eq!((own.label.as_str(), own.character.as_str()), ("freshStart", made[0].as_str()));
    let other = rows.iter().find(|a| a.id != id).unwrap();
    assert_eq!((other.character.as_str(), other.group.as_str()), (made[1].as_str(), "Leveling"));
    assert_eq!(fleet::logins_of(&rows).len(), 1);

    for n in &made {
        let p = nix_native::profile::load(n);
        assert!(p.found && p.leveling.on, "{n}: bot settings made");
        assert_eq!(p.home_town.as_deref(), Some("CH"));
        assert!(p.center.is_some() && !p.party.join_main && !p.mall.on && p.mall.pet && p.speed_scroll);
        // Normal, champion and party monsters; not every class, and not party monsters only.
        let on = |c: &str| p.classes.get(c) == Some(&true);
        assert!(on("normal") && on("champion") && on("party") && !on("giant") && !on("unique") && !on("titan"), "{:?}", p.classes);
        // Gold, equipment and elixirs picked up (by the pet once it is out, the character until then).
        let kind = |c: &str| p.pickup.kinds.get(c) == Some(&true);
        assert!(p.pickup.enabled && kind("gold") && kind("equipment") && kind("elixirs") && !kind("others"), "{:?}", p.pickup);
        assert!(p.pickup.collector_pet && p.pickup.pet_or_character);
    }

    // A named template that does not exist is still refused, before anything is created.
    let creates = seen.lock().unwrap().len();
    assert!(deck.create_characters(&id, 1, "", 1, 3, "", "no-such-row").await.is_err());
    assert_eq!(seen.lock().unwrap().len(), creates);
    drop(deck);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A login with characters the deck has no row for: they are added as rows in one step (no
/// retyping), a row with no character saved enters one of them, and names the login lacks are refused.
#[tokio::test]
async fn a_logins_other_characters_are_added_in_one_step() {
    let (api, seen) = stand_in(vec!["Alpha", "Bravo", "Charlie"]).await;
    let dir = test_data::own("chargen-add-existing");
    // Saved as leonor did: the login once, no character named.
    let id = fleet::save_account(&fleet::AccountInput { label: "main".into(), login: "Login7".into(), password: "pw".into(), group: "One".into(), ..Default::default() }).unwrap();
    let deck = fleet::Fleet::new(&api).unwrap();

    let logins = deck.game_login(&id).await.unwrap();
    let not_in_deck: Vec<&str> = logins[0]["characters"].as_array().unwrap().iter().filter(|c| c["inDeck"] == false).map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(not_in_deck, ["Alpha", "Bravo", "Charlie"]);

    // A name the login lacks: refused, nothing added.
    assert!(deck.add_login_characters(&id, &["Zulu".into()], "Leveling").await.is_err());
    assert_eq!(fleet::saved_accounts().unwrap().len(), 1);

    // Two of them, one in another case and one twice: the account's own row enters the first.
    let added = deck.add_login_characters(&id, &["alpha".into(), "Charlie".into(), "Charlie".into()], "Leveling").await.unwrap();
    assert_eq!(added, ["Alpha", "Charlie"]);
    let rows = fleet::saved_accounts().unwrap();
    assert_eq!(rows.len(), 2, "the own row took one, one new row");
    let own = rows.iter().find(|a| a.id == id).unwrap();
    assert_eq!((own.character.as_str(), own.group.as_str()), ("Alpha", "One"));
    let other = rows.iter().find(|a| a.id != id).unwrap();
    assert_eq!((other.character.as_str(), other.label.as_str(), other.group.as_str()), ("Charlie", "Charlie", "Leveling"));
    assert_eq!(fleet::logins_of(&rows).len(), 1, "same login, not a second one");

    // Again: the ones in the deck are left out; Bravo is added.
    assert_eq!(deck.add_login_characters(&id, &["Alpha".into(), "Bravo".into()], "Leveling").await.unwrap(), ["Bravo"]);
    assert_eq!(fleet::saved_accounts().unwrap().len(), 3);
    let logins = deck.game_login(&id).await.unwrap();
    assert!(logins[0]["characters"].as_array().unwrap().iter().all(|c| c["inDeck"] == true), "{logins}");
    assert!(seen.lock().unwrap().iter().all(|(p, ..)| p != "/character/create"), "nothing created");
    drop(deck);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The deck's drag: the rows in the new order (the start order of Start all), the dragged one in
/// its new group; a list that does not name every row once is refused and changes nothing.
#[test]
fn rows_are_reordered_and_the_dragged_one_changes_group() {
    let dir = test_data::own("reorder");
    let add = |label: &str, group: &str| fleet::save_account(&fleet::AccountInput { label: label.into(), login: format!("L-{label}"), password: "pw".into(), group: group.into(), character: label.into(), ..Default::default() }).unwrap();
    let (a, b, c) = (add("Wiz", "EU"), add("Buffer", "EU"), add("Solo", ""));
    let order = || fleet::saved_accounts().unwrap().into_iter().map(|r| (r.label, r.group)).collect::<Vec<_>>();
    // The buffer before the wizard; the lone character into the party's group, last.
    fleet::reorder(&[b.clone(), a.clone(), c.clone()], &b, "EU").unwrap();
    fleet::reorder(&[b.clone(), a.clone(), c.clone()], &c, "EU").unwrap();
    assert_eq!(order(), [("Buffer".into(), "EU".into()), ("Wiz".into(), "EU".into()), ("Solo".into(), "EU".into())]);
    // Missing, unknown or doubled rows: refused.
    assert!(fleet::reorder(&[b.clone(), a.clone()], &a, "EU").is_err());
    assert!(fleet::reorder(&[b.clone(), a.clone(), "nope".into()], &a, "EU").is_err());
    assert!(fleet::reorder(&[b.clone(), b.clone(), a.clone()], &a, "EU").is_err());
    assert_eq!(order()[0].0, "Buffer");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The entered character is reported once the session has picked it: the only one on the login, or
/// the one named like the label. The session is cut once reported (it has no world to enter here).
async fn entered_by(api: &str, label: &str) -> String {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mut l = login(api, "pw");
    l.label = label.into();
    l.on_entered = Some(Arc::new(move |name| {
        let _ = tx.send(name.to_string());
    }));
    let task = tokio::spawn(nix_native::client::run(l, Default::default(), reqwest::Client::new()));
    let name = tokio::time::timeout(std::time::Duration::from_secs(100), rx.recv()).await.expect("on_entered was not called").unwrap();
    task.abort();
    name
}

#[tokio::test]
async fn the_session_reports_the_character_it_entered() {
    let _dir = test_data::own("entered-session");
    let (api, _seen) = stand_in(vec!["loneHero"]).await;
    assert_eq!(entered_by(&api, "Row One").await, "loneHero", "the login's only character");
    let (api, _seen) = stand_in(vec!["otherHero", "rowTwoHero"]).await;
    assert_eq!(entered_by(&api, "rowtwohero").await, "rowTwoHero", "the one named like the label, as the game spells it");
}

#[tokio::test]
async fn start_saves_the_entered_character_only_on_an_unnamed_row() {
    let dir = test_data::own("entered-start");
    let (api, seen) = stand_in(vec!["loneHero"]).await;
    let row = |label: &str, character: &str| fleet::AccountInput { label: label.into(), character: character.into(), login: "me".into(), password: "pw".into(), ..Default::default() };
    let blank = fleet::save_account(&row("Row One", "")).unwrap();
    let named = fleet::save_account(&row("Row Two", "SavedName")).unwrap();
    let character = |id: &str| fleet::saved_accounts().unwrap().into_iter().find(|a| a.id == id).unwrap().character;
    let wait = |what: &'static str, mut done: Box<dyn FnMut() -> bool>| async move {
        for _ in 0..1000 {
            if done() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("timed out waiting for {what}");
    };

    let deck = fleet::Fleet::new(&api).unwrap();
    deck.start(&blank, false).unwrap();
    wait("the unnamed row to save its character", Box::new({
        let blank = blank.clone();
        move || fleet::saved_accounts().unwrap().into_iter().any(|a| a.id == blank && a.character == "loneHero")
    }))
    .await;
    assert!(dir.join("accounts.json").exists(), "saved in the test's own data folder");
    deck.stop(&blank);

    // A row that names a character keeps it, even when it enters another one.
    deck.start(&named, false).unwrap();
    wait("the second session to list the roster", Box::new(move || {
        seen.lock().unwrap().iter().filter(|(p, ..)| p == "/character/list").count() >= 2
    }))
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(character(&named), "SavedName");
    assert_eq!(character(&blank), "loneHero");
    deck.stop(&named);
}
