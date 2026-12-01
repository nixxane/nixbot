//! A character with no way, asking again and again as it walks (every 250 ms for 20 s), on the
//! cached live data: about a second of planning in all, not most of the time. The first fruitless
//! search asks for the window's graph; while it is being built the same destination is not looked
//! for again; once it is there, the graph answers at once. (Its own binary: the window's graph is
//! not built yet when it starts.) Skipped (with a line saying so) without out/asset-cache.

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::{Duration, Instant};

use nix_native::{route_search, wire::Pos};

#[tokio::test(flavor = "multi_thread")]
async fn a_moving_character_with_no_way_plans_about_a_second_in_twenty() {
    helper::test_data("moving");
    let Some(a) = helper::assets_if_cached().await else { return };
    let start = Pos { region: 0x62a8, x: 680.0, y: 40.0, z: 1830.0 };
    let to = Pos { region: 0x63a8, x: 1440.0, y: 7.0, z: 480.0 };
    let p = route_search::window(&a, start.region).await.expect("collision");
    let (sx, sz) = p.local(&start).unwrap();
    // Round a square of 250 at 50 units a second (12.5 a request), on the ground there.
    let mut planning = Duration::ZERO;
    let mut found = 0;
    let t0 = Instant::now();
    for k in 0..80 {
        // In time: request k at k * 250 ms.
        let due = t0 + Duration::from_millis(250 * k);
        tokio::time::sleep(due.saturating_duration_since(Instant::now())).await;
        let s = k as f32 * 12.5;
        let d = s % 250.0;
        let (dx, dz) = match (s / 250.0) as i32 % 4 {
            0 => (d, 0.0),
            1 => (250.0, d),
            2 => (250.0 - d, 250.0),
            _ => (0.0, 250.0 - d),
        };
        let at = p.pose((sx - 125.0 + dx, sz - 200.0 + dz), start.y);
        let at = Pos { y: p.surface_y(&at).unwrap_or(start.y), ..at };
        let t = Instant::now();
        let route = p.plan(&at, &to, 0.0, &[], 60000).expect("coverage");
        planning += t.elapsed();
        if !route.is_empty() {
            found += 1;
            assert!(p.walks_through(&at, &route), "{at:?}: {route:?}");
        }
    }
    eprintln!("planning {planning:?} in 80 requests, {found} found a way");
    let most = Duration::from_millis(if cfg!(debug_assertions) { 10_000 } else { 1_000 });
    assert!(planning <= most, "{planning:?} planning in 20 s");
}
