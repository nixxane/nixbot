//! nix-fleet's Telegram bot without the network (telegram.rs): commands, the owner lock, the
//! Confirm button, name matching and message length.

use std::time::{Duration, Instant};

use nix_native::telegram::{self as tg, Command, Core, Effect, Pairing, Target, Verdict};
use serde_json::{json, Value};

const NOW: i64 = 1_800_000_000;

fn msg(update: i64, chat: i64, kind: &str, text: &str) -> Value {
    json!({ "update_id": update, "message": { "message_id": 1, "date": NOW, "chat": { "id": chat, "type": kind }, "from": { "id": chat }, "text": text } })
}

fn press(chat: i64, from: i64, data: &str) -> Value {
    json!({ "update_id": 9, "callback_query": { "id": "cb1", "from": { "id": from }, "data": data, "message": { "chat": { "id": chat, "type": "private" } } } })
}

fn handle(core: &mut Core, u: &Value, at: Instant) -> Vec<Effect> {
    let mut n = || "n0nce".to_string();
    core.handle(u, at, NOW, &mut n)
}

#[test]
fn commands_parse_with_their_arguments() {
    assert_eq!(tg::parse("hello"), None);
    assert_eq!(tg::parse("/help"), Some(Command::Help));
    assert_eq!(tg::parse("/start"), Some(Command::Help), "a bare /start is Telegram opening the chat");
    assert_eq!(tg::parse("/STATUS@MyFleetBot"), Some(Command::Status));
    assert_eq!(tg::parse(" /gold "), Some(Command::Gold));
    assert_eq!(tg::parse("/deposit"), Some(Command::Deposit(Target::All)));
    assert_eq!(tg::parse("/deposit HollowFern"), Some(Command::Deposit(Target::Name("HollowFern".into()))));
    assert_eq!(tg::parse("/restart parked"), Some(Command::Restart(Target::Parked)));
    assert_eq!(tg::parse("/restart FAILED"), Some(Command::Restart(Target::Failed)));
    assert_eq!(tg::parse("/restart all"), Some(Command::Restart(Target::All)));
    assert!(matches!(tg::parse("/restart"), Some(Command::Usage(_))));
    assert!(matches!(tg::parse("/stop"), Some(Command::Usage(_))));
    assert_eq!(tg::parse("/stop Vault"), Some(Command::Stop(Target::Name("Vault".into()))));
    assert_eq!(tg::parse("/start my label"), Some(Command::Start(Target::Name("my label".into()))));
    assert_eq!(tg::parse("/pair 012345"), Some(Command::Pair("012345".into())));
    assert_eq!(tg::parse("/unpair"), Some(Command::Unpair));
    assert_eq!(tg::parse("/reboot"), Some(Command::Unknown("reboot".into())));

    assert!(Command::Stop(Target::Name("x".into())).needs_confirm());
    assert!(Command::Restart(Target::All).needs_confirm());
    assert!(Command::Start(Target::All).needs_confirm());
    assert!(!Command::Restart(Target::Parked).needs_confirm());
    assert!(!Command::Start(Target::Name("x".into())).needs_confirm());
    assert!(!Command::Deposit(Target::All).needs_confirm());
    assert_eq!(Command::Restart(Target::Parked).text(), "/restart parked");
}

#[test]
fn pairing_takes_the_right_code_from_a_private_chat_only() {
    let code = tg::pairing_code(&[1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));

    let mut p = Pairing::new(None, Some("123456".into()));
    assert!(p.status_line().contains("/pair 123456"));
    assert_eq!(p.check(5, true, "/pair 000000"), Verdict::Ignored, "wrong code");
    assert_eq!(p.check(5, true, "/status"), Verdict::Ignored, "no owner: only /pair counts");
    assert_eq!(p.check(6, false, "/pair 123456"), Verdict::Ignored, "a group chat never pairs");
    assert_eq!(p.owner, None);
    assert_eq!(p.check(7, true, "/pair 123456"), Verdict::Paired);
    assert_eq!(p.owner, Some(7));
    assert_eq!(p.code(), None, "the code is used up");
    assert_eq!(p.status_line(), "telegram: paired");
    assert_eq!(p.check(7, true, "/status"), Verdict::Owner);
    assert_eq!(p.check(8, true, "/pair 123456"), Verdict::Ignored, "another chat, even with the old code");
    assert_eq!(p.check(7, false, "/status"), Verdict::Ignored, "the owner in a group is not obeyed");
    p.unpair();
    assert_eq!(p.owner, None);
    assert_eq!(p.check(7, true, "/pair 123456"), Verdict::Ignored, "no code until the next start");

    // An owner saved before: no code at all.
    let p = Pairing::new(Some(7), Some("999999".into()));
    assert_eq!(p.code(), None);
}

#[test]
fn guessing_the_code_wears_it_out() {
    let mut p = Pairing::new(None, Some("123456".into()));
    for i in 0..tg::MAX_WRONG_CODES {
        assert_eq!(p.check(100 + i as i64, true, &format!("/pair {:06}", i)), Verdict::Ignored);
    }
    assert_eq!(p.code(), None);
    assert_eq!(p.check(7, true, "/pair 123456"), Verdict::Ignored, "the right code is no good after too many guesses");
}

