//! What collision windows hold, on the live collision data (out/asset-cache, or the folder
//! `NIX_ASSET_CACHE` names; skipped without it): the windows of a block of regions around Hotan,
//! each part's bytes, and how much of it the windows of neighbouring regions have in common.

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::Duration;

use nix_native::{nav::WindowBytes, route_search};

const HOTAN: u16 = 0x5c87;

fn mb(b: usize) -> String {
    format!("{:.2} MB", b as f64 / 1048576.0)
}

#[tokio::test(flavor = "multi_thread")]
async fn window_bytes_around_hotan() {
    helper::test_data("winmem");
    let Some(a) = helper::assets_if_cached().await else { return };
    let mut windows = vec![];
    for dz in -1..=2 {
        for dx in -1..=2 {
            let region = (((HOTAN >> 8) as i32 + dz) << 8 | ((HOTAN & 255) as i32 + dx)) as u16;
            match route_search::window(&a, region).await {
                Ok(p) => windows.push(p),
                Err(e) => eprintln!("{region:#06x}: {e}"),
            }
        }
    }
    assert!(!windows.is_empty(), "no window around Hotan");
    let mut sum = WindowBytes::default();
    for p in &windows {
        let b = p.heap_bytes();
        eprintln!("{:#06x}: {} regions, {} objects, {} walls: {b:?} = {}", p.region, p.regions().len(), p.clip_objects(), p.wall_count(), mb(b.total()));
        sum.grids += b.grids;
        sum.walls += b.walls;
        sum.buckets += b.buckets;
        sum.placements += b.placements;
        sum.clip_index += b.clip_index;
    }
    let n = windows.len();
    eprintln!(
        "{n} windows, each on average: grids {}, walls {}, buckets {}, placements {}, clipper index {}; all {}",
        mb(sum.grids / n),
        mb(sum.walls / n),
        mb(sum.buckets / n),
        mb(sum.placements / n),
        mb(sum.clip_index / n),
        mb(sum.total())
    );
    let regions: std::collections::HashSet<u16> = windows.iter().flat_map(|p| p.regions()).collect();
    let spans: usize = windows.iter().map(|p| p.regions().len()).sum();
    eprintln!("{spans} region grids in the windows, {} different regions; {}", regions.len(), mb(route_search::windows_bytes()));
    // The graph of the window at Hotan (built beside the searches).
    let p = windows.iter().find(|p| p.region == HOTAN).expect("Hotan's window");
    if p.graph_ready(Duration::from_secs(300)) {
        let b = p.heap_bytes();
        eprintln!("Hotan's graph: {}", mb(b.graph));
    }
}
