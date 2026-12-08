//! The bug report (bugreport.rs): what it says, and what it never carries, with every secret the
//! deck keeps set. All files in a folder of the test's own.
#![recursion_limit = "256"] // the hand-made snapshot below is one large json! literal

use nix_native::{alerts, bugreport, fleet, server};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[path = "common/test_data.rs"]
mod test_data;

/// Never in a report, though each is saved somewhere the report could have read it.
const SECRETS: [&str; 9] = [
    "secretlogin@example.test", // a game login
    "Pw-Unique-7731",           // its password
    "my.login.label",           // an account label (often the login)
    "SECRETHOOK",               // the player's alert webhook
    "secret-host.example.test", // their server
    "sshuser",                  // its SSH user
    "id_secret",                // its key file
    "my secret plan",           // a PM from another player
    "hello team",               // party chat the player sent
];

fn env() -> bugreport::Env {
    bugreport::Env {
        version: "9.9.9".into(),
        os: "linux",
        arch: "x86_64",
        release: false,
        update_check: true,
        update_auto: false,
        server_configured: true,
        home: Some("/home/testuser".into()),
    }
}

#[test]
fn a_report_says_what_matters_and_carries_no_secrets() {
    let dir = test_data::own("bugreport");
    let account = |label: &str, character: &str, login: &str| fleet::AccountInput {
        label: label.into(),
        character: character.into(),
        server: "Opensro".into(),
        group: "Farm".into(),
        login: login.into(),
        password: "Pw-Unique-7731".into(),
        ..Default::default()
    };
    fleet::save_account(&account("my.login.label", "Kestrel", "secretlogin@example.test")).unwrap();
    fleet::save_account(&account("Wren login", "Wren", "other@example.test")).unwrap();
    // Kestrel has settings; Wren none (Buffy's case).
    let profile = nix_native::profile::path_for("Kestrel").unwrap();
    std::fs::create_dir_all(profile.parent().unwrap()).unwrap();
    std::fs::write(&profile, json!({ "character": "Kestrel", "profile": { "hunt": { "radius": 250 } } }).to_string()).unwrap();
    alerts::save(&alerts::Settings { webhook: Some("https://discord.com/api/webhooks/1/SECRETHOOK".into()), ..Default::default() }).unwrap();
    let key = dir.join("keys").join("id_secret");
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, "not a real key").unwrap();
    server::save(&server::Settings { host: "secret-host.example.test".into(), user: "sshuser".into(), key: key.display().to_string(), ..Default::default() }).unwrap();

    // Logs: Kestrel's today (many traces, chat among the events), Wren's only yesterday.
    let logs = dir.join("logs");
    let mut kestrel = String::from("10:00:00.000 S session start\n");
    for i in 0..60 {
        kestrel += &format!("10:00:{:02}.000 T vitals {i}\n", i % 60);
    }
    kestrel += "10:01:00.000 E PM from Rival: my secret plan\n";
    kestrel += "10:01:01.000 E sent Party: hello team\n";
    kestrel += "10:01:02.000 E sent to town: bag full\n";
    kestrel += "10:01:03.000 S settings read from /home/testuser/.local/share/nixdeck\n";
    kestrel += "10:01:04.000 E walked to the spot\n";
    std::fs::create_dir_all(logs.join("2026-12-08")).unwrap();
    std::fs::write(logs.join("2026-12-08").join("Kestrel.log"), kestrel).unwrap();
    std::fs::create_dir_all(logs.join("2026-12-07")).unwrap();
    std::fs::write(logs.join("2026-12-07").join("Wren.log"), "23:59:00.000 E died\n").unwrap();

    let deck = fleet::Fleet::new("https://example.invalid").unwrap();
    let report = deck.bug_report_in(&logs, "2026-12-08", "2026-12-07", &env());

    assert!(report.starts_with("nixbot 9.9.9 · linux x86_64 · built from source\n"), "{report}");
    assert!(report.contains("own server set up: yes"), "{report}");
    assert!(report.contains("- Kestrel: settings: yes · stopped"), "{report}");
    assert!(report.contains("- Wren: settings: NONE · stopped"), "{report}");
    assert!(report.contains(r#""radius":250"#), "Kestrel's settings: {report}");
    assert!(report.contains("settings: none (No settings for Wren yet"), "{report}");
    assert!(report.contains("log (2026-12-07):\n23:59:00.000 E died"), "Wren's log of yesterday: {report}");
    // Events and notes kept, chat left out, traces cut to the last 40, the home folder as "~".
    assert!(report.contains("E sent to town: bag full"), "not chat: {report}");
    assert!(report.contains("E walked to the spot"));
    assert!(report.contains("settings read from ~/.local/share/nixdeck"), "{report}");
    assert_eq!(report.matches(" T vitals ").count(), 40);
    assert!(report.contains("T vitals 59") && !report.contains("T vitals 19\n"), "the last 40: {report}");

    for s in SECRETS {
        assert!(!report.contains(s), "{s} is in the report:\n{report}");
    }
    assert!(!report.contains("/home/testuser"), "{report}");
    // And the secrets were really there to be found.
    let saved: String = ["accounts.json", "alerts.json", "settings.json", "server.json"]
        .iter()
        .filter_map(|f| std::fs::read_to_string(dir.join(f)).ok())
        .collect();
    assert!(saved.contains("my.login.label"), "{saved}");
}

#[test]
fn a_long_log_is_cut_to_whole_lines() {
    let dir = test_data::own("bugreport-cut");
    std::fs::create_dir_all(dir.join("d")).unwrap();
    // Names and events in other scripts: cutting must never split a character.
    let text: String = (0..500).map(|i| format!("10:00:00.000 E 戦った {i} Kämpfer\n")).collect();
    std::fs::write(dir.join("d").join(format!("{}.log", nix_native::logfile::safe_name("Rätsel"))), text).unwrap();
    let (day, tail) = bugreport::log_tail(&dir, "Rätsel", "d", "x", 2000).unwrap();
    assert_eq!(day, "d");
    assert!(tail.len() <= 2000 + 64, "{}", tail.len());
    assert!(tail.starts_with("(… "), "{tail}");
    assert!(tail.ends_with("戦った 499 Kämpfer"), "{tail}");
    assert!(tail.lines().skip(1).all(|l| l.starts_with("10:00:00.000 E ")), "{tail}");
}

/// What goes to NIX Cloud: the report as shown, with the description cut to what NIX Cloud takes.
#[tokio::test]
async fn sending_posts_the_report_as_shown() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/bugreport", listener.local_addr().unwrap());
    let got = tokio::spawn(async move {
        let mut bodies = vec![];
        for (status, body) in [("200 OK", r#"{"ok":true}"#), ("429 Too Many Requests", r#"{"error":"Too many reports."}"#)] {
            let answer = format!("{status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![];
            let mut chunk = [0u8; 65536];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&buf);
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len: usize = text[..head_end].lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").map(|v| v.trim().parse().unwrap())).unwrap_or(0);
                    if buf.len() >= head_end + 4 + len {
                        bodies.push(serde_json::from_slice::<Value>(&buf[head_end + 4..head_end + 4 + len]).unwrap());
                        break;
                    }
                }
            }
            s.write_all(format!("HTTP/1.1 {answer}").as_bytes()).await.unwrap();
        }
        bodies
    });
    let report = "nixbot 9.9.9 · linux x86_64\n- Kestrel: settings: yes";
    bugreport::send(&url, report, &format!("  my bots stand still {}", "x".repeat(3000)), &env()).await.unwrap();
    let err = bugreport::send(&url, report, "again", &env()).await.unwrap_err();
    assert_eq!(format!("{err}"), "Too many reports.");
    let bodies = got.await.unwrap();
    assert_eq!(bodies[0]["report"], report);
    assert_eq!((bodies[0]["version"].as_str(), bodies[0]["os"].as_str()), (Some("9.9.9"), Some("linux x86_64")));
    let d = bodies[0]["description"].as_str().unwrap();
    assert!(d.starts_with("my bots stand still x") && d.chars().count() == bugreport::MAX_DESCRIPTION, "{}", d.len());
}

