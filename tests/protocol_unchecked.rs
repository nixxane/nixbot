//! The process-wide switch to an unchecked (newer) release protocol: one test in its own binary,
//! because the protocol in use is shared by every session of the process.

use nix_native::client::{protocol_note, protocol_unchecked, references_supported, use_protocol, RELEASE_PROTOCOL, RELEASE_PROTOCOL_MIN};
use serde_json::json;

#[test]
fn a_newer_protocol_holds_the_risky_actions_until_a_checked_one_is_used_again() {
    assert_eq!(protocol_unchecked(), None, "a checked protocol at start");
    assert!(protocol_note().is_none());
    assert!(!references_supported(&json!(5)));

    assert!(use_protocol(RELEASE_PROTOCOL + 1), "a new number is a change");
    assert!(!use_protocol(RELEASE_PROTOCOL + 1), "the same number again is not");
    assert_eq!(protocol_unchecked(), Some(RELEASE_PROTOCOL + 1));
    let note = protocol_note().unwrap();
    assert!(note.contains(&(RELEASE_PROTOCOL + 1).to_string()) && note.contains("gold trades, storage and Item Mall"), "{note}");
    assert!(references_supported(&json!(5)), "newer references are read while unchecked");

    // The server goes back to a checked protocol: everything is allowed again.
    assert!(use_protocol(RELEASE_PROTOCOL_MIN));
    assert_eq!(protocol_unchecked(), None);
    assert!(!references_supported(&json!(5)));
    use_protocol(RELEASE_PROTOCOL);
}
