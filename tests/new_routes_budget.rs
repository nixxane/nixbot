//! SPEC 3 cost: a search with no way ends within its time, and what a search cut off by its time
//! remembers. Three by three synthetic regions split by a wall of closed tiles from edge to edge,
//! so neither side runs dry in time. The window's graph is off here (`NIX_ROUTE_NO_GRAPH`: it would
//! tell the two sides apart at once), and a failure is remembered 1.5 s (`NIX_ROUTE_REMEMBER_MS`).

#[path = "new_routes_assets.rs"]
mod helper;

use std::{
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

use helper::{RegionSpec, World};
use nix_native::{nav::Product, route_search, wire::Pos};

const CENTRE: u16 = 0x4040;
/// The wall: tile column 48 of the middle column of regions, x 960..980.
const WALL: (f32, f32) = (960.0, 980.0);

/// One test at a time: they measure time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn budget() -> Duration {
    Duration::from_millis(if cfg!(debug_assertions) { 2500 } else { 250 })
}

fn at(x: f32, z: f32) -> Pos {
    Pos { region: CENTRE, x, y: 0.0, z }
}

async fn window() -> Arc<Product> {
    static A: tokio::sync::OnceCell<Arc<nix_native::assets::Assets>> = tokio::sync::OnceCell::const_new();
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    let a = A
        .get_or_init(|| async {
            let dir = DIR.get_or_init(|| helper::test_data("budget")).clone();
            // SAFETY: set before any search, the same for every test of this binary.
            unsafe {
                std::env::set_var("NIX_ROUTE_NO_GRAPH", "1");
                std::env::set_var("NIX_ROUTE_REMEMBER_MS", "1500");
            }
            let mut w = World::new(&dir);
            for dz in -1i32..=1 {
                for dx in -1i32..=1 {
                    let r = (CENTRE as i32 + dx + 256 * dz) as u16;
                    let wall = dx == 0;
                    w.region(r, &RegionSpec { blocked: Box::new(move |x, _| wall && x == 48), ..RegionSpec::open() }, true);
                }
            }
            w.assets().await
        })
        .await;
    route_search::window(a, CENTRE).await.unwrap()
}

/// A request across the wall: (none, how long it took).
fn across(p: &Product, from: Pos) -> (bool, Duration) {
    let t = Instant::now();
    let r = p.plan(&from, &at(1500.0, 900.0), 0.0, &[], usize::MAX).unwrap();
    (r.is_empty(), t.elapsed())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_search_with_no_way_ends_within_its_time() {
    let _one = SERIAL.lock().await;
    let p = window().await;
    let (none, took) = across(&p, at(300.0, 300.0));
    assert!(none);
    assert!(took >= budget() / 2 && took <= budget() * 3 / 2, "{took:?} for a budget of {:?}", budget());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_failure_answers_for_its_start_only_and_not_for_ever() {
    let _one = SERIAL.lock().await;
    let p = window().await;
    // 20 ms a search: cut off on any machine (neither side runs dry in seconds). A search made is
    // told by the failure it adds; an answer from memory adds none.
    // SAFETY: the tests of this binary run one at a time (SERIAL).
    unsafe { std::env::set_var("NIX_ROUTE_PLAN_MS", "20") };
    struct Back;
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: as above (also when this test fails).
            unsafe { std::env::remove_var("NIX_ROUTE_PLAN_MS") };
        }
    }
    let _back = Back;
    // What the other tests left is too old after this, and the next search clears it out: only
    // failures of this test are counted below.
    std::thread::sleep(Duration::from_millis(1600));
    assert!(across(&p, at(300.0, 700.0)).0);
    assert_eq!(p.remembered().0, 1, "the old ones are gone");
    let from = at(300.0, 1300.0);
    let (before, _, _) = p.remembered();
    let (none, _) = across(&p, from);
    assert!(none);
    assert_eq!(p.remembered().0, before + 1, "remembered");
    // At once from the same place, and from a step beside it on the same floor: from memory.
    let (none, _) = across(&p, from);
    assert!(none);
    let (none, _) = across(&p, Pos { x: from.x + 10.0, ..from });
    assert!(none);
    assert_eq!(p.remembered().0, before + 1, "answered from memory");
    // From the same x, z at another height: looked at anew.
    let (none, _) = across(&p, Pos { y: 50.0, ..from });
    assert!(none);
    assert_eq!(p.remembered().0, before + 2, "another height: looked at anew");
    // From further off (more than 24): looked at anew.
    let (none, _) = across(&p, Pos { z: from.z + 40.0, ..from });
    assert!(none);
    assert_eq!(p.remembered().0, before + 3, "further off: looked at anew");
    // After the time it is remembered (every failure so far is older): looked at anew, the only
    // one remembered.
    std::thread::sleep(Duration::from_millis(1600));
    let (none, _) = across(&p, from);
    assert!(none);
    assert_eq!(p.remembered().0, 1, "not for ever");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failure_does_not_answer_for_the_far_side_of_a_wall() {
    let _one = SERIAL.lock().await;
    let p = window().await;
    // Two starts 24 apart, one each side of the wall.
    let (west, east) = (at(WALL.0 - 2.0, 500.0), at(WALL.1 + 2.0, 500.0));
    assert!((west.dist(&east).unwrap() - 24.0).abs() < 0.01);
    let (none, _) = across(&p, west);
    assert!(none);
    let route = p.plan(&east, &at(1500.0, 900.0), 0.0, &[], usize::MAX).unwrap();
    assert!(!route.is_empty(), "the far side has its way");
}
