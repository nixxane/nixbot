//! How fast `Product::plan` answers on the live collision data: random requests (half near the
//! start, half anywhere in the window; arrivals 0, 12 and 40) from places a character can stand.
//! Run by hand in a release build:
//!
//! ```text
//! cargo test --release --test new_routes_bench -- --ignored --nocapture
//! ```
//!
//! Skipped (with a line saying so) without out/asset-cache.

#[path = "new_routes_assets.rs"]
mod helper;

use std::time::{Duration, Instant};

use nix_native::{nav::Product, route_search, wire::Pos};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn unit(&mut self) -> f32 {
        (self.next() % 1_000_000) as f32 / 1_000_000.0
    }
}

/// The surfaces at a point: the ground and the object floors.
fn surfaces(p: &Product, at: &Pos) -> Vec<f32> {
    let mut s = p.floors_y(at);
    s.extend(p.terrain_y(at));
    s
}

/// A place a character can stand: a short move from it completes on its own floor.
fn standing(p: &Product, rng: &mut Rng) -> Pos {
    standing_in(p, rng, &mut |r| (r.unit() * 1900.0 + 10.0, r.unit() * 1900.0 + 10.0))
}

/// A place a character can stand, among the window-local points `pick` gives.
fn standing_in(p: &Product, rng: &mut Rng, pick: &mut dyn FnMut(&mut Rng) -> (f32, f32)) -> Pos {
    loop {
        let (x, z) = pick(rng);
        if !p.covered(x, z) {
            continue;
        }
        let at = p.pose((x, z), 0.0);
        let s = surfaces(p, &at);
        if s.is_empty() {
            continue;
        }
        let y = s[rng.next() as usize % s.len()];
        let from = Pos { y, ..at };
        let ok = (0..8).any(|k| {
            let a = k as f32 * std::f32::consts::FRAC_PI_4;
            let to = Pos { x: from.x + a.cos() * 20.0, z: from.z + a.sin() * 20.0, ..from };
            p.clip_pose(&from, &to).is_some_and(|e| e.dist(&to).unwrap() < 0.5 && (e.y - y).abs() < 3.0)
        });
        if ok {
            return from;
        }
    }
}

