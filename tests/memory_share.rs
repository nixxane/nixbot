//! Memory per character in the fleet: entry and opcode 14 reference rows shared row by row, the
//! WebSocket read buffer let go after a big frame, the chat kept short, the status publishing only
//! the lines its readers show.

use std::sync::{Arc, Weak};

use futures_util::{SinkExt, StreamExt};
use nix_native::{
    client::{self, BigFrame, Chat},
    refs::{self, ItemRef, Pool, RefView},
    world::ChatLine,
};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};

#[test]
fn a_pool_shares_one_row_by_name_and_sweeps_dead_entries() {
    let mut pool: Pool<str> = Pool::default();
    let a = pool.intern(1, || Arc::from("a"));
    let a2 = pool.intern(1, || panic!("made again"));
    assert!(Arc::ptr_eq(&a, &a2), "same name, same row");
    let b = pool.intern(2, || Arc::from("b"));
    assert!(!Arc::ptr_eq(&a, &b));
    let weak_a: Weak<str> = Arc::downgrade(&a);
    drop((a, a2));
    assert!(weak_a.upgrade().is_none(), "freed with its last holder");
    assert_eq!(&*pool.intern(1, || Arc::from("a again")), "a again", "made anew when asked again");

    // Rows no one holds any more do not pile up: the pool sweeps them as it grows.
    let kept: Vec<Arc<str>> = (0..3000u128).map(|i| pool.intern(1000 + i, || Arc::from(format!("kept {i}")))).collect();
    for i in 0..20_000u128 {
        drop(pool.intern(100_000 + i, || Arc::from("passing")));
    }
    let (entries, live) = pool.held();
    assert_eq!(live, kept.len() + 1, "the kept rows and b");
    assert!(entries < 2 * (kept.len() + 1) + 4096, "{entries} entries for {live} live rows");
    drop(b);
}

fn bootstrap(tag: u32, held_item: u32) -> Value {
    json!({
        "protocolVersion": 2, "nativeResult": 1,
        "character": { "name": format!("Char{tag}") },
        "refObjSnapshot": [{ "refObjId": tag, "kind": "monster", "tidWord": 1, "name": format!("Mob{tag}"), "level": 3 }],
        "refItemSnapshot": [{ "refObjId": held_item, "typeFlags": 2284, "name": format!("Held{held_item}"), "codename": "ITEM_X", "icon": format!("x{tag}.ddj") }],
        "magicOptionSnapshot": [{ "paramId": tag, "optionName": format!("MATTR_STR_{tag}") }],
    })
}

#[test]
fn identical_entry_rows_are_shared_and_a_different_one_is_not() {
    // Ids and names of this test only (the pools are the process's).
    let (mut a, mut b, mut c) = (RefView::new(refs::empty()), RefView::new(refs::empty()), RefView::new(refs::empty()));
    a.add_entry(&bootstrap(910_001, 920_001));
    b.add_entry(&bootstrap(910_001, 920_001));
    c.add_entry(&bootstrap(910_001, 920_002));
    // Every row of identical entries is one copy.
    assert!(Arc::ptr_eq(&a.objs[&910_001], &b.objs[&910_001]));
    assert!(Arc::ptr_eq(&a.items[&920_001], &b.items[&920_001]));
    assert!(Arc::ptr_eq(&a.icons[&920_001], &b.icons[&920_001]));
    assert!(Arc::ptr_eq(&a.magic[&910_001], &b.magic[&910_001]));
    // The entry that holds another item still shares the rows that are the same, its icon included.
    assert!(Arc::ptr_eq(&a.objs[&910_001], &c.objs[&910_001]) && Arc::ptr_eq(&a.magic[&910_001], &c.magic[&910_001]));
    assert!(Arc::ptr_eq(&a.icons[&920_001], &c.icons[&920_002]), "one icon path, one string");
    assert!(!Arc::ptr_eq(&a.items[&920_001], &c.items[&920_002]), "a different row stays its own");
    assert_eq!(a.item(920_001).map(|i| &*i.name), Some("Held920001"));
    assert!(c.item(920_001).is_none());
    assert_eq!(c.item(920_002).map(|i| &*i.name), Some("Held920002"));
    assert_eq!((a.obj(910_001).map(|o| o.level), a.magic(910_001), a.icon(920_001)), (Some(3), Some("MATTR_STR_910001"), Some("x910001.ddj")));
    assert_eq!(a.sharing(), (4, 4, 3), "each row is held by another view too, the object by all three");

    let shared_item: Weak<ItemRef> = Arc::downgrade(&a.items[&920_001]);
    let own_item: Weak<ItemRef> = Arc::downgrade(&c.items[&920_002]);
    drop(a);
    assert!(shared_item.upgrade().is_some(), "b still reads it");
    drop((b, c));
    assert!(shared_item.upgrade().is_none() && own_item.upgrade().is_none(), "freed when the last view leaves");
}

fn op14(ids: &[(u32, &str)]) -> Vec<u8> {
    let items: Vec<Value> = ids.iter().map(|(id, name)| json!({ "refObjId": id, "typeFlags": 2284, "name": name, "maxStack": 50 })).collect();
    serde_json::to_vec(&json!({ "version": 1, "items": items })).unwrap()
}

