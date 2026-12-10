//! Zero-setup leveling (leveling.rs): the embedded tables, the settings and the spot for a level.

use nix_native::{
    leveling::{self, LevelingSettings, Spot, Spots},
    town,
    wire::Pos,
};
use serde_json::json;
use std::time::{Duration, Instant};

fn jangan() -> Pos {
    town::towns().iter().find(|t| t.key == "CH").unwrap().arrival
}

#[test]
fn the_tables_load() {
    let d = leveling::data();
    assert_eq!(d.spots.len(), 1673);
    let towns: Vec<&str> = d.gear.iter().map(|(t, _)| t.as_str()).collect();
    for k in ["CH", "WC", "KT"] {
        assert!(towns.contains(&k), "{towns:?}");
    }
    // Jangan's armour merchant (LEVEL_SHOPS) and a level 8 sword at its smith.
    assert!(d.shops.iter().any(|s| s.town == "CH" && s.kind == "armor" && s.ref_id == 2004));
    let ch = &d.gear.iter().find(|(t, _)| t == "CH").unwrap().1;
    assert!(ch.iter().any(|r| r.npc == "smith" && r.tid3 == 6 && r.tid4 == 2 && r.level == 8));
}

#[test]
fn settings_default_off() {
    assert!(!LevelingSettings::from_profile(&json!({})).on);
    let s = LevelingSettings::from_profile(&json!({ "leveling": { "on": true, "spots": true, "move": false, "reserve": 9000 } }));
    assert!(s.spots_on() && !s.move_town);
    assert_eq!(s.reserve, 9000);
}

fn spot(region: u16, x: f32, level: u8, spawns: u16) -> Spot {
    Spot { pos: Pos { region, x, y: 0.0, z: 100.0 }, level, low: level, high: level, spawns }
}

/// A spot `gx` game units east of region 25000's west edge (one region is 1920 units).
fn far_spot(gx: f32, level: u8, spawns: u16) -> Spot {
    spot(25000 + (gx / 1920.0) as u16, gx % 1920.0, level, spawns)
}

fn at(gx: f32) -> Pos {
    far_spot(gx, 0, 0).pos
}

#[test]
fn the_level_window_is_the_level_down_to_four_under() {
    let home = at(100.0);
    let spots = vec![
        far_spot(300.0, 2, 12),  // more than 4 under level 9
        far_spot(400.0, 6, 5),
        far_spot(500.0, 8, 3),
        far_spot(450.0, 9, 12),  // the character's own level: the highest in the window
        far_spot(600.0, 11, 12), // above
    ];
    let mut s = Spots::default();
    assert_eq!(s.spot(&spots, 9, &home, &home, &home).unwrap().spot.level, 9);
    // Nothing in the window: above (up to 2), then lower.
    let mut s = Spots::default();
    assert_eq!(s.spot(&[far_spot(600.0, 11, 12), far_spot(300.0, 2, 12)], 9, &home, &home, &home).unwrap().spot.level, 11);
    let mut s = Spots::default();
    assert_eq!(s.spot(&[far_spot(300.0, 2, 12)], 9, &home, &home, &home).unwrap().spot.level, 2);
    // Level 1 hunts level 1 monsters.
    let mut s = Spots::default();
    assert_eq!(s.spot(&[far_spot(300.0, 1, 5), far_spot(400.0, 2, 12)], 1, &home, &home, &home).unwrap().spot.level, 1);
}

#[test]
fn a_nearer_spot_a_level_or_two_lower_wins_and_the_radius_holds() {
    let home = at(100.0);
    let near9 = far_spot(1_100.0, 9, 6);
    let mid10 = far_spot(7_100.0, 10, 6);
    let far10 = far_spot(20_100.0, 10, 12);
    let mut s = Spots::default();
    // Level 11: the level 9 spot 1 000 away beats a level 10 one 7 000 away and one 20 000 away.
    assert_eq!(s.spot(&[near9, mid10, far10], 11, &home, &home, &home).unwrap().spot, near9);
    // Two levels lower but next door still wins over a spot 7 000 away.
    let near8 = far_spot(600.0, 8, 6);
    let mut s = Spots::default();
    assert_eq!(s.spot(&[near8, mid10], 11, &home, &home, &home).unwrap().spot, near8);
    // Outside the radius only when nothing in it fits the window (here over a nearby spot above).
    let own = far_spot(600.0, 12, 12);
    let mut s = Spots::default();
    assert_eq!(s.spot(&[own, far10], 11, &home, &home, &home).unwrap().spot, far10);
    // Measured from the character: hunting 9 000 east, a spot by it beats one by home.
    let here = at(9_100.0);
    let by_home = far_spot(300.0, 9, 6);
    let by_me = far_spot(9_500.0, 9, 6);
    let mut s = Spots::default();
    assert_eq!(s.spot(&[by_home, by_me], 11, &home, &here, &here).unwrap().spot, by_me);
}

