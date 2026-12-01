//! The buff weapon cycle's time limit (gear_budget.rs): SPEC.md section 6, acceptance test 48.

use std::time::{Duration, Instant};

use nix_native::gear_budget::{cut_short, CYCLE_LIMIT};

/// 48. A cycle of 10 s goes on; one of 2.5 minutes is cut short with a reason; a restoring one of
/// 2.5 minutes is not.
#[test]
fn a_long_cycle_is_cut_short_but_never_its_restore() {
    let t0 = Instant::now();
    assert_eq!(cut_short(t0, false, t0 + Duration::from_secs(10)), None);
    let why = cut_short(t0, false, t0 + Duration::from_secs(150)).expect("cut short");
    assert!(why.contains("150 s") && why.contains("combat gear"), "{why}");
    assert_eq!(cut_short(t0, true, t0 + Duration::from_secs(150)), None);
    // The limit lies within the spec's 45 s to 2 minutes: a dozen casts of a few seconds fit.
    assert!((Duration::from_secs(45)..=Duration::from_secs(120)).contains(&CYCLE_LIMIT));
    assert_eq!(cut_short(t0, false, t0 + Duration::from_secs(44)), None);
    assert_eq!(cut_short(t0, false, t0 + Duration::from_secs(89)), None);
    assert!(cut_short(t0, false, t0 + Duration::from_secs(90)).is_some());
    assert!(cut_short(t0, false, t0 + Duration::from_secs(119)).is_some());
    assert!(cut_short(t0, false, t0 + Duration::from_secs(121)).is_some());
}
