//! Discord alerts and the watchdog (alerts.rs), as NIX Deck's AlertWatch and Watchdog behave.

use std::time::{Duration, Instant};

use nix_native::alerts::{self, Act, Monitor, Obs, Settings};

fn hooked() -> Settings {
    Settings { webhook: Some("https://discord.com/api/webhooks/1/x".into()), ..Default::default() }
}

fn hunting() -> Obs {
    Obs { name: "hollowfern".into(), phase: "world".into(), bot: Some("hunting · target - · kills 0".into()), level: Some(90), region: Some(23664), ..Default::default() }
}

#[test]
fn a_death_is_told_once_per_five_minutes_and_not_when_muted_or_off() {
    let s = hooked();
    let mut m = Monitor::default();
    let t = Instant::now();
    let mut o = hunting();
    assert!(m.check("a", "acc", false, &o, &s, t).post.is_empty(), "the first poll only learns the count");
    o.deaths = 1;
    let out = m.check("a", "acc", false, &o, &s, t + Duration::from_secs(5));
    assert_eq!(out.post, vec!["🔴 **hollowfern died** (Lv 90 · R23664)".to_string()]);
    o.deaths = 2;
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(60)).post.is_empty(), "cooldown");
    o.deaths = 3;
    assert_eq!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(400)).post.len(), 1);
    // Muted, switched off, or no webhook: nothing.
    let mut off = hooked();
    off.off.insert(alerts::DIED);
    for (mute, s) in [(true, hooked()), (false, off), (false, Settings::default())] {
        let mut m = Monitor::default();
        let mut o = hunting();
        m.check("a", "acc", mute, &o, &s, t);
        o.deaths = 1;
        assert!(m.check("a", "acc", mute, &o, &s, t + Duration::from_secs(5)).post.is_empty());
    }
}

#[test]
fn a_park_says_why_and_a_full_bag_is_its_own_alert() {
    let s = hooked();
    let t = Instant::now();
    let mut m = Monitor::default();
    let mut o = hunting();
    m.check("a", "acc", false, &o, &s, t);
    o.bot = Some("parked (walk stopped: no walkable route to the spot) · target - · kills 3".into());
    let out = m.check("a", "acc", false, &o, &s, t + Duration::from_secs(5));
    assert_eq!(out.post, vec!["⏸️ **hollowfern** stopped hunting (Lv 90 · R23664): walk stopped: no walkable route to the spot".to_string()]);
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(600)).post.is_empty(), "once per park");
    let mut m = Monitor::default();
    let mut o = hunting();
    m.check("b", "acc", false, &o, &s, t);
    o.bot = Some("parked (inventory full (stopInvFull)) · target - · kills 3".into());
    assert_eq!(m.check("b", "acc", false, &o, &s, t).post, vec!["🎒 **hollowfern: inventory full**, hunting stopped (Lv 90 · R23664)".to_string()]);
}

#[test]
fn out_of_the_game_for_three_minutes_then_back() {
    let s = hooked();
    let t = Instant::now();
    let mut m = Monitor::default();
    let mut o = hunting();
    m.check("a", "acc", false, &o, &s, t);
    o.phase = "reconnecting (attempt 1)".into();
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(10)).post.is_empty());
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(120)).post.is_empty());
    let down = m.check("a", "acc", false, &o, &s, t + Duration::from_secs(200)).post;
    assert_eq!(down, vec!["⚠️ **hollowfern** has been out of the game for 3 min (reconnecting (attempt 1))".to_string()]);
    o.phase = "world".into();
    assert_eq!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(260)).post, vec!["✅ **hollowfern** is back in the game".to_string()]);
    // A stop from the deck is not a disconnect.
    o.phase = "stopped".into();
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(900)).post.is_empty());
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(1200)).post.is_empty());
}

#[test]
fn the_watchdog_acts_three_times_then_only_tells() {
    let mut s = hooked();
    s.watchdog_action = 1;
    let t = Instant::now();
    let mut m = Monitor::default();
    let mut o = hunting();
    o.progress = (10, 500, 1000, 2);
    m.check("a", "acc", false, &o, &s, t);
    let mut at = t;
    for n in 1..=3 {
        at += Duration::from_secs(11 * 60);
        let out = m.check("a", "acc", false, &o, &s, at);
        assert_eq!(out.act, Some(Act::RestartHunting), "action {n}");
        assert!(out.notes[0].ends_with("; turning hunting off and on again"), "{:?}", out.notes);
        // A fresh bot counts from zero again: not progress.
        o.progress = (0, 0, 0, 0);
        m.check("a", "acc", false, &o, &s, at + Duration::from_secs(1));
    }
    at += Duration::from_secs(11 * 60);
    let out = m.check("a", "acc", false, &o, &s, at);
    assert_eq!(out.act, None);
    assert!(out.notes[0].contains("already tried 3 times"), "{:?}", out.notes);
    // A kill is progress: the count starts again.
    o.progress = (1, 0, 0, 0);
    m.check("a", "acc", false, &o, &s, at + Duration::from_secs(1));
    let out = m.check("a", "acc", false, &o, &s, at + Duration::from_secs(12 * 60));
    assert_eq!(out.act, Some(Act::RestartHunting));
    // Not hunting (a town round, a park, dead): not watched.
    let mut m = Monitor::default();
    let mut o = hunting();
    o.bot = Some("town round · smith".into());
    m.check("b", "acc", false, &o, &s, t);
    assert!(m.check("b", "acc", false, &o, &s, t + Duration::from_secs(3600)).notes.is_empty());
}

