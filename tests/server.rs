//! The player's server (src/server.rs): settings checks, quoting and the ssh command lines. No
//! test runs ssh or contacts a host; the settings file goes to a temporary data folder.

use nix_native::server::{self, Settings};
use serde_json::{json, Value};

fn settings(host: &str, folder: &str) -> Settings {
    Settings { host: host.into(), folder: folder.into(), ..Settings::default() }
}

#[test]
fn shell_quoting() {
    assert_eq!(server::sh_quote("abc"), "'abc'");
    assert_eq!(server::sh_quote("it's"), r"'it'\''s'");
    assert_eq!(server::sh_quote("$(rm -rf ~); `x`"), "'$(rm -rf ~); `x`'");
    assert_eq!(server::sh_quote(""), "''");
}

#[test]
fn remote_folders() {
    assert_eq!(server::remote_dir("~/nixbot").unwrap(), "'nixbot'");
    assert_eq!(server::remote_dir("~/bots/nix-1.0/").unwrap(), "'bots/nix-1.0'");
    assert_eq!(server::remote_dir("~").unwrap(), ".");
    assert_eq!(server::remote_dir("/opt/nixbot").unwrap(), "'/opt/nixbot'");
    assert_eq!(server::remote_dir("~/").unwrap(), ".", "~/ is the home");
    for bad in ["", "nixbot", "/", "~/../etc", "/opt/../root", "~/a b", "~/a;rm", "~/$(id)", "~/a'b", "~user/x", "~/x/~", "/opt/nix\nbot", "C:\\nix"] {
        assert!(server::remote_dir(bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn settings_checks() {
    assert!(settings("my-vps.example.test", "~/nixbot").checked().is_ok());
    assert!(settings("192.0.2.10", "~/nixbot").checked().is_ok());
    assert!(settings("2001:db8::1", "/srv/nix").checked().is_ok());
    let trimmed = Settings { host: "  vps-a  ".into(), user: " deploy ".into(), ..Settings::default() }.checked().unwrap();
    assert_eq!((trimmed.host.as_str(), trimmed.user.as_str()), ("vps-a", "deploy"));
    for host in ["", "-oProxyCommand=x", "user@host", "host name", "host;id", ".hidden", "h\nx"] {
        assert!(settings(host, "~/nixbot").checked().is_err(), "host {host:?} must be refused");
    }
    for user in ["-l", "a b", "root;id", "1abc", "x$y"] {
        let s = Settings { user: user.into(), ..settings("vps", "~/nixbot") };
        assert!(s.checked().is_err(), "user {user:?} must be refused");
    }
    let key = Settings { key: "-oProxyCommand=x".into(), ..settings("vps", "~/nixbot") };
    assert!(key.checked().is_err());
    let missing = Settings { key: "no-such-key-file.test".into(), ..settings("vps", "~/nixbot") };
    assert!(missing.checked().unwrap_err().to_string().contains("not a file"));
    let low = Settings { port: 80, ..settings("vps", "~/nixbot") };
    assert!(low.checked().is_err());
    assert!(!Settings::default().configured());
}

#[test]
fn ssh_command_lines() {
    let s = Settings { user: "deploy".into(), ..settings("vps-a", "~/nixbot") };
    let a = server::ssh_args(&s, "echo hi");
    let joined = a.join(" ");
    assert!(joined.contains("-o BatchMode=yes") && joined.contains("-o StrictHostKeyChecking=accept-new") && joined.contains("ConnectTimeout="), "{joined}");
    assert!(!a.iter().any(|x| x == "-i"), "no key option without a key file: {joined}");
    let host_at = a.iter().position(|x| x == "vps-a").unwrap();
    assert_eq!(a[host_at - 2..host_at], ["-l".to_string(), "deploy".to_string()]);
    assert_eq!(a.last().unwrap(), "echo hi", "the remote command is one argument after the host");
    assert_eq!(host_at, a.len() - 2);

    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data");
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join(format!("key-{}", std::process::id()));
    std::fs::write(&key, "not a real key").unwrap();
    let k = Settings { key: key.to_string_lossy().into(), ..settings("vps-a", "~/nixbot") };
    let a = server::ssh_args(&k.checked().unwrap(), "true");
    let i = a.iter().position(|x| x == "-i").unwrap();
    assert_eq!(a[i + 1], key.to_string_lossy());
    assert!(a.join(" ").contains("IdentitiesOnly=yes"));
    let _ = std::fs::remove_file(&key);

    // The API call: paths only, quoted; never a body, token or login on the command line.
    let c = server::call_command(&s, "POST", "/api/accounts").unwrap();
    assert_eq!(c, "'nixbot'/nix-fleet call POST /api/accounts --data 'nixbot'/data");
    let abs = server::call_command(&settings("vps", "/opt/nix-bot"), "GET", "/api/status").unwrap();
    assert_eq!(abs, "'/opt/nix-bot'/nix-fleet call GET /api/status --data '/opt/nix-bot'/data");
    assert!(server::call_command(&s, "DELETE", "/api/accounts").is_err());
    assert!(server::call_command(&s, "GET", "/api/x;id").is_err());
    assert!(server::call_command(&s, "GET", "/etc/passwd").is_err());
    // A query (the selected character's detail) makes the path one quoted word.
    let q = server::call_command(&s, "GET", "/api/status?detail=aaaaaaaaaaaa&chat=1").unwrap();
    assert_eq!(q, "'nixbot'/nix-fleet call GET '/api/status?detail=aaaaaaaaaaaa&chat=1' --data 'nixbot'/data");
    for bad in ["/api/status?detail=a;id", "/api/status?x='y'", "/api/status?a b", "/api/status?", "/api/x?y/z", "/api/status?$(id)"] {
        assert!(server::call_command(&s, "GET", bad).is_err(), "{bad:?} must be refused");
    }

    let t = server::test_command(&s).unwrap();
    assert!(t.starts_with("echo nixbot-ok") && t.contains("'nixbot'/nix-fleet version") && t.contains(server::SERVICE), "{t}");
}

#[test]
fn setup_script() {
    let s = Settings { port: 9123, ..settings("vps", "~/nixbot") };
    let v = server::setup_script(&s, Some("1.2.3")).unwrap();
    assert!(v.contains("BASE='https://github.com/nixxane/nixbot/releases/download/v1.2.3'"), "the app's own version");
    assert!(v.contains("mkdir -p 'nixbot'/data") && v.contains("D=$(cd 'nixbot' && pwd)"));
    assert!(v.contains("chmod 700 \"$D/data\"") && v.contains("chmod 600 \"$D/data/accounts.json\""), "a private data folder");
    assert!(v.contains("sha256sum") && v.contains("SHA256SUMS") && v.contains("not used"), "checked against SHA256SUMS");
    assert!(v.contains("--web 127.0.0.1:9123"), "the control page on the server's loopback only");
    assert!(v.contains("systemctl --user") && v.contains("/etc/systemd/system/nixbot-fleet.service") && v.contains("enable-linger"));
    assert!(v.contains("Restart=always") && v.contains("restart nixbot-fleet.service"), "run again: update and restart");
    assert!(!v.contains('@'), "every placeholder is filled");
    let latest = server::setup_script(&s, None).unwrap();
    assert!(latest.contains("/releases/latest/download'"));
    assert!(server::setup_script(&s, Some("1.0;id")).is_err());
    assert!(server::SCRIPT_COMMAND.starts_with("sh -c \"$(cat)\""), "the script is read whole before it runs");
}

#[test]
fn settings_file() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("server-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: the only test in this binary that reads or sets the environment.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &dir) };
    assert!(!server::load().configured(), "off until a host is set");
    let saved = server::save(&Settings { host: " vps-a ".into(), ..Settings::default() }).unwrap();
    assert_eq!(saved.host, "vps-a");
    assert_eq!(server::load(), saved);
    assert!(dir.join("server.json").exists());
    assert!(server::save(&settings("bad host", "~/nixbot")).is_err());
    assert_eq!(server::load().host, "vps-a", "a refused save changes nothing");
    // The answers about a server's settings differences: remembered per host, kept by a save of the window.
    assert_eq!(server::reviewed("vps-a"), None);
    server::remember("vps-a", "00aa", "keep").unwrap();
    server::remember("vps-b", "11bb", "send").unwrap();
    assert_eq!(server::load(), saved, "the window's settings are untouched");
    server::save(&Settings { user: "deploy".into(), ..saved.clone() }).unwrap();
    assert_eq!(server::load().user, "deploy");
    assert_eq!(server::reviewed("vps-a"), Some(server::Reviewed { fingerprint: "00aa".into(), choice: "keep".into() }));
    assert_eq!(server::reviewed("vps-b").unwrap().choice, "send");
    let off = server::save(&settings("", "~/nixbot")).unwrap();
    assert!(!off.configured() && !server::load().configured());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A snapshot as this deck's core makes it: a character running here, two moved to the server
/// "vps-a" (one still holding its last local session), one listed for another host.
fn deck_snapshot() -> Value {
    json!({ "inWorld": 1, "accounts": [
        { "id": "local1", "label": "CharL", "running": true, "phase": "world", "me": { "name": "CharL", "level": 30 }, "stats": { "ms": 1 } },
        { "id": "away1", "label": "CharA", "character": "CharA", "running": false, "phase": "stopped", "remote": "vps-a",
          "me": { "name": "CharA", "level": 10, "hp": "1/100" }, "bot": { "status": "old", "events": ["1s old"] }, "stats": { "kills": 1 }, "error": "old error" },
        { "id": "away2", "label": "CharB", "running": false, "phase": "", "remote": "vps-a" },
        { "id": "other", "label": "CharC", "running": false, "phase": "", "remote": "vps-b" },
    ]})
}

#[test]
fn server_rows_shown_as_local_ones() {
    // nix-fleet with views: CharA hunts there and is the selected one (its detail came too).
    let status = json!({ "accounts": [
        { "id": "away1", "phase": "hunting", "goldPerHour": 1200.0, "goldStorage": false, "lastEvent": "50s hunting", "bot": "hunting · target X",
          "view": { "id": "away1", "running": true, "phase": "world",
                    "me": { "name": "CharA", "level": 41, "hp": "800/1000", "mp": "90/300", "dead": false, "region": 23664, "x": 220.0, "z": 950.0, "gold": 5000 },
                    "bot": { "status": "hunting · target X", "center": { "region": 23664, "x": 200.0, "z": 900.0 }, "radius": 600, "lastEventAgeS": 3 },
                    "party": { "inParty": false, "status": "solo" }, "stats": { "ms": 600000, "kills": 40, "gold": 1000 }, "deaths": 2, "pingMs": 120, "chatUnread": 1, "error": null } },
        { "id": "away2", "phase": "failed", "error": "login refused", "view": { "id": "away2", "running": false, "phase": "failed", "error": "login refused" } },
        { "id": "other", "phase": "hunting", "view": { "id": "other", "running": true, "phase": "world", "me": { "name": "CharC" } } },
    ]});
    let detail = json!({ "id": "away1", "inventory": { "items": [] },
        "row": { "id": "away1", "running": true, "phase": "world", "monsters": [[23664, 300, 1000, 0]], "bot": { "status": "hunting · target X", "center": { "region": 23664, "x": 200.0, "z": 900.0 }, "radius": 600, "events": ["40s walked to the spot", "50s hunting"] } } });
    let mut snap = deck_snapshot();
    server::merge_status(&mut snap, "vps-a", &status, &detail, false);
    let rows = snap["accounts"].as_array().unwrap();
    assert_eq!(rows[0]["me"]["level"], 30, "a character running here is left alone");
    assert!(rows[0].get("vps").is_none());
    let a = &rows[1];
    assert_eq!((a["running"].as_bool(), a["phase"].as_str()), (Some(false), Some("stopped")), "never running here: no local action reaches it");
    assert_eq!(a["me"]["mp"], "90/300");
    assert_eq!((a["me"]["x"].as_f64(), a["bot"]["radius"].as_i64()), (Some(220.0), Some(600)), "map position and hunt circle");
    assert_eq!(a["bot"]["events"], json!(["40s walked to the spot", "50s hunting"]), "the detail's events");
    assert_eq!(a["monsters"][0][3], 0);
    assert_eq!((a["stats"]["kills"].as_i64(), a["deaths"].as_i64(), a["pingMs"].as_i64(), a["chatUnread"].as_i64()), (Some(40), Some(2), Some(120), Some(1)));
    assert!(a.get("error").is_none(), "the last local session's error is gone: {a}");
    assert_eq!(a["vps"], json!({ "phase": "hunting", "goldPerHour": 1200.0, "goldStorage": false, "lastEvent": "50s hunting", "lastEventAgeS": null, "running": true, "inWorld": true, "detail": true, "full": true, "stale": false }));
    let b = &rows[2];
    assert_eq!((b["error"].as_str(), b["vps"]["running"].as_bool(), b["vps"]["inWorld"].as_bool()), (Some("login refused"), Some(false), Some(false)));
    assert!(b.get("me").is_none());
    assert!(rows[3].get("vps").is_none() && rows[3].get("me").is_none(), "a row listed for another host is left alone");

    // Without the detail (another character selected): the view only, no events or monsters.
    let mut snap = deck_snapshot();
    server::merge_status(&mut snap, "vps-a", &status, &json!(null), false);
    let a = &snap["accounts"][1];
    assert!(a["bot"].get("events").is_none() && a.get("monsters").is_none(), "{a}");
    assert_eq!(a["vps"]["detail"], false);

    // An old answer (the server stopped answering): still shown, but stale and not live.
    let mut snap = deck_snapshot();
    server::merge_status(&mut snap, "vps-a", &status, &detail, true);
    let a = &snap["accounts"][1];
    assert_eq!(a["me"]["hp"], "800/1000", "the last values stay visible");
    assert_eq!((a["vps"]["stale"].as_bool(), a["vps"]["running"].as_bool(), a["vps"]["inWorld"].as_bool()), (Some(true), Some(false), Some(false)), "{a}");

    // No answer yet: nothing of the last local session shows as the server's.
    let mut snap = deck_snapshot();
    server::merge_status(&mut snap, "vps-a", &json!(null), &json!(null), false);
    let a = &snap["accounts"][1];
    assert!(a.get("me").is_none() && a.get("bot").is_none() && a.get("stats").is_none() && a.get("vps").is_none(), "{a}");
    assert_eq!(a["remote"], "vps-a");
}

#[test]
fn server_rows_from_an_older_nix_fleet() {
    // 0.1.0 sends no view: what its status row has, in the snapshot's shape.
    let status = json!({ "accounts": [
        { "id": "away1", "character": "CharA", "phase": "hunting", "level": 41, "gold": 5000, "hp": "800/1000", "region": 23664, "bot": "hunting · target X",
          "lastEvent": "50s hunting", "lastEventAgeS": 4, "stats": { "kills": 40 }, "deaths": 2, "pingMs": 120, "uptimeS": 60, "reconnects": 0, "error": null, "goldPerHour": null },
        { "id": "away2", "character": "CharB", "phase": "waiting to start", "level": null, "bot": "", "lastEvent": null, "stats": null, "error": null },
    ]});
    let mut snap = deck_snapshot();
    server::merge_status(&mut snap, "vps-a", &status, &json!({ "id": "away1" }), false);
    let a = &snap["accounts"][1];
    assert_eq!((a["me"]["level"].as_i64(), a["me"]["hp"].as_str(), a["bot"]["status"].as_str()), (Some(41), Some("800/1000"), Some("hunting · target X")));
    assert_eq!(a["bot"]["events"], json!(["50s hunting"]));
    assert_eq!(a["stats"]["kills"], 40);
    assert!(a["me"].get("mp").is_none() && a["me"].get("x").is_none(), "no MP or position from an older server");
    assert_eq!((a["vps"]["running"].as_bool(), a["vps"]["inWorld"].as_bool(), a["vps"]["full"].as_bool(), a["vps"]["detail"].as_bool()), (Some(true), Some(true), Some(false), Some(false)));
    let b = &snap["accounts"][2];
    assert!(b.get("me").is_none() && b.get("stats").is_none(), "{b}");
    assert_eq!(b["vps"]["running"], false);
}

#[test]
fn storage_tab_with_server_characters() {
    let local = json!({
        "rows": [{ "character": "CharL", "where": "Bag", "name": "Potion" }, { "character": "CharA", "where": "Storage", "name": "Old copy" }],
        "characters": [{ "character": "CharL" }, { "character": "CharA", "storageUsed": 1 }],
    });
    let server = json!({
        "rows": [{ "character": "CharA", "where": "Storage", "name": "Blade" }, { "character": "CharA", "where": "Pet", "name": "Glove" }, { "character": "Stranger", "where": "Bag", "name": "X" }],
        "characters": [{ "character": "CharA", "storageUsed": 2 }, { "character": "Stranger" }],
    });
    let m = server::merge_stock(&local, &server, &["CharA".to_string()], "vps-a");
    let rows: Vec<(&str, &str, Option<&str>)> = m["rows"].as_array().unwrap().iter().map(|r| (r["character"].as_str().unwrap(), r["name"].as_str().unwrap(), r["remote"].as_str())).collect();
    assert_eq!(rows, [("CharL", "Potion", None), ("CharA", "Blade", Some("vps-a")), ("CharA", "Glove", Some("vps-a"))]);
    let chars: Vec<(&str, Value)> = m["characters"].as_array().unwrap().iter().map(|c| (c["character"].as_str().unwrap(), c["storageUsed"].clone())).collect();
    assert_eq!(chars, [("CharL", json!(null)), ("CharA", json!(2))]);
}

fn output(code: Option<i32>, stderr: &str) -> server::Output {
    server::Output { ok: false, code, stdout: String::new(), stderr: stderr.into() }
}

#[test]
fn call_failures_in_words() {
    let s = settings("vps-a", "~/nixbot");
    // An older nix-fleet without the call: its own 404, not "not installed".
    let old = server::call_failure(&s, &output(Some(1), "nix-fleet: not found (404)\n"));
    assert_eq!(old, "vps-a: not found (404)");
    // The program itself missing: the shell's 127 (dash and bash word it differently).
    for e in ["sh: 1: 'nixbot'/nix-fleet: not found", "bash: line 1: nixbot/nix-fleet: No such file or directory"] {
        assert!(server::call_failure(&s, &output(Some(127), e)).contains("not installed on vps-a"), "{e}");
    }
    let refused = server::call_failure(&s, &output(Some(1), "nix-fleet: nix-fleet does not answer on 127.0.0.1:7430 (is the service running?)"));
    assert!(refused.starts_with("vps-a: nix-fleet does not answer"), "{refused}");
    assert!(server::call_failure(&s, &output(Some(255), "Permission denied (publickey).")).contains("refused the key"));
}

/// The server's status (`/api/status?view=1`) as the deck compares it: its gold storage
/// settings, its alert settings (without the webhook) and its characters.
fn server_status(gold: Value, alerts: &Value, rows: Value) -> Value {
    json!({ "goldStorage": { "on": gold["storage"] != "", "settings": gold }, "alertSettings": server::alert_view(alerts), "accounts": rows })
}

const HOOK_A: &str = "https://discord.com/api/webhooks/1/abc";
const HOOK_B: &str = "https://discord.com/api/webhooks/2/def";

fn alerts(webhook: &str, off: Value) -> Value {
    json!({ "webhook": webhook, "off": off, "watchdogOn": true, "watchdogMinutes": 10, "watchdogAction": 0 })
}

/// Gold storage: what differs, in the words the question uses; the dialog's character list and
/// a field only the server has are not differences.
#[test]
fn gold_storage_differences_in_words() {
    let local = json!({ "storage": "Keeper", "trigger": 500_000_000u64, "keep": 1000, "allow": "CharA, CharB", "characters": ["Here"] });
    let same = json!({ "storage": "Keeper", "trigger": 500_000_000u64, "keep": 1000, "allow": "CharA, CharB", "future": 1 });
    assert!(server::gold_changes(&local, &same).is_empty());
    let theirs = json!({ "storage": "CharS", "trigger": 1_000_000_000u64, "keep": 1000, "allow": "" });
    let words: Vec<String> = server::gold_changes(&local, &theirs).into_iter().map(|c| c.words).collect();
    assert_eq!(words, ["storage CharS → Keeper", "trigger 1,000,000,000 → 500,000,000", "allow list any of its characters → CharA, CharB"]);
    let off = json!({ "storage": "", "trigger": 500_000_000u64, "keep": 1000, "allow": "CharA, CharB" });
    assert_eq!(server::gold_changes(&off, &same)[0].words, "storage Keeper → off");
    let mut dropped = same.clone();
    dropped.as_object_mut().unwrap().remove("keep");
    assert_eq!(server::gold_changes(&local, &dropped)[0].words, "kept (not set) → 1,000", "a field the server dropped");
}

/// What "Send mine" sends for gold storage: the server's settings with this deck's over them.
#[test]
fn gold_storage_merged_not_replaced() {
    let local = json!({ "storage": "Keeper", "trigger": 5000, "keep": 1000, "allow": "", "characters": ["Here"], "warning": "x" });
    let theirs = json!({ "storage": "CharS", "trigger": 9000, "keep": 1000, "allow": "CharA", "future": true });
    assert_eq!(server::gold_body(&local, &theirs), json!({ "storage": "Keeper", "trigger": 5000, "keep": 1000, "allow": "", "future": true }));
    assert_eq!(server::gold_body(&local, &Value::Null)["storage"], "Keeper");
}

/// The storage character must be one of the server's characters, else gold storage is not sent.
#[test]
fn storage_character_on_the_server() {
    let rows = json!([{ "id": "a", "label": "bank", "character": "CharS" }, { "id": "b", "label": "LabelOnly", "character": null }]);
    assert!(server::storage_check("chars", "vps-a", &rows, &[]).is_ok(), "the name in any case");
    assert!(server::storage_check("LabelOnly", "vps-a", &rows, &[]).is_ok());
    assert!(server::storage_check("", "vps-a", &rows, &[]).is_ok(), "gold storage off");
    let here = server::storage_check("Keeper", "vps-a", &rows, &["Keeper".into()]).unwrap_err();
    assert!(here.contains("runs on this PC") && here.contains("stays as vps-a has it"), "{here}");
    let nowhere = server::storage_check("Keeper", "vps-a", &rows, &[]).unwrap_err();
    assert!(nowhere.contains("is not one of vps-a's characters"), "{nowhere}");
    assert!(server::storage_check("Keeper", "vps-a", &Value::Null, &[]).is_err());
}

/// Alerts: the webhook is compared by a hash that never carries it; an empty webhook here leaves
/// the server's; kinds only one side knows are left out.
#[test]
fn alert_differences_and_webhook() {
    let a = alerts(HOOK_A, json!([6, 0, 6, 200]));
    let v = server::alert_view(&a);
    assert_eq!(v["off"], json!([0, 6]));
    assert_eq!(v["webhookHash"].as_str().unwrap().len(), 16);
    assert!(!v.to_string().contains("abc"), "{v}");
    assert!(server::alert_changes(&v, &v).is_empty());

    // This deck has no webhook, the server has one: not a difference, never "removed".
    let none = server::alert_view(&alerts("", json!([0, 6])));
    assert!(server::alert_changes(&none, &v).is_empty());
    assert_eq!(server::alert_changes(&v, &none)[0].words, "Discord webhook: none → this deck's");
    let other = server::alert_view(&alerts(HOOK_B, json!([0, 6])));
    assert_eq!(server::alert_changes(&v, &other)[0].words, "Discord webhook: the server's → this deck's");

    // Kinds off, both directions, and the watchdog in words.
    let mut theirs = server::alert_view(&alerts(HOOK_A, json!([6])));
    theirs["watchdogMinutes"] = json!(20);
    theirs["watchdogAction"] = json!(2);
    let words: Vec<String> = server::alert_changes(&v, &theirs).into_iter().map(|c| c.words).collect();
    assert_eq!(words, ["alert \"A character died\" on → off", "watchdog after 20 min → 10 min", "watchdog then restart the account → only tell"]);

    // A newer server: a kind this deck does not have, off there. An older one lacking kind 6.
    let kinds: Vec<u64> = v["kinds"].as_array().unwrap().iter().filter_map(Value::as_u64).collect();
    let mut newer = v.clone();
    newer["kinds"] = json!(kinds.iter().copied().chain([250]).collect::<Vec<_>>());
    newer["off"] = json!([0, 6, 250]);
    assert!(server::alert_changes(&v, &newer).is_empty());
    let mut older = v.clone();
    older["kinds"] = json!(kinds.iter().copied().filter(|k| *k != 6).collect::<Vec<_>>());
    older["off"] = json!([0]);
    assert!(server::alert_changes(&v, &older).is_empty());
}

/// What "Send mine" sends for alerts: only what differs, so the server keeps the rest.
#[test]
fn alert_settings_merged_field_by_field() {
    let mine = alerts(HOOK_A, json!([0, 6]));
    assert_eq!(server::alert_patch(&mine, &server::alert_view(&mine)), json!({}), "nothing differs, nothing sent");
    // The server has another webhook and the watchdog off: those two go, nothing else.
    let mut theirs = server::alert_view(&alerts(HOOK_B, json!([0, 6])));
    theirs["watchdogOn"] = json!(false);
    assert_eq!(server::alert_patch(&mine, &theirs), json!({ "webhook": HOOK_A, "watchdogOn": true }));
    // No webhook here: the server's stays (no "webhook" field at all, so it is not cleared).
    let bare = alerts("", json!([0]));
    let patch = server::alert_patch(&bare, &theirs);
    assert!(patch.get("webhook").is_none(), "{patch}");
    // The kinds off: this deck's for the kinds it shows, the server's for a kind only it has.
    let mut newer = server::alert_view(&alerts(HOOK_A, json!([0, 6])));
    newer["kinds"] = json!(newer["kinds"].as_array().unwrap().iter().cloned().chain([json!(250)]).collect::<Vec<_>>());
    newer["off"] = json!([0, 6, 250]);
    assert_eq!(server::alert_patch(&alerts(HOOK_A, json!([0])), &newer), json!({ "off": [0, 250] }));
}

/// The whole comparison: storage character checked, the server's warning passed on, an older
/// nix-fleet told apart, the question naming the host and each difference.
#[test]
fn review_of_the_servers_settings() {
    let rows = json!([{ "character": "CharS" }, { "character": "Keeper" }]);
    let theirs = json!({ "storage": "CharS", "trigger": 1_000_000_000u64, "keep": 100_000_000u64, "allow": "" });
    let mine = json!({ "storage": "Keeper", "trigger": 500_000_000u64, "keep": 100_000_000u64, "allow": "" });
    let status = server_status(theirs.clone(), &alerts(HOOK_A, json!([])), rows.clone());
    let r = server::review("my-vps", &mine, &alerts("", json!([])), &status, &[]);
    assert!(r.gold() && !r.alerts() && !r.too_old && r.storage_note.is_none());
    assert_eq!(r.words(), "my-vps: storage CharS → Keeper, trigger 1,000,000,000 → 500,000,000");
    assert_eq!(r.fingerprint.len(), 16);
    assert_eq!(server::review("my-vps", &mine, &alerts("", json!([])), &status, &[]).fingerprint, r.fingerprint, "the same differences");
    let other = server::review("my-vps", &json!({ "storage": "Keeper", "trigger": 400_000_000u64, "keep": 100_000_000u64, "allow": "" }), &alerts("", json!([])), &status, &[]);
    assert_ne!(other.fingerprint, r.fingerprint);

    // The storage character runs on this PC: gold storage is not offered, and the note says why.
    let away = server_status(theirs.clone(), &alerts(HOOK_A, json!([])), json!([{ "character": "CharS" }]));
    let r2 = server::review("my-vps", &mine, &alerts(HOOK_B, json!([])), &away, &["Keeper".into()]);
    assert!(!r2.gold() && r2.alerts(), "{r2:?}");
    assert!(r2.storage_note.as_deref().unwrap().contains("runs on this PC"));

    // The server's own warning (its storage character is not run there) is passed on.
    let mut warned = status.clone();
    warned["goldStorage"]["warning"] = json!("gold storage character CharS is not run by this nix-fleet: deposits are refused");
    let r3 = server::review("my-vps", &theirs, &alerts("", json!([])), &warned, &[]);
    assert!(r3.changes.is_empty());
    assert!(server::poll_note(&r3, None).unwrap()["text"].as_str().unwrap().contains("deposits are refused"));

    // An older nix-fleet sends no settings.
    let old = server::review("my-vps", &mine, &alerts("", json!([])), &json!({ "goldStorage": { "on": false } }), &[]);
    assert!(old.too_old && old.changes.is_empty());
    assert!(server::poll_note(&old, None).unwrap()["text"].as_str().unwrap().contains("Update nix-fleet on my-vps"));
}

/// A status poll only notices: a note and a Review button. "Keep the server's" is remembered for
/// those very differences; "Send mine" is not a reason to send again on a poll.
#[test]
fn a_poll_never_sends() {
    let status = server_status(json!({ "storage": "", "trigger": 9000, "keep": 1000, "allow": "" }), &alerts(HOOK_A, json!([])), json!([]));
    let mine = json!({ "storage": "", "trigger": 5000, "keep": 1000, "allow": "" });
    let r = server::review("my-vps", &mine, &alerts("", json!([])), &status, &[]);
    let note = server::poll_note(&r, None).unwrap();
    assert_eq!(note, json!({ "text": "my-vps's gold storage settings differ from this deck's.", "review": true }), "a note, nothing else");
    let keep = server::Reviewed { fingerprint: r.fingerprint.clone(), choice: "keep".into() };
    assert!(!server::should_ask(&r, Some(&keep)));
    assert_eq!(server::poll_note(&r, Some(&keep)), None);
    let sent = server::Reviewed { fingerprint: r.fingerprint.clone(), choice: "send".into() };
    assert!(server::should_ask(&r, Some(&sent)), "the same difference back after a send: asked, not sent");
    assert_eq!(server::poll_note(&r, Some(&sent)).unwrap()["review"], true);
    let stale = server::Reviewed { fingerprint: "0000000000000000".into(), choice: "keep".into() };
    assert!(server::should_ask(&r, Some(&stale)), "new differences are asked about");
    let same = server::review("my-vps", &json!({ "storage": "", "trigger": 9000, "keep": 1000, "allow": "" }), &alerts("", json!([])), &status, &[]);
    assert!(same.changes.is_empty() && server::poll_note(&same, None).is_none());
}

/// Too large for the control page (4 KiB): refused here and by the server (413) with words
/// that say why; nothing is tried again by itself.
#[test]
fn settings_too_large() {
    let long = json!({ "storage": "Keeper", "trigger": 5000, "keep": 1000, "allow": "CharName, ".repeat(500) });
    let e = server::settings_body("vps.example", &long).unwrap_err();
    assert!(e.contains("too large") && e.contains("allow list is too long"), "{e}");
    assert!(server::settings_body("vps.example", &json!({ "storage": "Keeper" })).is_ok());
    let from_server = server::push_hint("vps.example", "vps.example: payload too large (413)");
    assert!(from_server.contains("allow list is too long") && !from_server.contains("could not be reached"), "{from_server}");
    let old = server::push_hint("vps.example", "vps.example: not found (404)");
    assert!(old.contains("too old") && old.contains("Update it"), "{old}");
    let down = server::push_hint("vps.example", "ssh: connect timed out");
    assert!(down.contains("could not be reached") && down.contains("nothing was sent"), "{down}");
    let refused = server::push_hint("vps.example", "vps.example: That is not a character name. (400)");
    assert!(refused.contains("refused them") && refused.contains("not a character name"), "{refused}");
}
