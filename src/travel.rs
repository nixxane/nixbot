//! Journeys a walk alone cannot make: the teleporters and ferries of the game, what they join and
//! cost, and the use of them one after another with walks in between.
//!
//! The table of teleporters (src/teleports.txt) is generated from the game's own files by
//! tools/teleport_table.rs.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::OnceLock,
    time::{Duration, Instant},
};

use crate::{
    cmd::{self, Frame},
    walk::WALK_LEG,
    wire::Pos,
    world::{Kind, World},
};

const SELECT_GAP: Duration = Duration::from_millis(1000);
/// The game client walks up to a teleporter it is asked to select from afar (the v1.150 client
/// selects a gate only within 800 and approaches to 640: select.go/npcrange.go), so it never sees a
/// select fail for range. Here the bot walks: to `teleporter_reach` of the teleporter itself before
/// the first select (a landing can be far from the next teleporter), and once more to `NEAR` of it
/// when the game refuses the select or leaves it unanswered for `ANSWER`.
pub const NEAR: f32 = 30.0;
const ANSWER: Duration = Duration::from_secs(3);

/// The walk to a teleporter stops this near it (writer's choice within 130 to 250): the server takes
/// a selection within 300 of a guide, height counted, and 800 of a statue, and many guides stand on a
/// dock or a ship the ground does not reach.
const REACH: f32 = 150.0;
/// A character this near a teleporter stands at it: no walk to it is planned.
const STANDS_AT: f32 = 50.0;
/// The object to select is looked for this near the table's place.
const OBJECT_NEAR: f32 = 400.0;
/// Not in view, or not selected, this long after standing at the teleporter: the journey fails.
const SELECT_WAIT: Duration = Duration::from_secs(20);
/// Neither a refusal nor the load screen this long after the portal request: refused.
const PORTAL_WAIT: Duration = Duration::from_secs(15);
/// A ride answered as taken but no load screen this long after: not taken.
const LOAD_WAIT: Duration = Duration::from_secs(20);
/// No arrival this long after the portal request (loads can be slow): the journey fails.
const ARRIVAL_WAIT: Duration = Duration::from_secs(120);
/// Set down this near the destination teleporter (its landing is up to 670 away): on at once.
const ARRIVED_NEAR: f32 = 1000.0;
/// Set down elsewhere: the position settles this long before the rest is planned from there.
const SETTLE: Duration = Duration::from_secs(6);
/// Refused rides in one journey before it fails.
const REFUSALS: u32 = 3;
/// Walks up to one teleporter (after the first walk to it) before the journey fails.
const WALK_UPS: u32 = 4;

/// Planning weights. A fee: one gold like 5 units of walking (nixxane's value: the trip is paid every
/// town round). A ride: a menu and a load screen, like this much walking (writer's choice: about 40
/// seconds of walking, so no ride saves a short walk). A walk: longer than the straight line.
const GOLD_UNITS: f64 = 5.0;
const RIDE_UNITS: f64 = 2000.0;
const WALK_FACTOR: f64 = 1.4;

/// What kind of teleporter (for the player's labels).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Statue,
    Ferry,
    Airship,
    Tunnel,
    Guide,
}

/// A teleporter or ferry.
#[derive(Debug, Clone)]
pub struct Teleporter {
    id: u32,
    ref_id: u32,
    code: String,
    sort: Sort,
    town: Option<String>,
    pos: Pos,
    landing: Pos,
}

impl Teleporter {
    /// The game's reference of the object.
    pub fn ref_id(&self) -> u32 {
        self.ref_id
    }

    pub fn pos(&self) -> Pos {
        self.pos
    }

    /// Where a ride to it ends.
    pub fn landing(&self) -> Pos {
        self.landing
    }

    /// The server's teleport id.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// The game's code name (GATE_NPC_CH_FERRY, ...).
    pub fn code(&self) -> &str {
        &self.code
    }

    /// Its name for the player: a statue by its town, others in general words.
    pub fn label(&self) -> String {
        match (self.sort, &self.town) {
            (Sort::Statue, Some(t)) => format!("the {t} world statue"),
            (Sort::Statue, None) => "the world statue".into(),
            (Sort::Ferry, _) => "the ferry".into(),
            (Sort::Airship, _) => "the airship dock".into(),
            (Sort::Tunnel, _) => "the tunnel guide".into(),
            (Sort::Guide, _) => "the teleport guide".into(),
        }
    }
}

