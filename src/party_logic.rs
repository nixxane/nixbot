//! Getting into the right party: joining the main's through the matching board or its invitation, or
//! leading one, listing it and accepting applicants; leaving a wrong one.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use crate::{
    cmd::Frame,
    party::{self, Applications, Listing, PartySettings},
    refs::RefView,
    world::{Kind, World},
};

/// Highest level a party listing may ask for. The game server accepts up to 100 (it refused anything above 90 before).
pub const PARTY_LEVEL_MAX: u8 = 100;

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
/// Backoff after a `0xB6FF` listing refusal: doubles from 60 s up to 10 min (60, 120, 240, 480, 600 s).
pub const REGISTER_REFUSAL_FIRST: Duration = Duration::from_secs(60);
pub const REGISTER_REFUSAL_MAX: Duration = Duration::from_secs(600);
/// 0xB6FF refusal code when the server already holds a live listing for this party.
pub const REFUSAL_ALREADY_LISTED: u16 = 0x24;
/// How long a completed board scan for our own listing counts as recent.
pub const ADOPT_BOARD_FRESH: Duration = BOARD_REST;
/// An accepted invitation with no party after this: the board again (writer's choice in 3-10 s; the
/// join answer comes within a second or two, five leaves room for a slow link).
pub const INVITE_WAIT: Duration = Duration::from_secs(5);
/// Between two answers (writer's choice in 1-2 s: a person clicking question boxes).
pub const ANSWER_GAP: Duration = Duration::from_millis(1500);
/// An invitation reaches this far (own; the server's limit is 600, party/register.go playerHitRange).
pub const INVITE_REACH: f32 = 500.0;
/// Between two invitations (own): one question box at a time.
pub const INVITE_GAP: Duration = Duration::from_secs(5);
/// The same player is not asked again before this (own): they may have said no.
pub const INVITE_AGAIN: Duration = Duration::from_secs(60);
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

/// Scanning the board after `0x24` (already listed) to adopt our live listing id.
struct AdoptScan {
    asked: Option<(u8, Instant)>,
    next: u8,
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
    /// The last answer of any kind (consent or application), and recent answered application sequences (`Matching::request_seq`).
    answered_at: Option<Instant>,
    answered_seqs: VecDeque<u32>,
    /// The invitation consented to (`Social::invitation_seq`) and until when its party is waited for.
    invitation_seq: u32,
    invite_until: Option<Instant>,
    /// Players asked into the party, and when.
    invited: Vec<(String, Instant)>,
    /// The last listing attempt sent.
    registered_at: Option<Instant>,
    /// What our listing says (purpose, levels, title), as last sent: a leveling group's range moves
    /// with its members, and a listing left at its first range turns leveled members away.
    listed: Option<(u8, u8, u8, String)>,
    listed_options: Option<u8>,
    /// `0xB6FF` listing refusals seen (`Matching::register_refusal_seq`), consecutive failures, and backoff.
    refusal_seq: u32,
    register_fails: u32,
    register_retry_at: Option<Instant>,
    refusal_note: Option<String>,
    /// Active board scan after `0x24` and timestamps for recent board fetches / scans.
    adopt_scan: Option<AdoptScan>,
    adopt_scanned_at: Option<Instant>,
    board_seen_seq: u32,
    board_seen_at: Option<Instant>,
    known_own: Option<u32>,
    /// The application result (`Matching::result`) when our last application went out, while its
    /// answer is awaited: a change to "joined" is a join.
    result_before: Option<Option<(u8, u8)>>,
}