#[test]
fn the_spot_is_kept_until_one_is_three_levels_better() {
    let home = at(100.0);
    // 4 spawns: a 3-spawn spot would lose to the level 6 one (SPOT_MIN_SPAWNS).
    let mut spots = vec![far_spot(500.0, 8, 4), far_spot(700.0, 6, 5)];
    let mut s = Spots::default();
    let pick = s.spot(&spots, 9, &home, &home, &home).unwrap();
    assert_eq!(pick.spot.level, 8);
    let center = pick.spot.pos;
    // Level 10 and 11, a level 10 spot appears: two better is not enough.
    spots.push(far_spot(600.0, 10, 12));
    assert_eq!(s.spot(&spots, 11, &home, &center, &center).unwrap().spot.level, 8);
    // Level 12, a level 11 spot: three better, it moves.
    spots.push(far_spot(650.0, 11, 12));
    assert_eq!(s.spot(&spots, 12, &home, &center, &center).unwrap().spot.level, 11);
    // A spot above the level is not kept (a level 9 spot at level 8).
    let mut s = Spots::default();
    s.spot(&[far_spot(500.0, 9, 3)], 10, &home, &home, &home).unwrap();
    let c = far_spot(500.0, 9, 3).pos;
    assert_eq!(s.spot(&[far_spot(500.0, 9, 3), far_spot(600.0, 7, 3)], 8, &home, &c, &c).unwrap().spot.level, 7);
}

#[test]
fn a_new_character_takes_the_nearest_level_above_and_advance_skips() {
    let home = at(100.0);
    let spots = vec![far_spot(300.0, 2, 5), far_spot(400.0, 3, 5), far_spot(600.0, 1, 2)];
    let mut s = Spots::default();
    // Level 1: the level 1 spot.
    let first = s.spot(&spots, 1, &home, &home, &home).unwrap();
    assert_eq!(first.spot.level, 1);
    // No XP there: the next best (the level 2 spot above), and the first is skipped for the session.
    let next = s.advance(&spots, 1, &home, &first.spot.pos, &first.spot.pos).unwrap();
    assert_eq!(next.spot.level, 2);
    assert!(s.skipped.contains(&first.key));
}

#[test]
fn three_deaths_at_a_spot_within_fifteen_minutes_skip_it() {
    let home = at(100.0);
    let spots = vec![far_spot(500.0, 8, 6), far_spot(700.0, 7, 6)];
    let t0 = Instant::now();
    let mut s = Spots::default();
    let first = s.spot(&spots, 9, &home, &home, &home).unwrap();
    assert_eq!(first.spot.level, 8);
    // Deaths sixteen minutes apart do not count together; two within fifteen minutes are not enough.
    assert!(s.died(t0).is_none());
    assert!(s.died(t0 + Duration::from_secs(960)).is_none());
    assert!(s.died(t0 + Duration::from_secs(1500)).is_none());
    // A third within fifteen minutes skips it; advance takes the next.
    let gone = s.died(t0 + Duration::from_secs(1800)).unwrap();
    assert_eq!(gone.key, first.key);
    assert!(s.skipped.contains(&first.key));
    let next = s.advance(&spots, 9, &home, &home, &first.spot.pos).unwrap();
    assert_eq!(next.spot.level, 7);
    // The spots start again (walks failing): the deadly spot stays skipped.
    s.restart();
    assert_eq!(s.spot(&spots, 9, &home, &home, &home).unwrap().spot.level, 7);
}

#[test]
fn real_data_has_a_level_one_spot_near_jangan() {
    let mut s = Spots::default();
    let home = jangan();
    let pick = s.spot(&leveling::data().spots, 1, &home, &home, &home).unwrap();
    assert!(pick.spot.level <= 3, "{pick:?}");
    assert!(home.dist(&pick.spot.pos).unwrap() < 50_000.0);
}