#[derive(Debug, Clone)]
struct Link {
    from: u32,
    to: u32,
    fee: u64,
    min_level: u32,
    max_level: u32,
}

impl Link {
    fn allows(&self, level: u32) -> bool {
        level == 0 || self.min_level == 0 && self.max_level == 0 || (self.min_level..=self.max_level).contains(&level)
    }
}

struct Table {
    teleporters: Vec<Teleporter>,
    by_id: HashMap<u32, usize>,
    /// Links by the index of their source teleporter.
    links: Vec<Vec<Link>>,
    /// For each teleporter's landing: the teleporters joined to it on foot, with the walk.
    from_landing: Vec<Vec<(usize, f64)>>,
}

fn parse_table(text: &str) -> Table {
    let mut teleporters = vec![];
    let mut raw_links = vec![];
    for line in text.lines() {
        let c: Vec<&str> = line.split('\t').collect();
        let n = |i: usize| c.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        match c.first() {
            Some(&"T") if c.len() >= 16 => {
                let sort = match c[4] {
                    "statue" => Sort::Statue,
                    "ferry" => Sort::Ferry,
                    "airship" => Sort::Airship,
                    "tunnel" => Sort::Tunnel,
                    _ => Sort::Guide,
                };
                teleporters.push(Teleporter {
                    id: n(1) as u32,
                    ref_id: n(2) as u32,
                    code: c[3].to_string(),
                    sort,
                    town: (c[5] != "-").then(|| c[5].replace('_', " ")),
                    pos: Pos { region: n(6) as u16, x: n(7) as f32, y: n(8) as f32, z: n(9) as f32 },
                    landing: Pos { region: n(10) as u16, x: n(11) as f32, y: n(12) as f32, z: n(13) as f32 },
                });
            }
            Some(&"L") if c.len() >= 7 => raw_links.push(Link { from: n(1) as u32, to: n(2) as u32, fee: n(3) as u64, min_level: n(4) as u32, max_level: n(5) as u32 }),
            _ => {}
        }
    }
    let by_id: HashMap<u32, usize> = teleporters.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    let mut links = vec![vec![]; teleporters.len()];
    for l in raw_links {
        if let (Some(&a), true) = (by_id.get(&l.from), by_id.contains_key(&l.to)) {
            links[a].push(l);
        }
    }
    let from_landing = teleporters
        .iter()
        .map(|t| {
            teleporters
                .iter()
                .enumerate()
                .filter(|(_, u)| on_foot(&t.landing, &u.pos))
                .map(|(k, u)| (k, walk_cost(&t.landing, &u.pos)))
                .collect()
        })
        .collect();
    Table { teleporters, by_id, links, from_landing }
}

fn table() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| parse_table(include_str!("teleports.txt")))
}

/// The teleporter with this teleport id.
pub fn teleporter(id: u32) -> Option<&'static Teleporter> {
    let t = table();
    t.by_id.get(&id).map(|&i| &t.teleporters[i])
}

/// The bot walks to within this of a teleporter before it selects it.
pub fn teleporter_reach() -> f32 {
    REACH
}

fn dungeon(p: &Pos) -> bool {
    p.region & 0x8000 != 0
}

/// The two places can be joined by walking.
pub fn on_foot(a: &Pos, b: &Pos) -> bool {
    if ![a.x, a.z, b.x, b.z].iter().all(|v| v.is_finite()) {
        return false;
    }
    let near = a.dist(b).is_some_and(|d| d <= WALK_LEG);
    if dungeon(a) || dungeon(b) {
        return a.region == b.region && near;
    }
    near || crate::route::common_area(a, b).is_some()
}

fn walk_cost(a: &Pos, b: &Pos) -> f64 {
    a.dist(b).map_or(f64::INFINITY, |d| d as f64 * WALK_FACTOR)
}

/// One part of a journey.
#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// A walk; `teleporter`: the one it leads to.
    OnFoot { to: Pos, teleporter: Option<u32> },
    /// From one teleporter to another, for a fee in gold.
    Ride { from: u32, to: u32, fee: u64 },
}

