//! Stat points on STR and INT (`profile.statPoints`, the browser bot's keys and meaning): the shares
//! are a ratio over what this bot spent since it started, `reserve` points stay unspent. One point
//! at a time, 0.5 s apart, each confirmed by the game. While leveling trains its own build
//! (leveling.on with leveling.skills), that build spends the points (training.rs).

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::{cmd::{self, Frame}, world::World};

const GAP: Duration = Duration::from_millis(500);
/// No confirmation within this: the point was not accepted.
const ANSWER: Duration = Duration::from_secs(5);
/// After a refusal or no answer, the next try.
const HOLD: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StatSettings {
    pub on: bool,
    pub str_share: u32,
    pub int_share: u32,
    pub reserve: u32,
}

impl StatSettings {
    pub fn from_profile(pr: &Value) -> StatSettings {
        let s = &pr["statPoints"];
        let n = |k: &str, default: f64| s[k].as_f64().unwrap_or(default).clamp(0.0, 65535.0) as u32;
        StatSettings { on: s["enabled"].as_bool().unwrap_or(false), str_share: n("str", 1.0).min(10), int_share: n("int", 0.0).min(10), reserve: n("reserve", 0.0) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stat {
    Str,
    Int,
}

#[derive(Debug, Default)]
pub struct StatPoints {
    /// The point sent: when, which, and the points before it.
    pending: Option<(Instant, Stat, u32)>,
    last: Option<Instant>,
    hold: Option<Instant>,
    /// Spent since the start (STR, INT), and what of it the log has told.
    spent: (u32, u32),
    told: (u32, u32),
}

impl StatPoints {
    /// The stat furthest behind its share, STR first when even; None with both shares zero.
    fn pick(&self, s: &StatSettings) -> Option<Stat> {
        match (s.str_share, s.int_share) {
            (0, 0) => None,
            (_, 0) => Some(Stat::Str),
            (0, _) => Some(Stat::Int),
            (a, b) => Some(if self.spent.0 as u64 * b as u64 <= self.spent.1 as u64 * a as u64 { Stat::Str } else { Stat::Int }),
        }
    }

    /// The next request, and a line for the log.
    pub fn tick(&mut self, s: &StatSettings, w: &World, now: Instant) -> (Option<Frame>, Option<String>) {
        if !s.on || w.me.dead || w.combat.teleporting {
            self.pending = None;
            return (None, None);
        }
        let points = w.me.stat_points;
        if let Some((at, stat, before)) = self.pending {
            let refused = w.combat.train_refusal.filter(|(t, op, _)| *t >= at && matches!(op, 0xB27A | 0xB552));
            if points < before {
                match stat {
                    Stat::Str => self.spent.0 += 1,
                    Stat::Int => self.spent.1 += 1,
                }
                self.pending = None;
            } else if refused.is_some() || now.saturating_duration_since(at) > ANSWER {
                self.pending = None;
                self.hold = Some(now + HOLD);
                let why = refused.map_or("not confirmed".to_string(), |(_, op, c)| format!("refused ({op:#06x} code {c:#04x})"));
                return (None, Some(format!("stat points: a point on {} {why}; trying again in a minute", if stat == Stat::Str { "STR" } else { "INT" })));
            } else {
                return (None, None);
            }
        }
        if points <= s.reserve {
            let (a, b) = (self.spent.0 - self.told.0, self.spent.1 - self.told.1);
            self.told = self.spent;
            return (None, (a + b > 0).then(|| format!("stat points: {a} on STR, {b} on INT ({points} left)")));
        }
        if self.hold.is_some_and(|t| now < t) || self.last.is_some_and(|t| now.saturating_duration_since(t) < GAP) {
            return (None, None);
        }
        let Some(stat) = self.pick(s) else { return (None, None) };
        self.pending = Some((now, stat, points));
        self.last = Some(now);
        (Some(if stat == Stat::Str { cmd::stat_str() } else { cmd::stat_int() }), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(v: Value) -> StatSettings {
        StatSettings::from_profile(&json!({ "statPoints": v }))
    }

    /// Ticks every 0.5 s with a server that takes each point: the opcodes sent, and the log.
    fn spend(s: &StatSettings, points: u32, ticks: u64) -> (Vec<u16>, Vec<String>, u32) {
        let (t0, mut w, mut p) = (Instant::now(), World::default(), StatPoints::default());
        w.me.stat_points = points;
        let (mut ops, mut log) = (vec![], vec![]);
        for i in 0..ticks {
            let (f, line) = p.tick(s, &w, t0 + Duration::from_millis(500 * i));
            log.extend(line);
            if let Some((op, body)) = f {
                assert!(body.is_empty());
                ops.push(op);
                w.me.stat_points -= 1;
            }
        }
        (ops, log, w.me.stat_points)
    }

    #[test]
    fn the_browser_bots_settings() {
        assert_eq!(StatSettings::from_profile(&json!({})), StatSettings { on: false, str_share: 1, int_share: 0, reserve: 0 });
        let s = settings(json!({ "enabled": true, "str": 2, "int": 99, "reserve": -4 }));
        assert_eq!(s, StatSettings { on: true, str_share: 2, int_share: 10, reserve: 0 });
    }

    #[test]
    fn points_go_by_the_shares_down_to_the_reserve() {
        const S: u16 = 0x727A;
        const I: u16 = 0x7552;
        let (ops, log, left) = spend(&settings(json!({ "enabled": true, "str": 0, "int": 1, "reserve": 2 })), 5, 20);
        assert_eq!((ops, left), (vec![I; 3], 2));
        assert_eq!(log, ["stat points: 0 on STR, 3 on INT (2 left)"]);
        let (ops, ..) = spend(&settings(json!({ "enabled": true, "str": 2, "int": 1 })), 6, 20);
        assert_eq!(ops, [S, I, S, S, I, S]);
        assert!(spend(&settings(json!({ "enabled": false, "str": 1, "int": 0 })), 5, 20).0.is_empty());
        assert!(spend(&settings(json!({ "enabled": true, "str": 0, "int": 0 })), 5, 20).0.is_empty());
    }

    #[test]
    fn a_refused_or_unanswered_point_waits_a_minute() {
        let s = settings(json!({ "enabled": true, "str": 1, "int": 0 }));
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        let (mut w, mut p) = (World::default(), StatPoints::default());
        w.me.stat_points = 3;
        assert!(p.tick(&s, &w, t0).0.is_some());
        assert_eq!(p.tick(&s, &w, at(4)), (None, None), "one at a time");
        assert!(p.tick(&s, &w, at(6)).1.unwrap().contains("not confirmed"));
        assert!(p.tick(&s, &w, at(60)).0.is_none());
        assert!(p.tick(&s, &w, at(66)).0.is_some());
        w.combat.train_refusal = Some((at(67), 0xB27A, 5));
        assert!(p.tick(&s, &w, at(67)).1.unwrap().contains("code 0x05"));
    }
}
