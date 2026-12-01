//! SPEC 5: the line a refused chat message (0xB367 [2][code]) becomes.

use std::time::Instant;

use nix_native::{
    refs::{self, RefView},
    world::{ChatSent, World},
};

fn temp_data() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("new-chat-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // SAFETY: every test in this binary sets the same values.
    unsafe {
        std::env::set_var("NIXDECK_DATA_DIR", &dir);
        std::env::set_var("LOCALAPPDATA", &dir);
    }
}

/// The line the world shows for a refusal `code` of a message on `channel` to `target`.
fn refusal(channel: u8, target: &str, code: u8) -> String {
    let r = RefView::new(refs::empty());
    let mut w = World::default();
    w.me.gid = 1;
    w.me.name = "Self".into();
    w.chat_pending = Some(ChatSent { channel, target: target.into(), text: "hi".into(), at: Instant::now() });
    w.apply(0xB367, &[2, code, channel, 255], &r);
    assert!(w.chat_pending.is_none());
    let line = w.chat_new.pop().expect("a line for the refusal");
    assert_eq!((line.channel, line.outgoing), (0, false));
    line.text
}

fn sentence(s: &str) -> bool {
    let s = s.trim();
    s.len() > 10 && s.chars().next().is_some_and(|c| c.is_uppercase()) && s.ends_with('.')
}

#[test]
fn a_whisper_to_nobody_names_the_addressee() {
    temp_data();
    let t = refusal(2, "Nobody", 3);
    assert!(t.contains("Nobody"), "{t}");
    assert!(sentence(&t), "{t}");
}

#[test]
fn a_whisper_without_a_name_is_still_a_sentence() {
    temp_data();
    let t = refusal(2, "", 3);
    assert!(sentence(&t), "{t:?}");
    assert!(!t.contains("  ") && !t.contains(" ."), "{t:?}");
}

#[test]
fn union_rights_read_the_same() {
    temp_data();
    assert_eq!(refusal(11, "", 11), refusal(11, "", 12));
}

#[test]
fn an_unknown_code_is_named() {
    temp_data();
    let t = refusal(1, "", 0x2a);
    assert!(t.contains("0x2a"), "{t}");
    assert!(sentence(&t), "{t}");
}

#[test]
fn the_known_codes_all_read_differently() {
    temp_data();
    let lines: Vec<String> = [3u8, 6, 10, 11, 13, 14].iter().map(|c| refusal(4, "Bob", *c)).collect();
    for (i, a) in lines.iter().enumerate() {
        assert!(sentence(a), "{a}");
        for b in &lines[i + 1..] {
            assert_ne!(a, b);
        }
    }
    // None of them is the unknown-code line.
    let unknown = refusal(4, "Bob", 0x77);
    assert!(!lines.contains(&unknown));
}

#[test]
fn code_13_says_chat_is_shut_for_now() {
    temp_data();
    let t = refusal(1, "", 13);
    assert!(sentence(&t), "{t}");
    let l = t.to_lowercase();
    assert!(l.contains("chat") && (l.contains("moment") || l.contains("now")), "{t}");
    assert!(!l.contains("0x"), "a known code: {t}");
    // Not the ban (6) nor the union flood (14).
    assert_ne!(t, refusal(1, "", 6));
    assert_ne!(t, refusal(1, "", 14));
}