#[test]
fn real_data_from_jangan_moves_rarely_and_not_far() {
    let home = jangan();
    let mut s = Spots::default();
    let (mut center, mut moves) = (home, 0);
    for level in 1..=15u8 {
        let p = s.spot(&leveling::data().spots, level, &home, &center, &center).unwrap();
        assert!(p.spot.level <= level, "level {level}: {p:?}");
        let moved = p.spot.pos.dist(&center).unwrap();
        if level > 1 && moved > 0.0 {
            moves += 1;
            // Within the 8 000 radius when something there fits; around level 14 nothing near
            // the level 9 spot does, and the move is about 15 400 (SPOT_MIN_SPAWNS takes the
            // nearest 4-spawn one).
            assert!(moved <= 16_000.0, "level {level}: moved {moved}");
        }
        center = p.spot.pos;
    }
    assert!(moves <= 5, "{moves} moves");
}

#[test]
fn a_gear_trip_waits_for_a_set_or_the_weapon() {
    use leveling::{gear_trip, GearBuy, WEAPON_SOCKET};
    let piece = |socket: u8, fill: bool| GearBuy { role: "armor", ref_id: 100 + socket as u32, socket, price: 100, level: 8, fill };
    assert!(!gear_trip(&[]));
    assert!(!gear_trip(&[piece(0, false)]));
    assert!(!gear_trip(&[piece(0, false), piece(1, true)]));
    assert!(gear_trip(&[piece(0, false), piece(1, false), piece(2, true)]));
    assert!(gear_trip(&[piece(9, true), piece(10, true), piece(11, true)]), "fills count");
    assert!(!gear_trip(&[piece(WEAPON_SOCKET, false)]), "the weapon alone");
    assert!(gear_trip(&[piece(WEAPON_SOCKET, false), piece(0, false)]), "the weapon and one more");
}

fn key_of(s: Spot) -> String {
    Spots::default().spot(&[s], s.level, &s.pos, &s.pos, &s.pos).unwrap().key
}

#[test]
fn of_two_equal_spots_the_one_with_fewer_others_wins() {
    let home = at(1_000.0);
    let (a, b) = (far_spot(500.0, 9, 6), far_spot(1_500.0, 9, 6));
    let (ka, kb) = (key_of(a), key_of(b));
    // Nobody: the tie keeps the first.
    assert_eq!(Spots::default().spot_with(&[a, b], 9, &home, &home, &home, &|_| 0).unwrap().spot, a);
    // Two others on the first: the empty one.
    let two = |k: &str| if k == ka { 2 } else { 0 };
    assert_eq!(Spots::default().spot_with(&[a, b], 9, &home, &home, &home, &two).unwrap().spot, b);
    // One other against two: the one.
    let mixed = |k: &str| if k == ka { 1 } else if k == kb { 2 } else { 0 };
    assert_eq!(Spots::default().spot_with(&[a, b], 9, &home, &home, &home, &mixed).unwrap().spot, a);
    // A level of difference is worth one other character: a level 10 spot with two others loses
    // to a level 9 one with nobody as far away.
    let c = far_spot(500.0, 10, 6);
    let kc = key_of(c);
    let crowded = |k: &str| if k == kc { 2 } else { 0 };
    assert_eq!(Spots::default().spot_with(&[c, b], 10, &home, &home, &home, &crowded).unwrap().spot, b);
}

#[test]
fn the_crowding_penalty_stays_in_the_window_and_the_radius() {
    let home = at(1_000.0);
    let best = far_spot(900.0, 9, 12); // in the window and the radius, crowded
    let low = far_spot(1_100.0, 7, 12); // in the window and the radius, empty, two levels lower
    let under = far_spot(1_000.0, 4, 12); // under the window (level 9: 5 to 9), empty
    let above = far_spot(1_000.0, 10, 12); // above the level, empty
    let far = far_spot(30_000.0, 9, 12); // in the window, outside the radius, empty
    let spots = [best, low, under, above, far];
    let kb = key_of(best);
    let full = |k: &str| if k == kb { 99 } else { 0 };
    // The empty spot in the window and the radius (CROWD_MAX others cost more than the window), not
    // the empty ones outside it.
    assert_eq!(Spots::default().spot_with(&spots, 9, &home, &home, &home, &full).unwrap().spot, low);
    // Every spot in the window and the radius crowded: still one of them, never outside.
    let kl = key_of(low);
    let all = |k: &str| if k == kb || k == kl { 99 } else { 0 };
    let p = Spots::default().spot_with(&spots, 9, &home, &home, &home, &all).unwrap().spot;
    assert!(p == best || p == low, "{p:?}");
    // One spot: shared.
    assert_eq!(Spots::default().spot_with(&[best], 9, &home, &home, &home, &full).unwrap().spot, best);
    // The penalty is capped at CROWD_MAX others.
    let a = Spots::default().spot_with(&[best], 9, &home, &home, &home, &|_| leveling::CROWD_MAX).unwrap().score;
    let b = Spots::default().spot_with(&[best], 9, &home, &home, &home, &|_| 50).unwrap().score;
    assert_eq!(a, b);
}