#[test]
fn the_core_pairs_obeys_the_owner_and_ignores_others() {
    let t = Instant::now();
    let mut core = Core::new(None, Some("424242".into()));
    // A stranger: one log line, then silence; nothing is answered.
    let e = handle(&mut core, &msg(1, 50, "private", "/status"), t);
    assert!(matches!(e.as_slice(), [Effect::Log(l)] if l.contains("50")));
    assert!(handle(&mut core, &msg(2, 50, "private", "/status"), t + Duration::from_secs(1)).is_empty(), "logged once in a while");
    assert!(handle(&mut core, &msg(3, 60, "group", "/pair 424242"), t).is_empty(), "groups are ignored entirely");
    // Pairing.
    let e = handle(&mut core, &msg(4, 70, "private", "/pair 424242"), t);
    assert_eq!(e[0], Effect::Paired(70));
    assert!(e.iter().any(|x| matches!(x, Effect::Reply { chat: 70, .. })));
    // The owner's commands.
    assert_eq!(handle(&mut core, &msg(5, 70, "private", "/status"), t), vec![Effect::Run { chat: 70, cmd: Command::Status }]);
    assert_eq!(handle(&mut core, &msg(6, 70, "private", "/restart parked"), t), vec![Effect::Run { chat: 70, cmd: Command::Restart(Target::Parked) }]);
    assert!(matches!(handle(&mut core, &msg(7, 70, "private", "/help"), t).as_slice(), [Effect::Reply { chat: 70, confirm: None, .. }]));
    // Someone else after pairing: nothing.
    let e = handle(&mut core, &msg(8, 80, "private", "/restart all"), t);
    assert!(e.iter().all(|x| matches!(x, Effect::Log(_))));
    // A message sent long before (while nix-fleet was down) is not acted on.
    let mut old = msg(9, 70, "private", "/restart parked");
    old["message"]["date"] = json!(NOW - 600);
    assert!(handle(&mut core, &old, t).is_empty());
    // Unpair.
    let e = handle(&mut core, &msg(10, 70, "private", "/unpair"), t);
    assert!(e.contains(&Effect::Unpaired));
    assert!(handle(&mut core, &msg(11, 70, "private", "/status"), t).iter().all(|x| matches!(x, Effect::Log(_))));
}

#[test]
fn stop_and_all_wait_for_the_owners_confirm_button() {
    let t = Instant::now();
    let mut core = Core::new(Some(70), None);
    let e = handle(&mut core, &msg(1, 70, "private", "/stop Vault"), t);
    assert_eq!(e, vec![Effect::Reply { chat: 70, text: "/stop Vault?".into(), confirm: Some("n0nce".into()) }]);
    assert_eq!(tg::callback_data("n0nce"), "ok:n0nce");
    // Another user's press, or a press from another chat, does nothing.
    assert!(handle(&mut core, &press(80, 80, "ok:n0nce"), t).is_empty());
    assert!(handle(&mut core, &press(80, 70, "ok:n0nce"), t).is_empty());
    // The owner's press runs it, once.
    let e = handle(&mut core, &press(70, 70, "ok:n0nce"), t + Duration::from_secs(5));
    assert_eq!(e[1], Effect::Run { chat: 70, cmd: Command::Stop(Target::Name("Vault".into())) });
    assert!(matches!(&e[0], Effect::Answer { callback, .. } if callback == "cb1"));
    let e = handle(&mut core, &press(70, 70, "ok:n0nce"), t + Duration::from_secs(6));
    assert!(matches!(e.as_slice(), [Effect::Answer { text, .. }] if text.starts_with("Expired")), "a nonce works once");
    // Too late.
    handle(&mut core, &msg(2, 70, "private", "/restart all"), t);
    let e = handle(&mut core, &press(70, 70, "ok:n0nce"), t + tg::CONFIRM_FOR + Duration::from_secs(1));
    assert!(!e.iter().any(|x| matches!(x, Effect::Run { .. })), "expired after 60 s");
    assert!(handle(&mut core, &press(70, 70, "garbage"), t).iter().all(|x| matches!(x, Effect::Answer { .. })));
}

fn status() -> Value {
    json!({
        "uptimeS": 7200, "inWorld": 3,
        "goldStorage": { "on": true, "storage": "Vault" },
        "accounts": [
            { "id": "a", "label": "main one", "character": "HollowFern", "phase": "hunting", "gold": 1_000_000, "goldStorage": false, "stats": { "gold": 400_000 } },
            { "id": "b", "label": "alt", "character": "Pim", "phase": "parked", "gold": 2_000_000, "goldStorage": false, "stats": { "gold": 200_000 },
              "lastEvent": "87886s walk stopped: no route", "lastEventAgeS": 300 },
            { "id": "c", "label": "c", "character": "Cee", "phase": "failed", "gold": null, "goldStorage": false, "error": "wrong password" },
            { "id": "v", "label": "vault", "character": "Vault", "phase": "gold storage", "gold": 50_000_000, "goldStorage": true, "stats": { "gold": 0 } },
        ]
    })
}

