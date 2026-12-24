//! The internet went away (many lines are cut every night): characters in the world reconnect by
//! themselves, but one that gave up stays out. After an outage of some minutes the window starts
//! every character that fell out, again after two more waits, then at a fixed pace until all are in.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// The waits, in minutes (About & Updates; `start.json`). Off until switched on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub on: bool,
    /// Without internet this long: the first start.
    pub after: u32,
    /// Not everyone back: the second start this much later, then the third, then one every `every`.
    pub second: u32,
    pub third: u32,
    pub every: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { on: false, after: 10, second: 5, third: 15, every: 30 }
    }
}

impl Settings {
    pub fn from_json(v: &Value) -> Settings {
        let d = Settings::default();
        let n = |k: &str, d: u32| v[k].as_u64().map_or(d, |n| n.clamp(1, 720) as u32);
        Settings { on: v["on"].as_bool().unwrap_or(d.on), after: n("after", d.after), second: n("second", d.second), third: n("third", d.third), every: n("every", d.every) }
    }

    pub fn to_json(self) -> Value {
        json!({ "on": self.on, "after": self.after, "second": self.second, "third": self.third, "every": self.every })
    }
}

fn minutes(n: u32) -> Duration {
    Duration::from_secs(n as u64 * 60)
}

/// One outage, from the first failed check until the internet and every character are back.
#[derive(Debug, Default)]
pub struct Outage {
    down_since: Option<Instant>,
    /// The next start; None until the outage has lasted `after`.
    next: Option<Instant>,
    starts: u32,
}

impl Outage {
    /// One check: is the internet there, and is every character that should be in the world in it.
    /// True: start those that fell out, now.
    pub fn check(&mut self, set: &Settings, online: bool, all_in: bool, now: Instant) -> bool {
        // A short outage ends with the internet; one that led to a start ends with the characters.
        if !set.on || (online && (self.starts == 0 || all_in)) {
            *self = Outage::default();
            return false;
        }
        let since = *self.down_since.get_or_insert(now);
        if now < self.next.unwrap_or(since + minutes(set.after)) {
            return false;
        }
        self.starts += 1;
        self.next = Some(now + minutes(match self.starts {
            1 => set.second,
            2 => set.third,
            _ => set.every,
        }));
        true
    }

    /// For the page: seconds since it began, starts so far, and seconds to the next. Null: none.
    pub fn view(&self, set: &Settings, online: bool, now: Instant) -> Value {
        let Some(since) = self.down_since else { return Value::Null };
        let next = self.next.unwrap_or(since + minutes(set.after));
        json!({ "online": online, "forSecs": now.saturating_duration_since(since).as_secs(), "starts": self.starts, "nextSecs": next.saturating_duration_since(now).as_secs() })
    }
}

/// The game's host answers a connection: the internet is there. (`https://host/...`)
pub async fn online(url: &str) -> bool {
    let host = url.split("://").last().unwrap_or(url).split('/').next().unwrap_or("");
    let at = if host.contains(':') { host.to_string() } else { format!("{host}:443") };
    matches!(tokio::time::timeout(Duration::from_secs(8), tokio::net::TcpStream::connect(at)).await, Ok(Ok(_)))
}