/// The journey to make between two places with this much gold at this level (0: not known), never using a pair in `closed`
/// (from, to); None when there is none.
///
/// The least trouble overall: walks (longer than the straight line), rides (a menu and a load
/// screen each) and fees (one gold like 5 units of walking), with the fees together within the gold.
pub fn plan_journey(from: &Pos, to: &Pos, closed: &HashSet<(u32, u32)>, gold: u64, level: u32) -> Option<Vec<Part>> {
    if dungeon(from) || dungeon(to) {
        return None;
    }
    let t = table();
    let n = t.teleporters.len();
    // States: 0 the start, 1..=n at teleporter i (to ride), n+1..=2n landed by teleporter i, 2n+1 the end.
    let (start, end) = (0usize, 2 * n + 1);
    let at = |i: usize| 1 + i;
    let landed = |i: usize| 1 + n + i;
    #[derive(Clone, Copy)]
    struct Label {
        cost: f64,
        spent: u64,
        state: usize,
        prev: usize,
        fee: u64,
    }
    let mut labels: Vec<Label> = vec![Label { cost: 0.0, spent: 0, state: start, prev: usize::MAX, fee: 0 }];
    let mut kept: Vec<Vec<usize>> = vec![vec![]; end + 1];
    let mut open = std::collections::BinaryHeap::new();
    #[derive(PartialEq)]
    struct Q(f64, usize);
    impl Eq for Q {}
    impl PartialOrd for Q {
        fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(o))
        }
    }
    impl Ord for Q {
        fn cmp(&self, o: &Self) -> std::cmp::Ordering {
            o.0.total_cmp(&self.0).then(o.1.cmp(&self.1))
        }
    }
    open.push(Q(0.0, 0));
    let mut done = None;
    while let Some(Q(_, li)) = open.pop() {
        let l = labels[li];
        // A label another with less cost and no more gold spent beats is not followed.
        if kept[l.state].iter().any(|&k| labels[k].cost <= l.cost && labels[k].spent <= l.spent) {
            continue;
        }
        kept[l.state].push(li);
        if l.state == end {
            done = Some(li);
            break;
        }
        let mut next: Vec<(usize, f64, u64)> = vec![];
        if l.state == start {
            if on_foot(from, to) {
                next.push((end, walk_cost(from, to), 0));
            }
            for (i, tp) in t.teleporters.iter().enumerate() {
                if on_foot(from, &tp.pos) {
                    next.push((at(i), walk_cost(from, &tp.pos), 0));
                }
            }
        } else if l.state <= n {
            let i = l.state - 1;
            for link in &t.links[i] {
                if closed.contains(&(link.from, link.to)) || !link.allows(level) || l.spent + link.fee > gold {
                    continue;
                }
                let j = t.by_id[&link.to];
                next.push((landed(j), RIDE_UNITS + link.fee as f64 * GOLD_UNITS, link.fee));
            }
        } else if l.state < end {
            let j = l.state - 1 - n;
            let here = &t.teleporters[j].landing;
            if on_foot(here, to) {
                next.push((end, walk_cost(here, to), 0));
            }
            for &(k, c) in &t.from_landing[j] {
                next.push((at(k), c, 0));
            }
        }
        for (state, c, fee) in next {
            let label = Label { cost: l.cost + c, spent: l.spent + fee, state, prev: li, fee };
            if !label.cost.is_finite() || kept[state].iter().any(|&k| labels[k].cost <= label.cost && labels[k].spent <= label.spent) {
                continue;
            }
            labels.push(label);
            open.push(Q(label.cost, labels.len() - 1));
        }
    }
    // The states of the way, the start first.
    let mut way = vec![];
    let mut li = done?;
    while li != usize::MAX {
        way.push(labels[li]);
        li = labels[li].prev;
    }
    way.reverse();
    let mut parts = vec![];
    let mut here = *from;
    for w in way.windows(2) {
        let (a, b) = (w[0].state, w[1].state);
        if b == end {
            parts.push(Part::OnFoot { to: *to, teleporter: None });
        } else if b <= n {
            let tp = &t.teleporters[b - 1];
            if here.dist(&tp.pos).is_none_or(|d| d > STANDS_AT) {
                parts.push(Part::OnFoot { to: tp.pos, teleporter: Some(tp.id) });
            }
            here = tp.pos;
        } else {
            let (src, dst) = (&t.teleporters[a - 1], &t.teleporters[b - 1 - n]);
            parts.push(Part::Ride { from: src.id, to: dst.id, fee: w[1].fee });
            here = dst.landing;
        }
    }
    Some(parts)
}

