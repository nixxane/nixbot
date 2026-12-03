//! SPEC 1 (collision windows) and SPEC 2 (straight lines over the tile map), on a synthetic world:
//! flat regions with closed tiles and walls where the tests want them, served from out/test-data
//! as the game's assets are (tests/new_routes_assets.rs).

#[path = "new_routes_assets.rs"]
mod helper;

use std::sync::{Arc, Mutex, OnceLock};

use helper::{RegionSpec, World};
use nix_native::{
    assets::Assets,
    nav::{Avoid, Product},
    route_search,
};

// Regions two apart: a window holds its region's neighbours, and these have none.
/// Open everywhere.
const OPEN: u16 = 0x1420;
/// Tile (10, 10) closed: x 200..220, z 200..220.
const ONE_TILE: u16 = 0x1422;
/// A wall along z 160.9 (1.9 beyond the bucket border at 160 from a line along z 159) and one
/// along z 161.1.
const WALL_19: u16 = 0x1424;
const WALL_21: u16 = 0x1426;
/// Not to be had until released.
const MISSING: u16 = 0x1428;
/// Twenty regions with one short wall across the diagonal each (every other one).
const DIAGONAL: u16 = 0x1800;
/// Seventy-two regions for the cache (every other one): more than the 64 kept unheld.
const MANY: u16 = 0x1a00;

const DIAG_FROM: (f32, f32) = (50.0, 60.0);
const DIAG_TO: (f32, f32) = (1310.0, 1345.3);

fn diagonal_point(t: f32) -> (f32, f32) {
    (DIAG_FROM.0 + (DIAG_TO.0 - DIAG_FROM.0) * t, DIAG_FROM.1 + (DIAG_TO.1 - DIAG_FROM.1) * t)
}

struct Setup {
    world: Mutex<World>,
    assets: Arc<Assets>,
    /// Downloads (of bundles held back) at the same moment.
    downloads: Arc<helper::Counter>,
}

/// The tests that build many windows, one at a time (the windows kept are the process's).
static MANY_WINDOWS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Ten regions held back, for the builds at once.
const HELD: u16 = 0x1c00;

async fn setup() -> &'static Setup {
    static S: tokio::sync::OnceCell<&'static Setup> = tokio::sync::OnceCell::const_new();
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    S.get_or_init(|| async {
        let dir = DIR.get_or_init(|| helper::test_data("window")).clone();
        let mut w = World::new(&dir);
        w.region(OPEN, &RegionSpec::open(), true);
        w.region(ONE_TILE, &RegionSpec { blocked: Box::new(|x, z| (x, z) == (10, 10)), ..RegionSpec::open() }, true);
        w.region(WALL_19, &RegionSpec { walls: vec![((500.0, 160.9), (600.0, 160.9))], ..RegionSpec::open() }, true);
        w.region(WALL_21, &RegionSpec { walls: vec![((500.0, 161.1), (600.0, 161.1))], ..RegionSpec::open() }, true);
        w.region(MISSING, &RegionSpec::open(), false);
        let (dx, dz) = (DIAG_TO.0 - DIAG_FROM.0, DIAG_TO.1 - DIAG_FROM.1);
        let len = dx.hypot(dz);
        for k in 0..20u16 {
            let t = 0.04 + 0.046 * k as f32 + 0.0037 * (k * k) as f32 % 0.03;
            let p = diagonal_point(t);
            // Five units each side, square across the line.
            let (nx, nz) = (-dz / len * 5.0, dx / len * 5.0);
            w.region(DIAGONAL + 2 * k, &RegionSpec { walls: vec![((p.0 - nx, p.1 - nz), (p.0 + nx, p.1 + nz))], ..RegionSpec::open() }, true);
        }
        for k in 0..72u16 {
            w.region(MANY + 2 * k, &RegionSpec::open(), true);
        }
        for k in 0..10u16 {
            w.region(HELD + 2 * k, &RegionSpec::open(), false);
        }
        let downloads = Arc::new(helper::Counter::default());
        let assets = w.assets_with(std::time::Duration::from_millis(300), downloads.clone()).await;
        &*Box::leak(Box::new(Setup { world: Mutex::new(w), assets, downloads }))
    })
    .await
}

async fn window(region: u16) -> Arc<Product> {
    route_search::window(&setup().await.assets, region).await.expect("a window")
}

