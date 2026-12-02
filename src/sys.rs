//! This process's memory, and the saved logins (and the alert webhook):
//! - Windows: encrypted for the Windows user (DPAPI).
//! - macOS: in the Keychain; Linux with a desktop: in its keyring (Secret Service). The file then
//!   holds `keystore:` and the item's name only.
//! - Elsewhere (a server with no keyring) and in a VPS export: `plain:` + base64, NOT encrypted: such
//!   a file must be readable by its owner only (`write_private`).

use anyhow::{anyhow, Result};

/// A secret kept in the system's password store: `KEYSTORE` + the item's name.
pub const KEYSTORE: &str = "keystore:";

/// A secret stored without encryption (`nix-export` writes these for a Linux host). Base64
/// never contains ':', so it cannot be mistaken for a DPAPI blob.
pub const PLAIN: &str = "plain:";

/// A value as `PLAIN` + base64 of its UTF-8.
pub fn plain(value: &str) -> String {
    use base64::Engine;
    format!("{PLAIN}{}", base64::engine::general_purpose::STANDARD.encode(value.as_bytes()))
}

/// A saved secret read back: a `plain:` value, a password-store item, or (Windows) a DPAPI blob.
pub fn unprotect(stored: &str) -> Result<String> {
    if let Some(b64) = stored.strip_prefix(PLAIN) {
        return Ok(String::from_utf8(b64_decode(b64)?)?);
    }
    if let Some(name) = stored.strip_prefix(KEYSTORE) {
        return keystore::get(name);
    }
    os::unprotect(stored)
}

/// A secret to save: DPAPI on Windows; the system's password store on macOS and a Linux desktop;
/// else (no store) a `plain:` value, which only a file readable by its owner may hold.
pub fn protect(value: &str) -> Result<String> {
    os::protect(value)
}

/// A saved secret no longer needed (an account removed, a login or webhook replaced): its
/// password-store item is deleted. Other kinds live in the file only.
pub fn forget(stored: &str) {
    if let Some(name) = stored.strip_prefix(KEYSTORE) {
        keystore::delete(name);
    }
}

/// Where `protect` keeps secrets on this machine, in words for the windows.
pub fn storage_text() -> &'static str {
    if cfg!(windows) {
        "encrypted for your Windows user"
    } else if store_on() {
        if cfg!(target_os = "macos") {
            "in the macOS Keychain (the accounts file holds only a reference to it)"
        } else {
            "in your desktop's keyring (Secret Service; the accounts file holds only a reference to it)"
        }
    } else {
        "in the accounts file, readable by you only but NOT encrypted: no keyring was found on this system"
    }
}

/// Write a file only its owner may read (Unix mode 600; on Windows the user's own folder already
/// is), whole: a temporary file first, then renamed over `path`.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension(match path.extension().and_then(|e| e.to_str()) {
        Some(e) => format!("{e}.tmp"),
        None => "tmp".into(),
    });
    let _ = std::fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    make_private(path)
}

/// An existing file made readable by its owner only (Unix; nothing to do on Windows).
pub fn make_private(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    let _ = path;
    Ok(())
}

/// A new password-store item name: 24 hex characters, unique enough for one user's logins.
#[allow(dead_code)]
fn new_item_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let a = h.finish();
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(a ^ std::process::id() as u64);
    format!("{a:016x}{:08x}", h.finish() as u32)
}

/// The password store is used when there is one, unless NIXBOT_KEYSTORE=off (logins then stay in
/// the private accounts file, as on a server). CI sets it: macOS asks before another program (the
/// tests start nix-export) reads a Keychain item, and nobody is there to answer.
fn store_on() -> bool {
    std::env::var("NIXBOT_KEYSTORE").map_or(true, |v| v != "off") && keystore::available()
}

/// The macOS Keychain: generic passwords of the service "nixbot".
#[cfg(target_os = "macos")]
mod keystore {
    use anyhow::Result;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    const SERVICE: &str = "nixbot";

    pub fn available() -> bool {
        true
    }

    pub fn put(value: &str) -> Result<String> {
        let name = super::new_item_name();
        set_generic_password(SERVICE, &name, value.as_bytes())?;
        Ok(name)
    }

    pub fn get(name: &str) -> Result<String> {
        Ok(String::from_utf8(get_generic_password(SERVICE, name)?)?)
    }

    pub fn delete(name: &str) {
        let _ = delete_generic_password(SERVICE, name);
    }
}

/// A Linux desktop's keyring through the Secret Service (GNOME Keyring, KWallet): items with the
/// attributes application=nixbot and name=<item name>, in the default collection.
#[cfg(target_os = "linux")]
mod keystore {
    use std::{collections::HashMap, sync::OnceLock};

    use anyhow::{anyhow, Result};
    use secret_service::{blocking::SecretService, EncryptionType};

    fn attributes(name: &str) -> HashMap<&str, &str> {
        HashMap::from([("application", "nixbot"), ("name", name)])
    }

    fn connect<'a>() -> Result<SecretService<'a>> {
        Ok(SecretService::connect(EncryptionType::Dh)?)
    }

    /// A session with a keyring (asked once): none on a server without a desktop session.
    pub fn available() -> bool {
        static A: OnceLock<bool> = OnceLock::new();
        *A.get_or_init(|| connect().and_then(|ss| Ok(ss.get_default_collection().map(|_| ())?)).is_ok())
    }