/// What the journey wants of the bot.
#[derive(Debug, Clone, PartialEq)]
pub enum TripStep {
    /// Walk there (the bot's walker), stopping within `stop`.
    Walk { to: Pos, label: String, stop: f32 },
    Send(Frame),
    Wait,
    Done,
    Fail(String),
}

/// Getting a teleporter selected: from where the bot stands, or after walking up to it.
#[derive(Default)]
struct Selecting {
    sent: Option<Instant>,
    /// The first select (since the last approach), and whether it walked up close already.
    first: Option<Instant>,
    closer: bool,
    approaching: bool,
}

impl Selecting {
    /// Beside the teleporter now: select it again, with a fresh wait.
    fn arrived(&mut self) {
        self.approaching = false;
        self.sent = None;
        self.first = None;
    }

    /// The next step to get `gid`, in view at `at`, selected; None once it is.
    fn step(&mut self, w: &World, gid: u32, at: Pos, label: &str, notes: &mut Vec<String>, now: Instant) -> Option<TripStep> {
        if w.target == Some(gid) {
            return None;
        }
        // Out of the game's reach (a landing beside another teleporter): walk up first.
        let away = w.me.pos.dist(&at);
        let reach = teleporter_reach();
        if away.is_none_or(|d| d > reach) {
            self.approaching = true;
            return Some(TripStep::Walk { to: at, label: label.into(), stop: reach });
        }
        // Refused (too far, code 4) or unanswered: closer, once.
        let refused = self.first.and_then(|s| w.select_refusal.filter(|(t, _)| *t >= s));
        let silent = self.first.is_some_and(|s| now.duration_since(s) >= ANSWER);
        if !self.closer && away.is_some_and(|d| d > NEAR) && (refused.is_some() || silent) {
            self.closer = true;
            self.approaching = true;
            notes.push(match refused {
                Some((_, code)) => format!("travel: {label} refused the selection (code {code:#04x}); walking up to it"),
                None => format!("travel: {label} did not answer the selection; walking up to it"),
            });
            return Some(TripStep::Walk { to: at, label: label.into(), stop: NEAR });
        }
        if self.sent.is_none_or(|t| now.duration_since(t) >= SELECT_GAP) {
            self.sent = Some(now);
            self.first.get_or_insert(now);
            return Some(TripStep::Send(cmd::select(gid)));
        }
        Some(TripStep::Wait)
    }
}

/// Where a journey stands.
#[derive(Debug, Clone, PartialEq)]
enum Phase {
    /// At teleporter `from` (or walking up to it), to ride to `to`.
    Board { from: u32, to: u32, fee: u64 },
    /// The portal request went out at `at` to the object `gid`, with this many load screens seen.
    Asked { from: u32, to: u32, gid: u32, at: Instant, resets: u32 },
    /// Taken: the load screen and the landing at `to`. `settled`: set down away from it, since.
    /// `answered`: the server said the ride was taken (0xB495 [1]) then.
    Riding { from: u32, to: u32, gid: u32, asked: Instant, resets: u32, settled: Option<Instant>, answered: Option<Instant> },
    /// A ride refused: the NPC was closed, the rest is planned anew on the next tick.
    Replan { why: String },
    /// The last walk, to the destination itself; `walking` while the walker has it.
    Last { walking: bool },
    Done,
    /// Refused once too often: the NPC was closed, the journey fails on the next tick.
    Failing(String),
    Failed(String),
}

/// A journey under way.
pub struct Journey {
    selecting: Selecting,
    notes: Vec<String>,
    dest: Pos,
    label: String,
    level: u32,
    /// The rest of the plan, after the phase it is in.
    parts: VecDeque<Part>,
    phase: Phase,
    closed: HashSet<(u32, u32)>,
    refusals: u32,
    /// Standing at the teleporter (to select it) since, counted anew after every walk up.
    standing: Option<Instant>,
    /// A walk up to the teleporter ended (arrived or stopped short).
    walked_up: bool,
    /// The select sent from where a walk up stopped short of the teleporter's reach.
    short_select: Option<Instant>,
    /// Walks up to the current teleporter.
    walk_ups: u32,
    /// A walk to a teleporter from afar, a part of the journey, is under way.
    part_walk: bool,
    /// The stand-still move sent (once per boarding) when the teleporter stayed out of view where
    /// it stood, and from where while its receipt is awaited.
    probed: bool,
    probe: Option<Pos>,
    message: String,
}

