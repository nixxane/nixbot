//! SPEC.md section 3: the calendar.

use nix_native::dates::{day_number, utc_of, CalendarTime};

fn cal(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32, milli: u32) -> CalendarTime {
    CalendarTime { year, month, day, hour, minute, second, milli }
}

#[test]
fn the_day_number_table() {
    for (date, n) in [
        ((1970, 1, 1), 0),
        ((1969, 12, 31), -1),
        ((1970, 2, 1), 31),
        ((1972, 2, 29), 789),
        ((1972, 3, 1), 790),
        ((2000, 1, 1), 10957),
        ((2000, 2, 29), 11016),
        ((2000, 3, 1), 11017),
        ((2026, 11, 27), 20784),
        ((2100, 2, 28), 47540),
        ((2100, 3, 1), 47541),
    ] {
        assert_eq!(day_number(date.0, date.1, date.2), n, "{date:?}");
    }
}

#[test]
fn known_instants() {
    assert_eq!(utc_of(0), cal(1970, 1, 1, 0, 0, 0, 0));
    assert_eq!(utc_of(-1), cal(1969, 12, 31, 23, 59, 59, 999));
    assert_eq!(utc_of(86_399_999), cal(1970, 1, 1, 23, 59, 59, 999));
    assert_eq!(utc_of(951_782_400_000), cal(2000, 2, 29, 0, 0, 0, 0));
}

#[test]
fn every_day_from_1600_to_2400_follows_the_one_before_and_round_trips() {
    let mut previous = day_number(1599, 12, 31);
    let (mut y, mut m, mut d) = (1600i64, 1u32, 1u32);
    while y <= 2400 {
        let n = day_number(y, m, d);
        assert_eq!(n, previous + 1, "{y}-{m}-{d}");
        previous = n;
        let first = utc_of(n * 86_400_000);
        let last = utc_of(n * 86_400_000 + 86_399_999);
        assert_eq!((first.year, first.month, first.day, first.hour, first.milli), (y, m, d, 0, 0));
        assert_eq!((last.year, last.month, last.day, last.hour, last.minute, last.second, last.milli), (y, m, d, 23, 59, 59, 999));
        // The next date by the calendar's month lengths, written out again here.
        let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
        let len = match m {
            2 => 28 + leap as u32,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        if d < len {
            d += 1;
        } else if m < 12 {
            (m, d) = (m + 1, 1);
        } else {
            (y, m, d) = (y + 1, 1, 1);
        }
    }
}

#[test]
fn extremes_do_not_panic() {
    for t in [i64::MIN, i64::MIN + 1, i64::MAX, i64::MAX - 1, -1, 0] {
        let _ = utc_of(t);
    }
    let t = utc_of(day_number(0, 1, 1) * 86_400_000);
    assert_eq!((t.year, t.month, t.day), (0, 1, 1));
    let t = utc_of(day_number(9999, 12, 31) * 86_400_000);
    assert_eq!((t.year, t.month, t.day), (9999, 12, 31));
}

#[test]
fn a_day_past_the_month_end_does_not_panic() {
    assert_eq!(day_number(2026, 2, 30), day_number(2026, 2, 1) + 29);
    let _ = day_number(i64::MAX, 12, 31);
    let _ = day_number(i64::MIN, 1, 1);
    let _ = day_number(2026, 13, 0);
}

#[test]
fn prune_keeps_yesterday_across_a_february_end() {
    let root = std::env::current_dir().unwrap().join("out").join("test-data").join(format!("new-shop-prune-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("2026-02-28")).unwrap();
    assert!(nix_native::logfile::prune(&root, "2026-03-01", 2).is_empty());
    let _ = std::fs::remove_dir_all(&root);
}
