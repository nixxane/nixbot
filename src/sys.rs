//! This process's memory, and NIX Deck's saved logins: DPAPI-protected on Windows, or `plain:`
//! (base64, unencrypted) in a VPS export, whose file only the service user may read.

use anyhow::{anyhow, Result};

/// A secret stored without encryption (`nix-export` writes these for a Linux host). Base64
/// never contains ':', so it cannot be mistaken for a DPAPI blob.
pub const PLAIN: &str = "plain:";

/// A value as `PLAIN` + base64 of its UTF-8.
pub fn plain(value: &str) -> String {
    use base64::Engine;
    format!("{PLAIN}{}", base64::engine::general_purpose::STANDARD.encode(value.as_bytes()))
}

/// `Secret.Unprotect` from Accounts.cs, or a `plain:` value from a VPS export.
pub fn unprotect(stored: &str) -> Result<String> {
    if let Some(b64) = stored.strip_prefix(PLAIN) {
        return Ok(String::from_utf8(b64_decode(b64)?)?);
    }
    os::unprotect(stored)
}

/// `Secret.Protect` on Windows; elsewhere (no DPAPI) a `plain:` value.
pub fn protect(value: &str) -> Result<String> {
    os::protect(value)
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

    pub fn protect(value: &str) -> Result<String> {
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