/// What a portal refusal code means (portal.go); every code is treated alike.
fn portal_code(code: u8) -> &'static str {
    match code {
        2 => "refused",
        4 => "too far from the teleporter",
        7 => "not enough gold",
        0x10 => "a transport is out",
        0x14 => "casting or already teleporting",
        0x15 => "outside the level range",
        0x16 => "a murderer at a statue",
        0x17 => "a quest forbids it",
        0x25 | 0x29 => "full",
        _ => "refused",
    }
}

/// How near the server takes a selection and a portal request: 300 of a guide (height counted),
/// 800 of a statue.
fn server_reach(t: &Teleporter) -> f32 {
    if t.sort == Sort::Statue {
        800.0
    } else {
        300.0
    }
}

fn label_of(id: u32) -> String {
    teleporter(id).map(|t| t.label()).unwrap_or_else(|| format!("teleporter {id}"))
}

impl Journey {
    /// Start a journey to `dest` (named `label` in messages) and its first step; None when a walk does
    /// it, or nothing reaches it.
    pub fn begin(from: &Pos, dest: &Pos, label: &str, gold: u64, level: u32, now: Instant) -> Option<(Journey, TripStep)> {
        if dungeon(from) || dungeon(dest) || on_foot(from, dest) {
            return None;
        }
        let parts = plan_journey(from, dest, &HashSet::new(), gold, level)?;
        let rides: Vec<(u32, u32, u64)> = parts.iter().filter_map(|p| if let Part::Ride { from, to, fee } = p { Some((*from, *to, *fee)) } else { None }).collect();
        if rides.is_empty() {
            return None;
        }
        let fees: u64 = rides.iter().map(|r| r.2).sum();
        let mut j = Journey {
            selecting: Selecting::default(),
            notes: vec![],
            dest: *dest,
            label: label.into(),
            level,
            parts: parts.into(),
            phase: Phase::Done,
            closed: HashSet::new(),
            refusals: 0,
            standing: None,
            walked_up: false,
            short_select: None,
            walk_ups: 0,
            part_walk: false,
            probed: false,
            probe: None,
            message: String::new(),
        };
        let names: Vec<String> = rides.iter().map(|(a, b, _)| format!("{} to {}", label_of(*a), label_of(*b))).collect();
        j.notes.push(format!(
            "travel: to {label} with {} ride{} ({}), {fees} gold in fees",
            rides.len(),
            if rides.len() == 1 { "" } else { "s" },
            names.join(", then ")
        ));
        let step = j.next_part(from, now);
        Some((j, step))
    }

    /// On with the next part of the plan from `here`.
    fn next_part(&mut self, here: &Pos, _now: Instant) -> TripStep {
        self.selecting = Selecting::default();
        self.standing = None;
        self.walked_up = false;
        self.short_select = None;
        self.walk_ups = 0;
        self.part_walk = false;
        self.probed = false;
        self.probe = None;
        let walk_to = match self.parts.pop_front() {
            None => {
                self.phase = Phase::Done;
                self.message = format!("travel to {}: arrived", self.label);
                return TripStep::Done;
            }
            Some(Part::OnFoot { to, teleporter: None }) => {
                self.phase = Phase::Last { walking: true };
                self.message = format!("travel to {}: walking the rest", self.label);
                return TripStep::Walk { to, label: self.label.clone(), stop: 12.0 };
            }
            Some(Part::OnFoot { to, teleporter: Some(_) }) => Some(to),
            Some(ride @ Part::Ride { .. }) => {
                self.parts.push_front(ride);
                None
            }
        };
        // A ride, with or without the walk up to its teleporter first.
        let Some(Part::Ride { from, to, fee }) = self.parts.pop_front() else {
            // A walk to a teleporter that no ride follows: the rest of the way from there.
            return match walk_to {
                Some(to) => {
                    self.phase = Phase::Last { walking: true };
                    TripStep::Walk { to, label: self.label.clone(), stop: 12.0 }
                }
                None => self.next_part(here, _now),
            };
        };
        self.phase = Phase::Board { from, to, fee };
        let name = label_of(from);
        self.message = format!("travel to {}: {name}, for the ride to {} ({fee} gold)", self.label, label_of(to));
        match walk_to {
            Some(at) if here.dist(&at).is_none_or(|d| d > STANDS_AT) => self.walk_to(here, at, from, name),
            _ => TripStep::Wait,
        }
    }

