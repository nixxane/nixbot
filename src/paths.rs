//! Where the client keeps its own files (logs, the game asset, navdata and references caches).
//!
//! `NIXDECK_OUT_DIR` points them elsewhere (a Linux service keeps them under its data folder);
//! by default they stay in `out` beside the source, as before.

use std::path::PathBuf;

pub fn out_dir() -> PathBuf {
    match std::env::var_os("NIXDECK_OUT_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out"),
    }
}

/// NIX Deck's data folder: `NIXDECK_DATA_DIR`, else `%LOCALAPPDATA%\NixDeck`.
pub fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("NIXDECK_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("NixDeck"))
}
