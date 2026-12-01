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
