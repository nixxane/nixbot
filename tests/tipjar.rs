//! The Ko-fi card (tipjar.rs): once, after 100 botted hours or a character reaching level 90, and
//! never again on this computer.

use nix_native::tipjar::{Moment, TipJar, HOURS};
use serde_json::{json, Value};

fn snap(in_world: u64, levels: &[(&str, u64)]) -> Value {
    json!({ "inWorld": in_world, "accounts": levels.iter().map(|(id, l)| json!({ "id": id, "level": l })).collect::<Vec<_>>() })
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out").join("test-data").join(format!("tipjar-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn the_card_comes_after_the_botted_hours_of_all_characters_together() {
    let mut t = TipJar::open(None);
    // 50 characters for two hours short of the mark: not yet.
    let s = snap(50, &[]);
    for _ in 0..(HOURS * 3600 / 50 - 1) {
        t.tick(&s);
    }
    assert_eq!(t.due(), None);
    t.tick(&s);
    assert_eq!(t.due(), Some(Moment::Hours));
    assert_eq!(t.hours(), HOURS);
}

#[test]
fn reaching_level_90_brings_it_but_being_90_already_does_not() {
    let mut t = TipJar::open(None);
    t.tick(&snap(2, &[("a", 90), ("b", 0)]));
    t.tick(&snap(2, &[("a", 90), ("b", 89)]));
    assert_eq!(t.due(), None, "a character first seen at 90 or loading (0) brings nothing");
    t.tick(&snap(2, &[("a", 90), ("b", 90)]));
    assert_eq!(t.due(), Some(Moment::Level90));
}

#[test]
fn once_shown_it_never_comes_back_not_even_after_a_restart() {
    let d = dir("once");
    let mut t = TipJar::open(Some(d.clone()));
    t.tick(&snap(1, &[("a", 89)]));
    t.tick(&snap(1, &[("a", 90)]));
    assert!(t.due().is_some());
    t.shown();
    assert_eq!(t.due(), None);
    t.tick(&snap(1, &[("a", 89)]));
    t.tick(&snap(1, &[("a", 90)]));
    assert_eq!(t.due(), None);
    let mut again = TipJar::open(Some(d.clone()));
    again.tick(&snap(1, &[("b", 89)]));
    again.tick(&snap(1, &[("b", 90)]));
    assert_eq!(again.due(), None, "after a restart too");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn the_hours_are_kept_across_restarts() {
    let d = dir("hours");
    let mut t = TipJar::open(Some(d.clone()));
    for _ in 0..120 {
        t.tick(&snap(30, &[]));
    }
    let again = TipJar::open(Some(d.clone()));
    assert_eq!(again.hours(), 1, "3600 botted seconds written");
    let _ = std::fs::remove_dir_all(&d);
}
