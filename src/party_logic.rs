//! Getting into the right party: joining the main's through the matching board or its invitation, or
//! leading one, listing it and accepting applicants; leaving a wrong one.

use std::time::{Duration, Instant};

use crate::{
    cmd::Frame,
    party::{self, Applications, Listing, PartySettings},
    refs::RefView,
    world::{Kind, World},
};

/// A party wrong without a break for this long is left (writer's choice in 8-15 s: member list and
/// leader come in several packets and change during a reconnect; a leader back within a few seconds
/// keeps the members).
pub const WRONG_FOR: Duration = Duration::from_secs(10);
/// Requests to leave are this far apart (own).
pub const LEAVE_GAP: Duration = Duration::from_secs(10);
/// Between two pages of the board (own): the answer's time.
pub const PAGE_GAP: Duration = Duration::from_millis(2500);
/// After the last page with no listing (own).
pub const BOARD_REST: Duration = Duration::from_secs(20);
/// Between two applications (own).
pub const APPLY_GAP: Duration = Duration::from_secs(20);
/// Between two listing attempts (own).
pub const REGISTER_GAP: Duration = Duration::from_secs(30);
/// An accepted invitation with no party after this: the board again (writer's choice in 3-10 s; the
/// join answer comes within a second or two, five leaves room for a slow link).
pub const INVITE_WAIT: Duration = Duration::from_secs(5);
/// Between two answers (writer's choice in 1-2 s: a person clicking question boxes).
pub const ANSWER_GAP: Duration = Duration::from_millis(1500);
/// The lowest level that may list a party without leading one already.
const LIST_LEVEL: u32 = 5;

/// How many members a party with these options holds.
pub fn seats(options: u8) -> usize {
    if options & 1 != 0 {
        8
    } else {
        4
    }
}

/// The main whose party the settings say to join.
pub fn main_to_join(set: &PartySettings) -> Option<&str> {
    let name = set.main_name.trim();
    (set.join_main && !name.is_empty()).then_some(name)
}

/// An answer was sent at `last`; another may be sent now.
pub fn may_answer(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= ANSWER_GAP)
}

/// What a party step looks at.
pub struct View<'a> {
    pub w: &'a World,
    pub refs: &'a RefView,
    pub set: &'a PartySettings,
    pub now: Instant,
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The job the suit in equipment slot 8 gives: 1 to 3, or 0 for none.
fn job(v: &View) -> u32 {
    let Some(slot) = v.w.bag.get(&8) else { return 0 };
    let Some(item) = v.refs.item(slot.ref_id) else { return 0 };
    let tf = item.type_flags;
    if tf & 0x7FE != 0x3AC {
        return 0;
    }
    let j = tf >> 11;
    if (1..=3).contains(&j) {
        j
    } else {
        0
    }
}

fn purpose_fits(job: u32, purpose: u8) -> bool {
    match job {
        1 | 3 => purpose == 2,
        2 => purpose == 3,
        _ => purpose <= 1,
    }
}

/// Reading the board for the main's listing.
#[derive(Default)]
struct Board {
    /// The page asked for, and when.
    asked: Option<(u8, Instant)>,
    /// The page to ask next; 0: a fresh start (page 1, at once, and the state line says so).
    next: u8,
    rest_until: Option<Instant>,
    /// The listing last read stands in the way (full, or our level outside it).
    blocked: Option<u32>,
}

/// Where joining and leading stand.
#[derive(Default)]
pub struct Membership {
    /// The party has been wrong without a break since.
    wrong_since: Option<Instant>,
    left_at: Option<Instant>,
    board: Board,
    applied_at: Option<Instant>,
    /// In the main's party at the last step.
    in_main: bool,
    /// The last answer of any kind (consent or application), and the application answered.
    answered_at: Option<Instant>,
    answered: Option<(u32, u32)>,
    /// The invitation consented to (`Social::invitation_seq`) and until when its party is waited for.
    invitation_seq: u32,
    invite_until: Option<Instant>,
    /// The last listing attempt sent.
    registered_at: Option<Instant>,
    /// What our listing says (purpose, levels, title), as last sent: a leveling group's range moves
    /// with its members, and a listing left at its first range turns leveled members away.
    listed: Option<(u8, u8, u8, String)>,
    /// The application result (`Matching::result`) when our last application went out, while its
    /// answer is awaited: a change to "joined" is a join.
    result_before: Option<Option<(u8, u8)>>,
}

