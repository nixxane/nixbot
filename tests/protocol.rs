use std::time::{Duration, Instant};

use nix_native::client::{
    protocol_after_426, references_supported, references_supported_with, server_unavailable, unchecked_failures_stop, RELEASE_PROTOCOL, RELEASE_PROTOCOL_AHEAD, RELEASE_PROTOCOL_MIN,
    UNCHECKED_FAILS, UNCHECKED_FAIL_WINDOW,
};
use serde_json::json;

fn refusal(p: u32) -> String {
    json!({"error": "client-outdated", "protocol": p}).to_string()
}

#[test]
fn a_426_moves_to_a_checked_or_a_near_newer_protocol() {
    // The newest checked one is declared first, so a current server never answers 426.
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(RELEASE_PROTOCOL_MIN)), Some(RELEASE_PROTOCOL_MIN));
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL_MIN, &refusal(RELEASE_PROTOCOL)), Some(RELEASE_PROTOCOL));
    // A newer one, up to RELEASE_PROTOCOL_AHEAD past the checked: declared (unchecked).
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(RELEASE_PROTOCOL + 1)), Some(RELEASE_PROTOCOL + 1));
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(RELEASE_PROTOCOL + RELEASE_PROTOCOL_AHEAD)), Some(RELEASE_PROTOCOL + RELEASE_PROTOCOL_AHEAD));
    // The same number again, one too far ahead or too old, or another answer: give up as before.
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(RELEASE_PROTOCOL)), None);
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(RELEASE_PROTOCOL + RELEASE_PROTOCOL_AHEAD + 1)), None);
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(RELEASE_PROTOCOL_MIN - 1)), None);
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, &refusal(u32::MAX)), None);
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, "<html>"), None);
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, r#"{"protocol":26}"#), None);
    assert_eq!(protocol_after_426(RELEASE_PROTOCOL, r#"{"error":"client-outdated","protocol":-1}"#), None);
}

#[test]
fn references_contracts_3_and_4_are_read_and_newer_ones_only_while_unchecked() {
    assert!(references_supported(&json!(3)) && references_supported(&json!(4)));
    assert!(!references_supported(&json!(5)) && !references_supported(&json!(null)));
    assert!(!references_supported_with(&json!(5), false));
    assert!(references_supported_with(&json!(5), true) && references_supported_with(&json!(4), true));
    assert!(!references_supported_with(&json!(2), true), "an older contract is still refused");
    assert!(!references_supported_with(&json!("5"), true) && !references_supported_with(&json!(null), true));
}

#[test]
fn a_character_stops_after_repeated_failures_within_the_window() {
    let t0 = Instant::now();
    let mut fails = vec![];
    for i in 0..UNCHECKED_FAILS - 1 {
        assert!(!unchecked_failures_stop(&mut fails, t0 + Duration::from_secs(60 * i as u64)), "failure {} alone does not stop it", i + 1);
    }
    assert!(unchecked_failures_stop(&mut fails, t0 + Duration::from_secs(300)), "the {UNCHECKED_FAILS}th within the window stops it");
    // Spread out further than the window: the old ones no longer count.
    let mut spread = vec![];
    let mut at = t0;
    for _ in 0..UNCHECKED_FAILS * 3 {
        assert!(!unchecked_failures_stop(&mut spread, at));
        at += UNCHECKED_FAIL_WINDOW / (UNCHECKED_FAILS as u32 - 1) + Duration::from_secs(1);
    }
}

/// A maintenance often comes with a new release protocol: its refusals are the server's, not this
/// build's, so they never stop a character (only real failures count toward UNCHECKED_FAILS).
#[test]
fn maintenance_is_not_a_protocol_failure() {
    let refused = r#"entering: /auth/enterworld-token refused: {"code":"MAINTENANCE","ok":false}"#;
    assert!(server_unavailable(refused));
    assert!(server_unavailable("login: SHARD_OFFLINE") && server_unavailable("login: SHARD_FULL"));
    assert!(!server_unavailable("world: WebSocket protocol error: Connection reset without closing handshake"));
    assert!(!server_unavailable("login refused: wrong password"));
}

/// During a restart the server list has no shard open: sign_in fails with "no open server" on
/// every try. That is the server's, too: counted, the shutdown and the next two tries stopped
/// every character on an unchecked protocol within seconds.
#[test]
fn no_open_server_is_not_a_protocol_failure() {
    assert!(server_unavailable("servers: no open server"));
}
