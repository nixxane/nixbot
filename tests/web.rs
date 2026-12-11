//! nix-fleet's control page (src/bin/nix-fleet/web.rs) against a paused fleet: a temporary data
//! folder with made-up logins, nobody started, nothing sent to a game server. Only raw HTTP to
//! 127.0.0.1.

use std::{
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use nix_native::sys;
use serde_json::{json, Value};

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http(port: u16, raw: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let code = head.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (code, head.to_string(), body.to_string())
}

fn get(port: u16, path: &str, host: &str, token: Option<&str>) -> (u16, String, String) {
    let t = token.map(|t| format!("X-Nixdeck-Token: {t}\r\n")).unwrap_or_default();
    http(port, &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n{t}\r\n"))
}

fn post(port: u16, body: &Value, token: &str, origin: Option<&str>) -> (u16, String, String) {
    let b = body.to_string();
    let o = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    http(port, &format!("POST /api/action HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Nixdeck-Token: {token}\r\n{o}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{b}", b.len()))
}

fn private(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let _ = p;
}

#[test]
fn control_page_and_api() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("web-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rows = json!([
        { "Id": "aaaaaaaaaaaa", "Label": "farmA", "Group": "", "Character": "CharA", "Server": "",
          "LoginProtected": sys::plain("login-a@example.test"), "PasswordProtected": sys::plain("pw-a") },
        { "Id": "bbbbbbbbbbbb", "Label": "farmB", "Group": "", "Character": "CharB", "Server": "",
          "LoginProtected": sys::plain("login-b@example.test"), "PasswordProtected": sys::plain("pw-b") },
    ]);
    std::fs::write(dir.join("accounts.json"), rows.to_string()).unwrap();
    private(&dir.join("accounts.json"));
    let token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    std::fs::write(dir.join("web-token"), token).unwrap();
    private(&dir.join("web-token"));

    // A public address is refused before anything starts.
    let public = Command::new(env!("CARGO_BIN_EXE_nix-fleet")).args(["run", "--paused", "--data", dir.to_str().unwrap(), "--web", "0.0.0.0:1"]).output().unwrap();
    assert!(!public.status.success() && String::from_utf8_lossy(&public.stderr).contains("loopback"));

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new(env!("CARGO_BIN_EXE_nix-fleet"))
        .args(["run", "--paused", "--data", dir.to_str().unwrap(), "--api", "http://127.0.0.1:9/api", "--web", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut child = Kill(child);
    let until = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "the page never came up");
        std::thread::sleep(Duration::from_millis(100));
    }
    let host = format!("127.0.0.1:{port}");

    // The page: no data, strict CSP, no inline script.
    let (code, head, body) = get(port, "/", &host, None);
    assert_eq!(code, 200);
    assert!(head.contains("Content-Security-Policy: default-src 'none'; script-src 'self'"), "{head}");
    assert!(head.contains("X-Frame-Options: DENY") && head.contains("Cache-Control: no-store"));
    assert!(body.contains(r#"<script src="/app.js">"#) && !body.contains("farmA"));
    assert_eq!(get(port, "/app.js", &host, None).0, 200);

    // DNS rebinding: a foreign Host is refused, even with the token.
    assert_eq!(get(port, "/api/status", "evil.example:80", Some(token)).0, 403);
    assert_eq!(get(port, "/", "evil.example", None).0, 403);
    // A tunnel's other local port is fine.
    assert_eq!(get(port, "/api/status", "localhost:9999", Some(token)).0, 200);

    // The API needs the token.
    assert_eq!(get(port, "/api/status", &host, None).0, 401);
    let (code, _, body) = get(port, "/api/status", &host, Some(token));
    assert_eq!(code, 200, "{body}");
    let s: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(s["totals"]["characters"], 2);
    let names: Vec<&str> = s["accounts"].as_array().unwrap().iter().map(|a| a["character"].as_str().unwrap()).collect();
    assert_eq!(names, ["CharA", "CharB"]);
    assert!(!body.contains("pw-a") && !body.contains("login-a"), "never shows a login: {body}");
    // NIX Deck's view of each character (the snapshot row it shows for its own) only when asked,
    // and the detail of one with its chat in the same call; the status file keeps its old shape.
    assert!(s["accounts"][0].get("view").is_none(), "the control page gets no view: {s}");
    let (_, _, body) = get(port, "/api/status?view=1", &host, Some(token));
    let s: Value = serde_json::from_str(&body).unwrap();
    let a = &s["accounts"][0];
    assert_eq!((a["view"]["id"].as_str(), a["view"]["character"].as_str(), a["view"]["running"].as_bool()), (Some("aaaaaaaaaaaa"), Some("CharA"), Some(false)), "{a}");
    assert!(a["bot"].is_string(), "the old fields stay as they were: {a}");
    let (code, _, body) = get(port, "/api/status?view=1&detail=aaaaaaaaaaaa&chat=1", &host, Some(token));
    assert_eq!(code, 200, "{body}");
    let d = &serde_json::from_str::<Value>(&body).unwrap()["detail"];
    assert_eq!(d["id"], "aaaaaaaaaaaa", "{body}");
    assert_eq!(d["row"]["label"], "farmA");
    assert!(d["inventory"].is_null() && d["chat"]["lines"].is_array(), "{d}");
    assert!(d.get("skills").is_none(), "the status poll's detail does not carry the skills: {d}");
    assert!(!body.contains("pw-a") && !body.contains("login-a"), "never shows a login: {body}");
    let (_, _, body) = get(port, "/api/status?detail=nobody", &host, Some(token));
    assert!(serde_json::from_str::<Value>(&body).unwrap().get("detail").is_none(), "only this runner's characters: {body}");
    let (code, _, body) = get(port, "/api/account?id=bbbbbbbbbbbb", &host, Some(token));
    assert_eq!(code, 200, "{body}");
    let d: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(d["row"]["character"], "CharB");
    assert!(d.get("chat").is_none(), "no chat unless asked (reading it marks it read): {d}");
    assert_eq!(d["skills"], json!([]), "no learned skills while it is not running: {d}");
    assert_eq!(get(port, "/api/account?id=nobody", &host, Some(token)).0, 404);
    assert_eq!(post_to(port, "/api/account", "{}", Some(token)).0, 405);
    // Settings: read only, as the deck's panel shows them; none saved is a clear 404.
    let (code, _, body) = get(port, "/api/profile?id=aaaaaaaaaaaa", &host, Some(token));
    assert_eq!(code, 404, "{body}");
    assert!(body.contains("No settings for CharA yet"), "{body}");
    assert!(!body.contains("os error"), "a missing file is a plain message, not the system's: {body}");
    let profiles = dir.join("headless").join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join(format!("{}.json", hex("CharA"))), r#"{"profile":{"hunt":{"radius":444}}}"#).unwrap();
    let (code, _, body) = get(port, "/api/profile?id=aaaaaaaaaaaa", &host, Some(token));
    assert_eq!(code, 200, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["hunt"]["radius"], 444, "{body}");
    assert_eq!(get(port, "/api/profile?id=nobody", &host, Some(token)).0, 404);
    // Stock: every character's rows here (none yet).
    let (code, _, body) = get(port, "/api/stock", &host, Some(token));
    assert_eq!(code, 200, "{body}");
    assert!(serde_json::from_str::<Value>(&body).unwrap()["rows"].is_array(), "{body}");
    let until = Instant::now() + Duration::from_secs(15);
    while !dir.join("status.json").exists() {
        assert!(Instant::now() < until, "no status.json");
        std::thread::sleep(Duration::from_millis(200));
    }
    let file = std::fs::read_to_string(dir.join("status.json")).unwrap();
    assert!(!file.contains("\"view\""), "status.json stays as it was: {file}");

    let (code, _, body) = get(port, "/api/log?id=aaaaaaaaaaaa&lines=5", &host, Some(token));
    assert_eq!(code, 200, "{body}");
    assert_eq!(get(port, "/api/log?id=nobody", &host, Some(token)).0, 404);

    // Actions: CSRF from another origin is refused; a stop of a stopped character is harmless.
    assert_eq!(post(port, &json!({ "action": "stop", "id": "aaaaaaaaaaaa" }), token, Some("http://evil.example")).0, 403);
    let (code, _, body) = post(port, &json!({ "action": "stop", "id": "aaaaaaaaaaaa" }), token, Some(&format!("http://{host}")));
    assert_eq!(code, 200, "{body}");
    assert_eq!(post(port, &json!({ "action": "format-disk", "id": "*" }), token, None).0, 400);
    assert_eq!(post(port, &json!({ "action": "stop", "id": "zzz" }), token, None).0, 404);
    // Deposit without gold storage set up: a clear refusal.
    let (code, _, body) = post(port, &json!({ "action": "deposit", "id": "*" }), token, None);
    assert_eq!(code, 400, "{body}");
    assert_eq!(get(port, "/api/action", &host, Some(token)).0, 405);

    // Gold storage on: the storage character is labelled; a deposit of stopped characters asks nobody.
    let (_, _, body) = get(port, "/api/status", &host, Some(token));
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["goldStorage"]["on"], false);
    std::fs::write(dir.join("gold-storage.json"), r#"{"storage":"CharB","trigger":1000000000,"keep":100000000,"allow":""}"#).unwrap();
    let (_, _, body) = get(port, "/api/status", &host, Some(token));
    let s: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(s["goldStorage"]["inThisProcess"], true, "{body}");
    assert_eq!(s["accounts"][1]["goldStorage"], true);
    assert_eq!(s["accounts"][0]["goldStorage"], false);
    let (code, _, body) = post(port, &json!({ "action": "deposit", "id": "*" }), token, None);
    assert_eq!((code, serde_json::from_str::<Value>(&body).unwrap()["queued"].clone()), (200, json!(0)), "{body}");
    std::fs::write(dir.join("gold-storage.json"), r#"{"storage":"Elsewhere","trigger":1000000000,"keep":100000000,"allow":""}"#).unwrap();
    let (_, _, body) = get(port, "/api/status", &host, Some(token));
    assert!(serde_json::from_str::<Value>(&body).unwrap()["goldStorage"]["warning"].as_str().unwrap().contains("not run by this nix-fleet"));

    // Wrong tokens: after 10 in a minute (the missing one above counts), every API call waits,
    // the right token too.
    for _ in 0..9 {
        assert_eq!(get(port, "/api/status", &host, Some("wrong")).0, 401);
    }
    assert_eq!(get(port, "/api/status", &host, Some(token)).0, 429);
    assert_eq!(get(port, "/", &host, None).0, 200, "the page itself still loads");

    // SIGTERM: a clean stop with the actions logged, and no login on stdout.
    #[cfg(unix)]
    {
        let pid = child.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let until = Instant::now() + Duration::from_secs(60);
        let status = loop {
            if let Some(s) = child.0.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < until, "SIGTERM did not stop it");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(status.success(), "{status}");
        let mut out = String::new();
        child.0.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        assert!(out.contains("SIGTERM") && out.contains(": stop CharA") && out.contains("refused an action from origin"), "{out}");
        assert!(!out.contains("pw-a") && !out.contains(token), "{out}");
    }
    drop(child);
    let _ = std::fs::remove_dir_all(&dir);
}

fn post_to(port: u16, path: &str, body: &str, token: Option<&str>) -> (u16, String) {
    let t = token.map(|t| format!("X-Nixdeck-Token: {t}\r\n")).unwrap_or_default();
    let (code, _, body) = http(port, &format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{t}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()));
    (code, body)
}

/// `nix-fleet call` on this data folder, with `stdin` as the POST body.
fn call(dir: &Path, method: &str, path: &str, stdin: &str) -> (bool, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_nix-fleet"))
        .args(["call", method, path, "--data", dir.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    (o.status.success(), String::from_utf8_lossy(&o.stdout).to_string(), String::from_utf8_lossy(&o.stderr).to_string())
}

fn entry(id: &str, label: &str, character: &str, profile: Option<&str>) -> Value {
    json!({
        "row": { "Id": id, "Label": label, "Group": "Farm", "Character": character, "Server": "", "LoadBot": true,
                 "LoginProtected": sys::plain(&format!("login-{id}@example.test")), "PasswordProtected": sys::plain(&format!("pw-{id}")) },
        "profile": profile, "stock": null,
    })
}

fn hex(n: &str) -> String {
    n.bytes().map(|b| format!("{b:02x}")).collect()
}

/// Move to VPS and Bring back against a fleet that starts with no account: rows added and removed
/// through the API while it runs, with the token, and refused when they are wrong.
#[test]
fn accounts_api_add_and_remove() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("web-accounts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let token = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    std::fs::write(dir.join("web-token"), token).unwrap();
    private(&dir.join("web-token"));

    // Without --web there is nothing to wait for: no account is an error.
    let none = Command::new(env!("CARGO_BIN_EXE_nix-fleet")).args(["run", "--data", dir.to_str().unwrap()]).output().unwrap();
    assert!(!none.status.success());

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new(env!("CARGO_BIN_EXE_nix-fleet"))
        .args(["run", "--data", dir.to_str().unwrap(), "--api", "http://127.0.0.1:9/api", "--web", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _child = Kill(child);
    let until = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "the page never came up with no account");
        std::thread::sleep(Duration::from_millis(100));
    }
    let host = format!("127.0.0.1:{port}");
    assert_eq!(std::fs::read_to_string(dir.join("accounts.json")).unwrap().trim(), "[]", "an empty private accounts file is made");
    assert_eq!(std::fs::read_to_string(dir.join("web-addr")).unwrap().trim(), host);
    let (_, _, body) = get(port, "/api/status", &host, Some(token));
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["totals"]["characters"], 0);

    // The token is required; wrong input is refused and saves nothing.
    let good = json!({ "accounts": [entry("aaaaaaaaaaaa", "farmA", "CharA", Some(r#"{"settings":{"x":1}}"#)), entry("bbbbbbbbbbbb", "farmB", "", None)], "start": false }).to_string();
    assert_eq!(post_to(port, "/api/accounts", &good, None).0, 401);
    assert_eq!(post_to(port, "/api/accounts", &good, Some("wrong")).0, 401);
    let mut dpapi = entry("cccccccccccc", "farmC", "CharC", None);
    dpapi["row"]["PasswordProtected"] = json!("AQAAANCMnd8BFdERjHoAwE/Cl+s=");
    for bad in [
        json!({ "accounts": "no" }),
        json!({ "accounts": [] }),
        json!({ "accounts": [dpapi] }),
        json!({ "accounts": [entry("../../etc", "x", "x", None)] }),
        json!({ "accounts": [entry("dddddddddddd", "", "x", None)] }),
        json!({ "accounts": [entry("dddddddddddd", "x", "x", Some("not json"))] }),
        json!({ "accounts": [entry("dddddddddddd", "x", "x", None), entry("dddddddddddd", "y", "y", None)] }),
    ] {
        let (code, body) = post_to(port, "/api/accounts", &bad.to_string(), Some(token));
        assert_eq!(code, 400, "{bad} → {body}");
        assert!(!body.contains("pw-") && !body.contains("login-"), "never echoes a login: {body}");
    }
    let (code, body) = post_to(port, "/api/accounts", "not json", Some(token));
    assert_eq!(code, 400, "{body}");
    assert_eq!(std::fs::read_to_string(dir.join("accounts.json")).unwrap().trim(), "[]");
    assert_eq!(get(port, "/api/accounts", &host, Some(token)).0, 405);

    // Added while the fleet runs: saved (private, plain logins), managed, the profile in place.
    let (code, body) = post_to(port, "/api/accounts", &good, Some(token));
    assert_eq!(code, 200, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["added"], json!(["aaaaaaaaaaaa", "bbbbbbbbbbbb"]));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(saved.as_array().unwrap().len(), 2);
    assert_eq!(sys::unprotect(saved[0]["PasswordProtected"].as_str().unwrap()).unwrap(), "pw-aaaaaaaaaaaa");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("accounts.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let profile = dir.join("headless").join("profiles").join(format!("{}.json", hex("CharA")));
    assert_eq!(std::fs::read_to_string(&profile).unwrap(), r#"{"settings":{"x":1}}"#);

    // `nix-fleet call` on the server: the token from the data folder, never on the command line.
    let (ok, out, err) = call(&dir, "GET", "/api/status", "");
    assert!(ok, "{err}");
    let s: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(s["totals"]["characters"], 2);
    let labels: Vec<&str> = s["accounts"].as_array().unwrap().iter().map(|a| a["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["farmA", "farmB"]);
    // NIX Deck's poll with the selected character's detail goes through `call` too.
    let (ok, out, err) = call(&dir, "GET", "/api/status?view=1&detail=aaaaaaaaaaaa", "");
    assert!(ok, "{err}");
    let s: Value = serde_json::from_str(&out).unwrap();
    assert_eq!((s["detail"]["id"].as_str(), s["accounts"][1]["view"]["label"].as_str()), (Some("aaaaaaaaaaaa"), Some("farmB")), "{out}");
    let (ok, _, err) = call(&dir, "POST", "/api/accounts", "{\"accounts\": 1}");
    assert!(!ok && err.contains("nix-fleet: ") && err.contains("(400)"), "{err}");

    // A third one, started (it cannot reach the game server here: it keeps trying).
    let (code, body) = post_to(port, "/api/accounts", &json!({ "accounts": [entry("cccccccccccc", "farmC", "CharC", None)], "start": true }).to_string(), Some(token));
    assert_eq!(code, 200, "{body}");
    std::thread::sleep(Duration::from_millis(500));

    // Bring back: stopped and removed here, the profile sent home; an unknown id is "missing".
    let (ok, out, err) = call(&dir, "POST", "/api/accounts/remove", r#"{"ids": ["aaaaaaaaaaaa", "cccccccccccc", "zzzzzzzzzzzz"]}"#);
    assert!(ok, "{err}");
    let r: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(r["missing"], json!(["zzzzzzzzzzzz"]), "{r}");
    assert_eq!(r["failed"], json!([]), "{r}");
    let removed = r["removed"].as_array().unwrap();
    assert_eq!(removed.len(), 2, "{r}");
    assert_eq!(removed[0]["profile"], r#"{"settings":{"x":1}}"#);
    assert!(removed[1]["profile"].is_null());
    assert!(!out.contains("pw-") && !out.contains("login-"), "never sends a login back: {out}");
    assert!(!profile.exists(), "the profile left the server");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(saved.as_array().unwrap().iter().map(|r| r["Id"].as_str().unwrap()).collect::<Vec<_>>(), ["bbbbbbbbbbbb"]);
    let (_, _, body) = get(port, "/api/status", &host, Some(token));
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["totals"]["characters"], 1);
    assert_eq!(post_to(port, "/api/accounts/remove", r#"{"ids": "x"}"#, Some(token)).0, 400);
    assert_eq!(post_to(port, "/api/accounts/remove", r#"{"ids": ["bbbbbbbbbbbb"]}"#, None).0, 401);
    // Actions reach the added rows only while they are here.
    assert_eq!(post_to(port, "/api/action", r#"{"action":"stop","id":"bbbbbbbbbbbb"}"#, Some(token)).0, 200);
    assert_eq!(post_to(port, "/api/action", r#"{"action":"stop","id":"aaaaaaaaaaaa"}"#, Some(token)).0, 404);

    drop(_child);
    let _ = std::fs::remove_dir_all(&dir);
}

/// NIX Deck's gold storage and alert settings sent to the server (`/api/gold-storage`,
/// `/api/alert-settings`): with the token only, checked as the deck's dialogs check them, the
/// storage character's bot settings marked, fields this build does not know kept, and the webhook
/// never sent back.
#[test]
fn settings_from_the_deck() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("web-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("headless").join("profiles")).unwrap();
    let rows = json!([{ "Id": "ssssssssssss", "Label": "keeper", "Group": "", "Character": "CharS", "Server": "",
                        "LoginProtected": sys::plain("login-s@example.test"), "PasswordProtected": sys::plain("pw-s") }]);
    std::fs::write(dir.join("accounts.json"), rows.to_string()).unwrap();
    private(&dir.join("accounts.json"));
    let profile = dir.join("headless").join("profiles").join(format!("{}.json", hex("CharS")));
    std::fs::write(&profile, r#"{"character":"CharS","profile":{"x":1}}"#).unwrap();
    let token = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
    std::fs::write(dir.join("web-token"), token).unwrap();
    private(&dir.join("web-token"));

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new(env!("CARGO_BIN_EXE_nix-fleet"))
        .args(["run", "--paused", "--data", dir.to_str().unwrap(), "--api", "http://127.0.0.1:9/api", "--web", &format!("127.0.0.1:{port}")])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut child = Kill(child);
    let until = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "the page never came up");
        std::thread::sleep(Duration::from_millis(100));
    }
    let host = format!("127.0.0.1:{port}");
    let file = dir.join("gold-storage.json");

    // Nothing set yet: gold storage off, its (default) settings in the status.
    let (_, _, body) = get(port, "/api/status", &host, Some(token));
    let s: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(s["goldStorage"]["on"], false);
    assert_eq!(s["goldStorage"]["settings"]["storage"], "");

    // The token is required; what the deck's dialog would refuse is refused here, and nothing is saved.
    let good = json!({ "storage": " CharS ", "trigger": 5000, "keep": 1000, "allow": "CharA, CharB", "items": true, "keepFree": 20, "characters": ["Local"] });
    assert_eq!(post_to(port, "/api/gold-storage", &good.to_string(), None).0, 401);
    for bad in [json!({ "storage": "CharS", "trigger": 100, "keep": 100 }), json!({ "storage": "a,b" }), json!(["CharS"])] {
        let (code, body) = post_to(port, "/api/gold-storage", &bad.to_string(), Some(token));
        assert_eq!(code, 400, "{bad} → {body}");
    }
    assert_eq!(post_to(port, "/api/gold-storage", "not json", Some(token)).0, 400);
    assert!(!file.exists());
    assert_eq!(get(port, "/api/gold-storage", &host, Some(token)).0, 200);
    assert_eq!(http(port, &format!("DELETE /api/gold-storage HTTP/1.1\r\nHost: {host}\r\nX-Nixdeck-Token: {token}\r\n\r\n")).0, 405);

    // Saved as the deck's dialog saves it, through `nix-fleet call` as the deck sends it: the
    // storage character marked in its bot settings, unknown fields (a newer deck's) kept.
    let (ok, out, err) = call(&dir, "POST", "/api/gold-storage", &good.to_string());
    assert!(ok, "{err}");
    let answer: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(answer["storage"], "CharS");
    assert!(answer.get("characters").is_none(), "{answer}");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let want = json!({ "storage": "CharS", "trigger": 5000, "keep": 1000, "allow": "CharA, CharB", "items": true, "keepFree": 20 });
    assert_eq!(saved, want);
    let p: Value = serde_json::from_str(&std::fs::read_to_string(&profile).unwrap()).unwrap();
    assert_eq!(p["profile"]["goldStorage"]["on"], true, "{p}");
    assert_eq!(p["profile"]["x"], 1);
    let (_, _, body) = get(port, "/api/gold-storage", &host, Some(token));
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap(), want);
    let (_, _, body) = get(port, "/api/status?view=1", &host, Some(token));
    let s: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(s["goldStorage"]["on"], true);
    assert_eq!(s["goldStorage"]["storage"], "CharS");
    assert_eq!(s["goldStorage"]["settings"], want);
    assert!(nix_native::server::gold_changes(&want, &s["goldStorage"]["settings"]).is_empty());

    // Storage off: the character is no longer marked.
    let (code, body) = post_to(port, "/api/gold-storage", &json!({ "storage": "", "trigger": 5000, "keep": 1000, "items": true }).to_string(), Some(token));
    assert_eq!(code, 200, "{body}");
    let p: Value = serde_json::from_str(&std::fs::read_to_string(&profile).unwrap()).unwrap();
    assert_eq!(p["profile"]["goldStorage"]["on"], false, "{p}");

    // Alert settings: the webhook goes in, never out.
    let webhook = "https://discord.com/api/webhooks/123/secret-part";
    let alerts = json!({ "webhook": webhook, "off": [0, 6], "watchdogOn": false, "watchdogMinutes": 20, "watchdogAction": 1, "telegram": "ignored" });
    assert_eq!(post_to(port, "/api/alert-settings", &alerts.to_string(), None).0, 401);
    let (code, body) = post_to(port, "/api/alert-settings", &json!({ "webhook": "https://example.test/hook" }).to_string(), Some(token));
    assert_eq!(code, 400, "{body}");
    let (code, body) = post_to(port, "/api/alert-settings", &alerts.to_string(), Some(token));
    assert_eq!(code, 200, "{body}");
    assert!(!body.contains("secret-part"), "{body}");
    let local = json!({ "webhook": webhook, "off": [6, 0], "watchdogOn": false, "watchdogMinutes": 20, "watchdogAction": 1 });
    let view: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(view, nix_native::server::alert_view(&local));
    for path in ["/api/alert-settings", "/api/status?view=1"] {
        let (code, _, body) = get(port, path, &host, Some(token));
        assert_eq!(code, 200);
        assert!(!body.contains("secret-part"), "{path}: {body}");
    }
    let (_, _, body) = get(port, "/api/status?view=1", &host, Some(token));
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["alertSettings"], view);
    let settings = std::fs::read_to_string(dir.join("settings.json")).unwrap();
    assert!(settings.contains("\"WatchdogMinutes\": 20"), "{settings}");

    // The journal: what was saved, never the webhook.
    #[cfg(unix)]
    {
        let pid = child.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().unwrap().success());
        let until = Instant::now() + Duration::from_secs(60);
        while child.0.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "SIGTERM did not stop it");
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut out = String::new();
        child.0.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        assert!(out.contains("gold storage settings saved (storage CharS)") && out.contains("gold storage settings saved (storage off)"), "{out}");
        assert!(out.contains("alert settings saved (webhook set, 2 kind(s) off, watchdog off)"), "{out}");
        assert!(!out.contains("secret-part") && !out.contains(token), "{out}");
    }
    drop(child);
    let _ = std::fs::remove_dir_all(&dir);
}