impl Membership {
    /// The applications start afresh (a new main, or a new plan).
    pub fn start_over(&mut self) {
        self.fresh_board();
        self.invite_until = None;
    }

    /// The board is read anew from the first page, at once; earlier applications hold nothing back.
    fn fresh_board(&mut self) {
        self.board = Board::default();
        self.applied_at = None;
    }

    /// The party the character is in (or none) is right.
    pub fn stay(&mut self) {
        self.wrong_since = None;
    }

    /// The party is to be left: the command, once it has been wrong long enough and no other was sent
    /// lately.
    pub fn leave(&mut self, now: Instant) -> Option<Frame> {
        let since = *self.wrong_since.get_or_insert(now);
        if now.saturating_duration_since(since) < WRONG_FOR {
            return None;
        }
        if self.left_at.is_some_and(|t| now.saturating_duration_since(t) < LEAVE_GAP) {
            return None;
        }
        self.left_at = Some(now);
        // After leaving, the main is looked for on a newly read board.
        self.fresh_board();
        Some(party::leave())
    }

    /// One command or none; `message` says where it stands. Applications to a main go through
    /// `applications`; a party led without the experience share it must have is left
    /// (`party::lacks_exp_share`).
    pub fn step(&mut self, v: &View, applications: &mut Applications, message: &mut String) -> Option<Frame> {
        let set = v.set;
        let me = v.w.me.name.as_str();
        let named = main_to_join(set);
        let joining = named.filter(|m| !same(m, me));
        if let Some(main) = joining {
            return self.join(v, main, applications, message);
        }
        if !set.auto_recruit && !set.auto_accept {
            self.stay();
            if named.is_some() {
                *message = "named as the main, but neither listing nor accepting is on: nothing to do".into();
            } else {
                message.clear();
            }
            return None;
        }
        self.lead(v, message)
    }

    // ───────────────────────────── joining ─────────────────────────────

    fn join(&mut self, v: &View, main: &str, applications: &mut Applications, message: &mut String) -> Option<Frame> {
        let (w, now) = (v.w, v.now);
        let s = &w.social;
        let me = w.me.name.as_str();
        let in_party = s.members.iter().any(|m| !same(&m.name, me));
        if in_party {
            let main_in = s.members.iter().any(|m| same(&m.name, main));
            let leader = if s.leader == 0 {
                None
            } else if s.self_id == Some(s.leader) {
                Some(me.to_string())
            } else {
                s.members.iter().find(|m| m.id == s.leader).map(|m| m.name.clone())
            };
            let other_leads = leader.as_deref().filter(|l| !same(l, main));
            if let Some(l) = other_leads {
                *message = format!("in a party led by {l}, not {main}'s; leaving it");
                self.in_main = false;
                return self.leave(now);
            }
            if !main_in {
                *message = format!("in a party without {main}; leaving it");
                self.in_main = false;
                return self.leave(now);
            }
            self.stay();
            self.in_main = true;
            self.invite_until = None;
            applications.joined();
            *message = format!("in {main}'s party");
            return None;
        }
        self.stay();
        if self.in_main {
            // The main's party is over: look for it anew at once.
            self.in_main = false;
            self.fresh_board();
        }
        // An invitation from the main, once for each the server sent, before the board.
        if let Some((_, inviter)) = s.invitation {
            let from_main = w.ents.get(&inviter).is_some_and(|e| e.kind == Kind::Player && e.name.as_deref().is_some_and(|n| same(n, main)));
            let res_open = w.me.dead && s.resurrection.is_some();
            if from_main && s.invitation_seq != self.invitation_seq && !res_open && may_answer(self.answered_at, now) {
                self.invitation_seq = s.invitation_seq;
                self.answered_at = Some(now);
                self.invite_until = Some(now + INVITE_WAIT);
                *message = format!("accepting {main}'s invitation");
                return Some(party::consent());
            }
        }
        if let Some(until) = self.invite_until {
            if now < until {
                *message = format!("accepted {main}'s invitation; waiting for the party");
                return None;
            }
            // No party came of it: the board again, from the first page.
            self.invite_until = None;
            self.fresh_board();
        }
        // Our application accepted (0xB5BF [1][1]): a join, though the party itself may come later.
        if let Some(before) = self.result_before {
            if w.matching.result != before {
                self.result_before = None;
                if w.matching.result == Some((1, 1)) {
                    applications.joined();
                    *message = format!("{main} accepted the application; joining the party");
                }
            }
        }
        if let Some(at) = self.applied_at {
            if now.saturating_duration_since(at) < APPLY_GAP {
                // The line set when it went out stands.
                return None;
            }
        }
        if !applications.open(main, message, now) {
            return None;
        }
        self.board_step(v, main, applications, message)
    }