    /// The walk to teleporter `id` at `at`: from afar a part of the journey (a walk that stops is
    /// the bot's to deal with); from within the server's own reach a walk up (one that stops short
    /// selects from where it stopped).
    fn walk_to(&mut self, here: &Pos, at: Pos, id: u32, name: String) -> TripStep {
        let near = teleporter(id).is_some_and(|t| here.dist(&at).is_some_and(|d| d <= server_reach(t)));
        if near {
            self.selecting.approaching = true;
        } else {
            self.part_walk = true;
        }
        self.standing = None;
        TripStep::Walk { to: at, label: name, stop: teleporter_reach() }
    }

    /// The walk the journey asked for arrived.
    pub fn walked(&mut self, now: Instant) -> TripStep {
        if self.selecting.approaching {
            self.selecting.arrived();
            self.walked_up = true;
            return TripStep::Wait;
        }
        self.part_walked(now)
    }

    /// A walk that is a part of the journey arrived.
    fn part_walked(&mut self, now: Instant) -> TripStep {
        if std::mem::take(&mut self.part_walk) {
            // At the teleporter: select it on the next tick.
            self.standing = None;
            return TripStep::Wait;
        }
        match self.phase {
            Phase::Last { walking: true } => {
                let here = self.dest;
                self.next_part(&here, now)
            }
            _ => TripStep::Wait,
        }
    }

    /// Walking up to the teleporter to select.
    pub fn approaching(&self) -> bool {
        self.selecting.approaching
    }

    /// A walk of the journey is under way.
    pub fn walking(&self) -> bool {
        self.selecting.approaching || self.part_walk || matches!(self.phase, Phase::Last { walking: true })
    }

    fn fail(&mut self, why: String) -> TripStep {
        self.notes.push(format!("travel: to {} stopped: {why}", self.label));
        self.message = format!("travel to {} stopped: {why}", self.label);
        self.phase = Phase::Failed(why.clone());
        TripStep::Fail(why)
    }

    /// A ride refused (or unanswered): that pair is out for this journey, the NPC window is closed
    /// first, and the rest is planned anew on a later tick; after a few, the journey fails.
    fn refused(&mut self, from: u32, to: u32, gid: u32, why: String) -> TripStep {
        self.refusals += 1;
        self.closed.insert((from, to));
        self.notes.push(format!("travel: {why}; that ride is not used again on this journey"));
        self.phase = if self.refusals >= REFUSALS { Phase::Failing(format!("{why} ({} rides refused)", self.refusals)) } else { Phase::Replan { why } };
        TripStep::Send(cmd::npc_close(gid))
    }

    /// The rest planned anew from where the character is, with the gold it has.
    fn replan(&mut self, w: &World, why: &str, now: Instant) -> TripStep {
        let here = w.me.pos;
        let parts = if on_foot(&here, &self.dest) {
            Some(vec![Part::OnFoot { to: self.dest, teleporter: None }])
        } else {
            plan_journey(&here, &self.dest, &self.closed, w.me.gold, self.level)
        };
        let Some(parts) = parts else {
            return self.fail(format!("{why}; nothing else reaches {} from here with {} gold", self.label, w.me.gold));
        };
        let rides = parts.iter().filter(|p| matches!(p, Part::Ride { .. })).count();
        self.notes.push(format!("travel: planned anew from here: {rides} ride{} to {}", if rides == 1 { "" } else { "s" }, self.label));
        self.parts = parts.into();
        self.next_part(&here, now)
    }

    /// The object of teleporter `id` in view: its gid and place.
    fn object(w: &World, id: u32) -> Option<(u32, Pos)> {
        let t = teleporter(id)?;
        w.ents
            .iter()
            .filter(|(_, e)| e.ref_id == t.ref_id && matches!(e.kind, Kind::Npc | Kind::Teleport | Kind::Structure))
            .filter_map(|(g, e)| e.pos.dist(&t.pos).filter(|d| *d <= OBJECT_NEAR).map(|d| (*g, e.pos, d)))
            .min_by(|a, b| a.2.total_cmp(&b.2).then(a.0.cmp(&b.0)))
            .map(|(g, p, _)| (g, p))
    }