#[test]
fn names_match_character_or_label_ignoring_case() {
    let rows = vec![("a".to_string(), "HollowFern".to_string(), "main one".to_string()), ("b".into(), "Pim".into(), "alt".into())];
    assert_eq!(tg::match_name(&rows, "hollowfern"), vec!["a"]);
    assert_eq!(tg::match_name(&rows, "MAIN ONE"), vec!["a"]);
    assert_eq!(tg::match_name(&rows, " Alt "), vec!["b"]);
    assert!(tg::match_name(&rows, "drpea").is_empty(), "no partial matches");
    assert!(tg::match_name(&rows, "").is_empty());
    let s = status();
    assert_eq!(tg::select(&s, &Target::All).len(), 4);
    assert_eq!(tg::select(&s, &Target::Parked), vec!["b"]);
    assert_eq!(tg::select(&s, &Target::Failed), vec!["c"]);
    assert_eq!(tg::select(&s, &Target::Name("cee".into())), vec!["c"]);
}

#[test]
fn status_and_gold_texts() {
    let s = status();
    let t = tg::status_text(&s, Some(1_000_000_000));
    assert!(t.contains("3 of 4 in the world"), "{t}");
    assert!(t.contains("parked 1") && t.contains("failed 1") && t.contains("hunting 1"), "{t}");
    assert!(t.contains("storage Vault: 1,050,000,000"), "{t}");
    assert!(t.contains("on characters: 3,000,000"), "{t}");
    assert!(t.contains("<b>Pim</b> parked: 5m walk stopped: no route"), "{t}");
    assert!(t.contains("<b>Cee</b> failed: wrong password"), "{t}");
    let g = tg::gold_text(&s, Some(1_000_000_000));
    assert!(g.contains("total: 1,053,000,000"), "{g}");
    assert!(g.contains("picked up since start: 600,000 (300,000/h)"), "{g}");
}

#[test]
fn alert_texts_and_long_messages_fit_telegram() {
    assert_eq!(tg::discord_to_html("🔴 **a<b> died** (Lv 9)"), "🔴 <b>a&lt;b&gt; died</b> (Lv 9)");
    assert_eq!(tg::discord_to_html("odd ** star"), "odd ** star");
    let (short, html) = tg::fit("<b>hi</b>");
    assert_eq!((short.as_str(), html), ("<b>hi</b>", true));
    // Too long: the markup goes (no cut tag) and the text is cut to the limit.
    let long = format!("<b>x</b>{}", "&lt;é".repeat(3000));
    let (cut, html) = tg::fit(&long);
    assert!(!html);
    assert_eq!(cut.chars().count(), tg::MESSAGE_LIMIT);
    assert!(cut.starts_with("x<é") && cut.ends_with('…'));
    // Long markup that fits once plain is sent whole.
    let (plain, html) = tg::fit(&"<b>a</b>".repeat(600));
    assert_eq!((plain.len(), html), (600, false));
}

#[test]
fn a_sox_alert_is_a_photo_with_an_html_caption() {
    let html = tg::discord_to_html("🌙 **Oakwhistle** picked up **Moon** · *Silk Blade of Sun* (Lv 90) · R23149");
    assert_eq!(html, "🌙 <b>Oakwhistle</b> picked up <b>Moon</b> · <i>Silk Blade of Sun</i> (Lv 90) · R23149");
    assert_eq!(tg::discord_to_html("2 * 3"), "2 * 3", "a lone star stays");
    let png: &[u8] = b"\x89PNG\r\n\x1a\nnixfleet-00000000 bytes";
    let up = tg::photo_upload(42, &html, png);
    // The boundary is not one the icon's bytes hold.
    assert_eq!(up.content_type, "multipart/form-data; boundary=nixfleet-00000001");
    let body = String::from_utf8_lossy(&up.body).into_owned();
    assert!(body.starts_with("--nixfleet-00000001\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n42\r\n"), "{body}");
    assert!(body.contains(&format!("name=\"caption\"\r\n\r\n{html}\r\n")));
    assert!(body.contains("name=\"parse_mode\"\r\n\r\nHTML\r\n"));
    assert!(body.contains("name=\"photo\"; filename=\"icon.png\"\r\nContent-Type: image/png\r\n\r\n"));
    assert!(up.body.windows(png.len()).any(|w| w == png), "the icon's bytes whole");
    assert!(body.ends_with("\r\n--nixfleet-00000001--\r\n"));
    // A caption over 1024: plain text cut to the limit, so no parse mode.
    let long = format!("<b>x</b>{}", "é".repeat(2000));
    let (cut, is_html) = tg::fit_to(&long, tg::CAPTION_LIMIT);
    assert!(!is_html && cut.chars().count() == tg::CAPTION_LIMIT && cut.ends_with('…'));
    let body = String::from_utf8_lossy(&tg::photo_upload(42, &long, b"png").body).into_owned();
    assert!(body.contains(&cut) && !body.contains("parse_mode"));
}
