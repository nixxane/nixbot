//! Running the fleet on a Linux host: plain logins, the remote list that keeps this PC's deck off
//! those characters, nix-export and a nix-fleet dry run. Everything in a temporary folder
//! (NIXDECK_DATA_DIR) with made-up logins: never the player's own accounts or profiles, and
//! nothing connects to a server. One test, because the folder is a process-wide setting.

use std::{path::Path, process::Command};

use nix_native::{fleet, logfile, sys};
use serde_json::{json, Value};

fn row(id: &str, label: &str, character: &str, login: &str, password: &str) -> Value {
    json!({
        "Id": id, "Label": label, "Group": "Farm", "LoadBot": true,
        "LoginProtected": sys::protect(login).unwrap(), "PasswordProtected": sys::protect(password).unwrap(),
        "AutoLogin": false, "Server": "", "Character": character, "HuntOnEnter": false, "MuteAlerts": false, "BotProfile": "", "Unverified": false,
    })
}

fn read(p: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))).unwrap()
}

#[test]
fn utc_dates_without_the_os() {
    // UTC dates without the OS (logfile::iso_of): epoch, a leap day, the end of a year.
    assert_eq!(logfile::iso_of(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(logfile::iso_of(951_782_400_123), "2000-02-29T00:00:00.123Z");
    assert_eq!(logfile::iso_of(1_798_761_599_999), "2026-12-31T23:59:59.999Z");
    assert_eq!(logfile::iso_now().len(), 24);
}

#[test]
fn vps_export_remote_list_and_dry_run() {
    // Plain values: what nix-export writes for Linux, read back on every platform.
    let p = sys::plain("pässword:1");
    assert!(p.starts_with(sys::PLAIN) && !p.contains("pässword"));
    assert_eq!(sys::unprotect(&p).unwrap(), "pässword:1");
    #[cfg(not(windows))]
    assert!(sys::unprotect("AQAAANCMnd8BFdERjHoAwE/Cl+s=").is_err(), "a DPAPI value cannot be read off Windows");

    let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("vps-{}", std::process::id()));
    let (pc, out) = (base.join("pc"), base.join("export"));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(pc.join("headless").join("profiles")).unwrap();
    // SAFETY: the only running test in this binary that does; nothing else reads the environment concurrently.
    unsafe { std::env::set_var("NIXDECK_DATA_DIR", &pc) };
    let rows = vec![
        row("aaaaaaaaaaaa", "farmA", "CharA", "login-a@example.test", "pw-a"),
        row("bbbbbbbbbbbb", "homeacct", "Mine", "login-n@example.test", "pw-n"),
        row("cccccccccccc", "farmC", "", "login-c@example.test", "pw-c"),
    ];
    std::fs::write(pc.join("accounts.json"), serde_json::to_string_pretty(&rows).unwrap()).unwrap();
    let hex = |n: &str| n.bytes().map(|b| format!("{b:02x}")).collect::<String>();
    for n in ["CharA", "Mine"] {
        std::fs::write(pc.join("headless").join("profiles").join(format!("{}.json", hex(n))), r#"{"settings":{}}"#).unwrap();
    }

    // Gold storage on homeacct's character, which stays here: the export warns.
    std::fs::write(pc.join("gold-storage.json"), r#"{"storage":"Mine","trigger":1000000000,"keep":100000000,"allow":""}"#).unwrap();
    let warn = Command::new(env!("CARGO_BIN_EXE_nix-export")).args(["--out", out.to_str().unwrap(), "--no-mark", "--exclude", "homeacct"]).env("NIXDECK_DATA_DIR", &pc).output().unwrap();
    let said = String::from_utf8_lossy(&warn.stdout);
    assert!(warn.status.success() && said.contains("gold storage character Mine stays on this PC"), "{said}");
    // The storage character moves with its depositors: fine, and the settings go along.
    std::fs::write(pc.join("gold-storage.json"), r#"{"storage":"CharA","trigger":1000000000,"keep":100000000,"allow":""}"#).unwrap();

    // nix-export: homeacct stays home, the rest is written with plain logins, and marked remote.
    let exp = Command::new(env!("CARGO_BIN_EXE_nix-export"))
        .args(["--out", out.to_str().unwrap(), "--host", "test-vps", "--exclude", "homeacct"])
        .env("NIXDECK_DATA_DIR", &pc)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&exp.stdout).to_string() + &String::from_utf8_lossy(&exp.stderr);
    assert!(exp.status.success(), "{said}");
    assert!(said.contains("plain text"), "warns about the passwords: {said}");
    assert!(said.contains("Gold storage: CharA goes to the VPS") && said.contains("Mine stay(s) here"), "{said}");
    assert!(!said.contains("pw-a") && !said.contains("login-a"), "never prints a login: {said}");
    let vps = out.join("nixdeck-vps");
    assert_eq!(read(&vps.join("gold-storage.json"))["storage"], "CharA");
    let exported = read(&vps.join("accounts.json"));
    let labels: Vec<&str> = exported.as_array().unwrap().iter().map(|r| r["Label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["farmA", "farmC"]);
    assert_eq!(sys::unprotect(exported[0]["PasswordProtected"].as_str().unwrap()).unwrap(), "pw-a");
    assert!(exported[0]["LoginProtected"].as_str().unwrap().starts_with(sys::PLAIN));
    assert!(vps.join("headless").join("profiles").join(format!("{}.json", hex("CharA"))).exists());
    assert!(!vps.join("headless").join("profiles").join(format!("{}.json", hex("Mine"))).exists(), "homeacct's profile stays home");

    // This PC's deck refuses the exported characters, not homeacct.
    let remote = read(&fleet::remote_path().unwrap());
    assert_eq!(remote["host"], "test-vps");
    let accounts = fleet::saved_accounts().unwrap();
    let by = |id: &str| accounts.iter().find(|a| a.id == id).unwrap().clone();
    let err = fleet::check_not_remote(&by("aaaaaaaaaaaa")).unwrap_err().to_string();
    assert!(err.contains("test-vps") && err.contains("--unmark"), "{err}");
    assert!(fleet::check_not_remote(&by("bbbbbbbbbbbb")).is_ok());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(async {
        let f = fleet::Fleet::new("http://127.0.0.1:9/api").unwrap();
        assert!(f.start("aaaaaaaaaaaa", false).unwrap_err().to_string().contains("runs on test-vps"));
        let snap = f.snapshot();
        let rows = snap["accounts"].as_array().unwrap();
        assert_eq!(rows.iter().find(|r| r["id"] == "aaaaaaaaaaaa").unwrap()["remote"], "test-vps");
        assert!(rows.iter().find(|r| r["id"] == "bbbbbbbbbbbb").unwrap().get("remote").is_none());
    });
    let un = Command::new(env!("CARGO_BIN_EXE_nix-export")).arg("--unmark").env("NIXDECK_DATA_DIR", &pc).output().unwrap();
    assert!(un.status.success());
    assert!(!fleet::remote_path().unwrap().exists());
    assert!(fleet::check_not_remote(&by("aaaaaaaaaaaa")).is_ok());
    // push.ps1 exports with --no-mark and marks from the export once the VPS has it.
    let mark = Command::new(env!("CARGO_BIN_EXE_nix-export")).args(["--mark-from", out.to_str().unwrap(), "--host", "vps2"]).env("NIXDECK_DATA_DIR", &pc).output().unwrap();
    assert!(mark.status.success(), "{}", String::from_utf8_lossy(&mark.stderr));
    assert_eq!(fleet::remote().1, ["aaaaaaaaaaaa", "cccccccccccc"]);
    assert!(fleet::check_not_remote(&by("bbbbbbbbbbbb")).is_ok());
    std::fs::remove_file(fleet::remote_path().unwrap()).unwrap();

    // The same export as a library (NIX Deck's Move to VPS): only the chosen rows, the logins
    // plain in memory, each with its profile; nothing written.
    let b = nix_native::export::bundle(&|r: &Value| r["Id"] == "aaaaaaaaaaaa").unwrap();
    assert_eq!(b.rows.len(), 1);
    assert_eq!(sys::unprotect(b.rows[0]["LoginProtected"].as_str().unwrap()).unwrap(), "login-a@example.test");
    assert!(b.rows[0]["PasswordProtected"].as_str().unwrap().starts_with(sys::PLAIN));
    assert_eq!(b.characters, ["CharA"]);
    assert_eq!(b.left_out, ["Mine", "farmC"]);
    assert_eq!(b.profiles, [("CharA".to_string(), r#"{"settings":{}}"#.to_string())]);
    assert_eq!(b.ids, [json!({ "id": "aaaaaaaaaaaa", "label": "farmA", "character": "CharA" })]);
    let p = nix_native::export::payload(&b, true);
    assert_eq!((p["start"].clone(), p["accounts"].as_array().unwrap().len()), (json!(true), 1));
    assert_eq!(p["accounts"][0]["profile"], r#"{"settings":{}}"#);
    assert!(p["accounts"][0]["stock"].is_null());
    let none = nix_native::export::bundle(&|r: &Value| r["Id"] == "cccccccccccc").unwrap();
    assert!(none.profiles.is_empty() && none.missing_profiles == ["farmC"], "the label names a row with no character");

    // remote.json as Move to VPS and Bring back keep it: one host at a time.
    fleet::add_remote("vps-a", &b.ids).unwrap();
    fleet::add_remote("vps-a", &none.ids).unwrap();
    fleet::add_remote("vps-a", &b.ids).unwrap();
    assert_eq!(fleet::remote(), ("vps-a".to_string(), vec!["aaaaaaaaaaaa".to_string(), "cccccccccccc".to_string()]));
    assert!(fleet::add_remote("vps-b", &b.ids).unwrap_err().to_string().contains("vps-a"), "another host waits until these come back");
    assert!(fleet::check_not_remote(&by("aaaaaaaaaaaa")).unwrap_err().to_string().contains("vps-a"));
    fleet::remove_remote(&["aaaaaaaaaaaa".to_string()]).unwrap();
    assert!(fleet::check_not_remote(&by("aaaaaaaaaaaa")).is_ok());
    assert_eq!(fleet::remote().1, ["cccccccccccc"]);
    fleet::remove_remote(&["cccccccccccc".to_string()]).unwrap();
    assert!(!fleet::remote_path().unwrap().exists(), "the list goes when nobody is on it");

    // nix-fleet on the export, as the VPS runs it: a dry run lists both, starts nothing.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(vps.join("accounts.json")).unwrap().permissions().mode() & 0o777, 0o600);
        std::fs::set_permissions(vps.join("accounts.json"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let open = Command::new(env!("CARGO_BIN_EXE_nix-fleet")).args(["run", "--dry-run", "--data", vps.to_str().unwrap()]).output().unwrap();
        assert!(!open.status.success() && String::from_utf8_lossy(&open.stderr).contains("chmod 600"), "a readable login file is refused");
        std::fs::set_permissions(vps.join("accounts.json"), std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let dry = Command::new(env!("CARGO_BIN_EXE_nix-fleet"))
        .args(["run", "--dry-run", "--data", vps.to_str().unwrap(), "--api", "http://127.0.0.1:9/api"])
        .env_remove("NIXDECK_DATA_DIR")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&dry.stdout).to_string() + &String::from_utf8_lossy(&dry.stderr);
    assert!(dry.status.success(), "{said}");
    assert!(said.contains("gold storage: CharA runs here"), "{said}");
    assert!(said.contains("2 of 2") && said.contains("would start farmA") && said.contains("missing (defaults)"), "{said}");
    assert!(!said.contains("pw-") && !said.contains("login-"), "never prints a login: {said}");
    let status = read(&vps.join("status.json"));
    assert_eq!(status["dryRun"], true);
    assert_eq!(status["accounts"][1]["character"], "farmC", "the label when no character is saved");
    let table = Command::new(env!("CARGO_BIN_EXE_nix-fleet")).args(["status", "--data", vps.to_str().unwrap()]).output().unwrap();
    let table = String::from_utf8_lossy(&table.stdout);
    assert!(table.contains("DRY RUN") && table.contains("farmA") && table.contains("dry-run"), "{table}");

    let _ = std::fs::remove_dir_all(&base);
}
