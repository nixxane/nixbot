//! Game files (packs.rs): pack names, the manifest, pruning, the folder choice, settings, and the
//! answers the game window gets from the cache (no network). Files go to out/test-data only.

use std::path::PathBuf;

use nix_native::packs::{self, Cache, Settings, PACKS_PREFIX};
use serde_json::json;

fn scratch(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("packs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn ranges() {
    assert_eq!(packs::parse_range("bytes=0-99", 1000), Some((0, 99)));
    assert_eq!(packs::parse_range("bytes=900-", 1000), Some((900, 999)));
    assert_eq!(packs::parse_range("bytes=-100", 1000), Some((900, 999)));
    assert_eq!(packs::parse_range("bytes=-5000", 1000), Some((0, 999)));
    assert_eq!(packs::parse_range("bytes=990-2000", 1000), Some((990, 999)));
    assert_eq!(packs::parse_range(" bytes=5-5 ", 1000), Some((5, 5)));
    assert_eq!(packs::parse_range("bytes=1000-1001", 1000), None);
    assert_eq!(packs::parse_range("bytes=10-5", 1000), None);
    assert_eq!(packs::parse_range("bytes=-0", 1000), None);
    assert_eq!(packs::parse_range("bytes=0-1,5-6", 1000), None);
    assert_eq!(packs::parse_range("items=0-1", 1000), None);
    assert_eq!(packs::parse_range("bytes=0-0", 0), None);
    assert_eq!(packs::parse_range("bytes=0-", 200 << 20), None, "more than MAX_RANGE at once");
}

#[test]
fn pack_names() {
    assert!(packs::valid_pack_name("game-images-004-0123456789ab.bin"));
    for bad in ["../secret.bin", "..\\secret.bin", "a/b.bin", "a\\b.bin", ".hidden.bin", "Game-001-ab.bin", "game-001-ab.txt", "manifest.json", "c:x.bin", "x..bin", "x%2f.bin", ""] {
        assert!(!packs::valid_pack_name(bad), "{bad}");
    }
    assert!(!packs::valid_pack_name(&format!("{}.bin", "a".repeat(130))));
}

#[test]
fn manifest() {
    let m = json!({
        "format": "sro-asset-pack-index",
        "groups": [
            { "name": "images", "packs": [
                { "path": "/assets/packs/images-000-0123456789ab.bin", "bytes": 10, "sha256": HASH.to_uppercase() },
                { "path": "/assets/packs/images-000-0123456789ab.bin", "bytes": 10, "sha256": HASH },
                { "path": "/assets/packs/../evil-000-0123456789ab.bin", "bytes": 10, "sha256": HASH },
                { "path": "/elsewhere/images-001-0123456789ab.bin", "bytes": 10, "sha256": HASH },
                { "path": "/assets/packs/images-002-0123456789ab.bin", "bytes": 10, "sha256": "short" },
                { "path": "/assets/packs/images-003-0123456789ab.bin", "bytes": 20, "sha256": HASH }
            ]},
            { "name": "textures-astc", "packs": [
                { "path": "/assets/packs/textures-astc-000-0123456789ab.bin", "bytes": 10, "sha256": HASH }
            ]}
        ],
        "assets": []
    });
    let p = packs::parse_manifest(m.to_string().as_bytes()).unwrap();
    let names: Vec<&str> = p.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(names, ["images-000-0123456789ab.bin", "images-003-0123456789ab.bin"]);
    assert_eq!(p[0].url, "https://opensro.online/assets/packs/images-000-0123456789ab.bin");
    assert_eq!(p[0].sha256, HASH, "lower case");
    assert_eq!(p[1].bytes, 20);

    assert!(packs::parse_manifest(br#"{"format":"other","groups":[]}"#).is_err());
    assert!(packs::parse_manifest(br#"{"format":"sro-asset-pack-index","groups":[]}"#).is_err(), "no packs");
    assert!(packs::parse_manifest(b"not json").is_err());
}

#[test]
fn prune_keeps_listed_packs() {
    let d = scratch("prune");
    for f in ["keep-000-aa.bin", "old-000-bb.bin", "keep-001-cc.bin.nixpart", "launcher-000-dd.bin.part", "notes.txt"] {
        std::fs::write(d.join(f), b"x").unwrap();
    }
    let listed = vec![packs::Pack { file: "keep-000-aa.bin".into(), url: String::new(), bytes: 1, sha256: HASH.into() }];
    assert_eq!(packs::prune(&d, &listed), 2);
    let mut left: Vec<String> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    // The launcher's own partial download and unrelated files stay.
    assert_eq!(left, ["keep-000-aa.bin", "launcher-000-dd.bin.part", "notes.txt"]);
    assert_eq!(packs::prune(&d.join("missing"), &listed), 0);
}

#[test]
fn folder_choice() {
    let d = scratch("choice");
    let launcher = d.join("online.opensro.desktop").join("asset-packs");
    let data = d.join("NixDeck");
    assert_eq!(packs::choose_dir(Some(launcher.clone()), Some(data.clone())), Some((data.join("asset-packs"), false)), "no launcher folder: our own");
    std::fs::create_dir_all(&launcher).unwrap();
    assert_eq!(packs::choose_dir(Some(launcher.clone()), Some(data.clone())), Some((launcher.clone(), true)), "the launcher's when it exists");
    assert_eq!(packs::choose_dir(None, Some(data.clone())), Some((data.join("asset-packs"), false)));
    assert_eq!(packs::choose_dir(None, None), None);
    assert!(packs::launcher_dir().is_some_and(|p| p.ends_with(PathBuf::from("online.opensro.desktop").join("asset-packs"))));
}

#[test]
fn settings_default_on_with_packs() {
    let d = scratch("settings");
    let (data, dir) = (d.join("data"), d.join("asset-packs"));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(packs::load_settings(&data, &dir), Settings { on: false, paused: false }, "off by default");
    std::fs::write(dir.join("images-000-0123456789ab.bin"), b"x").unwrap();
    assert_eq!(packs::load_settings(&data, &dir), Settings { on: true, paused: false }, "on when the folder has packs");
    packs::save_settings(&data, Settings { on: false, paused: true }).unwrap();
    assert_eq!(packs::load_settings(&data, &dir), Settings { on: false, paused: true }, "a saved choice wins");
}

/// A cache over a scratch folder holding one pack of bytes 0..=9, turned on.
fn cache(name: &str, shared: bool) -> (std::sync::Arc<Cache>, PathBuf, &'static str) {
    let d = scratch(name);
    let dir = d.join("asset-packs");
    std::fs::create_dir_all(&dir).unwrap();
    let pack = "game-images-004-0123456789ab.bin";
    std::fs::write(dir.join(pack), (0u8..10).collect::<Vec<_>>()).unwrap();
    let c = Cache::with_dir(dir.clone(), shared, d.join("data"));
    c.turn_on().unwrap();
    (c, dir, pack)
}

fn header<'a>(a: &'a packs::Answer, name: &str) -> Option<&'a str> {
    a.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

#[test]
fn mirror_answers() {
    let (c, _, pack) = cache("answers", false);
    let path = format!("{PACKS_PREFIX}{pack}");

    let whole = packs::mirror_answer(&c, "GET", &path, None);
    assert_eq!(whole.status, 200);
    assert_eq!(whole.body, (0u8..10).collect::<Vec<_>>());
    assert_eq!(header(&whole, "Access-Control-Allow-Origin"), Some("https://opensro.online"));
    assert_eq!(header(&whole, "Content-Length"), Some("10"));
    assert_eq!(header(&whole, "Content-Range"), None);
    assert_eq!(header(&whole, "Content-Encoding"), None);

    let part = packs::mirror_answer(&c, "GET", &path, Some("bytes=2-4"));
    assert_eq!(part.status, 206, "exactly 206");
    assert_eq!(part.body, [2, 3, 4]);
    assert_eq!(header(&part, "Content-Range"), Some("bytes 2-4/10"));
    assert_eq!(header(&part, "Content-Length"), Some("3"));
    assert_eq!(header(&part, "Content-Encoding"), None);

    let tail = packs::mirror_answer(&c, "GET", &path, Some("bytes=-3"));
    assert_eq!((tail.status, tail.body.as_slice()), (206, &[7u8, 8, 9][..]));
    assert_eq!(header(&tail, "Content-Range"), Some("bytes 7-9/10"));

    assert_eq!(packs::mirror_answer(&c, "GET", &path, Some("bytes=20-30")).status, 416);
    assert_eq!(packs::mirror_answer(&c, "POST", &path, None).status, 405);
    let pre = packs::mirror_answer(&c, "OPTIONS", &path, None);
    assert_eq!(pre.status, 204);
    assert_eq!(header(&pre, "Access-Control-Allow-Origin"), Some("https://opensro.online"));

    // Not cached yet, a bad name, a path: a 404 that still carries CORS ("use the network").
    for p in [
        format!("{PACKS_PREFIX}game-images-005-0123456789ab.bin"),
        format!("{PACKS_PREFIX}..%2Fsecret.bin"),
        format!("{PACKS_PREFIX}../asset-packs/{pack}"),
        "/assets/packs/manifest.json".to_string(),
        "/etc/passwd".to_string(),
    ] {
        let a = packs::mirror_answer(&c, "GET", &p, None);
        assert_eq!(a.status, 404, "{p}");
        assert_eq!(header(&a, "Access-Control-Allow-Origin"), Some("https://opensro.online"), "{p}");
    }

    // A partial download is never served.
    std::fs::write(c.dir().join("game-images-006-0123456789ab.bin.nixpart"), b"half").unwrap();
    assert_eq!(packs::mirror_answer(&c, "GET", &format!("{PACKS_PREFIX}game-images-006-0123456789ab.bin"), None).status, 404);

    // Paused: packs on disk are still used. Off: nothing is.
    c.pause().unwrap();
    assert_eq!(packs::mirror_answer(&c, "GET", &path, None).status, 200);
    c.remove().unwrap();
    assert_eq!(packs::mirror_answer(&c, "GET", &path, None).status, 404);
    assert!(c.lookup(pack).is_none());
}

#[test]
fn remove_spares_the_launchers_folder() {
    let (own, own_dir, pack) = cache("remove-own", false);
    assert_eq!(own.remove().unwrap(), 10);
    assert!(!own_dir.join(pack).exists());
    assert_eq!(own.status_json()["phase"], "off");

    let (shared, shared_dir, pack) = cache("remove-shared", true);
    assert_eq!(shared.remove().unwrap(), 0);
    assert!(shared_dir.join(pack).exists(), "the launcher's files stay");
    assert!(!shared.serving());
}

#[test]
fn status_for_the_window() {
    let (c, _, _) = cache("status", true);
    let s = c.status_json();
    assert_eq!(s["on"], true);
    assert_eq!(s["shared"], true);
    assert_eq!(s["busy"], false);
    c.pause().unwrap();
    assert_eq!(c.status_json()["phase"], "paused");
    assert!(!c.wants_download());
    c.turn_on().unwrap();
    assert!(c.wants_download());
}