    /// Why this listing is not applied to, if it is not.
    fn in_the_way(v: &View, l: &Listing) -> Option<String> {
        if l.members as usize >= seats(l.kind) {
            return Some(format!("{}'s party is full ({}/{})", l.leader, l.members, seats(l.kind)));
        }
        let level = v.w.me.level;
        if level != 0 && !(l.min as u32..=l.max as u32).contains(&level) {
            return Some(format!("{}'s listing is for levels {}-{}; this character is {level}", l.leader, l.min, l.max));
        }
        None
    }

    fn board_step(&mut self, v: &View, main: &str, applications: &mut Applications, message: &mut String) -> Option<Frame> {
        let (w, now) = (v.w, v.now);
        let m = &w.matching;
        // The line changes only when something new is known (found, full, level, applied, rested):
        // asking pages, again after a rest or an application, leaves it as it stands.
        if let Some((n, at)) = self.board.asked {
            if now.saturating_duration_since(at) < PAGE_GAP {
                return None;
            }
            self.board.asked = None;
            // What the board last showed.
            if let Some(l) = m.rows.iter().find(|l| same(&l.leader, main)) {
                if let Some(why) = Self::in_the_way(v, l) {
                    self.board.blocked = Some(l.id);
                    *message = format!("{why}; not applying");
                    return None;
                }
                // The next application reads the board again from the first page.
                self.board.next = 1;
                self.applied_at = Some(now);
                self.result_before = Some(w.matching.result);
                applications.one_sent();
                *message = format!("applied to {main}'s listing {}; waiting for the answer", l.id);
                return Some(party::join(l.id));
            }
            // The page asked for counts as read, answered or not.
            if n < m.pages {
                self.board.next = n + 1;
            } else {
                self.board.next = 1;
                self.board.rest_until = Some(now + BOARD_REST);
                *message = format!("{main} is not on the party board; is recruiting on for that account?");
                return None;
            }
        }
        if let Some(id) = self.board.blocked {
            match m.rows.iter().find(|l| l.id == id) {
                Some(l) => match Self::in_the_way(v, l) {
                    Some(why) => {
                        *message = format!("{why}; not applying");
                        return None;
                    }
                    // A level gained opens it: a page first, for its present number.
                    None => self.board.blocked = None,
                },
                None => self.board.blocked = None,
            }
        }
        if let Some(until) = self.board.rest_until {
            if now < until {
                return None;
            }
            self.board.rest_until = None;
        }
        let page = if self.board.next == 0 {
            *message = format!("looking for {main}'s listing on the party board");
            1
        } else {
            self.board.next
        };
        self.board.asked = Some((page, now));
        Some(party::page(page))
    }

    // ───────────────────────────── leading ─────────────────────────────

