//! Saved secrets (sys.rs): a login saved and read back on this system, forgotten cleanly, and the
//! files that may hold one written readable by their owner only (Unix). Files go to out/test-data.

use nix_native::sys;

fn scratch(name: &str) -> std::path::PathBuf {
    let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("secrets-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_login_saved_is_read_back_and_never_kept_readable() {
    let stored = sys::protect("hunter2 är ok").unwrap();
    assert_ne!(stored, "hunter2 är ok", "never the login itself");
    assert_eq!(sys::unprotect(&stored).unwrap(), "hunter2 är ok");
    // How it is kept says so in the windows: encrypted, a store, or the private file.
    let text = sys::storage_text();
    if stored.starts_with(sys::PLAIN) {
        assert!(text.contains("NOT encrypted"), "{text}");
    } else if stored.starts_with(sys::SEALED) {
        assert!(text.contains("Keychain") || text.contains("keyring"), "{text}");
    } else {
        assert!(cfg!(windows) && text.contains("Windows user"), "{text}");
    }
    sys::forget(&stored);
    if stored.starts_with(sys::KEYSTORE) {
        assert!(sys::unprotect(&stored).is_err(), "a forgotten store item is gone");
    }
    // A `plain:` value from a VPS export reads on every system.
    assert_eq!(sys::unprotect(&sys::plain("vps")).unwrap(), "vps");
}

#[test]
fn sealed_logins_are_new_each_time_and_tampering_is_caught() {
    // A damaged value is an error on every system, never a panic.
    assert!(sys::unprotect(&format!("{}AAAA", sys::SEALED)).is_err());
    let a = sys::protect("same login").unwrap();
    if !a.starts_with(sys::SEALED) {
        return; // Windows, or no keyring here: nothing sealed.
    }
    // One key for every login: a second one seals with the same key, under a new nonce.
    let b = sys::protect("same login").unwrap();
    assert_ne!(a, b);
    assert_eq!(sys::unprotect(&b).unwrap(), "same login");
    use base64::Engine;
    let e = base64::engine::general_purpose::STANDARD;
    let mut raw = e.decode(&a[sys::SEALED.len()..]).unwrap();
    *raw.last_mut().unwrap() ^= 1;
    let err = sys::unprotect(&format!("{}{}", sys::SEALED, e.encode(raw))).unwrap_err().to_string();
    assert!(err.contains("another computer"), "{err}");
}

#[test]
fn private_files_are_for_their_owner_only() {
    let d = scratch("files");
    let f = d.join("accounts.json");
    std::fs::write(&f, "old").unwrap();
    sys::write_private(&f, b"[]").unwrap();
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "[]");
    assert!(!d.join("accounts.json.tmp").exists(), "no temporary file left");
    let other = d.join("copy.bak");
    std::fs::write(&other, "x").unwrap();
    sys::make_private(&other).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&f, &other] {
            assert_eq!(std::fs::metadata(p).unwrap().permissions().mode() & 0o777, 0o600, "{}", p.display());
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}