#[test]
fn two_groups_on_the_best_spot_send_the_next_one_across_the_window() {
    let home = at(1_000.0);
    let best = far_spot(900.0, 9, 12); // the top of the window (level 9: 5 to 9)
    let bottom = far_spot(1_100.0, 5, 12); // the bottom of the window, four levels lower, empty
    let kb = key_of(best);
    // Two groups of 4 on the best spot cost more than the four levels across the window.
    let eight = |k: &str| if k == kb { 8 } else { 0 };
    assert_eq!(Spots::default().spot_with(&[best, bottom], 9, &home, &home, &home, &eight).unwrap().spot, bottom);
}

#[test]
fn advance_with_the_penalty_skips_the_spot_and_avoids_the_crowd() {
    let home = at(1_000.0);
    let spots = [far_spot(900.0, 9, 6), far_spot(1_100.0, 8, 6), far_spot(1_200.0, 8, 6)];
    let mut s = Spots::default();
    let first = s.spot_with(&spots, 9, &home, &home, &home, &|_| 0).unwrap();
    assert_eq!(first.spot, spots[0]);
    let k1 = key_of(spots[1]);
    let next = s.advance_with(&spots, 9, &home, &home, &first.spot.pos, &|k| if k == k1 { 2 } else { 0 }).unwrap();
    assert_eq!(next.spot, spots[2]);
    assert!(s.skipped.contains(&first.key));
}

#[test]
fn the_registry_counts_others_and_forgets_stale_claims() {
    let t0 = Instant::now();
    let key = "test-registry:1:2";
    leveling::claim("RegA", key, t0);
    leveling::claim("RegB", key, t0);
    // Never counting the asking character.
    assert_eq!(leveling::others(key, "RegA", t0), 1);
    assert_eq!(leveling::others(key, "RegC", t0), 2);
    // A claim not refreshed within OCCUPANCY_TTL does not count.
    leveling::claim("RegB", key, t0 + leveling::OCCUPANCY_TTL);
    assert_eq!(leveling::others(key, "RegC", t0 + leveling::OCCUPANCY_TTL + Duration::from_secs(1)), 1);
    // A claim moves with the character, and a release frees it.
    leveling::claim("RegB", "test-registry:elsewhere", t0);
    assert_eq!(leveling::others(key, "RegC", t0), 1);
    leveling::release("RegA");
    assert_eq!(leveling::others(key, "RegC", t0), 0);
    leveling::release("RegB");
}

#[test]
fn real_data_spots_stay_in_the_return_point_town() {
    // Spots across the river (Donwhang's) stranded characters walking there from Jangan.
    let home = jangan();
    let mut s = Spots::default();
    let mut center = home;
    let mut far = 0f32;
    for level in 1..=30u8 {
        let p = s.spot(&leveling::data().spots, level, &home, &center, &center).unwrap();
        assert_eq!(leveling::town_of(&p.spot.pos), Some("CH"), "level {level}: {p:?}");
        far = far.max(home.dist(&p.spot.pos).unwrap());
        center = p.spot.pos;
    }
    // Donwhang's own spots once it is home.
    let wc = town::towns().iter().find(|t| t.key == "WC").unwrap().arrival;
    let p = Spots::default().spot(&leveling::data().spots, 26, &wc, &wc, &wc).unwrap();
    assert_eq!(leveling::town_of(&p.spot.pos), Some("WC"), "{p:?}");
    println!("farthest Jangan spot used: {far}");
}

// ───────────────────────────── staying near ─────────────────────────────

fn hotan() -> Pos {
    town::towns().iter().find(|t| t.key == "KT").unwrap().arrival
}

#[test]
fn a_near_four_spawn_spot_beats_a_far_six_spawn_one() {
    let home = at(100.0);
    let here = at(5_100.0);
    let near = far_spot(5_600.0, 9, 4);
    let far = far_spot(9_100.0, 9, 6);
    // 3 500 farther for 2 more spawn points: the near one.
    assert_eq!(Spots::default().spot(&[far, near], 9, &home, &here, &here).unwrap().spot, near);
}

