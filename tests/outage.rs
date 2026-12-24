//! Starting the characters again after the internet was gone (outage.rs).

use std::time::{Duration, Instant};

#[path = "common/test_data.rs"]
mod test_data;

use nix_native::{
    fleet,
    outage::{online, Outage, Settings},
};
use serde_json::json;

/// The minutes at which a start happens, checking every 20 s: `online(min)`, `all_in(min)`.
/// The waits as they are, switched on.
fn on() -> Settings {
    Settings { on: true, ..Default::default() }
}

fn starts(set: &Settings, until: u32, online: impl Fn(f64) -> bool, all_in: impl Fn(f64) -> bool) -> Vec<u32> {
    let (mut o, t0, mut out) = (Outage::default(), Instant::now(), vec![]);
    for n in 0..until * 3 {
        let min = n as f64 / 3.0;
        if o.check(set, online(min), all_in(min), t0 + Duration::from_secs(n as u64 * 20)) {
            out.push(min.round() as u32);
        }
    }
    out
}

#[test]
fn after_ten_minutes_then_five_then_fifteen_then_every_thirty() {
    assert_eq!(starts(&on(), 130, |_| false, |_| false), [10, 15, 30, 60, 90, 120]);
}

#[test]
fn a_short_outage_starts_nothing() {
    assert!(starts(&on(), 60, |m| m >= 9.0, |_| false).is_empty());
    // Two short ones are not one long one.
    assert!(starts(&on(), 30, |m| (8.0..9.0).contains(&m) || m > 17.0, |_| false).is_empty());
}

#[test]
fn it_goes_on_until_the_characters_are_back_too() {
    // The internet is back at minute 20, the characters only after the start at 60.
    assert_eq!(starts(&on(), 200, |m| m >= 20.0, |m| m >= 62.0), [10, 15, 30, 60]);
    // The next night counts from the start again.
    assert_eq!(starts(&on(), 120, |m| (12.0..60.0).contains(&m), |m| (12.0..60.0).contains(&m)), [10, 70, 75, 90]);
}

#[test]
fn the_waits_are_the_players() {
    let set = Settings::from_json(&json!({ "on": true, "after": 2, "second": 3, "third": 4, "every": 5 }));
    assert_eq!(starts(&set, 20, |_| false, |_| false), [2, 5, 9, 14, 19]);
    assert!(starts(&Settings { on: false, ..set }, 60, |_| false, |_| false).is_empty());
    assert_eq!(Settings::from_json(&json!({})), Settings::default());
    assert!(!Settings::default().on, "off until switched on");
    assert_eq!(Settings::from_json(&json!({ "after": 0, "every": 99999 })).after, 1);
    assert_eq!(Settings::from_json(&set.to_json()), set);
}

#[tokio::test]
async fn the_check_is_a_connection_to_the_games_host() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api", l.local_addr().unwrap());
    assert!(online(&url).await);
    drop(l);
    assert!(!online(&url).await);
}

/// Those that gave up are started again; those still trying, stopped by hand or never started are not.
#[tokio::test]
async fn only_characters_that_gave_up_start_again() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let _dir = test_data::own("outage-fallen");
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}/api", l.local_addr().unwrap());
    // A game server that refuses everything: no reason to try again.
    let refusing = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let _ = s.read(&mut [0u8; 4096]).await;
                let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 2\r\nconnection: close\r\n\r\nno").await;
            });
        }
    });
    let row = |label: &str| fleet::save_account(&fleet::AccountInput { label: label.into(), character: label.into(), login: "me".into(), password: "pw".into(), ..Default::default() }).unwrap();
    let (gave_up, by_hand, _never) = (row("GaveUp"), row("ByHand"), row("Never"));
    let deck = fleet::Fleet::new(&api).unwrap();
    assert_eq!(deck.fallen_out(), (vec![], false));
    deck.start(&gave_up, false).unwrap();
    deck.start(&by_hand, false).unwrap();
    for _ in 0..300 {
        if deck.fallen_out().0.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(deck.fallen_out().0.len(), 2);
    deck.stop(&by_hand);
    assert_eq!(deck.fallen_out(), (vec![gave_up.clone()], false));
    // It can be started again, and nobody answering is something it keeps trying at.
    refusing.abort();
    let _ = refusing.await;
    deck.start(&gave_up, false).unwrap();
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(deck.fallen_out(), (vec![], true));
    deck.stop(&gave_up);
    assert_eq!(deck.fallen_out(), (vec![], false));
}