impl Membership {
    /// The applications start afresh (a new main, or a new plan).
    pub fn start_over(&mut self) {
        self.fresh_board();
        self.invite_until = None;
        self.register_fails = 0;
        self.register_retry_at = None;
        self.refusal_note = None;
        self.adopt_scan = None;
        self.adopt_scanned_at = None;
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
        if !set.auto_recruit && !set.auto_accept && !set.invite {
            self.stay();
            if named.is_some() {
                *message = "named as the main, but neither listing, accepting nor inviting is on: nothing to do".into();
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
                    // Rest before re-reading the board (a full seat may open or the leader may widen the range).
                    self.board.next = 1;
                    self.board.blocked = Some(l.id);
                    self.board.rest_until = Some(now + BOARD_REST);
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
            let still_blocked = m.rows.iter().find(|l| l.id == id).is_some_and(|l| Self::in_the_way(v, l).is_some());
            if !still_blocked {
                // A level gained or the listing deleted opens it at once: a page first, for its present number.
                self.board.blocked = None;
                self.board.rest_until = None;
            }
        }
        if let Some(until) = self.board.rest_until {
            if now < until {
                return None;
            }
            self.board.rest_until = None;
            self.board.blocked = None;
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

    /// The invitation to send now: a player named in the settings, alive, near and not yet a member.
    fn invite(&mut self, v: &View, in_party: bool, options: u8) -> Option<(String, Frame)> {
        let (w, now) = (v.w, v.now);
        self.invited.retain(|(_, t)| now.saturating_duration_since(*t) < INVITE_AGAIN);
        if w.me.dead || w.me.level < LIST_LEVEL || self.invited.iter().any(|(_, t)| now.saturating_duration_since(*t) < INVITE_GAP) {
            return None;
        }
        let me = w.me.name.as_str();
        let (name, gid) = v.set.invite_names.iter().find_map(|n| {
            if same(n, me) || self.invited.iter().any(|(i, _)| same(i, n)) || w.social.members.iter().any(|m| same(&m.name, n)) {
                return None;
            }
            w.ents
                .iter()
                .find(|(_, e)| e.kind == Kind::Player && !e.dead && e.name.as_deref().is_some_and(|x| same(x, n)) && e.pos.dist(&w.me.pos).is_some_and(|d| d <= INVITE_REACH))
                .map(|(gid, e)| (e.name.as_deref().unwrap_or_default().to_string(), *gid))
        })?;
        self.invited.push((name.clone(), now));
        let f = if in_party { party::invite_join(gid) } else { party::invite_form(gid, options) };
        Some((name, f))
    }

    fn lead(&mut self, v: &View, message: &mut String) -> Option<Frame> {
        let (w, set, now) = (v.w, v.set, v.now);
        let s = &w.social;
        let me = w.me.name.as_str();
        let in_party = s.members.iter().any(|m| !same(&m.name, me));
        let i_lead = s.leader != 0 && (s.self_id == Some(s.leader) || s.members.iter().any(|m| m.id == s.leader && same(&m.name, me)));
        if in_party {
            if (set.auto_recruit || set.invite) && s.leader != 0 && !i_lead {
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
        if w.matching.requests.is_empty() && w.matching.request.is_none() {
            self.answered_seqs.clear();
        }
        let next_app: Option<(u32, &party::Application)> = w
            .matching
            .requests
            .iter()
            .find(|(seq, _)| !self.answered_seqs.contains(seq))
            .map(|(seq, app)| (*seq, app))
            .or_else(|| {
                w.matching
                    .request
                    .as_ref()
                    .filter(|_| !self.answered_seqs.contains(&w.matching.request_seq))
                    .map(|app| (w.matching.request_seq, app))
            });
        let record_answer = |seqs: &mut VecDeque<u32>, seq: u32| {
            if !seqs.contains(&seq) {
                seqs.push_back(seq);
                while seqs.len() > 64 {
                    seqs.pop_front();
                }
            }
        };
        if let Some((app_seq, app)) = next_app {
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
                    record_answer(&mut self.answered_seqs, app_seq);
                    self.answered_at = Some(now);
                    *message = format!("no reply to {}'s application (expired)", app.name);
                    return Some(party::answer(app.a, app.b, 2));
                }
                waiting = true;
            } else if !listed {
                // Decline unlisted players right away so the server's pending request slot clears for listed players.
                if may_answer(self.answered_at, now) {
                    record_answer(&mut self.answered_seqs, app_seq);
                    self.answered_at = Some(now);
                    *message = format!("declining {} (not on the accept list)", app.name);
                    return Some(party::answer(app.a, app.b, 0));
                }
                waiting = true;
            } else {
                if may_answer(self.answered_at, now) {
                    record_answer(&mut self.answered_seqs, app_seq);
                    self.answered_at = Some(now);
                    *message = format!("accepting {} into the party", app.name);
                    return Some(party::answer(app.a, app.b, 1));
                }
                waiting = true;
            }
        }

        // The players named, as they come near.
        if set.invite && !waiting && may_lead && room {
            if let Some((name, f)) = self.invite(v, in_party, options) {
                *message = format!("inviting {name} into the party");
                return Some(f);
            }
        }

        if !set.auto_recruit {
            notes.push(if set.auto_accept { "accepting applications; listing is off".into() } else { "leading; inviting by name".into() });
            *message = notes.join("; ");
            return None;
        }
        if w.matching.board_seq != self.board_seen_seq {
            self.board_seen_seq = w.matching.board_seq;
            self.board_seen_at = Some(now);
        }
        let own = w.matching.own.or_else(|| (!me.is_empty() && may_lead).then(|| w.matching.rows.iter().find(|l| same(&l.leader, me)).map(|l| l.id)).flatten());
        if let Some(id) = own {
            self.adopt_scan = None;
            self.adopt_scanned_at = None;
            self.refusal_seq = w.matching.register_refusal_seq;
            self.register_fails = 0;
            self.register_retry_at = None;
            self.refusal_note = None;
            if self.known_own != Some(id) {
                self.known_own = Some(id);
                if let Some(row) = w.matching.rows.iter().find(|l| l.id == id) {
                    self.listed = Some((row.purpose, row.min, row.max, row.title.clone()));
                    self.listed_options = Some(row.kind);
                }
            }
            let want = (set.purpose, set.min, set.max, set.title.clone());
            let valid = set.min >= 1 && set.max <= PARTY_LEVEL_MAX && set.min <= set.max && (1..=50).contains(&set.title.encode_utf16().count());
            let waited = self.registered_at.is_none_or(|t| now.saturating_duration_since(t) >= REGISTER_GAP);
            if valid && waited && self.listed.as_ref().is_some_and(|l| *l != want) {
                self.registered_at = Some(now);
                notes.push(format!("updating the listing to levels {}-{}", set.min, set.max));
                *message = notes.join("; ");
                self.listed = Some(want);
                self.listed_options = Some(options);
                return Some(party::modify(id, options, set.purpose, set.min, set.max, &set.title));
            }
            notes.push(format!("listed ({id})"));
            *message = notes.join("; ");
            return None;
        }
        self.known_own = None;
        if w.matching.register_refusal_seq != self.refusal_seq {
            self.refusal_seq = w.matching.register_refusal_seq;
            if let Some(code) = w.matching.register_refusal {
                self.register_fails = self.register_fails.saturating_add(1);
                let wait = REGISTER_REFUSAL_FIRST.saturating_mul(1u32 << (self.register_fails - 1).min(16)).min(REGISTER_REFUSAL_MAX);
                self.register_retry_at = Some(now + wait);
                self.refusal_note = Some(format!("listing refused (code {code:#04x}); trying again in {} s", wait.as_secs()));
                if code == REFUSAL_ALREADY_LISTED {
                    let fetched_recently = self.adopt_scanned_at.is_some_and(|t| now.saturating_duration_since(t) < ADOPT_BOARD_FRESH)
                        || (self.board_seen_at.is_some_and(|t| now.saturating_duration_since(t) < ADOPT_BOARD_FRESH)
                            && w.matching.pages > 0
                            && w.matching.page >= w.matching.pages);
                    if !fetched_recently {
                        self.adopt_scan = Some(AdoptScan { asked: None, next: 1 });
                    }
                }
            }
        }
        let want_listed = (set.purpose, set.min, set.max, set.title.as_str());
        let settings_changed = self.listed.as_ref().is_some_and(|(p, lo, hi, t)| (*p, *lo, *hi, t.as_str()) != want_listed)
            || self.listed_options.is_some_and(|o| o != options);
        if self.register_retry_at.is_some() && settings_changed {
            self.register_fails = 0;
            self.register_retry_at = None;
            self.refusal_note = None;
            self.registered_at = None;
            self.adopt_scan = None;
        }
        if !waiting && may_lead && room {
            if let Some(mut scan) = self.adopt_scan.take() {
                if let Some((n, at)) = scan.asked {
                    if now.saturating_duration_since(at) < PAGE_GAP {
                        self.adopt_scan = Some(scan);
                        return None;
                    }
                    scan.asked = None;
                    if n < w.matching.pages {
                        scan.next = n + 1;
                    } else {
                        self.adopt_scanned_at = Some(now);
                        scan.next = 0;
                    }
                }
                if scan.next >= 1 {
                    let page = scan.next;
                    scan.asked = Some((page, now));
                    self.adopt_scan = Some(scan);
                    notes.push("listing refused (code 0x24); checking the party board for our existing listing".into());
                    *message = notes.join("; ");
                    return Some(party::page(page));
                }
            }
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
        } else if set.min < 1 || set.max > PARTY_LEVEL_MAX || set.min > set.max {
            Some(format!("levels {}-{} are not valid", set.min, set.max))
        } else if options > 7 {
            Some(format!("options {options} are not valid"))
        } else if !purpose_fits(job, set.purpose) {
            Some(format!("purpose {} does not fit the job ({})", set.purpose, ["none", "trader", "thief", "hunter"][job as usize]))
        } else if self.register_retry_at.is_some_and(|t| now < t) {
            if let Some(note) = &self.refusal_note {
                notes.push(note.clone());
                *message = notes.join("; ");
            }
            return None;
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
        self.register_retry_at = None;
        self.refusal_note = None;
        self.listed = Some((set.purpose, set.min, set.max, set.title.clone()));
        self.listed_options = Some(options);
        notes.push(format!("listing the party \"{}\"", set.title));
        *message = notes.join("; ");
        Some(party::register(options, set.purpose, set.min, set.max, &set.title))
    }
}