// ───────────────────────────── SPEC 1 ─────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn one_a_twenty_tasks_asking_for_one_region_get_one_copy() {
    let s = setup().await;
    let region = MANY + 62;
    let tasks: Vec<_> = (0..20).map(|_| {
        let a = s.assets.clone();
        tokio::spawn(async move { route_search::window(&a, region).await.unwrap() })
    }).collect();
    let mut got = vec![];
    for t in tasks {
        got.push(t.await.unwrap());
    }
    assert!(got.iter().all(|p| Arc::ptr_eq(p, &got[0])), "one copy");
    assert!(got.iter().all(|p| p.serial == got[0].serial), "one build");
    assert!(got[0].clipper_ready(), "{:?}", got[0].clip_error);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_b_a_dungeon_region_is_an_error_that_says_so() {
    let s = setup().await;
    let e = route_search::window(&s.assets, 0x8001).await.err().expect("an error");
    assert!(format!("{e:#}").contains("dungeon"), "{e:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_c_a_failed_build_is_not_remembered() {
    let s = setup().await;
    let e = route_search::window(&s.assets, MISSING).await.err().expect("the bundle cannot be had");
    assert!(e.downcast_ref::<nix_native::nav::Unpublished>().is_none(), "a download failure, not an unpublished region: {e:#}");
    s.world.lock().unwrap().release(MISSING);
    let p = route_search::window(&s.assets, MISSING).await.expect("the next call builds it");
    assert_eq!(p.region, MISSING);
    // A region the game publishes nothing for: nav::Unpublished, passed on.
    let e = route_search::window(&s.assets, 0x1700).await.err().unwrap();
    assert!(e.downcast_ref::<nix_native::nav::Unpublished>().is_some(), "{e:#}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_d_a_held_window_survives_seventy_others_and_unused_ones_do_not_pile_up() {
    let _one = MANY_WINDOWS.lock().await;
    let s = setup().await;
    let held = window(MANY).await;
    let dropped = window(MANY + 2).await;
    let dropped_serial = dropped.serial;
    drop(dropped);
    // More than are kept unheld (64): the oldest unused one goes, the held one stays.
    for k in 2..72 {
        let p = route_search::window(&s.assets, MANY + 2 * k).await.unwrap();
        assert_eq!(p.region, MANY + 2 * k);
    }
    let again = window(MANY).await;
    assert!(Arc::ptr_eq(&held, &again), "the held window is found again, never rebuilt");
    assert_eq!(held.serial, again.serial);
    let rebuilt = window(MANY + 2).await;
    assert_ne!(rebuilt.serial, dropped_serial, "a window nobody held was let go among seventy others");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_e_a_handful_of_windows_nobody_holds_are_kept() {
    let _one = MANY_WINDOWS.lock().await;
    let s = setup().await;
    // Four used in turn and let go: asked again at once, none is built again.
    let mut serials = vec![];
    for k in 20..24u16 {
        serials.push(route_search::window(&s.assets, MANY + 2 * k).await.unwrap().serial);
    }
    for (k, serial) in (20..24u16).zip(&serials) {
        let p = route_search::window(&s.assets, MANY + 2 * k).await.unwrap();
        assert_eq!(p.serial, *serial, "region {k} was let go among a handful");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_f_builds_of_different_regions_at_the_same_moment_are_few() {
    let _one = MANY_WINDOWS.lock().await;
    let s = setup().await;
    // Ten regions whose bundles are downloaded (300 ms each), asked for at once.
    let tasks: Vec<_> = (0..10u16)
        .map(|k| {
            let a = s.assets.clone();
            tokio::spawn(async move { route_search::window(&a, HELD + 2 * k).await.is_err() })
        })
        .collect();
    for t in tasks {
        assert!(t.await.unwrap(), "the download fails here");
    }
    let most = s.downloads.most.load(std::sync::atomic::Ordering::SeqCst);
    assert!((1..=2).contains(&most), "{most} builds downloading at once");
}

// ───────────────────────────── SPEC 2 ─────────────────────────────

#[tokio::test(flavor = "multi_thread")]
async fn two_a_the_lines_end_is_looked_at() {
    let p = window(ONE_TILE).await;
    // Ending half a unit into the closed tile: the samples before the end are all open.
    for k in 0..16 {
        let x0 = 100.0 + k as f32 * 0.5;
        assert!(!p.clear((x0, 210.0), (200.5, 210.0), &[]), "from {x0}");
        assert!(p.clear((x0, 210.0), (199.5, 210.0), &[]), "from {x0}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_a_open_to_open_over_one_closed_tile_is_refused_at_every_phase() {
    let p = window(ONE_TILE).await;
    assert!(!p.open(210.0, 210.0, &[]) && p.open(195.0, 209.0, &[]));
    // Lines along z = x + 14 cut the closed tile's corner over about 8.5 units.
    for k in 0..32 {
        let x0 = 100.0 + k as f32 * 0.5;
        let (a, b) = ((x0, x0 + 14.0), (x0 + 200.0, x0 + 214.0));
        assert!(p.open(a.0, a.1, &[]) && p.open(b.0, b.1, &[]));
        assert!(!p.clear(a, b, &[]), "over the closed tile from {a:?}");
        assert!(!p.clear(b, a, &[]), "back over it from {b:?}");
    }
    // A closed end refuses; a closed start does not (the line leaves it); no length: its point.
    assert!(!p.clear((100.0, 210.0), (210.0, 210.0), &[]));
    assert!(p.clear((210.0, 215.0), (210.0, 400.0), &[]));
    assert!(!p.clear((210.0, 205.0), (210.0, 400.0), &[]), "its next point is closed too");
    assert!(!p.clear((210.0, 210.0), (210.0, 210.0), &[]));
    assert!(p.clear((300.0, 300.0), (300.0, 300.0), &[]));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_b_an_all_open_line_is_allowed() {
    let p = window(OPEN).await;
    assert!(p.clear((10.0, 10.0), (1900.0, 1900.0), &[]));
    assert!(p.clear((1900.0, 10.0), (10.0, 1890.0), &[]));
    let p = window(ONE_TILE).await;
    assert!(p.clear((100.0, 300.0), (900.0, 300.0), &[]), "beside the closed tile");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_c_a_line_out_of_the_window_is_refused() {
    let p = window(OPEN).await;
    assert!(!p.covered(2000.0, 100.0));
    assert!(!p.clear((1800.0, 100.0), (2000.0, 100.0), &[]));
    assert!(!p.clear((-100.0, 100.0), (100.0, 100.0), &[]), "from outside");
    assert!(!p.clear((-100.0, 100.0), (-100.0, 100.0), &[]));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_d_a_place_to_avoid_across_the_middle_is_refused() {
    let p = window(OPEN).await;
    let (a, b) = ((100.0, 500.0), (900.0, 500.0));
    assert!(p.clear(a, b, &[]));
    assert!(!p.clear(a, b, &[Avoid { x: 500.0, z: 503.0, r: 6.0 }]));
    assert!(p.clear(a, b, &[Avoid { x: 500.0, z: 520.0, r: 6.0 }]), "beside the line");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_e_a_wall_beyond_a_bucket_border_counts_at_1_9_not_at_2_1() {
    let near = window(WALL_19).await;
    let far = window(WALL_21).await;
    assert_eq!((near.wall_count(), far.wall_count()), (1, 1));
    // The line runs along z 159 (bucket row 1), the walls along z 160.9 and 161.1 (row 2).
    let (a, b) = ((100.0, 159.0), (1000.0, 159.0));
    assert!(!near.clear(a, b, &[]), "1.9 from a wall");
    assert!(far.clear(a, b, &[]), "2.1 from a wall");
    assert!(!near.clear(b, a, &[]));
    // Crossing it.
    assert!(!far.clear((550.0, 100.0), (550.0, 300.0), &[]));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_f_a_diagonal_of_1800_misses_no_wall_it_crosses() {
    let _one = MANY_WINDOWS.lock().await;
    let (dx, dz) = (DIAG_TO.0 - DIAG_FROM.0, DIAG_TO.1 - DIAG_FROM.1);
    assert!((dx.hypot(dz) - 1800.0).abs() < 1.0);
    assert!(window(OPEN).await.clear(DIAG_FROM, DIAG_TO, &[]));
    for k in 0..20 {
        let p = window(DIAGONAL + 2 * k).await;
        assert_eq!(p.wall_count(), 1);
        assert!(!p.clear(DIAG_FROM, DIAG_TO, &[]), "the wall of region {k} was missed");
        assert!(!p.clear(DIAG_TO, DIAG_FROM, &[]), "the wall of region {k} was missed backwards");
    }
}
