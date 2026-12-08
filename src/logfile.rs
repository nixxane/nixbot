//! Per-character logs on disk: `out/logs/<YYYY-MM-DD>/<character>.log`, one line per
//! event (`E`), trace line (`T`: vitals and every command sent) or session note (`S`), stamped
//! with local time. Best effort: a log that cannot be written is skipped, never an error.

use std::{
    fs::{self, File, OpenOptions},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

use crate::dates::{self, CalendarTime};

pub fn root() -> PathBuf {
    crate::paths::out_dir().join("logs")
}

/// Local date and time: ("YYYY-MM-DD", "HH:MM:SS.mmm").
fn stamp() -> (String, String) {
    let t = local_now();
    (format!("{:04}-{:02}-{:02}", t.year, t.month, t.day), format!("{:02}:{:02}:{:02}.{:03}", t.hour, t.minute, t.second, t.milli))
}

#[cfg(windows)]
fn local_now() -> CalendarTime {
    // SAFETY: GetLocalTime only writes the returned struct.
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    CalendarTime {
        year: t.wYear as i64,
        month: t.wMonth as u32,
        day: t.wDay as u32,
        hour: t.wHour as u32,
        minute: t.wMinute as u32,
        second: t.wSecond as u32,
        milli: t.wMilliseconds as u32,
    }
}

#[cfg(unix)]
fn local_now() -> CalendarTime {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    // SAFETY: localtime_r only reads `secs` and writes `tm` (the zone comes from TZ or /etc/localtime).
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return dates::utc_of(now.as_millis() as i64);
    }
    CalendarTime {
        year: tm.tm_year as i64 + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        second: tm.tm_sec as u32,
        milli: now.subsec_millis(),
    }
}

/// A log folder's name ("2026-11-27") as days from 1970; anything else is not a log folder.
fn day_of_name(name: &str) -> Option<i64> {
    let b = name.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !name.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return None;
    }
    let (y, m, d) = (name[..4].parse().ok()?, name[5..7].parse().ok()?, name[8..].parse().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then(|| dates::day_number(y, m, d))
}

/// How many days of logs to keep: NIXDECK_LOG_DAYS, else 7; never under 2 (today and yesterday).
pub fn keep_days() -> u32 {
    std::env::var("NIXDECK_LOG_DAYS").ok().and_then(|d| d.trim().parse().ok()).unwrap_or(7).max(2)
}

/// Remove the dated folders in `root` more than `keep` days before `today` (a "YYYY-MM-DD"), and
/// nothing else: no files, no links, no folder of another name, never today's or yesterday's.
/// Returns the folders removed.
pub fn prune(root: &Path, today: &str, keep: u32) -> Vec<PathBuf> {
    let Some(today) = day_of_name(today) else { return vec![] };
    let keep = keep.max(2) as i64;
    let mut gone = vec![];
    for e in fs::read_dir(root).into_iter().flatten().filter_map(Result::ok) {
        let Some(day) = e.file_name().to_str().and_then(day_of_name) else { continue };
        // symlink_metadata: a link named like a day is not followed, nor removed.
        let is_dir = fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir());
        if is_dir && today - day >= keep && fs::remove_dir_all(e.path()).is_ok() {
            gone.push(e.path());
        }
    }
    gone
}

/// `prune` of this process's logs, by the local date.
pub fn prune_old() -> Vec<PathBuf> {
    let (today, _) = stamp();
    prune(&root(), &today, keep_days())
}

/// File names keep letters, digits, `-` and `_`; anything else becomes `_`.
fn safe(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// A character's log file name without `.log` (as `path_for` names it).
pub fn safe_name(character: &str) -> String {
    safe(character)
}

/// Today's folder name ("YYYY-MM-DD", local date).
pub fn today_name() -> String {
    stamp().0
}

/// The day number (days since 1970-01-01) of a folder name, None if it isn't one.
pub fn day_number_of(name: &str) -> Option<i64> {
    day_of_name(name)
}

pub fn path_for(character: &str) -> PathBuf {
    let (day, _) = stamp();
    root().join(day).join(format!("{}.log", safe(character)))
}

/// UTC now as ISO 8601 ("2026-11-22T13:20:05.123Z").
pub fn iso_now() -> String {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    iso_of(ms)
}

/// A Unix time in milliseconds as ISO 8601 UTC.
pub fn iso_of(unix_ms: i64) -> String {
    let t = dates::utc_of(unix_ms);
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z", t.year, t.month, t.day, t.hour, t.minute, t.second, t.milli)
}

pub struct LogFile {
    out: BufWriter<File>,
}

impl LogFile {
    pub fn open(character: &str) -> Option<LogFile> {
        let path = path_for(character);
        fs::create_dir_all(path.parent()?).ok()?;
        let file = OpenOptions::new().create(true).append(true).open(path).ok()?;
        Some(LogFile { out: BufWriter::new(file) })
    }

    pub fn line(&mut self, kind: char, text: &str) {
        let (_, time) = stamp();
        let _ = writeln!(self.out, "{time} {kind} {text}");
    }

    pub fn flush(&mut self) {
        let _ = self.out.flush();
    }
}

/// One line outside a running bot (session start and end), written at once.
pub fn note(character: &str, text: &str) {
    if let Some(mut f) = LogFile::open(character) {
        f.line('S', text);
        f.flush();
    }
}
