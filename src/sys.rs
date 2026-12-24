//! This process's memory, and the saved logins (and the alert webhook):
//! - Windows: encrypted for the Windows user (DPAPI).
//! - macOS and a Linux desktop: `sealed:` in the file, encrypted (ChaCha20-Poly1305) with one key
//!   kept in the Keychain or the desktop's keyring (Secret Service). One item for every login: macOS
//!   asks once per program (and per update of it) to let it read that key, not once per login.
//!   Logins saved before were each a store item, `keystore:` + its name: still read.
//! - A server with NIXBOT_KEY_FILE set: `sealed:` too, with the key kept in that file instead (made
//!   on first use, readable by its owner only). The key can live apart from the accounts file, so a
//!   copy or backup of accounts.json alone gives no login away.
//! - Elsewhere (a server with no keyring) and in a VPS export: `plain:` + base64, NOT encrypted: such
//!   a file must be readable by its owner only (`write_private`).

use anyhow::{anyhow, Result};

/// A secret kept in the system's password store: `KEYSTORE` + the item's name (saved before
/// `SEALED`; read, never written now).
pub const KEYSTORE: &str = "keystore:";

/// A secret encrypted with the key in the password store: `SEALED` + base64 of nonce and ciphertext.
pub const SEALED: &str = "sealed:";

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
    if let Some(b64) = stored.strip_prefix(SEALED) {
        return unseal(b64);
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
/// password-store item is deleted. Other kinds (`sealed:` too) live in the file only.
pub fn forget(stored: &str) {
    if let Some(name) = stored.strip_prefix(KEYSTORE) {
        keystore::delete(name);
    }
}

/// Where `protect` keeps secrets on this machine, in words for the windows.
pub fn storage_text() -> &'static str {
    if cfg!(windows) {
        "encrypted for your Windows user"
    } else if key_file().is_some() {
        "in the accounts file, encrypted with the key in the file NIXBOT_KEY_FILE names"
    } else if store_on() {
        if cfg!(target_os = "macos") {
            "in the accounts file, encrypted with a key kept in the macOS Keychain"
        } else {
            "in the accounts file, encrypted with a key kept in your desktop's keyring (Secret Service)"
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

/// The password store is used when there is one, unless NIXBOT_KEYSTORE=off (logins then stay in
/// the private accounts file, as on a server). CI sets it: macOS asks before another program (the
/// tests start nix-export) reads a Keychain item, and nobody is there to answer.
fn store_on() -> bool {
    std::env::var("NIXBOT_KEYSTORE").map_or(true, |v| v != "off") && keystore::available()
}

/// The file that holds the sealing key on a server with no keyring: NIXBOT_KEY_FILE, when set.
/// Windows keeps DPAPI.
fn key_file() -> Option<std::path::PathBuf> {
    if cfg!(windows) {
        return None;
    }
    std::env::var_os("NIXBOT_KEY_FILE").filter(|v| !v.is_empty()).map(std::path::PathBuf::from)
}

/// Whether logins saved now are sealed rather than `plain:` (a key file, or the password store).
pub fn seals() -> bool {
    !cfg!(windows) && (key_file().is_some() || store_on())
}

/// The key in NIXBOT_KEY_FILE (base64 of 32 bytes), made the first time. A key file that exists
/// but is damaged is an error, never replaced: that would lose every login sealed with it.
#[cfg(unix)]
fn key_from_file(path: &std::path::Path) -> Result<[u8; 32]> {
    use anyhow::Context;
    use base64::Engine;
    match std::fs::read_to_string(path) {
        Ok(text) => b64_decode(text.trim())
            .ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .ok_or_else(|| anyhow!("the key file {} is damaged (it must hold the base64 of 32 bytes)", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            use chacha20poly1305::{aead::OsRng, ChaCha20Poly1305, KeyInit};
            let new: [u8; 32] = ChaCha20Poly1305::generate_key(&mut OsRng).into();
            if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
            }
            write_private(path, format!("{}\n", base64::engine::general_purpose::STANDARD.encode(new)).as_bytes())
                .with_context(|| format!("Cannot write the key file {}", path.display()))?;
            Ok(new)
        }
        Err(e) => Err(e).with_context(|| format!("Cannot read the key file {}", path.display())),
    }
}

/// The item that holds the sealing key.
#[cfg(unix)]
const KEY_ITEM: &str = "key";

/// The sealing key, from the password store; made and stored the first time. Kept for the process
/// once read (one Keychain prompt per program); a failure is not kept, so a later try may work.
#[cfg(unix)]
fn key() -> Result<[u8; 32]> {
    static KEY: std::sync::Mutex<Option<[u8; 32]>> = std::sync::Mutex::new(None);
    let mut k = KEY.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = *k {
        return Ok(k);
    }
    // One process at a time decides whether the key exists: two first saves must not make two keys.
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(std::env::temp_dir().join("nixbot-key.lock"))?;
    lock.lock()?;
    if let Some(path) = key_file() {
        let found = key_from_file(&path)?;
        *k = Some(found);
        return Ok(found);
    }
    let found: [u8; 32] = match keystore::find(KEY_ITEM)? {
        Some(text) => b64_decode(text.trim())?.try_into().map_err(|_| anyhow!("the stored nixbot key is damaged"))?,
        None => {
            use base64::Engine;
            use chacha20poly1305::{aead::OsRng, ChaCha20Poly1305, KeyInit};
            let new: [u8; 32] = ChaCha20Poly1305::generate_key(&mut OsRng).into();
            keystore::create(KEY_ITEM, &base64::engine::general_purpose::STANDARD.encode(new))?;
            new
        }
    };
    *k = Some(found);
    Ok(found)
}

/// A secret encrypted with the store's key, as `SEALED` + base64(nonce, ciphertext).
#[cfg(unix)]
fn seal(value: &str) -> Result<String> {
    use base64::Engine;
    use chacha20poly1305::{
        aead::{Aead, AeadCore, OsRng},
        ChaCha20Poly1305, Key, KeyInit,
    };
    let c = ChaCha20Poly1305::new(Key::from_slice(&key()?));
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let mut out = nonce.to_vec();
    out.extend(c.encrypt(&nonce, value.as_bytes()).map_err(|_| anyhow!("sealing the login failed"))?);
    Ok(format!("{SEALED}{}", base64::engine::general_purpose::STANDARD.encode(out)))
}

#[cfg(unix)]
fn unseal(b64: &str) -> Result<String> {
    use chacha20poly1305::{aead::Aead, ChaCha20Poly1305, Key, KeyInit, Nonce};
    let b = b64_decode(b64)?;
    if b.len() < 12 + 16 {
        anyhow::bail!("a damaged sealed login");
    }
    let c = ChaCha20Poly1305::new(Key::from_slice(&key()?));
    let plain = c.decrypt(Nonce::from_slice(&b[..12]), &b[12..]).map_err(|_| anyhow!("this login was saved with another computer's or user's key: enter it again, or move accounts with nix-export"))?;
    Ok(String::from_utf8(plain)?)
}

#[cfg(not(unix))]
fn unseal(_: &str) -> Result<String> {
    anyhow::bail!("this login was saved on a Mac or Linux desktop and can only be read there: export it with nix-export there")
}

/// The macOS Keychain: generic passwords of the service "nixbot".
#[cfg(target_os = "macos")]
mod keystore {
    use anyhow::Result;
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    /// errSecItemNotFound: no such item (any other error, a refused prompt included, is not "none").
    const NOT_FOUND: i32 = -25300;

    const SERVICE: &str = "nixbot";

    pub fn available() -> bool {
        true
    }

    pub fn find(name: &str) -> Result<Option<String>> {
        match get_generic_password(SERVICE, name) {
            Ok(b) => Ok(Some(String::from_utf8(b)?)),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn create(name: &str, value: &str) -> Result<()> {
        set_generic_password(SERVICE, name, value.as_bytes())?;
        Ok(())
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

    pub fn create(name: &str, value: &str) -> Result<()> {
        let ss = connect()?;
        let c = ss.get_default_collection()?;
        c.ensure_unlocked()?;
        c.create_item(&format!("nixbot {name}"), attributes(name), value.as_bytes(), false, "text/plain")?;
        Ok(())
    }

    pub fn find(name: &str) -> Result<Option<String>> {
        let ss = connect()?;
        let found = ss.search_items(attributes(name))?;
        let item = match found.unlocked.into_iter().next() {
            Some(i) => i,
            None => {
                let Some(i) = found.locked.into_iter().next() else { return Ok(None) };
                i.ensure_unlocked()?;
                i
            }
        };
        Ok(Some(String::from_utf8(item.get_secret()?)?))
    }

    pub fn get(name: &str) -> Result<String> {
        find(name)?.ok_or_else(|| anyhow!("the keyring has no saved login {name}"))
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
///
/// Also a fixed mmap threshold: glibc raises it to the largest block freed so far (up to 32 MB),
/// after which multi-MB blocks (an entry's frames and their parse) come from the heap and stay
/// with it. Fixed at 256 KB, each such block is its own mapping and goes back when freed.
///
/// And no transparent huge pages for this process: where the system has them "always", the kernel
/// backs a heap's reserved memory with whole 2 MB pages however little of each is used (160 MB of
/// a 79-character fleet's 313 MB, tried under mimalloc).
pub fn limit_arenas() {
    #[cfg(target_os = "linux")]
    unsafe {
        libc::prctl(libc::PR_SET_THP_DISABLE, 1, 0, 0, 0);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
        libc::mallopt(libc::M_MMAP_THRESHOLD, MMAP_THRESHOLD as libc::c_int);
    }
}

/// Blocks from this size on are mapped on their own (glibc, limit_arenas).
pub const MMAP_THRESHOLD: usize = 256 << 10;

/// Bytes the program holds now, counted by `Counting` when the binary runs on it (nix-fleet does).
static IN_USE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// An allocator that counts the bytes in use around another one. The system allocators outside
/// glibc say nothing about their heap; this tells the same number on every system.
pub struct Counting<A>(pub A);

// SAFETY: every call is passed to the inner allocator unchanged; only a counter is kept beside it.
unsafe impl<A: std::alloc::GlobalAlloc> std::alloc::GlobalAlloc for Counting<A> {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { self.0.alloc(layout) };
        if !p.is_null() {
            IN_USE.fetch_add(layout.size(), std::sync::atomic::Ordering::Relaxed);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = unsafe { self.0.alloc_zeroed(layout) };
        if !p.is_null() {
            IN_USE.fetch_add(layout.size(), std::sync::atomic::Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { self.0.dealloc(ptr, layout) };
        IN_USE.fetch_sub(layout.size(), std::sync::atomic::Ordering::Relaxed);
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { self.0.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            IN_USE.fetch_add(new_size, std::sync::atomic::Ordering::Relaxed);
            IN_USE.fetch_sub(layout.size(), std::sync::atomic::Ordering::Relaxed);
        }
        p
    }
}

/// Bytes in use as `Counting` counts them; None when the binary does not run on it.
pub fn in_use() -> Option<u64> {
    match IN_USE.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        n => Some(n as u64),
    }
}

/// (MB of heap in use, MB freed but still held by the allocator) where that is known. With
/// `Counting` the first is its count; then the second is the process's anonymous memory (Linux)
/// beyond it: freed memory kept, the allocator's own books, and thread stacks. Without it, glibc's
/// own counters. Growth in the first is live data, in the second memory not given back.
pub fn heap() -> Option<(f64, Option<f64>)> {
    if let Some(used) = in_use() {
        return Some((mb(used), rss_anon().map(|a| mb(a.saturating_sub(used)))));
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: mallinfo2 only reads the allocator's counters.
        let m = unsafe { libc::mallinfo2() };
        Some((mb(m.uordblks as u64), Some(mb(m.fordblks as u64))))
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    None
}

/// The process's anonymous resident memory (RssAnon: heap and stacks, not mapped files), Linux only.
pub fn rss_anon() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let kb: u64 = s.lines().find_map(|l| l.strip_prefix("RssAnon:"))?.trim().trim_end_matches("kB").trim().parse().ok()?;
        Some(kb << 10)
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// (working set MB, private bytes MB) of this process.
pub fn memory() -> (f64, f64) {
    os::memory()
}

/// CPU load in percent of the whole PC, over about the last second or two: (this process, everything
/// running). None until there are two readings to compare, and where it is not read (only Windows is).
pub fn cpu() -> Option<(f64, f64)> {
    struct Last {
        at: std::time::Instant,
        read: CpuTimes,
        load: Option<(f64, f64)>,
    }
    static LAST: std::sync::Mutex<Option<Last>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    // Asked by several readers: one reading a second serves them all.
    if let Some(l) = last.as_ref().filter(|l| l.at.elapsed() < std::time::Duration::from_secs(1)) {
        return l.load;
    }
    let read = os::cpu_times()?;
    let load = last.as_ref().and_then(|l| cpu_load(l.read, read));
    *last = Some(Last { at: std::time::Instant::now(), read, load });
    load
}

/// CPU time since the start, summed over every core, in one unit: this process, the idle time, all.
#[derive(Debug, Clone, Copy)]
struct CpuTimes {
    process: u64,
    idle: u64,
    all: u64,
}

fn cpu_load(a: CpuTimes, b: CpuTimes) -> Option<(f64, f64)> {
    let all = b.all.checked_sub(a.all).filter(|t| *t > 0)? as f64;
    let part = |t: f64| ((t / all * 1000.0).round() / 10.0).clamp(0.0, 100.0);
    Some((part(b.process.saturating_sub(a.process) as f64), part(all - b.idle.saturating_sub(a.idle) as f64)))
}

fn mb(bytes: u64) -> f64 {
    (bytes as f64 / 1048576.0 * 10.0).round() / 10.0
}

#[cfg(not(windows))]
mod os {
    use anyhow::{bail, Result};

    pub fn cpu_times() -> Option<super::CpuTimes> {
        None
    }

    pub fn unprotect(_: &str) -> Result<String> {
        bail!("this login is DPAPI-protected and can only be read on the Windows PC that saved it: export it with nix-export there")
    }

    /// Sealed with the key file when NIXBOT_KEY_FILE is set (a failure is an error: never quietly
    /// `plain:` when encryption was asked for); else the password store when there is one, else
    /// `plain:` (the file is written private).
    pub fn protect(value: &str) -> Result<String> {
        if super::key_file().is_some() {
            return super::seal(value);
        }
        if super::store_on() {
            if let Ok(sealed) = super::seal(value) {
                return Ok(sealed);
            }
        }
        Ok(super::plain(value))
    }

    /// macOS has no /proc: (resident MB, physical footprint MB) from proc_pid_rusage. The
    /// footprint is what Activity Monitor shows as Memory, the closest to private bytes.
    #[cfg(target_os = "macos")]
    pub fn memory() -> (f64, f64) {
        let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, (&mut info as *mut libc::rusage_info_v2).cast()) };
        if ok != 0 {
            return (0.0, 0.0);
        }
        (super::mb(info.ri_resident_size), super::mb(info.ri_phys_footprint))
    }

    /// (resident MB, anonymous resident MB) from /proc/self/status: the closest to Windows'
    /// working set and private bytes.
    #[cfg(not(target_os = "macos"))]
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
        Foundation::{FILETIME, HLOCAL, LocalFree},
        Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB},
        System::{
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX},
            Threading::{GetCurrentProcess, GetProcessTimes, GetSystemTimes},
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

    pub fn cpu_times() -> Option<super::CpuTimes> {
        let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        let (mut start, mut end, mut own_kernel, mut own_user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
        unsafe {
            GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).ok()?;
            GetProcessTimes(GetCurrentProcess(), &mut start, &mut end, &mut own_kernel, &mut own_user).ok()?;
        }
        // The system's kernel time holds the idle time as well.
        Some(super::CpuTimes { process: n(own_kernel) + n(own_user), idle: n(idle), all: n(kernel) + n(user) })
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

#[cfg(test)]
mod cpu_tests {
    use super::*;

    #[test]
    fn the_load_is_the_share_of_all_cores() {
        let t = |process, idle, all| CpuTimes { process, idle, all };
        assert_eq!(cpu_load(t(10, 100, 1000), t(30, 800, 2000)), Some((2.0, 30.0)));
        assert_eq!(cpu_load(t(10, 100, 1000), t(10, 1100, 2000)), Some((0.0, 0.0)), "all idle");
        assert_eq!(cpu_load(t(10, 100, 1000), t(10, 100, 1000)), None, "no time passed");
    }
}