    /// The next step while no walk is under way: use the teleporter, wait for the arrival, go on.
    pub fn tick(&mut self, w: &World, now: Instant) -> TripStep {
        match &self.phase {
            Phase::Done => return TripStep::Done,
            Phase::Failed(why) => return TripStep::Fail(why.clone()),
            Phase::Failing(why) => {
                let why = why.clone();
                return self.fail(why);
            }
            _ => {}
        }
        if w.me.dead {
            return self.fail("the character died on the way".into());
        }
        match self.phase.clone() {
            Phase::Done | Phase::Failed(_) | Phase::Failing(_) => TripStep::Wait,
            Phase::Last { walking: false } => {
                self.phase = Phase::Last { walking: true };
                TripStep::Walk { to: self.dest, label: self.label.clone(), stop: 12.0 }
            }
            Phase::Last { walking: true } => TripStep::Wait,
            Phase::Replan { why } => self.replan(w, &why, now),
            Phase::Board { from, to, fee } => self.board(w, from, to, fee, now),
            Phase::Asked { from, to, gid, at, resets } => {
                if w.combat.resets > resets {
                    self.phase = Phase::Riding { from, to, gid, asked: at, resets, settled: None, answered: None };
                    return self.tick(w, now);
                }
                if let Some((_, code)) = w.portal_result.filter(|(t, _)| *t >= at) {
                    if code == 0 {
                        self.phase = Phase::Riding { from, to, gid, asked: at, resets, settled: None, answered: Some(now) };
                        self.message = format!("travel to {}: riding to {}", self.label, label_of(to));
                        return TripStep::Wait;
                    }
                    let why = format!("{} refused the ride to {} (code {code:#04x}: {})", label_of(from), label_of(to), portal_code(code));
                    return self.refused(from, to, gid, why);
                }
                if now.duration_since(at) >= PORTAL_WAIT {
                    let why = format!("{} did not answer the request for the ride to {}", label_of(from), label_of(to));
                    return self.refused(from, to, gid, why);
                }
                TripStep::Wait
            }
            Phase::Riding { from, to, gid, asked, resets, settled, answered } => {
                if now.duration_since(asked) >= ARRIVAL_WAIT {
                    return self.fail(format!("no arrival {} s after the ride to {} was taken", ARRIVAL_WAIT.as_secs(), label_of(to)));
                }
                // Said to be taken, but no load screen follows: not taken after all.
                if w.combat.resets <= resets && answered.is_some_and(|a| now.duration_since(a) >= LOAD_WAIT) {
                    let why = format!("{} answered the ride to {} but no load screen followed", label_of(from), label_of(to));
                    return self.refused(from, to, gid, why);
                }
                if w.combat.resets <= resets || w.need_ready || w.combat.teleporting {
                    return TripStep::Wait;
                }
                let near = teleporter(to).is_some_and(|t| w.me.pos.dist(&t.pos).is_some_and(|d| d <= ARRIVED_NEAR));
                if near {
                    self.notes.push(format!("travel: arrived by {}", label_of(to)));
                    let here = w.me.pos;
                    return self.next_part(&here, now);
                }
                let since = settled.unwrap_or(now);
                self.phase = Phase::Riding { from, to, gid, asked, resets, settled: Some(since), answered };
                if now.duration_since(since) < SETTLE {
                    return TripStep::Wait;
                }
                self.notes.push(format!("travel: set down away from {}; on from here", label_of(to)));
                self.replan(w, &format!("set down away from {}", label_of(to)), now)
            }
        }
    }

