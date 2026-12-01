//! Updates (update.rs): versions, the release's files and hashes, the day's wait, putting a file
//! in place, and a check and download against a local stand-in for GitHub (no network). Files
//! go to out/test-data only.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::Arc,
};

use nix_native::update::{self, Found, Release};
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("update-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn versions() {
    assert_eq!(update::parse_version("v1.2.3"), Some((1, 2, 3)));
    assert_eq!(update::parse_version("0.10.0-beta.1"), Some((0, 10, 0)));
    assert_eq!(update::parse_version("1.2"), None);
    assert_eq!(update::parse_version("1.2.3.4"), None);
    assert_eq!(update::parse_version("latest"), None);
    assert!(update::newer("v0.10.0", "0.9.9"), "numbers, not text");
    assert!(update::newer("1.0.0", "0.99.99"));
    assert!(!update::newer("0.1.0", "0.1.0"));
    assert!(!update::newer("0.0.9", "0.1.0"));
    assert!(!update::newer("garbage", "0.1.0"));
    assert!(update::parse_version(update::current()).is_some(), "this build's own version parses");
}

#[test]
fn times_and_the_days_wait() {
    assert_eq!(update::unix_of("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(update::unix_of("2026-12-01T10:20:30Z"), Some(1_796_120_430));
    assert_eq!(update::unix_of("2026-12-01T10:20:30.250Z"), Some(1_796_120_430));
    assert_eq!(update::unix_of("2026-12-01 10:20:30"), None, "no zone: refused");
    assert_eq!(update::unix_of("2026-13-01T10:20:30Z"), None);
    let r = Release { version: "9.0.0".into(), published: 1000, assets: vec![] };
    let day = update::DELAY.as_secs() as i64;
    assert_eq!(r.wait_s(1000), day as u64);
    assert_eq!(r.wait_s(1000 + day - 1), 1);
    assert_eq!(r.wait_s(1000 + day), 0);
    assert_eq!(r.wait_s(1000 + 2 * day), 0);
}

#[test]
fn files_and_hashes() {
    assert_eq!(update::asset_name("nix-fleet", "x86_64-pc-windows-msvc"), "nix-fleet-x86_64-pc-windows-msvc.exe");
    assert_eq!(update::asset_name("nix-fleet", "x86_64-unknown-linux-gnu"), "nix-fleet-x86_64-unknown-linux-gnu");
    let h = "a".repeat(64);
    let sums = format!("{}  nix-fleet-x\n{h} *nix-fleet-y\nshort  nix-fleet-z\n", "b".repeat(64));
    assert_eq!(update::listed_hash(&sums, "nix-fleet-y"), Some(h));
    assert_eq!(update::listed_hash(&sums, "nix-fleet-x"), Some("b".repeat(64)));
    assert_eq!(update::listed_hash(&sums, "nix-fleet-z"), None, "not a hash");
    assert_eq!(update::listed_hash(&sums, "nix-fleet"), None, "names match whole");
    assert_eq!(update::sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

    let v = json!({ "tag_name": "v0.2.0", "published_at": "2026-12-01T00:00:00Z",
        "assets": [{ "name": "SHA256SUMS", "browser_download_url": "http://h/s" }, { "name": "bad" }] });
    let r = Release::from_json(&v).unwrap();
    assert_eq!((r.version.as_str(), r.url("SHA256SUMS"), r.url("bad")), ("0.2.0", Some("http://h/s"), None));
    assert!(Release::from_json(&json!({ "tag_name": "nightly", "published_at": "2026-12-01T00:00:00Z" })).is_err());
    assert!(Release::from_json(&json!({ "tag_name": "v1.0.0" })).is_err());
}

#[test]
fn quiet_moments() {
    assert!(update::free_to_restart(""));
    assert!(update::free_to_restart("hunting · target - · kills 3"));
    assert!(update::free_to_restart("parked (no potions) · target -"));
    assert!(update::free_to_restart("gold storage · target -"));
    assert!(!update::free_to_restart("gold storage · exchanging with Someone · target -"));
    assert!(!update::free_to_restart("town round · buying potions"));
    assert!(!update::free_to_restart("town round · depositing gold with Someone"));
    assert!(!update::free_to_restart("recalling · target -"));
    assert!(!update::free_to_restart("reverse scroll to the spot · target -"));
}

#[test]
fn settings_file() {
    let d = scratch("settings");
    assert_eq!(update::settings(&d), update::Settings { check: true, auto: true }, "absent: both on");
    std::fs::write(d.join("update.json"), r#"{"auto": false}"#).unwrap();
    assert_eq!(update::settings(&d), update::Settings { check: true, auto: false });
    std::fs::write(d.join("update.json"), "\u{feff}{\"check\": false}").unwrap();
    assert!(!update::settings(&d).check);
    std::fs::write(d.join("update.json"), "not json").unwrap();
    assert_eq!(update::settings(&d), update::Settings::default(), "unreadable: defaults");
}

#[test]
fn a_file_is_put_in_place() {
    let d = scratch("replace");
    let exe = d.join(if cfg!(windows) { "prog.exe" } else { "prog" });
    std::fs::write(&exe, b"old").unwrap();
    update::replace(&exe, b"new").unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    assert!(!d.join(if cfg!(windows) { "prog.exe.new" } else { "prog.new" }).exists());
    if cfg!(windows) {
        assert_eq!(std::fs::read(update::old_path(&exe)).unwrap(), b"old", "the old file is set aside");
    }
    update::clean_up(&exe);
    assert!(!update::old_path(&exe).exists());
    // A second update with an .old still there.
    update::replace(&exe, b"newer").unwrap();
    update::replace(&exe, b"newest").unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"newest");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o100 != 0, "runnable");
    }
}

/// A local stand-in for GitHub: path → (status, body).
fn serve(routes: HashMap<String, (u16, Vec<u8>)>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let routes = Arc::new(routes);
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut s = s;
                let mut buf = vec![0u8; 8192];
                let mut got = 0;
                while got < buf.len() {
                    let Ok(n) = s.read(&mut buf[got..]) else { return };
                    if n == 0 {
                        return;
                    }
                    got += n;
                    if buf[..got].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf[..got]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let (code, body) = routes.get(&path).cloned().unwrap_or((404, b"{}".to_vec()));
                let _ = write!(s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(&body);
            });
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread")]
async fn check_and_download_against_a_local_server() {
    let target = update::target().expect("a target with release builds");
    let name = update::asset_name("nix-fleet", target);
    let good = b"the new program".to_vec();
    let base = |port: u16| format!("http://127.0.0.1:{port}");
    let now = update::unix_now();
    let release = |port: u16, tag: &str, published: &str, sums: &str| {
        json!({ "tag_name": tag, "published_at": published, "assets": [
            { "name": name, "browser_download_url": format!("{}/dl/{name}", base(port)) },
            { "name": "SHA256SUMS", "browser_download_url": format!("{}/dl/{sums}", base(port)) },
        ]})
        .to_string()
        .into_bytes()
    };
    let old = nix_native::logfile::iso_of((now - 3 * 86_400) * 1000);
    let fresh = nix_native::logfile::iso_of((now - 3600) * 1000);
    let latest = format!("/repos/{}/releases/latest", update::REPO);

    let mut routes = HashMap::new();
    routes.insert(format!("/dl/{name}"), (200, good.clone()));
    routes.insert("/dl/sums-good".to_string(), (200, format!("{}  {name}\n", update::sha256_hex(&good)).into_bytes()));
    routes.insert("/dl/sums-bad".to_string(), (200, format!("{}  {name}\n", "0".repeat(64)).into_bytes()));
    // The routes need the port in their bodies: a second server per case, pointing at the first.
    let files = serve(routes);

    let case = |tag: &str, published: &str, sums: &str| {
        let mut r = HashMap::new();
        r.insert(latest.clone(), (200, release(files, tag, published, sums)));
        serve(r)
    };
    // SAFETY: the only test in this file that reads NIX_UPDATE_API, and it sets it before each use;
    // the other tests do not read the environment.
    let use_api = |port: u16| unsafe { std::env::set_var("NIX_UPDATE_API", base(port)) };

    use_api(case("v0.0.0", &old, "sums-good"));
    assert_eq!(update::check(now).await.unwrap(), Found::UpToDate, "older than this build");

    use_api(case("v999.0.0", &fresh, "sums-good"));
    match update::check(now).await.unwrap() {
        Found::Waiting(r, wait) => assert!(r.version == "999.0.0" && wait > 0 && wait <= update::DELAY.as_secs()),
        f => panic!("an hour-old release waits: {f:?}"),
    }

    use_api(case("v999.0.0", &old, "sums-good"));
    let Found::Ready(r) = update::check(now).await.unwrap() else { panic!("a three-day-old release is ready") };
    assert_eq!(update::download(&r, "nix-fleet").await.unwrap(), good);
    assert!(update::download(&r, "nix-other").await.is_err(), "no file for that program");

    use_api(case("v999.0.0", &old, "sums-bad"));
    let Found::Ready(r) = update::check(now).await.unwrap() else { panic!() };
    let e = update::download(&r, "nix-fleet").await.unwrap_err().to_string();
    assert!(e.contains("not used"), "a wrong hash is refused: {e}");

    use_api(case("v999.0.0", &old, "missing"));
    let Found::Ready(r) = update::check(now).await.unwrap() else { panic!() };
    assert!(update::download(&r, "nix-fleet").await.is_err(), "no sums file: refused");

    use_api(serve(HashMap::new()));
    assert!(update::check(now).await.unwrap_err().to_string().contains("no release yet"));
}
