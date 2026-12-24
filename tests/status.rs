//! `nixdeck status`'s last-event column: the event's age, not the bot's seconds since it started.

use nix_native::fleet::{age_text, event_stamp, event_text};

#[path = "common/test_data.rs"]
mod test_data;

#[test]
fn a_last_event_reads_as_how_long_ago() {
    assert_eq!(event_stamp("87886s walked to the spot"), Some(87886));
    assert_eq!(event_text("87886s walked to the spot"), "walked to the spot");
    assert_eq!(event_text("no stamps here"), "no stamps here");
    assert_eq!(event_stamp("bags full"), None);
    let ages: Vec<String> = [0, 12, 59, 60, 245, 3599, 3600, 10_800, 86_399, 87_886].into_iter().map(age_text).collect();
    assert_eq!(ages, ["0s", "12s", "59s", "1m", "4m", "59m", "1h", "3h", "23h", "1d"]);
}

/// What nix-fleet sends NIX Deck of a snapshot row: everything the deck shows, without what only
/// the process itself reads; the light one (every poll) without the monsters and events too.
#[test]
fn a_snapshot_row_for_the_deck() {
    let row = serde_json::json!({
        "id": "a", "me": { "name": "CharA", "mp": "1/2" }, "entities": { "monster": 3 }, "decodeErrors": 0, "monsters": [[1, 2, 3, 0]],
        "bot": { "status": "hunting", "radius": 600, "events": ["1s x"] }, "stats": { "kills": 1 },
    });
    let detail = nix_native::fleet::remote_row(&row, false);
    assert!(detail.get("entities").is_none() && detail.get("decodeErrors").is_none());
    assert_eq!((detail["monsters"][0][3].as_i64(), detail["bot"]["events"][0].as_str(), detail["me"]["mp"].as_str()), (Some(0), Some("1s x"), Some("1/2")));
    let light = nix_native::fleet::remote_row(&row, true);
    assert!(light.get("monsters").is_none() && light["bot"].get("events").is_none());
    assert_eq!((light["bot"]["radius"].as_i64(), light["stats"]["kills"].as_i64()), (Some(600), Some(1)));
}

/// The memory report of status.json: the process, the collision windows (in memory, built since the
/// start, seconds spent building, the heap they hold) and, where the allocator tells (glibc), its heap.
#[tokio::test]
async fn the_snapshot_reports_windows_and_heap() {
    test_data::own("status-memory");
    let fleet = nix_native::fleet::Fleet::new("https://example.invalid").unwrap();
    let m = &fleet.snapshot()["memory"];
    // The CPU load needs two readings, a second apart: this process's share and the whole PC's.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let cpu = &fleet.snapshot()["cpu"];
    assert_eq!(cpu.is_object(), cfg!(windows), "{cpu}");
    if let (Some(own), Some(pc)) = (cpu["own"].as_f64(), cpu["pc"].as_f64()) {
        assert!((0.0..=100.0).contains(&own) && (0.0..=100.0).contains(&pc), "{cpu}");
    }
    for key in ["workingSetMB", "privateMB", "windows", "windowsBuilt", "windowBuildS", "windowsMB"] {
        assert!(m[key].is_number(), "{key}: {m}");
    }
    let glibc = cfg!(all(target_os = "linux", target_env = "gnu"));
    assert_eq!(m["heapUsedMB"].is_number(), glibc, "{m}");
    assert_eq!(m["heapFreeMB"].is_number(), glibc, "{m}");
}