    /// At teleporter `from`: get its object selected, check its menu and the fee, ask for the ride.
    fn board(&mut self, w: &World, from: u32, to: u32, fee: u64, now: Instant) -> TripStep {
        let Some(t) = teleporter(from) else { return self.fail(format!("teleporter {from} is not in the table")) };
        let name = t.label();
        let since = *self.standing.get_or_insert(now);
        let far = |p: &Pos| w.me.pos.dist(p).is_none_or(|d| d > teleporter_reach());
        let here = w.me.pos;
        let Some((gid, at)) = Self::object(w, from) else {
            // The stand-still move's receipt put it elsewhere: the position it went by was stale (a
            // teleport its walk was not told of). Stopped there, the rest planned anew from there.
            if self.probe.is_some_and(|p| here.dist(&p).is_none_or(|d| d > teleporter_reach())) {
                self.probe = None;
                self.phase = Phase::Replan { why: format!("not by {name} after all") };
                return if w.me_segment.is_some() { TripStep::Send(cmd::move_to(0, here)) } else { TripStep::Wait };
            }
            if far(&t.pos) && !self.walked_up {
                self.walk_ups += 1;
                if self.walk_ups > WALK_UPS {
                    return self.fail(format!("cannot get near {name}"));
                }
                return self.walk_to(&here, t.pos, from, name);
            }
            if now.duration_since(since) >= SELECT_WAIT {
                // At it by its own reckoning and nothing there: a stand-still move, once, so the
                // receipt says where it stands.
                if !self.probed && !far(&t.pos) {
                    self.probed = true;
                    self.probe = Some(here);
                    self.standing = Some(now);
                    self.notes.push(format!("travel: {name} not in view where it should stand; a stand-still move to learn where it is"));
                    return TripStep::Send(cmd::move_to(0, here));
                }
                return self.fail(format!("{name} is not in view"));
            }
            return TripStep::Wait;
        };
        // In view but beyond the server's reach (set down far from it): a part walk to it first.
        if here.dist(&at).is_none_or(|d| d > server_reach(t)) {
            self.walk_ups += 1;
            if self.walk_ups > WALK_UPS {
                return self.fail(format!("cannot get near {name}"));
            }
            return self.walk_to(&here, at, from, name);
        }
        // A walk up that stopped short of the reach (a dock or a ship the ground does not reach) but
        // within the server's own (300 of a guide, height counted; 800 of a statue): the select goes
        // from here. Farther, the kept selection walks up again, a few times at most.
        let within_server = here.dist(&at).is_some_and(|d| d.hypot(here.y - at.y) <= server_reach(t));
        if self.walked_up && far(&at) && w.target != Some(gid) && within_server {
            if now.duration_since(since) >= SELECT_WAIT {
                return self.fail(format!("{name} was not selected in {} s from where the walk up to it stopped", SELECT_WAIT.as_secs()));
            }
            if self.short_select.is_none_or(|s| now.duration_since(s) >= SELECT_GAP) {
                self.short_select = Some(now);
                return TripStep::Send(cmd::select(gid));
            }
            return TripStep::Wait;
        }
        match self.selecting.step(w, gid, at, &name, &mut self.notes, now) {
            Some(walk @ TripStep::Walk { .. }) => {
                self.walk_ups += 1;
                if self.walk_ups > WALK_UPS {
                    return self.fail(format!("cannot get near {name}"));
                }
                self.standing = None;
                walk
            }
            Some(other) => {
                if now.duration_since(since) >= SELECT_WAIT {
                    return self.fail(format!("{name} was not selected in {} s", SELECT_WAIT.as_secs()));
                }
                other
            }
            None => {
                if w.target_caps & 0x80 == 0 {
                    return self.fail(format!("{name} offers no teleport (capabilities {:#x})", w.target_caps));
                }
                // The fortress tax on top, the fraction dropped.
                let total = fee + fee * w.target_tax as u64 / 100;
                if w.me.gold < total {
                    return self.fail(format!("not enough gold for {name}: {total} needed ({fee} and {}% tax), {} carried", w.target_tax, w.me.gold));
                }
                // Still walking (the walk up not yet stopped): asked only once it stands.
                if w.me_segment.is_some() {
                    return TripStep::Wait;
                }
                self.phase = Phase::Asked { from, to, gid, at: now, resets: w.combat.resets };
                self.message = format!("travel to {}: asked {name} for the ride to {} ({total} gold)", self.label, label_of(to));
                TripStep::Send(gate(gid, to))
            }
        }
    }

    /// One line on what it is doing.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Where it leads, and that place's name.
    pub fn destination(&self) -> (Pos, &str) {
        (self.dest, &self.label)
    }

    /// Lines for the bot's log, so far.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }
}

/// 0x7495 portal request, type 2: [u32 teleporter gid][u8 2][u32 destination teleport id].
pub fn gate(gid: u32, destination: u32) -> Frame {
    let mut p = gid.to_le_bytes().to_vec();
    p.push(2);
    p.extend_from_slice(&destination.to_le_bytes());
    (0x7495, p)
}