#[test]
fn settings_keep_what_nix_deck_wrote() {
    let dir = std::env::current_dir().unwrap().join("out").join("test-data").join("alerts");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("NIXDECK_DATA_DIR", &dir);
    std::fs::write(dir.join("settings.json"), r#"{ "WebhookProtected": null, "AlertsOff": [7, 3], "WatchdogOn": true, "WatchdogMinutes": 15, "WatchdogAction": 2, "Theme": "dark" }"#).unwrap();
    let mut s = alerts::load();
    assert_eq!((s.watchdog_minutes, s.watchdog_action, s.off.len()), (15, 2, 2));
    s.webhook = Some("https://discord.com/api/webhooks/1/abc".into());
    s.off.insert(alerts::DIED);
    alerts::save(&s).unwrap();
    let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(raw["Theme"], "dark");
    assert_eq!(raw["AlertsOff"], serde_json::json!([0, 3, 7]));
    assert!(raw["WebhookProtected"].as_str().is_some_and(|w| !w.contains("discord")), "encrypted");
    assert_eq!(alerts::load(), s);
    assert!(!alerts::is_webhook("https://example.com/api/webhooks/1/x"));
}

#[test]
fn the_fleet_going_down_is_one_message_and_back_is_another() {
    let s = hooked();
    let t = Instant::now();
    let mut f = alerts::FleetWatch::default();
    let at = |secs| t + Duration::from_secs(secs);
    let outdated = vec!["426 client outdated".to_string(); 40];
    assert_eq!(f.check(50, 0, &[], &s, t), None);
    // A server update: 48 out, still out after 3 minutes.
    assert_eq!(f.check(2, 0, &outdated, &s, at(5)), None);
    assert_eq!(f.check(2, 0, &outdated, &s, at(120)), None);
    assert_eq!(f.check(3, 0, &outdated, &s, at(190)), Some("🛑 **Fleet down**: 3 of 50 in the game for 3+ min · most say: 426 client outdated".into()));
    assert_eq!(f.check(5, 0, &outdated, &s, at(400)), None, "once");
    assert_eq!(f.check(45, 0, &[], &s, at(600)), Some("✅ **Fleet back**: 45 in the game".into()));
    assert_eq!(f.check(45, 0, &[], &s, at(900)), None);
    // A short blip is not told; nor the deck stopping characters on purpose.
    assert_eq!(f.check(10, 0, &[], &s, at(1000)), None);
    assert_eq!(f.check(45, 0, &[], &s, at(1100)), None);
    assert_eq!(f.check(5, 40, &[], &s, at(1200)), None);
    assert_eq!(f.check(5, 40, &[], &s, at(1500)), None);
    // Under half of a small fleet counts too.
    let mut f = alerts::FleetWatch::default();
    f.check(6, 0, &[], &s, t);
    f.check(2, 0, &[], &s, at(5));
    assert!(f.check(2, 0, &[], &s, at(200)).is_some_and(|m| m.starts_with("🛑 **Fleet down**: 2 of 6")));
    // Its own kind: on though every account kind is off, and off only by its own number.
    let mut quiet = hooked();
    quiet.off.extend(alerts::KINDS.iter().map(|(k, _)| *k).filter(|k| *k != alerts::FLEET_DOWN));
    let mut f = alerts::FleetWatch::default();
    f.check(50, 0, &[], &quiet, t);
    f.check(0, 0, &[], &quiet, at(5));
    assert!(f.check(0, 0, &[], &quiet, at(200)).is_some());
    quiet.off.insert(alerts::FLEET_DOWN);
    for s in [quiet, Settings::default()] {
        let mut f = alerts::FleetWatch::default();
        f.check(50, 0, &[], &s, t);
        f.check(0, 0, &[], &s, at(5));
        assert_eq!(f.check(0, 0, &[], &s, at(200)), None);
    }
}

#[test]
fn a_park_of_thirty_minutes_is_told_once_per_park() {
    let s = hooked();
    let t = Instant::now();
    let at = |secs: u64| t + Duration::from_secs(secs);
    let mut m = Monitor::default();
    let mut o = hunting();
    m.check("a", "acc", false, &o, &s, t);
    o.bot = Some("parked (no potions) · target - · kills 3".into());
    assert_eq!(m.check("a", "acc", false, &o, &s, at(5)).post.len(), 1, "the park itself");
    assert!(m.check("a", "acc", false, &o, &s, at(1700)).post.is_empty());
    let long = m.check("a", "acc", false, &o, &s, at(1806)).post;
    assert_eq!(long, vec!["⏸️ **hollowfern** has been parked for 30+ min (Lv 90 · R23664): no potions".to_string()]);
    assert!(m.check("a", "acc", false, &o, &s, at(4000)).post.is_empty(), "once per park");
    // Hunting again, then a new park: told again after 30 more minutes.
    let mut back = o.clone();
    back.bot = Some("hunting · target - · kills 4".into());
    m.check("a", "acc", false, &back, &s, at(4005));
    m.check("a", "acc", false, &o, &s, at(4010));
    assert_eq!(m.check("a", "acc", false, &o, &s, at(4010 + 1800)).post.len(), 1);
    // Its own switch.
    let mut off = hooked();
    off.off.insert(alerts::PARKED_LONG);
    let mut m = Monitor::default();
    m.check("b", "acc", false, &hunting(), &off, t);
    m.check("b", "acc", false, &o, &off, at(5));
    assert!(m.check("b", "acc", false, &o, &off, at(1900)).post.is_empty());
}

#[test]
fn a_paired_telegram_owner_takes_alerts_without_a_webhook() {
    let t = Instant::now();
    let mut o = hunting();
    for (s, told) in [(Settings::default(), false), (Settings { telegram: true, ..Default::default() }, true)] {
        let mut m = Monitor::default();
        o.deaths = 0;
        m.check("a", "acc", false, &o, &s, t);
        o.deaths = 1;
        assert_eq!(!m.check("a", "acc", false, &o, &s, t + Duration::from_secs(5)).post.is_empty(), told);
        let mut f = alerts::FleetWatch::default();
        f.check(50, 0, &[], &s, t);
        f.check(0, 0, &[], &s, t + Duration::from_secs(5));
        assert_eq!(f.check(0, 0, &[], &s, t + Duration::from_secs(200)).is_some(), told);
    }
}

fn sealed(name: &str, tier: u8, plus: Option<u8>) -> alerts::SoxItem {
    alerts::SoxItem { ref_id: 1, name: name.into(), plus, tier, level: Some(90), icon: Some("item/china/weapon/sword_09".into()) }
}

#[test]
fn a_sox_pickup_names_the_item_with_its_tier() {
    assert_eq!(alerts::sox_text("Oakwhistle", &sealed("Silk Blade of Sun", 3, None), Some(23149)), "☀️ **Oakwhistle** picked up **Sun** · *Silk Blade of Sun* (Lv 90) · R23149");
    assert_eq!(alerts::sox_text("Oakwhistle", &sealed("Silk Blade", 2, Some(5)), Some(23149)), "🌙 **Oakwhistle** picked up **Moon** · *Silk Blade +5* (Lv 90) · R23149");
    let star = alerts::SoxItem { level: None, ..sealed("Silk Blade", 1, Some(0)) };
    assert_eq!(alerts::sox_text("Oakwhistle", &star, None), "⭐ **Oakwhistle** picked up **Star** · *Silk Blade*");
    assert_eq!(alerts::icon_path(r"item\China\Weapon\sword_09.DDJ"), "item/china/weapon/sword_09");
}

#[test]
fn sox_alerts_one_per_item_with_its_icon_and_the_old_text_without_one() {
    let s = hooked();
    let t = Instant::now();
    let mut m = Monitor::default();
    let mut o = hunting();
    m.check("a", "acc", false, &o, &s, t);
    // A bot restarted since names none: the old text, and no icon.
    o.sox = 1;
    let out = m.check("a", "acc", false, &o, &s, t + Duration::from_secs(5));
    assert_eq!(out.post, vec!["✨ **hollowfern found a SoX item** (Lv 90 · R23664)".to_string()]);
    assert_eq!(out.icons, vec![None]);
    // Two picked between polls: one alert each, oldest first, each with its icon.
    o.sox_items = vec![sealed("Old", 1, None), sealed("Blade", 2, None), sealed("Glaive", 3, Some(3))];
    o.sox = 3;
    let out = m.check("a", "acc", false, &o, &s, t + Duration::from_secs(10));
    assert_eq!(
        out.post,
        vec![
            "🌙 **hollowfern** picked up **Moon** · *Blade* (Lv 90) · R23664".to_string(),
            "☀️ **hollowfern** picked up **Sun** · *Glaive +3* (Lv 90) · R23664".to_string()
        ]
    );
    assert_eq!(out.icons, vec![Some("item/china/weapon/sword_09".to_string()); 2]);
    // More than the bot kept (or than one poll tells): the last one says how many more.
    o.sox = 13;
    let out = m.check("a", "acc", false, &o, &s, t + Duration::from_secs(15));
    assert_eq!(out.post.len(), 2, "the Star is not told");
    assert!(out.post[1].ends_with("R23664 · +7 more"), "{}", out.post[1]);
    // A Star alone: nothing.
    o.sox_items.push(sealed("Star Blade", 1, None));
    o.sox = 14;
    assert!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(20)).post.is_empty());
}

