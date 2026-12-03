//! Game files on macOS and Linux: the pack cache served under the `sropack://` scheme.
//!
//! Ported from the OpenSRO desktop launcher (`mirror.rs`). WKWebView (macOS) and WebKitGTK (Linux)
//! cannot intercept the page's own `https://opensro.online/assets/packs/...` requests the way
//! WebView2 can (pack_intercept.rs). There the game window gets `packs::MIRROR_PAGE_SCRIPT`,
//! which sets `__opensroPackMirror`, and the page's asset worker reads each pack from
//! `sropack://localhost/assets/packs/<name>.bin` first, falling back to the network on anything
//! but the bytes it asked for (a 404 means "not on disk"). The answers themselves, CORS headers
//! included, are built by `packs::mirror_answer`.
//!
//! The scheme is registered on every system (it only ever answers from the pack folder), but only
//! macOS and Linux tell the page about it.

use nix_native::packs::{mirror_answer, Cache};
use tauri::http::{header, Request, Response};

/// Answer one request to the scheme from the cache.
pub fn respond(cache: &Cache, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let range = request.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
    let a = mirror_answer(cache, request.method().as_str(), request.uri().path(), range);
    let mut builder = Response::builder().status(a.status);
    for (name, value) in &a.headers {
        builder = builder.header(*name, value);
    }
    builder.body(a.body).unwrap_or_else(|_| {
        let mut r = Response::new(Vec::new());
        *r.status_mut() = tauri::http::StatusCode::NOT_FOUND;
        r
    })
}