pub struct Sample {
    pub ms: f64,
    pub found: bool,
    pub window: u16,
    pub from: Pos,
    pub to: Pos,
    pub arrival: f32,
    pub length: Option<f64>,
    pub points: usize,
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    sorted[((sorted.len() as f64 - 1.0) * q).round() as usize]
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in a release build"]
async fn random_requests() {
    // Destinations anywhere: a point and its highest surface (roofs, rock: many cannot be reached).
    run(750, false).await;
    // Destinations where a character can stand.
    run(750, true).await;
}

/// The same requests with no window's graph (the search alone; compared against
/// target/route-bench-before*.csv as the run with graphs is).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand in a release build"]
async fn random_requests_no_graph() {
    // SAFETY: the only test of this run.
    unsafe { std::env::set_var("NIX_ROUTE_NO_GRAPH", "1") };
    run(750, false).await;
    run(750, true).await;
}

/// A few requests per window, the searches that run out of time described (diagnostics).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand"]
async fn random_requests_traced() {
    // SAFETY: the only test of this run.
    unsafe { std::env::set_var("NIX_SEARCH_TRACE", "1") };
    run(60, true).await;
}

/// The same few requests with 5 s each: how many of those not found in time have a way at all.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, run by hand"]
async fn random_requests_unlimited() {
    // SAFETY: the only test of this run.
    unsafe { std::env::set_var("NIX_ROUTE_PLAN_MS", "5000") };
    run(60, true).await;
}

async fn run(per: usize, standable: bool) {
    println!("destinations {}", if standable { "where a character can stand" } else { "anywhere, on their highest surface" });
    helper::test_data("bench");
    let Some(assets) = helper::assets_if_cached().await else { return };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut samples = vec![];
    let windows = [0x5c87u16, 0x5c95, 0x62a8, 0x64ab, 0x5f93, 0x6093];
    let t0 = Instant::now();
    for &w in &windows {
        let p = route_search::window(&assets, w).await.expect("a window");
        for i in 0..per {
            let from = standing(&p, &mut rng);
            let to = if standable {
                let (fx, fz) = p.local(&from).unwrap();
                if i % 2 == 0 {
                    standing_in(&p, &mut rng, &mut |r| {
                        let (a, d) = (r.unit() * std::f32::consts::TAU, r.unit() * 300.0);
                        (fx + a.cos() * d, fz + a.sin() * d)
                    })
                } else {
                    standing_in(&p, &mut rng, &mut |r| (r.unit() * 5760.0 - 1920.0, r.unit() * 5760.0 - 1920.0))
                }
            } else if i % 2 == 0 {
                let (a, r) = (rng.unit() * std::f32::consts::TAU, rng.unit() * 300.0);
                let at = Pos { x: from.x + a.cos() * r, z: from.z + a.sin() * r, ..from };
                let at = p.pose(p.local(&at).unwrap(), 0.0);
                Pos { y: surfaces(&p, &at).first().copied().unwrap_or(0.0), ..at }
            } else {
                let at = p.pose((rng.unit() * 5760.0 - 1920.0, rng.unit() * 5760.0 - 1920.0), 0.0);
                Pos { y: surfaces(&p, &at).first().copied().unwrap_or(0.0), ..at }
            };
            let arrival = [0.0, 12.0, 40.0][rng.next() as usize % 3];
            let t = Instant::now();
            let r = p.plan(&from, &to, arrival, &[], 60000);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            if let Some(route) = r.as_ref().filter(|r| !r.is_empty()) {
                assert!(p.walks_through(&from, route), "a way found does not walk: {from:?} -> {to:?} arrival {arrival}: {route:?}");
            }
            let length = r.as_ref().filter(|r| !r.is_empty()).map(|r| {
                let mut a = from;
                r.iter().map(|b| std::mem::replace(&mut a, *b).dist(b).unwrap() as f64).sum::<f64>()
            });
            let points = r.as_ref().map_or(0, |r| r.len());
            samples.push(Sample { ms, found: length.is_some(), window: w, from, to, arrival, length, points });
        }
    }
    let total = t0.elapsed();
    let mut ms: Vec<f64> = samples.iter().map(|s| s.ms).collect();
    ms.sort_by(|a, b| a.total_cmp(b));
    let sum: f64 = ms.iter().sum();
    println!(
        "{} requests: planning {:.1} s in all (run {:.1} s); median {:.2} ms, 90th {:.2} ms, 99th {:.2} ms, max {:.1} ms; found {}",
        ms.len(),
        sum / 1000.0,
        total.as_secs_f64(),
        percentile(&ms, 0.5),
        percentile(&ms, 0.9),
        percentile(&ms, 0.99),
        ms.last().unwrap(),
        samples.iter().filter(|s| s.found).count()
    );
    for found in [true, false] {
        let mut v: Vec<f64> = samples.iter().filter(|s| s.found == found).map(|s| s.ms).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        if !v.is_empty() {
            println!("  {}: {} requests, {:.1} s, median {:.2} ms, 90th {:.2} ms, 99th {:.2} ms", if found { "found" } else { "none" }, v.len(), v.iter().sum::<f64>() / 1000.0, percentile(&v, 0.5), percentile(&v, 0.9), percentile(&v, 0.99));
        }
    }
    for &w in &windows {
        let mut v: Vec<f64> = samples.iter().filter(|s| s.window == w).map(|s| s.ms).collect();
        v.sort_by(|a, b| a.total_cmp(b));
        println!("  {w:#06x}: 90th {:.2} ms, 99th {:.2} ms, max {:.1} ms", percentile(&v, 0.9), percentile(&v, 0.99), v.last().unwrap());
    }
    let mut many: Vec<&Sample> = samples.iter().filter(|s| s.points > 40).collect();
    many.sort_by(|a, b| b.points.cmp(&a.points));
    println!("  points: at most {}, over 40 in {} ways", samples.iter().map(|s| s.points).max().unwrap_or(0), many.len());
    for s in many.iter().take(5) {
        println!("  {} points, length {:.0}: {:?} -> {:?} arrival {}", s.points, s.length.unwrap_or(0.0), s.from, s.to, s.arrival);
    }
    let mut slow: Vec<&Sample> = samples.iter().filter(|s| s.ms > 100.0).collect();
    slow.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    for s in slow.iter().take(12) {
        println!("  slow {:.0} ms found {}: {:?} -> {:?} arrival {}", s.ms, s.found, s.from, s.to, s.arrival);
    }
    // Lengths against an earlier run (target/route-bench-before.csv, if there is one): requests found
    // by both, the same requests (the generator is seeded).
    let csv: String = samples.iter().map(|s| format!("{:.3},{},{}\n", s.ms, s.found as u8, s.length.map_or(String::new(), |l| format!("{l:.1}")))).collect();
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    let mix = if standable { "-standable" } else { "" };
    let _ = std::fs::write(dir.join(format!("route-bench-last{mix}.csv")), &csv);
    if let Ok(before) = std::fs::read_to_string(dir.join(format!("route-bench-before{mix}.csv"))) {
        let old: Vec<Option<f64>> = before.lines().map(|l| l.split(',').nth(2).and_then(|v| v.parse().ok())).collect();
        let (mut a, mut b, mut both, mut lost, mut gained) = (0.0, 0.0, 0, 0, 0);
        let mut worse: Vec<(f64, f64, f64, &Sample)> = vec![];
        for (s, o) in samples.iter().zip(&old) {
            match (s.length, o) {
                (Some(n), Some(o)) => {
                    a += o;
                    b += n;
                    both += 1;
                    worse.push((n - o, *o, n, s));
                }
                (None, Some(o)) => {
                    lost += 1;
                    if lost <= 6 {
                        println!("  lost ({o:.0} before): {:?} -> {:?} arrival {}", s.from, s.to, s.arrival);
                    }
                }
                (Some(_), None) => gained += 1,
                _ => {}
            }
        }
        println!("against the earlier run: {both} found by both, lengths {:.0} before and {:.0} now ({:+.2}%); {gained} found only now, {lost} only before", a, b, (b / a - 1.0) * 100.0);
        worse.sort_by(|x, y| y.0.total_cmp(&x.0));
        let shorter: f64 = worse.iter().filter(|w| w.0 < 0.0).map(|w| -w.0).sum();
        let longer: f64 = worse.iter().filter(|w| w.0 > 0.0).map(|w| w.0).sum();
        println!("  {:.0} shorter in {} requests, {:.0} longer in {}", shorter, worse.iter().filter(|w| w.0 < -1.0).count(), longer, worse.iter().filter(|w| w.0 > 1.0).count());
        for w in worse.iter().take(5) {
            println!("  longer {:.0} -> {:.0}: {:?} -> {:?} arrival {}", w.1, w.2, w.3.from, w.3.to, w.3.arrival);
        }
    }
    let _ = Duration::ZERO;
}