#[test]
fn streamed_rows_are_shared_and_read_in_arrival_order() {
    let frames: Vec<Vec<u8>> = (0..7u32).map(|i| op14(&[(930_000 + i, &format!("shop {i}")), (930_100, &format!("repeated {i}"))])).collect();
    let entry = json!({ "refItemSnapshot": [{ "refObjId": 930_100, "name": "from the entry" }, { "refObjId": 930_200, "name": "entry only" }] });
    let mut a = RefView::new(refs::empty());
    let mut b = RefView::new(refs::empty());
    a.add_entry(&entry);
    b.add_entry(&entry);
    for f in &frames {
        assert!(a.add_stream(f));
    }
    // Another character gets the same rows in other frames, in another order: still one copy each.
    for f in frames.iter().rev() {
        assert!(b.add_stream(f));
    }
    b.add_stream(&frames[6]);
    for i in 0..7 {
        assert_eq!(a.item(930_000 + i).map(|r| r.name.to_string()), Some(format!("shop {i}")));
        assert!(Arc::ptr_eq(&a.items[&(930_000 + i)], &b.items[&(930_000 + i)]));
    }
    // A later frame's row wins over an earlier one and over the entry's; the entry's own rows stay.
    assert_eq!(a.item(930_100).map(|r| &*r.name), Some("repeated 6"));
    assert!(Arc::ptr_eq(&a.items[&930_100], &b.items[&930_100]));
    assert_eq!(a.item(930_200).map(|r| &*r.name), Some("entry only"));
    // A row of this view alone is read before the shared ones.
    a.local.items.insert(930_100, ItemRef { name: "local".into(), ..(*a.items[&930_100]).clone() });
    assert_eq!(a.item(930_100).map(|r| &*r.name), Some("local"));
    // Something that is not a frame of rows adds nothing.
    assert!(!a.add_stream(b"not json") && !a.add_stream(br#"{"version":2,"items":[]}"#));
    // Item rows read besides the references file: 7 shop rows, the repeated one, the entry's own,
    // and the local one.
    assert_eq!(a.own_rows()[1], 7 + 1 + 1 + 1);
}

#[test]
fn the_skill_catalogue_reads_every_part() {
    let mut v = RefView::new(refs::empty());
    v.add_entry(&json!({ "refSkillSnapshot": [{ "id": 940_001, "ui": { "group": 9, "level": 1, "name": "S" } }] }));
    v.local.skills.insert(940_002, Default::default());
    assert_eq!(v.skill_rows(), 2);
    let mut ids: Vec<u32> = v.all_skills().map(|(id, _)| *id).collect();
    ids.sort();
    assert_eq!(ids, vec![940_001, 940_002]);
    assert_eq!(v.skill(940_001).map(|s| s.group), Some(9));
}

#[test]
fn chat_keeps_the_last_lines_the_tab_shows() {
    let mut chat = Chat::default();
    for i in 0..1000 {
        chat.add(ChatLine { at_ms: i, channel: 2, name: "CharA".into(), text: format!("line {i}"), outgoing: false });
    }
    assert_eq!(chat.lines.len(), client::CHAT_KEEP);
    assert_eq!(client::CHAT_KEEP, 300, "the Chat tab and the server's detail read 300");
    assert_eq!(chat.lines.back().map(|(seq, l)| (*seq, l.text.as_str())), Some((1000, "line 999")));
    assert_eq!(chat.lines.front().map(|(seq, _)| *seq), Some(701));
    assert_eq!(chat.unread, 1000, "unread counts every line");
}

#[test]
fn status_publishes_the_lines_its_readers_show() {
    let events: Vec<String> = (0..200).map(|i| format!("{i}s event {i}")).collect();
    let out = client::published(&events, client::PUBLISHED_EVENTS);
    assert_eq!(out.len(), 60);
    assert_eq!(out.first().map(String::as_str), Some("140s event 140"));
    // The last event (Telegram, the probe, the fleet's event age) is the bot's last.
    assert_eq!(out.last(), events.last());
    // The fleet's snapshot takes the last 60 of what is published: all of it.
    let published = json!(out);
    let shown: Vec<Value> = published.as_array().unwrap().iter().rev().take(client::PUBLISHED_EVENTS).rev().cloned().collect();
    assert_eq!(shown, events[140..].iter().map(|e| json!(e)).collect::<Vec<_>>());
    assert_eq!(client::published(&events[..5], client::PUBLISHED_EVENTS).len(), 5, "fewer lines: all of them");
    assert!(client::published(&[], client::PUBLISHED_TRACE).is_empty());
}

/// The WebSocket read buffer takes a big frame's memory back once the frame is dropped; held,
/// the buffer moves to fresh memory and the frame (and its memory) can go.
#[tokio::test]
async fn a_big_frame_is_let_go_after_the_read_buffer_moves_off_it() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        ws.send(Message::binary(vec![7u8; 4 << 20])).await.unwrap();
        for i in 0..400u32 {
            ws.send(Message::binary(vec![(i % 251) as u8; 1024])).await.unwrap();
        }
        ws.send(Message::Close(None)).await.unwrap();
        while ws.next().await.is_some_and(|m| m.is_ok()) {}
    });
    let config = WebSocketConfig::default().read_buffer_size(16 << 10).max_message_size(Some(64 << 20)).max_frame_size(Some(64 << 20));
    let (mut ws, _) = tokio_tungstenite::connect_async_with_config(format!("ws://{addr}/"), Some(config), false).await.unwrap();
    let mut big = BigFrame::default();
    let mut got = 0;
    while let Some(Ok(m)) = ws.next().await {
        big.release();
        // Reading on after the close answers it, and the stream then ends.
        let Message::Binary(data) = m else { continue };
        big.seen(&data);
        got += 1;
    }
    big.release();
    drop(ws);
    tokio::time::timeout(std::time::Duration::from_secs(10), server).await.expect("server done").unwrap();
    assert_eq!(got, 401);
    assert_eq!((big.seen, big.released, big.holding()), (1, 1, false), "the 4 MB frame was let go");
}
