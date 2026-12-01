//! Calendar arithmetic in UTC, without the operating system.
//!
//! The proleptic Gregorian calendar, written from its rules: 400 years are 146,097 days, a year is leap when
//! divisible by 4 except by 100 and not 400. Day 0 is 1970-01-01; every day is 86,400,000 ms.

/// A calendar time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub milli: u32,
}

const DAYS_IN_400_YEARS: i64 = 146_097;
const MS_PER_DAY: i64 = 86_400_000;
/// Days from 0000-01-01 to 1970-01-01 (year 0 is a leap year; counted by the 400-year rule below).
const EPOCH_FROM_YEAR_0: i64 = 719_528;

fn is_leap(year: i64) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        2 => 28 + is_leap(year) as i64,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 0000-01-01 to the first of `year`: whole years before it, each 365 plus its leap day.
fn days_before_year(year: i64) -> i64 {
    // Leap years among years 0..year: year 0 itself counts (divisible by 400).
    // For year <= 0 the floor division keeps this exact too.
    let y = year.saturating_sub(1);
    let leaps = y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + 1;
    year.saturating_mul(365).saturating_add(leaps)
}

/// Days from 1970-01-01 to a date of the Gregorian calendar (month and day from 1).
/// A month outside 1 to 12 is clamped; a day past the month's end counts on past it.
pub fn day_number(year: i64, month: u32, day: u32) -> i64 {
    let month = month.clamp(1, 12);
    let before: i64 = (1..month).map(|m| days_in_month(year, m)).sum();
    days_before_year(year).saturating_sub(EPOCH_FROM_YEAR_0).saturating_add(before).saturating_add(day as i64 - 1)
}

/// The UTC calendar time of a Unix time in milliseconds (negative before 1970).
pub fn utc_of(unix_ms: i64) -> CalendarTime {
    let days = unix_ms.div_euclid(MS_PER_DAY);
    let ms = unix_ms.rem_euclid(MS_PER_DAY) as u32;
    // Count from 0000-01-01 in whole 400-year cycles, then years, then months: all bounded loops.
    let from_zero = days.saturating_add(EPOCH_FROM_YEAR_0);
    let cycles = from_zero.div_euclid(DAYS_IN_400_YEARS);
    let mut rest = from_zero.rem_euclid(DAYS_IN_400_YEARS);
    let mut year = cycles.saturating_mul(400);
    loop {
        let len = 365 + is_leap(year) as i64;
        if rest < len {
            break;
        }
        rest -= len;
        year += 1;
    }
    let mut month = 1;
    while month < 12 && rest >= days_in_month(year, month) {
        rest -= days_in_month(year, month);
        month += 1;
    }
    CalendarTime { year, month, day: rest as u32 + 1, hour: ms / 3_600_000, minute: ms / 60_000 % 60, second: ms / 1000 % 60, milli: ms % 1000 }
}
