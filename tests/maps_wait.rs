//! Right after a fresh start the game's maps are still being opened: a corridor planned meanwhile
//! waits for them and is checked; one that does not open at all is planned unchecked.

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::{Duration, Instant};

use helper::{RegionSpec, World};
use nix_native::{
    route::{self, Plan},
    walk::Walk,
    wire::Pos,
};

fn pos(region: u16, x: f32, z: f32) -> Pos {
    Pos { region, x, y: 0.0, z }
}

fn path(plan: &Plan) -> Vec<(f32, f32)> {
    plan.path.iter().map(|p| (p.x.round(), p.z.round())).collect()
}

/// One test: the assets and the openers are the process's.
#[tokio::test(flavor = "multi_thread")]
async fn a_corridor_waits_for_the_maps_while_they_open_and_not_otherwise() {
    let (area, region) = ("nav10", 0x73c1u16);
    let dir = helper::test_data("maps-wait");
    // SAFETY: set before any route data is read; one test in this binary.
    unsafe { std::env::set_var("NIXDECK_OUT_DIR", &dir) };
    let navdata = dir.join("navdata-cache");
    std::fs::create_dir_all(&navdata).unwrap();
    // A ring of four nodes; the straight side has a barrier with no way round.
    let (ox, oz) = ((region & 0xff) as i32 * 1920, (region >> 8) as i32 * 1920);
    let nodes = [(ox + 200, oz + 200, 0), (ox + 400, oz + 200, 0), (ox + 400, oz + 1600, 0), (ox + 200, oz + 1600, 0)];
    let m = route::meta(area).unwrap();
    std::fs::write(navdata.join(format!("{}-{}.bin", m.name, m.rev)), helper::nvl1(&nodes, &[(0, 1), (1, 2), (2, 3), (3, 0)])).unwrap();
    let mut w = World::new(&dir);
    w.region(region, &RegionSpec { blocked: Box::new(|x, z| x == 15 && z <= 40), ..RegionSpec::open() }, true);
    let assets = w.assets().await;

    let (from, to) = (pos(region, 200.0, 200.0), pos(region, 400.0, 200.0));
    let unchecked = vec![(200.0, 200.0), (400.0, 200.0)];
    let checked = vec![(200.0, 200.0), (200.0, 1600.0), (400.0, 1600.0), (400.0, 200.0)];
    let far = (pos(region, 200.0, 200.0), pos(region, 400.0, 1600.0));
    let note = |w: &Walk| w.notes.iter().any(|n| n.contains("checked against the game map first"));

    // Nobody opens the maps (tools): at once, unchecked.
    assert!(!route::maps_on_the_way());
    let t = Instant::now();
    let (plan, notes) = route::checked_now(from, to).await;
    assert_eq!(path(&plan.unwrap()), unchecked, "{notes:?}");
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(!note(&Walk::start_routed(far.1, &far.0, "x", t, 100.0).unwrap()));

    // An opener that fails ends the wait: unchecked, and the log says so.
    let opening = route::opening_maps();
    assert!(route::maps_on_the_way());
    assert!(note(&Walk::start_routed(far.1, &far.0, "x", t, 100.0).unwrap()), "the walk waits for a checked corridor");
    let fails = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        drop(opening);
    });
    let t = Instant::now();
    let (plan, notes) = route::checked_now(from, to).await;
    assert!(t.elapsed() >= Duration::from_millis(500), "{:?}", t.elapsed());
    assert_eq!(path(&plan.unwrap()), unchecked);
    assert!(notes.iter().any(|n| n.contains("the corridor is not checked")), "{notes:?}");
    fails.await.unwrap();
    assert!(!route::maps_on_the_way());

    // The maps open a moment later: the corridor waits and is checked, though another opener is still there.
    let (one, two) = (route::opening_maps(), route::opening_maps());
    let opens = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        route::set_assets(assets);
        drop(one);
    });
    let t = Instant::now();
    let (plan, notes) = route::checked_now(from, to).await;
    assert!(t.elapsed() >= Duration::from_millis(500), "{:?}", t.elapsed());
    assert_eq!(path(&plan.unwrap()), checked, "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("the corridor is not checked")), "{notes:?}");
    opens.await.unwrap();
    assert!(!route::maps_on_the_way(), "open: nothing to wait for");
    drop(two);
}
