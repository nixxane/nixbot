//! Chat (world.rs 0x3667 / 0xB367, cmd::chat) as the client's chat.ts reads and writes it, and the
//! PM and GM alerts.

use std::time::{Duration, Instant};

use nix_native::{
    alerts::{self, Monitor, Obs, Settings},
    cmd,
    refs::{self, RefView},
    world::{ChatSent, Entity, Kind, World},
};

const ME: u32 = 100_003;
const GM: u32 = 200_001;

fn utf16(s: &str) -> Vec<u8> {
    let u: Vec<u16> = s.encode_utf16().collect();
    let mut p = (u.len() as u16).to_le_bytes().to_vec();
    for c in u {
        p.extend_from_slice(&c.to_le_bytes());
    }
    p
}

fn named(channel: u8, name: &str, text: &str) -> Vec<u8> {
    let mut p = vec![channel];
    p.extend_from_slice(&(name.len() as u16).to_le_bytes());
    p.extend_from_slice(name.as_bytes());
    p.extend(utf16(text));
    p
}

fn by_gid(channel: u8, gid: u32, text: &str) -> Vec<u8> {
    let mut p = vec![channel];
    p.extend_from_slice(&gid.to_le_bytes());
    p.extend(utf16(text));
    p
}

fn world() -> World {
    let mut w = World::default();
    w.me.gid = ME;
    w.me.name = "hollowfern".into();
    w.ents.insert(GM, Entity { ref_id: 1, kind: Kind::Player, pos: Default::default(), name: Some("[GM]Sam".into()), hp: None, dead: false, rarity: 0, aux: 0, attack_flags: 0, immobile: false, gold: 0, owner: None, owner_gid: None });
    w
}

#[test]
fn lines_are_read_by_channel_and_own_lines_skipped() {
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.apply(0x3667, &named(2, "Bob", "hi, are you a bot?"), &r);
    w.apply(0x3667, &by_gid(3, GM, "Hello there"), &r);
    w.apply(0x3667, &named(4, "amberDusk", "güt"), &r);
    // A line the character itself said comes back through the receipt, not here.
    w.apply(0x3667, &by_gid(1, ME, "mine"), &r);
    w.apply(0x3667, &named(4, "hollowfern", "mine too"), &r);
    let got: Vec<(u8, &str, &str)> = w.chat_new.iter().map(|c| (c.channel, c.name.as_str(), c.text.as_str())).collect();
    assert_eq!(got, vec![(2, "Bob", "hi, are you a bot?"), (3, "[GM]Sam", "Hello there"), (4, "amberDusk", "güt")]);
    assert_eq!(w.decode_errors, 0);
}

#[test]
fn a_sent_pm_is_encoded_and_its_receipt_shows_it_or_says_why_not() {
    assert_eq!(cmd::chat(2, "Bob", "no"), (0x7367, vec![2, 255, 3, 0, b'B', b'o', b'b', 2, 0, b'n', 0, b'o', 0]));
    assert_eq!(cmd::chat(4, "", "ok"), (0x7367, vec![4, 255, 2, 0, b'o', 0, b'k', 0]));
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.chat_pending = Some(ChatSent { channel: 2, target: "Bob".into(), text: "no".into(), at: Instant::now() });
    w.apply(0xB367, &[1, 2, 255], &r);
    assert!(w.chat_pending.is_none());
    let line = w.chat_new.pop().unwrap();
    assert_eq!((line.channel, line.name.as_str(), line.text.as_str(), line.outgoing), (2, "Bob", "no", true));
    w.chat_pending = Some(ChatSent { channel: 2, target: "Nobody".into(), text: "?".into(), at: Instant::now() });
    w.apply(0xB367, &[2, 3, 2, 255], &r);
    assert!(w.chat_new.pop().unwrap().text.contains("Nobody"));
}

#[test]
fn pms_alert_once_per_sender_and_gm_lines_each() {
    let s = Settings { webhook: Some("https://discord.com/api/webhooks/1/x".into()), ..Default::default() };
    let mut m = Monitor::default();
    let t = Instant::now();
    let mut o = Obs { name: "hollowfern".into(), phase: "world".into(), bot: Some("hunting".into()), ..Default::default() };
    o.chat = vec![(1, 2, "Bob".into(), "hi".into()), (2, 2, "Bob".into(), "hello?".into()), (3, 3, "[GM]Sam".into(), "Hello there".into()), (4, 3, "[GM]Sam".into(), "Answer please".into())];
    let out = m.check("a", "acc", false, &o, &s, t);
    assert_eq!(out.post, vec![
        "💬 **PM to hollowfern** from **Bob**: hi".to_string(),
        "🚨 **GM [GM]Sam** near **hollowfern**: Hello there".to_string(),
        "🚨 **GM [GM]Sam** near **hollowfern**: Answer please".to_string(),
    ]);
    o.chat = vec![(5, 2, "Ann".into(), "trade?".into()), (6, 2, "Bob".into(), "again".into())];
    assert_eq!(m.check("a", "acc", false, &o, &s, t + Duration::from_secs(30)).post, vec!["💬 **PM to hollowfern** from **Ann**: trade?".to_string()]);
    let mut off = s.clone();
    off.off.insert(alerts::GM_CHAT);
    o.chat = vec![(7, 3, "".into(), "hi".into())];
    assert!(Monitor::default().check("a", "acc", false, &o, &off, t).post.is_empty());
}

/// All (channel 1): written without a target, its receipt shows the own line, and what others say
/// is read whether the server sends it to those near (1, by gid) or to everyone (6, by name).
#[tokio::test]
async fn all_chat_is_written_and_read() {
    assert_eq!(cmd::chat(1, "", "hi"), (0x7367, vec![1, 255, 2, 0, b'h', 0, b'i', 0]));
    let r = RefView::new(refs::empty());
    let mut w = world();
    w.chat_pending = Some(ChatSent { channel: 1, target: String::new(), text: "hi".into(), at: Instant::now() });
    // The own line sent to everyone is not shown twice.
    w.apply(0x3667, &named(6, "hollowfern", "hi"), &r);
    w.apply(0xB367, &[1, 1, 255], &r);
    w.apply(0x3667, &by_gid(1, GM, "near"), &r);
    w.apply(0x3667, &named(6, "Bob", "far"), &r);
    let got: Vec<(u8, &str, &str, bool)> = w.chat_new.iter().map(|c| (c.channel, c.name.as_str(), c.text.as_str(), c.outgoing)).collect();
    assert_eq!(got, vec![(1, "hollowfern", "hi", true), (1, "[GM]Sam", "near", false), (6, "Bob", "far", false)]);

    let deck = nix_native::fleet::Fleet::new("https://example.invalid").unwrap();
    let refused = |channel: u8| deck.send_chat("nobody", channel, "", "hi").unwrap_err().to_string();
    assert!(refused(1).contains("not running"), "All may be written");
    assert!(refused(6).contains("cannot be written"));
}