#[test]
fn a_far_spot_with_many_more_spawns_still_wins() {
    let home = at(100.0);
    let here = at(5_100.0);
    let near = far_spot(5_200.0, 9, 4);
    // 8 more spawn points (320) are worth about 2 000 units of walking: 1 500 farther wins...
    let big = far_spot(6_700.0, 9, 12);
    assert_eq!(Spots::default().spot(&[near, big], 9, &home, &here, &here).unwrap().spot, big);
    // ...3 000 farther does not.
    let farther = far_spot(8_200.0, 9, 12);
    assert_eq!(Spots::default().spot(&[near, farther], 9, &home, &here, &here).unwrap().spot, near);
}

#[test]
fn two_and_three_spawn_spots_are_skipped_when_a_four_spawn_one_exists() {
    let home = at(100.0);
    let two = far_spot(300.0, 9, 2);
    let three = far_spot(400.0, 9, 3);
    let four = far_spot(3_000.0, 8, 4);
    assert_eq!(Spots::default().spot(&[two, three, four], 9, &home, &home, &home).unwrap().spot, four);
    // Only small ones: the best of them.
    assert_eq!(Spots::default().spot(&[two, three], 9, &home, &home, &home).unwrap().spot, three);
    // The ranks still come first: a small spot in the radius over a big one outside it.
    let outside = far_spot(30_000.0, 9, 12);
    assert_eq!(Spots::default().spot(&[three, outside], 9, &home, &home, &home).unwrap().spot, three);
    // advance passes over a small spot to a 4+ one too.
    let mut s = Spots::default();
    let first = s.spot(&[two, three, four, far_spot(3_500.0, 7, 5)], 9, &home, &home, &home).unwrap();
    assert_eq!(first.spot, four);
    let next = s.advance(&[two, three, four, far_spot(3_500.0, 7, 5)], 9, &home, &home, &four.pos).unwrap();
    assert_eq!(next.spot.spawns, 5);
}

#[test]
fn the_minimum_stay_holds_a_clearly_better_spot_but_not_the_level_window() {
    let home = at(100.0);
    let mut spots = vec![far_spot(500.0, 8, 4)];
    let mut s = Spots::default();
    let first = s.spot(&spots, 9, &home, &home, &home).unwrap();
    let center = first.spot.pos;
    spots.push(far_spot(650.0, 11, 12));
    // Within the minimum stay: the clearly better level 11 spot waits.
    s.staying = true;
    assert_eq!(s.spot(&spots, 12, &home, &center, &center).unwrap().spot.level, 8);
    // After it: the move, and why.
    s.staying = false;
    assert_eq!(s.spot(&spots, 12, &home, &center, &center).unwrap().spot.level, 11);
    assert_eq!(s.why.as_deref(), Some("clearly better: level 11, 12 spawns"));
    // A level-up out of the window moves even within the minimum stay.
    let mut s = Spots::default();
    s.spot(&spots[..1], 9, &home, &home, &home).unwrap();
    s.staying = true;
    assert_eq!(s.spot(&spots, 13, &home, &center, &center).unwrap().spot.level, 11);
    assert_eq!(s.why.as_deref(), Some("level window"));
    // A leader waiting for its member keeps the spot over the level window too.
    let mut s = Spots::default();
    s.spot(&spots[..1], 9, &home, &home, &home).unwrap();
    s.waiting = true;
    assert_eq!(s.spot(&spots, 13, &home, &center, &center).unwrap().spot.level, 8);
    // Never a blocked or unreachable one.
    s.avoid.insert(first.key.clone());
    assert_eq!(s.spot(&spots, 13, &home, &center, &center).unwrap().spot.level, 11);
    assert_eq!(s.why.as_deref(), Some("unreachable"));
}

#[test]
fn real_data_picks_from_town_stay_in_the_hunts_area() {
    // Hotan's spots in the Karakoram are in regions 0x54xx-0x5bxx, 40 000 units from the Taklamakan's.
    let data = &leveling::data().spots;
    let k = data.iter().find(|s| s.pos.region == 0x5574 && s.pos.x == 1030.0 && s.pos.z == 1461.0).expect("the Karakoram spot").pos;
    assert_eq!(leveling::town_of(&k), Some("KT"));
    for level in 73..=77u8 {
        // Fresh (no spot in use), standing in Hotan, the hunt centre in the Karakoram.
        let p = Spots::default().spot(data, level, &hotan(), &hotan(), &k).unwrap();
        let d = p.spot.pos.dist(&k).unwrap();
        assert!(d <= leveling::SPOT_RADIUS, "level {level}: {d} from the hunt's area: {p:?}");
    }
    // With no field centre (a first pick from town) it still measures from the town.
    let p = Spots::default().spot(data, 75, &hotan(), &hotan(), &hotan()).unwrap();
    assert!(p.spot.pos.dist(&k).unwrap() > 20_000.0, "{p:?}");
}