    fn lead(&mut self, v: &View, message: &mut String) -> Option<Frame> {
        let (w, set, now) = (v.w, v.set, v.now);
        let s = &w.social;
        let me = w.me.name.as_str();
        let in_party = s.members.iter().any(|m| !same(&m.name, me));
        let i_lead = s.leader != 0 && (s.self_id == Some(s.leader) || s.members.iter().any(|m| m.id == s.leader && same(&m.name, me)));
        if in_party {
            if set.auto_recruit && s.leader != 0 && !i_lead {
                let l = s.members.iter().find(|m| m.id == s.leader).map(|m| m.name.as_str()).unwrap_or("someone else");
                *message = format!("in a party led by {l} while listing; leaving it");
                return self.leave(now);
            }
            if i_lead {
                if let Some(why) = party::lacks_exp_share(w, set) {
                    *message = why.into();
                    return self.leave(now);
                }
            }
        }
        self.stay();
        let may_lead = i_lead || !in_party;
        let settings_options = (set.exp_share as u8) | ((set.item_share as u8) << 1);
        let (options, size) = if s.members.is_empty() { (settings_options, 1) } else { (s.options, s.members.len()) };
        let room = size < seats(options);
        let mut notes: Vec<String> = vec![];

        // Applications, whether or not our listing is known here.
        let mut waiting = false;
        if let Some(app) = &w.matching.request {
            if self.answered != Some((app.a, app.b)) {
                let expired = now >= app.expires;
                let listed = set.accept_names.is_empty() || set.accept_names.iter().any(|n| same(n, &app.name));
                if !may_lead {
                    notes.push(format!("an application from {} waits; not leading this party", app.name));
                    waiting = true;
                } else if !room {
                    notes.push(format!("an application from {} waits; the party is full", app.name));
                    waiting = true;
                } else if expired {
                    if may_answer(self.answered_at, now) {
                        self.answered = Some((app.a, app.b));
                        self.answered_at = Some(now);
                        *message = format!("no reply to {}'s application (expired)", app.name);
                        return Some(party::answer(app.a, app.b, 2));
                    }
                    waiting = true;
                } else if !listed {
                    // Left for the player; while it waits it holds a listing back, as any application does.
                    notes.push(format!("{} applied, not on the accept list; left for the player", app.name));
                    waiting = true;
                } else {
                    if may_answer(self.answered_at, now) {
                        self.answered = Some((app.a, app.b));
                        self.answered_at = Some(now);
                        *message = format!("accepting {} into the party", app.name);
                        return Some(party::answer(app.a, app.b, 1));
                    }
                    waiting = true;
                }
            }
        }

        if !set.auto_recruit {
            notes.push("accepting applications; listing is off".into());
            *message = notes.join("; ");
            return None;
        }
        if let Some(id) = w.matching.own {
            let want = (set.purpose, set.min, set.max, set.title.clone());
            let valid = set.min >= 1 && set.max <= 90 && set.min <= set.max && (1..=50).contains(&set.title.encode_utf16().count());
            let waited = self.registered_at.is_none_or(|t| now.saturating_duration_since(t) >= REGISTER_GAP);
            if valid && waited && self.listed.as_ref().is_some_and(|l| *l != want) {
                self.registered_at = Some(now);
                notes.push(format!("updating the listing to levels {}-{}", set.min, set.max));
                *message = notes.join("; ");
                self.listed = Some(want);
                return Some(party::modify(id, options, set.purpose, set.min, set.max, &set.title));
            }
            notes.push(format!("listed ({id})"));
            *message = notes.join("; ");
            return None;
        }
        let title_units = set.title.encode_utf16().count();
        let level = w.me.level;
        let job = job(v);
        let why = if waiting {
            Some("an application waits".to_string())
        } else if !may_lead {
            Some("not leading this party".to_string())
        } else if !room {
            Some("the party is full".to_string())
        } else if !i_lead && level < LIST_LEVEL {
            Some(format!("level {level} is under {LIST_LEVEL}"))
        } else if title_units == 0 {
            Some("the title is empty".to_string())
        } else if title_units > 50 {
            Some("the title is over 50 characters".to_string())
        } else if set.min < 1 || set.max > 90 || set.min > set.max {
            Some(format!("levels {}-{} are not valid", set.min, set.max))
        } else if options > 7 {
            Some(format!("options {options} are not valid"))
        } else if !purpose_fits(job, set.purpose) {
            Some(format!("purpose {} does not fit the job ({})", set.purpose, ["none", "trader", "thief", "hunter"][job as usize]))
        } else if self.registered_at.is_some_and(|t| now.saturating_duration_since(t) < REGISTER_GAP) {
            // Waiting for the answer: the line set when the listing went out stands.
            return None;
        } else {
            None
        };
        if let Some(why) = why {
            notes.push(format!("not listing: {why}"));
            *message = notes.join("; ");
            return None;
        }
        self.registered_at = Some(now);
        self.listed = Some((set.purpose, set.min, set.max, set.title.clone()));
        notes.push(format!("listing the party \"{}\"", set.title));
        *message = notes.join("; ");
        Some(party::register(options, set.purpose, set.min, set.max, &set.title))
    }
}