/// A running character as the snapshot has it: its live state, party and events are in the report,
/// chat and everything else the row carries are not.
#[test]
fn a_running_character_is_reported_field_by_field() {
    let dir = test_data::own("bugreport-live");
    let snapshot = json!({
        "secretStorage": "Windows (DPAPI)", "inWorld": 1, "memory": { "workingSetMB": 40 },
        "accounts": [
            {
                "id": "a1", "label": "my.login.label", "group": "Farm", "character": "Kestrel", "server": "Opensro", "hasLogin": true,
                "running": true, "phase": "world", "error": null, "pingMs": 80, "uptimeS": 600, "deaths": 2, "reconnects": 1,
                "chatUnread": 3, "bagItems": 17, "entities": { "player": 4 },
                "me": { "gid": 99, "name": "Kestrel", "level": 41, "exp": 5, "gold": 1000, "sp": 3, "hp": "500/900", "mp": "10/400", "dead": false, "region": 24997, "x": 1.0, "y": 2.0, "z": 3.0 },
                "party": { "inParty": true, "leader": "Hawk", "lead": false, "size": 8, "cap": 8, "itemShare": true, "down": 0, "status": "in Hawk's party", "raising": "",
                           "members": [{ "name": "Hawk", "level": 45, "hp": 10, "mp": 9, "leader": true }, { "name": "Kestrel", "level": 41, "hp": 7, "mp": 1, "leader": false }] },
                "bot": { "status": "hunting", "center": [24997, 1, 2], "radius": 300, "lastEventAgeS": 4,
                         "events": ["590s killed a Bandit", "595s PM from Rival: my secret plan", "596s sent Party: hello team", "598s walked to the spot"] },
            },
            { "id": "a2", "label": "Wren login", "group": "Farm", "character": "Wren", "server": "Opensro", "hasLogin": true, "running": false, "phase": "", "remote": "secret-host.example.test" },
        ],
    });
    let settings = |_: &str| -> anyhow::Result<Value> { Ok(json!({ "hunt": { "radius": 300 }, "party": { "joinMain": true, "mainName": "Hawk" } })) };
    let report = bugreport::build(&snapshot, &settings, &dir, "2026-12-08", "2026-12-07", &env());

    assert!(report.contains("- Kestrel: settings: yes · world hunting · lv 41 · party 8/8 · deaths 2 · reconnects 1"), "{report}");
    assert!(report.contains("- Wren: settings: ? (runs on the player's server) · on the player's server"), "{report}");
    assert!(report.contains(r#""events":["590s killed a Bandit","598s walked to the spot"]"#), "{report}");
    assert!(report.contains(r#""members":[{"leader":true,"level":45,"name":"Hawk"}"#), "{report}");
    assert!(report.contains(r#""hp":"500/900""#) && report.contains(r#""region":24997"#), "{report}");
    for s in SECRETS.iter().chain(&["Wren login", "chatUnread", "bagItems", "\"gid\""]) {
        assert!(!report.contains(s), "{s} is in the report:\n{report}");
    }
}

/// However many characters, the report stays within what NIX Cloud takes.
#[test]
fn many_busy_characters_stay_within_the_size() {
    let dir = test_data::own("bugreport-many");
    let day = dir.join("2026-12-08");
    std::fs::create_dir_all(&day).unwrap();
    let big_settings = json!({ "hunt": { "radius": 300 }, "buffs": (0..200).map(|i| json!({ "id": i, "name": format!("Buff number {i} with a long name") })).collect::<Vec<_>>() });
    let accounts: Vec<Value> = (0..60)
        .map(|i| {
            let name = format!("Char{i}");
            let log: String = (0..400).map(|n| format!("10:00:00.000 E event {n} of {name}, a line of some length to fill the log\n")).collect();
            std::fs::write(day.join(format!("{name}.log")), log).unwrap();
            json!({ "id": name, "character": name, "running": true, "phase": "world", "bot": { "status": "hunting", "events": (0..30).map(|n| format!("{n}s killed a monster")).collect::<Vec<_>>() } })
        })
        .collect();
    let snapshot = json!({ "accounts": accounts });
    let report = bugreport::build(&snapshot, &|_| Ok(big_settings.clone()), &dir, "2026-12-08", "2026-12-07", &env());
    assert!(report.len() <= bugreport::MAX_BYTES, "{} bytes", report.len());
    assert!(report.contains("- Char59: settings: yes"), "every character is in the summary");
    assert!(report.contains("event 399 of Char0"), "each log keeps its newest lines");
}
