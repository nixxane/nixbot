//! NIXBOT_KEY_FILE (sys.rs): a server with no keyring seals logins with a key from a file. Saved
//! `plain:` logins are sealed at start, the .bak copy too, and Move to VPS rows are saved sealed.
//! Its own test binary: the variable is set for the whole process. Files go to out/test-data.

use nix_native::{fleet, sys};
use serde_json::{json, Value};

fn row(id: &str, login: &str, password: &str) -> Value {
    json!({ "Id": id, "Label": id, "Group": "", "Server": "", "Character": id, "LoginProtected": sys::plain(login), "PasswordProtected": sys::plain(password), "LoadBot": true })
}

/// The saved (login, password) values of an account, as accounts.json holds them.
fn login_of(accounts: &std::path::Path, id: &str) -> (String, String) {
    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(accounts).unwrap()).unwrap();
    let r = rows.iter().find(|r| r["Id"] == id).unwrap();
    (r["LoginProtected"].as_str().unwrap().into(), r["PasswordProtected"].as_str().unwrap().into())
}

#[test]
fn logins_are_sealed_with_the_key_file() {
    let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("key-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (data, keys) = (d.join("data"), d.join("keys"));
    std::fs::create_dir_all(&data).unwrap();
    let key = keys.join("nixbot.key");
    std::env::set_var("NIXDECK_DATA_DIR", &data);
    std::env::set_var("LOCALAPPDATA", &data);
    std::env::set_var("NIXDECK_OUT_DIR", d.join("out"));
    std::env::set_var("NIXBOT_KEYSTORE", "off");
    std::env::set_var("NIXBOT_KEY_FILE", &key);

    if cfg!(windows) {
        // Windows keeps DPAPI: the key file is not used.
        assert!(!sys::protect("x").unwrap().starts_with(sys::SEALED));
        return;
    }
    assert!(sys::seals());
    assert!(sys::storage_text().contains("NIXBOT_KEY_FILE"), "{}", sys::storage_text());

    // A server that ran without a key file: plain logins in accounts.json and in its .bak.
    let accounts = data.join("accounts.json");
    let plain = serde_json::to_string(&vec![row("alpha", "alpha-login", "alpha-pw"), row("beta", "beta-login", "beta-pw")]).unwrap();
    sys::write_private(&accounts, plain.as_bytes()).unwrap();
    sys::write_private(&data.join("accounts.json.bak"), plain.as_bytes()).unwrap();

    assert_eq!(fleet::seal_saved_logins().unwrap(), 2);
    assert!(key.exists(), "the key file is made on first use");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
    }
    for f in ["accounts.json", "accounts.json.bak"] {
        let text = std::fs::read_to_string(data.join(f)).unwrap();
        assert!(!text.contains(sys::PLAIN) && !text.contains(&sys::plain("alpha-pw")), "{f} still holds a plain login");
    }
    let (l, p) = login_of(&accounts, "beta");
    assert!(l.starts_with(sys::SEALED) && p.starts_with(sys::SEALED));
    assert_eq!((sys::unprotect(&l).unwrap(), sys::unprotect(&p).unwrap()), ("beta-login".into(), "beta-pw".into()));
    // Nothing left to seal: a second start changes nothing.
    assert_eq!(fleet::seal_saved_logins().unwrap(), 0);

    // Move to VPS sends `plain:` rows: they are saved sealed.
    fleet::import_accounts(&[json!({ "row": row("gamma", "gamma-login", "gamma-pw"), "profile": null, "stock": null })]).unwrap();
    let text = std::fs::read_to_string(&accounts).unwrap();
    assert!(!text.contains(sys::PLAIN), "an imported login was saved plain");
    let (_, p) = login_of(&accounts, "gamma");
    assert!(p.starts_with(sys::SEALED));
    assert_eq!(sys::unprotect(&p).unwrap(), "gamma-pw");

    let _ = std::fs::remove_dir_all(&d);
}