    pub fn put(value: &str) -> Result<String> {
        let ss = connect()?;
        let c = ss.get_default_collection()?;
        c.ensure_unlocked()?;
        let name = super::new_item_name();
        c.create_item(&format!("nixbot login {name}"), attributes(&name), value.as_bytes(), true, "text/plain")?;
        Ok(name)
    }

    pub fn get(name: &str) -> Result<String> {
        let ss = connect()?;
        let found = ss.search_items(attributes(name))?;
        let item = match found.unlocked.into_iter().next() {
            Some(i) => i,
            None => {
                let i = found.locked.into_iter().next().ok_or_else(|| anyhow!("the keyring has no saved login {name}"))?;
                i.ensure_unlocked()?;
                i
            }
        };
        Ok(String::from_utf8(item.get_secret()?)?)
    }

    pub fn delete(name: &str) {
        let Ok(ss) = connect() else { return };
        let Ok(found) = ss.search_items(attributes(name)) else { return };
        for i in found.unlocked.iter().chain(found.locked.iter()) {
            let _ = i.delete();
        }
    }
}

/// No password store here (Windows uses DPAPI instead; other systems have none).
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod keystore {
    use anyhow::{bail, Result};

    pub fn available() -> bool {
        false
    }

    #[allow(dead_code)]
    pub fn put(_: &str) -> Result<String> {
        bail!("no password store on this system")
    }

    pub fn get(name: &str) -> Result<String> {
        bail!("the login {name} was saved in another system's password store")
    }

    pub fn delete(_: &str) {}
}

/// Freed heap memory the allocator still holds goes back to the system. glibc keeps what a big
/// parse freed (the references JSON: ~300 MB at its peak, 14 MB kept) unless asked; elsewhere
/// there is nothing to do. A few milliseconds: called after big loads and once a minute.
pub fn trim_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::malloc_trim(0);
    }
}

/// Fewer heaps for the allocator (glibc gives each busy thread its own, up to 8 per core, and each
/// keeps what its thread freed). Call first in main, before any thread starts.
pub fn limit_arenas() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
}

/// (working set MB, private bytes MB) of this process.
pub fn memory() -> (f64, f64) {
    os::memory()
}

fn mb(bytes: u64) -> f64 {
    (bytes as f64 / 1048576.0 * 10.0).round() / 10.0
}

#[cfg(not(windows))]
mod os {
    use anyhow::{bail, Result};

    pub fn unprotect(_: &str) -> Result<String> {
        bail!("this login is DPAPI-protected and can only be read on the Windows PC that saved it: export it with nix-export there")
    }

    /// The password store when there is one, else `plain:` (the file is written private).
    pub fn protect(value: &str) -> Result<String> {
        if super::store_on() {
            if let Ok(name) = super::keystore::put(value) {
                return Ok(format!("{}{name}", super::KEYSTORE));
            }
        }
        Ok(super::plain(value))
    }

    /// (resident MB, anonymous resident MB) from /proc/self/status: the closest to Windows'
    /// working set and private bytes.
    pub fn memory() -> (f64, f64) {
        let Ok(text) = std::fs::read_to_string("/proc/self/status") else { return (0.0, 0.0) };
        let kb = |key: &str| text.lines().find_map(|l| l.strip_prefix(key)).and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0);
        (super::mb(kb("VmRSS:") * 1024), super::mb(kb("RssAnon:") * 1024))
    }
}

#[cfg(windows)]
mod os {
    use anyhow::{anyhow, Result};
    use super::b64_decode;
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
            Threading::GetCurrentProcess,
        },
    };

    pub fn memory() -> (f64, f64) {
        unsafe {
            let mut c = PROCESS_MEMORY_COUNTERS_EX::default();
            let ok = K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                std::mem::size_of_val(&c) as u32,
            )
            .as_bool();
            if !ok {
                return (0.0, 0.0);
            }
            (super::mb(c.WorkingSetSize as u64), super::mb(c.PrivateUsage as u64))
        }
    }

    /// Accounts.cs: base64 → DPAPI (CurrentUser, entropy "NixDeck.login.v1") → UTF-8.
    pub fn unprotect(b64: &str) -> Result<String> {
        let mut data = b64_decode(b64)?;
        let mut entropy = b"NixDeck.login.v1".to_vec();
        unsafe {
            let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
            let ent = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_mut_ptr() };
            let mut out = CRYPT_INTEGER_BLOB::default();
            CryptUnprotectData(&input, None, Some(&ent), None, None, 0, &mut out).map_err(|e| anyhow!("DPAPI: {e}"))?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
            Ok(String::from_utf8(bytes)?)
        }
    }

    /// Accounts.cs: UTF-8 → DPAPI (CurrentUser, entropy "NixDeck.login.v1") → base64.
    pub fn protect(value: &str) -> Result<String> {
        use base64::Engine;
        let mut data = value.as_bytes().to_vec();
        let mut entropy = b"NixDeck.login.v1".to_vec();
        unsafe {
            let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_mut_ptr() };
            let ent = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_mut_ptr() };
            let mut out = CRYPT_INTEGER_BLOB::default();
            CryptProtectData(&input, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).map_err(|e| anyhow!("DPAPI: {e}"))?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
            Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
        }
    }

}

fn b64_decode(s: &str) -> Result<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let v = T.iter().position(|&t| t == c).ok_or_else(|| anyhow!("bad base64"))? as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}
