//! Game files on Windows: the game window's pack requests answered from disk (WebView2).
//!
//! Ported from the OpenSRO desktop launcher (`intercept.rs`). The page fetches
//! `https://opensro.online/assets/packs/<pack>.bin`, whole or by byte range, from a Web Worker.
//! WebView2's WebResourceRequested event lets the app answer those requests itself: a pack in the
//! cache (nix_native::packs) is answered from disk; anything else (the manifest, a pack not
//! downloaded yet, a range that cannot be answered exactly) is left alone and goes to the network
//! as before. Any failure here leaves the request to the network too.
//!
//! The page accepts a range answer only as exactly 206 with `Content-Range: bytes
//! <start>-<end>/<total>`, and no Content-Encoding.

use std::sync::Arc;

use nix_native::packs::{parse_range, read_range, Cache, ORIGIN, PACKS_PREFIX};
use webview2_com::{take_pwstr, Microsoft::Web::WebView2::Win32::*, WebResourceRequestedEventHandler};
use windows::Win32::{
    System::Com::{IStream, STGM_READ, STGM_SHARE_DENY_NONE},
    UI::Shell::{SHCreateMemStream, SHCreateStreamOnFileEx},
};
use windows_core::{Interface, HSTRING, PWSTR};

/// Answer this window's pack requests from the cache. Call before the window navigates to the game.
pub fn install(window: &tauri::WebviewWindow, cache: Arc<Cache>) -> tauri::Result<()> {
    window.with_webview(move |platform| unsafe {
        if let Err(e) = register(&platform.controller(), &platform.environment(), cache) {
            eprintln!("game files: the game window cannot read packs from disk: {e}");
        }
    })
}

unsafe fn register(controller: &ICoreWebView2Controller, env: &ICoreWebView2Environment, cache: Arc<Cache>) -> windows_core::Result<()> {
    let webview = controller.CoreWebView2()?;
    let filter = HSTRING::from(format!("{ORIGIN}{PACKS_PREFIX}*"));
    // Dedicated workers count as the document; the newer call also covers shared and service
    // workers.
    match webview.cast::<ICoreWebView2_22>() {
        Ok(webview22) => webview22.AddWebResourceRequestedFilterWithRequestSourceKinds(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL)?,
        Err(_) => webview.AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)?,
    }
    let env = env.clone();
    let mut token = 0i64;
    webview.add_WebResourceRequested(
        &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            if let Ok(Some(response)) = answer(&env, &cache, &args.Request()?) {
                args.SetResponse(&response)?;
            }
            Ok(())
        })),
        &mut token,
    )
}

unsafe fn answer(env: &ICoreWebView2Environment, cache: &Cache, request: &ICoreWebView2WebResourceRequest) -> windows_core::Result<Option<ICoreWebView2WebResourceResponse>> {
    let mut method = PWSTR::null();
    request.Method(&mut method)?;
    if !take_pwstr(method).eq_ignore_ascii_case("GET") {
        return Ok(None);
    }
    let mut uri = PWSTR::null();
    request.Uri(&mut uri)?;
    let uri = take_pwstr(uri);
    let Some(rest) = uri.strip_prefix(ORIGIN).and_then(|r| r.strip_prefix(PACKS_PREFIX)) else { return Ok(None) };
    let file = rest.split(['?', '#']).next().unwrap_or_default();
    let Some(path) = cache.lookup(file) else { return Ok(None) };
    let Ok(total) = std::fs::metadata(&path).map(|m| m.len()) else { return Ok(None) };

    match header(request, "Range").as_deref().map(|r| parse_range(r, total)) {
        // A range this cannot answer exactly: the server can.
        Some(None) => Ok(None),
        Some(Some((start, end))) => {
            let Some(bytes) = read_range(&path, start, end) else { return Ok(None) };
            let headers = format!(
                "Content-Type: application/octet-stream\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{end}/{total}\r\nAccept-Ranges: bytes\r\nCache-Control: no-store",
                bytes.len()
            );
            respond(env, SHCreateMemStream(Some(&bytes)), 206, "Partial Content", &headers).map(Some)
        }
        None => {
            let stream: IStream = SHCreateStreamOnFileEx(&HSTRING::from(path.as_os_str()), STGM_READ.0 | STGM_SHARE_DENY_NONE.0, 0, false, None)?;
            let headers = format!("Content-Type: application/octet-stream\r\nContent-Length: {total}\r\nAccept-Ranges: bytes\r\nCache-Control: no-store");
            respond(env, Some(stream), 200, "OK", &headers).map(Some)
        }
    }
}

unsafe fn respond(env: &ICoreWebView2Environment, stream: Option<IStream>, status: i32, reason: &str, headers: &str) -> windows_core::Result<ICoreWebView2WebResourceResponse> {
    env.CreateWebResourceResponse(stream.as_ref(), status, &HSTRING::from(reason), &HSTRING::from(headers))
}

unsafe fn header(request: &ICoreWebView2WebResourceRequest, name: &str) -> Option<String> {
    let headers = request.Headers().ok()?;
    let name = HSTRING::from(name);
    let mut present = windows_core::BOOL::default();
    headers.Contains(&name, &mut present).ok()?;
    if !present.as_bool() {
        return None;
    }
    let mut value = PWSTR::null();
    headers.GetHeader(&name, &mut value).ok()?;
    Some(take_pwstr(value))
}
