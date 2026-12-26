//! Hunting: the bot's decisions on the world state.
//!
//! Every 200 ms: survive (revive, potions, emergency return scroll), buff, pick a target in the
//! profile's area, fight it with the profile's rotation (server-led run-up), walk back to the
//! center when idle.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::{
    cmd::{self, Frame},
    gear::{self, Swap},
    loot::Looter,
    nav::Product,
    mall::{Buyer, TownReverse},
    combat::{self, Buffs, CombatState, Fight},
    party::Party,
    potions::{self, PotionState},
    raise::Order,
    travel::{Journey, TripStep},
    trips::{self, ScrollTrip, TripCause, TripState},
    town::{self, Ctx, ItemRules},
    town_return::{TripReason, TripReasons},
    town_round::{Round, VisitEnd},
    walk::{Follower, Step, Walk},
    profile::Profile,
    refs::RefView,
    support, support_pick,
    wire::Pos,
    world::{cooldown_key, Entity, Kind, World},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Hunting,
    /// Waiting to arrive in town; `revived` = by a town revive (then walk back to the spot).
    Recalling { since: Instant, resets: u32, revived: bool },
    /// The town round.
    Town,
    /// A reverse return scroll on its way back to the spot.
    Reversing { since: Instant, resets: u32 },
    /// End of a round in town with no reverse scroll: one from the Item Mall first.
    MallReverse { since: Instant },
    Parked(String),
}

pub struct Bot {
    pub profile: Profile,
    pub center: Pos,
    pub mode: Mode,
    /// Set when the bot cannot keep the character safe: the session leaves the world.
    pub leave: Option<String>,
    pub target: Option<u32>,
    pub events: Vec<String>,
    /// The last SoX pickups, oldest first, for the alert (snapshot `bot.sox`).
    pub sox_items: Vec<crate::alerts::SoxItem>,
    pub(crate) move_id: u32,
    pub(crate) combat: CombatState,
    pub(crate) potions: PotionState,
    pub(crate) selected: Option<u32>,
    pub(crate) last_press: Option<Instant>,
    pub(crate) busy_until: Option<Instant>,
    /// The press `busy_until` waits on: when, and its target (0: none).
    pub(crate) pressed: Option<(Instant, u32)>,
    /// The last press: when, skill, target (0: none).
    pub(crate) last_skill: Option<(Instant, u32, u32)>,
    pub(crate) last_buff: Option<Instant>,
    pub(crate) item_sent: Option<Instant>,
    pub(crate) dead_since: Option<Instant>,
    pub(crate) revive_sent: Option<Instant>,
    /// This death's resurrection scroll use (when sent), why it is not used (the trap breaker, a
    /// refusal, no revival in time), and whether that was said.
    pub(crate) res_scroll: Option<Instant>,
    pub(crate) res_scroll_skip: Option<String>,
    pub(crate) res_scroll_noted: bool,
    /// The last revive request (kept while alive): a server "dead" answer soon after one is lag.
    pub(crate) last_revive: Option<Instant>,
    /// The last item reply read as "dead" (0x89), so each is acted on once.
    pub(crate) dead_reply: Option<Instant>,
    /// A move the server refused as "characterDead", not yet acted on.
    pub(crate) dead_move: Option<Instant>,
    /// The last tick the character was dead: a late "dead" answer after a party resurrection is no new death.
    pub(crate) last_dead: Option<Instant>,
    /// Killed while parked without potions, or on a return scroll trip for them: the town revive
    /// (no resurrection scroll, no party resurrection, no party wait), then the round. Kept until alive.
    pub(crate) supply_revive: bool,
    /// The park is for want of potions (park_supply): a death there takes the town revive.
    pub(crate) supply_parked: bool,
    /// World.ground_drops already reported.
    pub(crate) drops_seen: u32,
    /// Where the character last died (the regular way back reverses there when it is near the spot).
    pub(crate) death_at: Option<Pos>,
    /// The trap breaker (way_back): the death streak (a death within DEATH_CHAIN of the previous
    /// one +1, within REVERSE_DEATH of a reverse landing +2), the last reverse scroll (its choice,
    /// the death point it went to, when it landed), a death point a reverse there died at again
    /// within REVERSE_DEATH, and since when the character is alive inside the radius.
    pub(crate) death_streak: u32,
    pub(crate) last_reverse: Option<(u8, Option<Pos>, Option<Instant>)>,
    pub(crate) bad_death: Option<Pos>,
    pub(crate) inside_since: Option<Instant>,
    pub(crate) last_home: Option<Instant>,
    pub(crate) warned_no_potions: bool,
    /// A buff weapon cycle in progress, and the combat gear to wear again if one was cut short.
    pub(crate) swap: Option<Swap>,
    pub(crate) home_gear: Option<(u32, Option<u32>)>,
    pub(crate) swap_skip_until: Option<Instant>,
    /// The combat weapon (and off-hand) last seen fitting the attack rotation, and when the
    /// weapon guard last acted.
    pub(crate) combat_gear: Option<(u32, Option<u32>)>,
    pub(crate) guard_at: Option<Instant>,
    pub looter: Looter,
    /// A walk back to the hunting spot, and the route follower for short returns.
    pub walk: Option<Walk>,
    pub(crate) follower: Follower,
    pub(crate) round: Option<Round>,
    pub(crate) trip_reasons: TripReasons,
    pub(crate) trips: TripState,
    /// This town trip started with a death (deathReturn "death" reverses to the death point).
    pub(crate) revival_trip: bool,
    /// Test switch (--town-now): start one town trip as soon as the character is in the world.
    pub town_now: bool,
    /// Every HP/MP change and every command sent, newest last (for diagnosing deaths).
    pub trace: Vec<String>,
    pub(crate) last_vitals: (u32, u32),
    pub(crate) last_receipt: u32,
    pub(crate) started: Instant,
    /// Party play (party.rs): joining or leading, and resurrecting members.
    pub party: Party,
    pub(crate) party_note: String,
    pub(crate) caster_name: Option<String>,
    /// Party support (support.rs): the last note logged, and heal skills already reported as
    /// needing a weapon that is not worn.
    pub(crate) support_note: String,
    pub(crate) noted_once: std::collections::HashSet<String>,
    /// Party buffs: what was cast on whom and how it fared (support.rs).
    pub(crate) support_buffs: support::BuffBook,
    /// The party buff of the last press: (press time, member gid, buff key), so a refusal is read as theirs.
    pub(crate) party_buff_press: Option<(Instant, u32, u32)>,
    /// Zero-setup leveling's spots (leveling.rs) and when they were last checked.
    pub spots: crate::leveling::Spots,
    pub(crate) spot_check: Option<Instant>,
    /// Leveling's empty-spot clock (empty_spot): the last time something was hunted at the spot.
    pub(crate) spot_idle: Option<Instant>,
    /// At leveling's spot (note_spot: set on arriving, cleared on leaving), for the groups report,
    /// and the last move to another spot (groups.rs LEADER_WAIT).
    pub(crate) spot_here: bool,
    pub(crate) spot_moved: Option<Instant>,
    /// The registry claim (leveling.rs claim): last refreshed, and under which character.
    pub(crate) spot_claim: Option<Instant>,
    pub(crate) claim_name: Option<String>,
    /// Leveling parties (groups.rs): this character's place in the plan, the last report, the
    /// name reported under, the plan's generation, and the party settings it gives.
    pub group: Option<crate::groups::View>,
    pub(crate) group_report: Option<Instant>,
    pub(crate) group_name: Option<String>,
    pub(crate) group_plan: u64,
    pub(crate) party_set: Option<crate::party::PartySettings>,
    /// Leveling's build (training.rs): the request in flight (sent at, request, value before),
    /// requests set aside until, the last send, the skill catalogue, and the skills last put to use.
    pub(crate) train_pending: Option<(Instant, crate::training::Train, u32)>,
    pub(crate) train_block: HashMap<crate::training::Train, Instant>,
    pub(crate) stat_points: crate::stat_points::StatPoints,
    pub(crate) train_last: Option<Instant>,
    pub(crate) catalog: Option<(usize, crate::training::Catalog)>,
    pub(crate) skills_check: Option<Instant>,
    /// Leveling's gear: this round has its plan, the last check, the plan that last started a trip.
    pub(crate) gear_planned: bool,
    pub(crate) gear_check: Option<Instant>,
    pub(crate) gear_key: String,
    /// Auto-equip: pieces the game refused to equip this session (equip.rs PieceId).
    pub(crate) equip_bad: std::collections::HashSet<crate::equip::PieceId>,
    /// Gold storage: references the game refused onto an exchange table as untradeable (0x3A) this
    /// session; the town round stores them as with items off (town_round.rs `Round::tradeable`).
    pub(crate) trade_bad: std::collections::HashSet<u32>,
    /// Leveling's move to the next town, the towns moved away from
    /// this session, and failed moves (town, retry after).
    pub town_move: Option<TownMove>,
    pub(crate) moved_from: Vec<String>,
    pub(crate) move_failed: HashMap<String, Instant>,
    pub(crate) move_check: Option<Instant>,
    /// A leveling walk that gave up is tried again from this time.
    pub(crate) walk_retry: Option<Instant>,
    /// When a walk to the hunting spot that found no way last sent the character to town by return
    /// scroll to set out again (trips.rs walk_rescue): another such give-up soon after parks.
    pub(crate) walk_rescued: Option<Instant>,
    /// The scroll use awaiting its buff, tries, the next try, and the note last logged.
    pub(crate) speed_pending: Option<Instant>,
    pub(crate) speed_tries: u32,
    pub(crate) speed_next: Option<Instant>,
    pub(crate) speed_note: String,
    /// The pickup pet's summon: awaiting the pet (since), tries, the next try, the note logged.
    pub(crate) pet_pending: Option<Instant>,
    pub(crate) pet_tries: u32,
    pub(crate) pet_next: Option<Instant>,
    pub(crate) pet_note: String,
    /// The attack pet's orders (pet_attack.rs).
    pub(crate) pet_attack: crate::pet_attack::PetAttack,
    /// The walk under way leads into town for a round (begin_round).
    pub(crate) round_after_walk: bool,
    /// The walk under way is to the town square after a spot walk failed (tried once a failure).
    pub(crate) square_walk: bool,
    /// Where the character walked lately: the way back out of a town corner no planned way leaves.
    pub(crate) steps: crate::walk::Steps,
    /// Leveling's walks that failed from inside a town away from its square, the square's too
    /// (TOWN_STUCK_PARK); a walk that arrives at the spot starts the count again.
    pub(crate) town_stuck: u32,
    /// The confirmations counted (World.combat.return_points) when the appoint was sent.
    pub(crate) appoint_base: u32,
    /// The Item Mall buyer: a fresh silk budget per run.
    pub mall: Buyer,
    /// The wallet was logged once (the first catalogue).
    pub(crate) silk_logged: bool,
    /// Leveling's regular way back (leveling.regularFrom) as last logged.
    pub(crate) regular_noted: bool,
    /// The recall anchor: arrived at the hunting spot (its center, when), for a return scroll that
    /// makes it the recall point; the spots already tried this session.
    pub(crate) recall_arrival: Option<(Pos, Instant)>,
    pub(crate) recall_tried: Vec<(u16, i32, i32)>,
    /// The recall anchor's use-and-cancel under way (recall_mark, mark_tick), and the marks tried
    /// per spot that did not take.
    pub(crate) recall_marking: Option<RecallMark>,
    pub(crate) recall_cancels: HashMap<(u16, i32, i32), u32>,
    /// A carry group's carried member (carry_tick): said out of range, said fighting back, the
    /// last standoff move.
    pub(crate) carry_far: bool,
    pub(crate) carry_fight: bool,
    pub(crate) carry_move: Option<Instant>,
    /// The first decision has run (trips.rs at_start).
    pub(crate) begun: bool,
    /// The last resurrection cast (when, skill), to report a refusal.
    pub(crate) raise_cast: Option<(Instant, u32)>,
    /// The return scroll being used for a town trip.
    pub(crate) scroll: Option<ScrollTrip>,
    /// A trip with teleporters or ferries (travel.rs) to the spot.
    pub travel: Option<Journey>,
    /// Session stats (stats.rs) for the deck's Stats tab.
    pub stats: crate::stats::Counter,
    /// The character's log on disk (logfile.rs): events and the trace.
    pub log: Option<crate::logfile::LogFile>,
    /// Gold storage (exchange.rs): the deposit under way at the end of a town round, whether
    /// this round has looked at it, the deck's "Deposit gold now" (and whether its trip has
    /// started), the settings (re-read every 10 s, or pinned by a test).
    pub(crate) deposit: Option<crate::exchange::Deposit>,
    pub(crate) deposit_looked: bool,
    pub(crate) deposit_asked: bool,
    pub(crate) deposit_trip: bool,
    pub(crate) gold_set: Option<(Instant, crate::exchange::GoldSettings)>,
    pub(crate) gold_pinned: Option<crate::exchange::GoldSettings>,
    /// A depositor's pet loot held for the storage character that did not go across.
    pub(crate) held_for_keeper: Vec<(u8, u32, u32)>,
    /// The storage character's side: its exchanges, where it stands, its last step back there,
    /// and whether this session said it is the storage character.
    pub(crate) keeper: crate::exchange::Keeper,
    pub(crate) storage_point: Option<Pos>,
    pub(crate) storage_move: Option<Instant>,
    pub(crate) storage_noted: bool,
    /// Gold storage with items, the storage character: it said its bag is full; its warehouse
    /// trip and what it carried then; the settings last seen (a change retries a closed warehouse).
    pub(crate) keeper_full_noted: bool,
    pub(crate) keeper_round: Option<Round>,
    pub(crate) keeper_carried: Vec<(u8, u32, u32)>,
    pub(crate) keeper_seen: Option<(bool, u64)>,
    pub storage_mode: bool,
}

/// Other characters of this process on a spot (leveling.rs others), for Spots::spot_with; the
/// character's own leveling party (`mates`, groups.rs) is not counted.
pub(crate) fn crowd<'a>(w: &'a World, mates: &'a [String], now: Instant) -> impl Fn(&str) -> usize + 'a {
    move |k: &str| crate::leveling::others_except(k, &w.me.name, mates, now)
}

/// A session that ends (or a bot turned off and on) frees its spot in the registry and its place
/// in the leveling parties' plan.
impl Drop for Bot {
    fn drop(&mut self) {
        self.release_spot();
        if let Some(name) = self.group_name.take() {
            crate::groups::forget(&name);
        }
        if let Some(name) = self.caster_name.take() {
            crate::party::forget_caster(&name);
        }
    }
}

pub(crate) const CLASS_ROTATION: &[(&str, &str)] = &[("titan", "unique"), ("giantParty", "giant")];

pub(crate) fn class_of(e: &Entity) -> &'static str {
    match (e.rarity, e.aux) {
        (4, 1) => "giantParty",
        (_, 1) => "party",
        (1, _) => "champion",
        (3, _) => "unique",
        (4, _) => "giant",
        (5, _) => "titan",
        (6, _) => "elite",
        _ => "normal",
    }
}

/// A move to the next town: the round in the home town first (Recall), the teleport trip to the
/// new town's world statue (Travel), then that statue made the return point (Appoint).
#[derive(Debug, Clone, PartialEq)]
pub enum MovePhase {
    Recall,
    Travel,
    Appoint { since: Instant, selected: Option<Instant>, sent: Option<Instant>, tries: u32 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct TownMove {
    pub target: String,
    pub phase: MovePhase,
}

/// A round starting farther than this from the town's arrival point walks there first.
pub(crate) const ROUND_FROM: f32 = 900.0;
/// Within this of the return point's town, a trip to town walks instead of reading a scroll.
pub(crate) const WALK_INTO_TOWN: f32 = 6000.0;
/// Rounds of failed walks (the spot's, then the square's) inside a town away from its square
/// before the character parks there (Bot::town_stuck).
pub const TOWN_STUCK_PARK: u32 = 3;

/// rebirth.go: the statue must be within 800 (a teleport gate); a refusal sends no reply.
pub(crate) const APPOINT_RANGE: f32 = 750.0;
pub(crate) const APPOINT_ANSWER: Duration = Duration::from_secs(15);
/// How long the landing waits for the statue to come into view.
pub(crate) const APPOINT_FIND: Duration = Duration::from_secs(30);
pub(crate) const APPOINT_TRIES: u32 = 3;
pub(crate) const MOVE_RETRY: Duration = Duration::from_secs(600);

/// The recall anchor waits this long at a newly reached spot (the spot, town, move and gear checks
/// have all had their turn by then: a spot about to be left is not marked).
pub(crate) const RECALL_SETTLE: Duration = Duration::from_secs(10);
/// A group member's own waiting point: on a ring at this share of the hunt radius (anchor).
pub(crate) const ANCHOR_RING: f32 = 0.5;
/// The regular way back reverses to the recall point only within this many hunt radii of the
/// center (way_back); farther, it is the previous spot's.
pub(crate) const RECALL_NEAR: f32 = 1.5;
/// A death within this distance of the hunt center reverses to the death point (regular way back).
pub(crate) const DEATH_POINT_NEAR: f32 = 3500.0;
/// The trap breaker (way_back): a death within DEATH_CHAIN of the previous one adds 1 to the death
/// streak, one within REVERSE_DEATH of a reverse landing adds 2; from DEATH_STREAK_MAX on, no
/// reverse to the death point. TRAP_CLEAR alive inside the radius (or a new spot) clears it.
pub(crate) const DEATH_CHAIN: f32 = 600.0;
pub(crate) const REVERSE_DEATH: Duration = Duration::from_secs(60);
pub(crate) const DEATH_STREAK_MAX: u32 = 2;
pub(crate) const TRAP_CLEAR: Duration = Duration::from_secs(600);
/// A resurrection scroll that has not revived the character in this long: the town revive.
pub(crate) const RES_SCROLL_WAIT: Duration = Duration::from_secs(10);
/// The walk to the hunting spot ends once attacked within this many radii of the center.
pub(crate) const ATTACKED_NEAR: f32 = 1.5;
/// The mark's use-and-cancel: the cast's start (or a refusal) within MARK_ANSWER of the use, and
/// the cancel resent every MARK_CANCEL_RESEND while the cast still shows, for MARK_ANSWER.
pub(crate) const MARK_ANSWER: Duration = Duration::from_secs(10);
pub(crate) const MARK_CANCEL_RESEND: Duration = Duration::from_secs(2);
/// The recall anchor uses its scroll only with no attacker for this long and no monster it is
/// fighting within RECALL_CLEAR: marking while hit kills.
pub(crate) const RECALL_QUIET: Duration = Duration::from_secs(6);
pub(crate) const RECALL_CLEAR: f32 = 300.0;
/// A mark that did not take (no answer, refused) is tried again (after RECALL_SETTLE), at most
/// this many times per spot.
pub(crate) const RECALL_CANCELS: u32 = 3;

/// The recall anchor's use-and-cancel (recall_mark): the return scroll used (when, the resets
/// then, the slot, ref and quantity before), the spot, where it stood, and the cancel once sent
/// (first, last).
pub(crate) struct RecallMark {
    since: Instant,
    resets: u32,
    scroll: (u8, u32, u32),
    center: Pos,
    key: (u16, i32, i32),
    from: Pos,
    cancel: Option<(Instant, Instant)>,
}

pub(crate) fn is_return_scroll(tf: u32, params: &[i64; 4]) -> bool {
    tf & 0xFFFC == 0x09EC && params[1] != 0
}

impl Bot {
    pub fn new(profile: Profile, here: Pos) -> Self {
        let center = profile.center.unwrap_or(here);
        let mut bot = Self::with_center(profile, center);
        if bot.profile.center.is_none() {
            bot.event("no profile center: hunting around the entry point".into());
        }
        bot
    }

    pub(crate) fn with_center(profile: Profile, center: Pos) -> Self {
        Bot {
            profile,
            center,
            mode: Mode::Hunting,
            leave: None,
            target: None,
            events: vec![],
            sox_items: vec![],
            move_id: 0,
            combat: CombatState::default(),
            potions: PotionState::default(),
            selected: None,
            last_press: None,
            busy_until: None,
            pressed: None,
            last_skill: None,
            last_buff: None,
            item_sent: None,
            dead_since: None,
            revive_sent: None,
            res_scroll: None,
            res_scroll_skip: None,
            res_scroll_noted: false,
            last_revive: None,
            dead_reply: None,
            dead_move: None,
            last_dead: None,
            supply_revive: false,
            supply_parked: false,
            drops_seen: 0,
            death_at: None,
            death_streak: 0,
            last_reverse: None,
            bad_death: None,
            inside_since: None,
            party: Party::default(),
            party_note: String::new(),
            caster_name: None,
            support_note: String::new(),
            noted_once: Default::default(),
            support_buffs: Default::default(),
            party_buff_press: None,
            spots: Default::default(),
            spot_check: None,
            spot_idle: None,
            spot_here: false,
            spot_moved: None,
            spot_claim: None,
            claim_name: None,
            group: None,
            group_report: None,
            group_name: None,
            group_plan: 0,
            party_set: None,
            train_pending: None,
            train_block: HashMap::new(),
            stat_points: Default::default(),
            train_last: None,
            catalog: None,
            skills_check: None,
            gear_planned: false,
            gear_check: None,
            gear_key: String::new(),
            equip_bad: Default::default(),
            trade_bad: Default::default(),
            town_move: None,
            moved_from: vec![],
            move_failed: HashMap::new(),
            move_check: None,
            walk_retry: None,
            walk_rescued: None,
            speed_pending: None,
            speed_tries: 0,
            speed_next: None,
            speed_note: String::new(),
            pet_pending: None,
            pet_tries: 0,
            pet_next: None,
            pet_note: String::new(),
            pet_attack: Default::default(),
            round_after_walk: false,
            square_walk: false,
            steps: Default::default(),
            town_stuck: 0,
            appoint_base: 0,
            mall: Buyer::default(),
            silk_logged: false,
            regular_noted: false,
            recall_arrival: None,
            recall_tried: vec![],
            recall_marking: None,
            recall_cancels: HashMap::new(),
            carry_far: false,
            carry_fight: false,
            carry_move: None,
            begun: false,
            raise_cast: None,
            travel: None,
            scroll: None,
            stats: Default::default(),
            log: None,
            deposit: None,
            deposit_looked: false,
            deposit_asked: false,
            deposit_trip: false,
            gold_set: None,
            gold_pinned: None,
            held_for_keeper: vec![],
            keeper: Default::default(),
            storage_point: None,
            storage_move: None,
            storage_noted: false,
            keeper_full_noted: false,
            keeper_round: None,
            keeper_carried: vec![],
            keeper_seen: None,
            storage_mode: false,
            last_home: None,
            warned_no_potions: false,
            swap: None,
            home_gear: None,
            swap_skip_until: None,
            combat_gear: None,
            guard_at: None,
            looter: Looter::default(),
            walk: None,
            follower: Follower::default(),
            round: None,
            trip_reasons: TripReasons::default(),
            trips: TripState::default(),
            revival_trip: false,
            town_now: false,
            trace: vec![],
            last_vitals: (0, 0),
            last_receipt: 0,
            started: Instant::now(),
        }
    }

    /// The deck saved new settings: use them from now on (a new center moves the hunt there).
    /// A hunt center picked on the deck's map has no height: the ground there, read from the
    /// collision map once the character's window covers it, saved back to the profile.
    pub(crate) fn center_level(&mut self, w: &World, nav: Option<&Product>) {
        if self.profile.center_level || self.profile.center.is_none_or(|c| (c.region, c.x, c.z) != (self.center.region, self.center.x, self.center.z)) {
            return;
        }
        let Some(y) = nav.and_then(|n| n.surface_y(&self.center)) else { return };
        self.center.y = y;
        self.profile.center = Some(self.center);
        self.profile.center_level = true;
        let p = self.center;
        let saved = crate::profile_edit::edit(&w.me.name, &[("hunt.center".into(), serde_json::json!({ "regionId": p.region, "x": p.x, "y": p.y, "z": p.z }))]);
        self.event(format!("hunt center: ground height {y:.0} read from the map{}", saved.err().map(|e| format!("; not saved: {e:#}")).unwrap_or_default()));
    }

    pub fn reload(&mut self, profile: Profile) {
        if let Some(c) = profile.center {
            self.center = c;
        }
        self.profile = profile;
        self.event("settings reloaded from the deck".into());
    }

    /// Log a line the first time this key is seen (a skill's weapon note comes up every tick otherwise).
    pub(crate) fn event_once(&mut self, key: String, e: String) {
        if self.noted_once.insert(key) {
            self.event(e);
        }
    }

    /// Say once per skill when its required items are something the weapon cycle cannot wear.
    pub(crate) fn note_unswappable(&mut self, refs: &RefView, id: u32) {
        let Some(s) = refs.skill(id).filter(|s| gear::needs_other(s)) else { return };
        let line = format!("skill {id} {} needs items the weapon cycle cannot wear (armour, a shield or no weapon); it is cast with what is worn", s.name);
        self.event_once(format!("other-items:{id}"), line);
    }

    pub fn event(&mut self, e: String) {
        let t = self.started.elapsed().as_secs();
        if let Some(log) = self.log.as_mut() {
            log.line('E', &e);
        }
        self.events.push(format!("{t}s {e}"));
        if self.events.len() > 200 {
            self.events.remove(0);
        }
    }

    pub(crate) fn park(&mut self, why: &str) {
        self.event(format!("parked: {why}"));
        self.mode = Mode::Parked(why.to_string());
        self.target = None;
        self.release_spot();
        self.supply_parked = false;
    }

    /// Parked for want of potions with no way to town.
    pub(crate) fn park_supply(&mut self, why: &str) {
        self.park(why);
        self.supply_parked = true;
    }

    pub fn tick(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Vec<Frame> {
        // Counted while hunting in the world (town trips too), not while parked.
        let active = !matches!(self.mode, Mode::Parked(_)) && self.leave.is_none() && w.me.gid != 0 && !w.need_ready;
        self.stats.sample(w, active, self.looter.items, self.looter.sox, now);
        if w.me.gid != 0 && !w.me.dead {
            self.steps.note(&w.me.pos);
        }
        // Each Star/Moon/Sun piece picked up, by name.
        for (id, tier, plus) in std::mem::take(&mut self.looter.found) {
            let item = refs.item(id);
            let name = item.map(|i| i.name.to_string()).unwrap_or_else(|| format!("item {id}"));
            self.event(format!("loot: picked up {name} ({})", ["", "Star", "Moon", "Sun"][tier.min(3) as usize]));
            self.stats.found(tier);
            // town.rs required_level: the level of the slot whose type is the character level.
            let level = item.and_then(|i| (0..4).find(|k| i.fields.req_level_type[*k] == 1).map(|k| i.fields.required_level[k]));
            let icon = refs.icon(id).map(crate::alerts::icon_path);
            self.sox_items.push(crate::alerts::SoxItem { ref_id: id, name, plus, tier, level, icon });
            // The alert names the few picked between two polls; older ones are not needed.
            if self.sox_items.len() > 10 {
                self.sox_items.remove(0);
            }
        }
        if (w.me.hp, w.me.mp) != self.last_vitals {
            self.last_vitals = (w.me.hp, w.me.mp);
            let attackers = w.combat.attackers.iter().filter(|(g, t)| now.duration_since(**t) < Duration::from_secs(6) && w.ents.get(g).is_some_and(|e| !e.dead)).count();
            self.note(now, format!("hp {}/{} mp {}/{} · {attackers} attacking · item pending {}", w.me.hp, w.me.max_hp, w.me.mp, w.me.max_mp, self.item_sent.is_some()));
        }
        if let Some((id, ok, err)) = w.combat.move_receipt.clone() {
            if id != self.last_receipt {
                self.last_receipt = id;
                if !ok {
                    self.note(now, format!("move {id} refused: {err}"));
                    // The server holds this character dead though no death reached the bot.
                    if err == "characterDead" {
                        self.dead_move = Some(now);
                    }
                }
            }
        }
        self.refresh_buff_weapons(w, refs);
        let mut out = self.decide(w, refs, nav, now);
        if let Some(f) = self.pet_attack_tick(w, refs, now) {
            out.push(f);
        }
        for (op, p) in &out {
            let what = match op {
                0x0009 => "move",
                0x745A => "select",
                0x72CD if p.get(1) == Some(&1) => "attack",
                0x72CD if p.get(1) == Some(&4) => "skill",
                0x72CD if p.get(1) == Some(&2) => "pickup",
                0x75BD => "use item",
                0x769E => "pet command",
                0x706D => "item move",
                0x32DC => "revive",
                0x7588 => "party page",
                0x75BF => "party join",
                0x30FA => "party answer",
                0x704F => "party leave",
                0x72DD => "return cancel",
                0x3393 => "consent",
                0x7237 => "exchange request",
                0x7095 => "exchange confirm",
                0x734A => "exchange approve",
                0x72DB => "exchange cancel",
                0x76FF => "party listing",
                _ => "other",
            };
            self.note(now, format!("send {what} {op:#06x} {}", p.iter().map(|b| format!("{b:02x}")).collect::<String>()));
        }
        if let Some(log) = self.log.as_mut() {
            log.flush();
        }
        out
    }

    pub(crate) fn note(&mut self, now: Instant, line: String) {
        let t = now.saturating_duration_since(self.started).as_secs_f32();
        if let Some(log) = self.log.as_mut() {
            log.line('T', &line);
        }
        self.trace.push(format!("{t:.1}s {line}"));
        if self.trace.len() > 300 {
            self.trace.drain(..100);
        }
    }

    pub(crate) fn decide(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Vec<Frame> {
        let mut out = vec![];
        if w.me.gid == 0 || w.need_ready || self.leave.is_some() {
            return out;
        }
        // Gold storage (exchange.rs): the storage character does nothing else.
        let gold = self.gold_settings(now);
        self.storage_mode = self.profile.storage_on || gold.is_storage(&w.me.name);
        if self.storage_mode {
            return self.storage_tick(w, refs, nav, &gold, now);
        }
        if crate::exchange::take_ask(&w.me.name) {
            self.ask_deposit(&gold);
        }
        // Death or travel cuts a weapon cycle short: put the combat gear back once alive and settled.
        if w.me.dead || w.combat.teleporting {
            if self.swap.take().is_some() {
                self.event("weapon cycle interrupted; combat gear goes back on later".into());
            }
        } else if self.swap.is_none() {
            if let Some((weapon, offhand)) = self.home_gear {
                if w.bag.get(&gear::WEAPON_SLOT).map(|s| s.ref_id) != Some(weapon) && self.item_sent.is_none() {
                    self.swap = Some(Swap::restore_only(weapon, offhand, now));
                } else {
                    self.home_gear = None;
                }
            }
        }
        // Survival before gear: a due potion goes first when no move is in flight.
        let hp_low = self.profile.hp_pct.is_some_and(|t| w.me.max_hp > 0 && w.me.hp * 100 / w.me.max_hp <= t)
            && potions::has_hp_potion(self, w, refs);
        let potion_first = hp_low && self.swap.as_ref().is_some_and(|s| !s.moving());
        if let Some(swap) = self.swap.as_mut().filter(|_| !potion_first) {
            if !w.me.dead {
                match swap.tick(w, refs, now) {
                    gear::Tick::Send(f) => {
                        out.push(f);
                        return out;
                    }
                    gear::Tick::Wait => return out,
                    gear::Tick::Done { note, worn, failed } => {
                        let failed = failed || !worn;
                        let label = swap.label;
                        self.swap = None;
                        // Not worn after the retries: the weapon guard keeps at it while hunting.
                        self.home_gear = None;
                        if failed {
                            self.swap_skip_until = Some(now + Duration::from_secs(120));
                        }
                        self.event(format!("{label}: {note}"));
                        self.last_buff = Some(now);
                    }
                }
            }
        }
        if !self.begun {
            self.begun = trips::at_start(self, w, now);
        }
        // The Item Mall wallet, once, when the first catalogue arrives (what each character has).
        if !self.silk_logged {
            if let Some(m) = w.mall.as_ref().filter(|m| m.error.is_none()) {
                self.silk_logged = true;
                self.event(format!("item mall: {} silk, {} earned silk, {} gift silk", m.silk, m.earned_silk, m.gift_silk));
            }
        }
        // Leveling's regular way back (leveling.regularFrom): said once when it starts.
        let regular = self.regular(w);
        if regular != self.regular_noted && w.me.level > 0 {
            self.regular_noted = regular;
            if regular {
                self.event(format!(
                    "leveling: level {} (regular from {}): back to the spot by reverse return scroll to the last recall point, bought from the Item Mall when short",
                    w.me.level, self.profile.leveling.regular_from
                ));
            }
        }
        // An item gone to the ground (the bot drops none itself: the server's death drop).
        if w.ground_drops != self.drops_seen {
            self.drops_seen = w.ground_drops;
            if let Some((slot, id)) = w.last_ground_drop {
                let name = refs.item(id).map(|i| i.name.to_string()).unwrap_or_else(|| format!("item {id}"));
                self.event(format!("lost {name} (bag slot {slot}) on the ground{}", if w.me.dead { " at death" } else { "" }));
            }
        }
        // Leveling parties (groups.rs): report to the plan and take this character's place in it.
        self.note_spot(w, now);
        self.group_tick(w, now);
        // Parked for want of potions with no return scroll, then killed: the town revive is the
        // way to town it lacked (a player's way out), and the round there restocks; else it would lie
        // dead. Before the party, so its resurrection is declined from the first dead tick.
        if w.me.dead && self.supply_parked && matches!(self.mode, Mode::Parked(_)) {
            self.event("dead while parked without potions: revive in town for the round".into());
            self.mode = Mode::Hunting;
            self.supply_parked = false;
            self.supply_revive = true;
        }
        // Killed on the way to town for potions: the town revive goes where the scroll was going, and the round there restocks. Up on the spot it
        // would halt, cast again and often die again. The death branch cancels the trip.
        if w.me.dead && matches!(self.mode, Mode::Recalling { revived: false, .. }) && self.scroll.as_ref().is_some_and(|s| s.for_potions()) {
            self.supply_revive = true;
        }
        // A town revive for supplies declines a member's resurrection: up on the spot it is still
        // without potions and dies again.
        self.party.decline_res = self.supply_revive.then(|| "the town revive restocks the potions".to_string());
        // Party: join, lead and accept run alive or dead, as one command per tick.
        if !w.combat.teleporting {
            let set = self.party_set.as_ref().unwrap_or(&self.profile.party);
            let f = self.party.tick(w, refs, set, now);
            self.report_caster(w, refs, now);
            if self.party.message != self.party_note {
                self.party_note = self.party.message.clone();
                if !self.party_note.is_empty() {
                    self.event(format!("party: {}", self.party_note));
                }
            }
            if let Some(f) = f {
                out.push(f);
                return out;
            }
        } else {
            self.report_caster(w, refs, now);
        }
        if self.mode != Mode::Hunting {
            self.party.cancel();
            if self.travel.take().is_some() {
                self.walk = None;
            }
        }
        if trips::waits(self, w, now) {
            return out;
        }
        let me = &w.me;

        // Death: revive to town after 5 s (reviveWaitS while a living party member is in view
        // and resurrections are accepted), and again when nothing came of it.
        if me.dead {
            self.last_dead = Some(now);
            if self.dead_since.is_none() {
                self.count_death(&me.pos, now);
                self.death_at = Some(me.pos);
            }
            if self.res_scroll.is_none() {
                self.item_sent = None;
            }
            // The server ends a return cast on death: the mark's use-and-cancel is over.
            self.recall_marking = None;
            // A death ends what was under way: the resurrection trip, the return scroll and the walk
            // back. Once alive the triggers start them afresh, with fresh clocks.
            self.party.cancel();
            if let Mode::Recalling { revived: false, .. } = self.mode {
                // A potions trip: the town revive instead (supply_revive, set before the party).
                if self.scroll.take().is_some_and(|s| s.for_potions()) {
                    self.event("dead: the return scroll trip is cancelled; revive in town for the potions".into());
                } else {
                    self.event("dead: the return scroll trip is cancelled".into());
                }
                self.mode = Mode::Hunting;
            }
            if self.walk.take().is_some() | self.travel.take().is_some() {
                self.event("dead: the walk is cancelled".into());
            }
            if let Some(m) = self.town_move.take() {
                self.event(format!("dead: the move to {} is put off until after the revive", m.target));
            }
            self.round_after_walk = false;
            if self.deposit.take().is_some() {
                crate::exchange::withdraw(&w.me.name);
                self.event("dead: the gold deposit is dropped for this trip".into());
            }
            if self.dead_since.is_none() {
                let gone = self.spot_death(w, now);
                // The trap breaker before the resurrection scroll: up again where it died only when
                // this is no streak of deaths there (way_back's DEATH_STREAK_MAX) and the spot was
                // not just passed over for deaths (spot_death: DEATH_SKIP within DEATH_WINDOW).
                self.res_scroll = None;
                self.res_scroll_noted = false;
                self.res_scroll_skip = if self.supply_revive {
                    Some("without potions: the town round restocks".into())
                } else if gone {
                    Some(format!("died {} times at this spot within {} minutes", crate::leveling::DEATH_SKIP, crate::leveling::DEATH_WINDOW.as_secs() / 60))
                } else {
                    None
                };
            }
            if self.dead_since.is_none() {
                // One line per death; dead at the start of a session is the server's (a drop or a
                // freeze while no packets came), not this session's.
                self.event(if self.last_vitals.0 == 0 && self.started.elapsed() < Duration::from_secs(20) { "dead: entered the world dead".into() } else { "dead: died".into() });
            }
            self.dead_move = None;
            let since = *self.dead_since.get_or_insert(now);
            if self.profile.on_death == "stop" && !self.profile.town_revive {
                self.park("dead (profile: stop on death)");
                return out;
            }
            // The party's wait is for a resurrection; a town revive for supplies declines it.
            let wait = if self.profile.party.accept_res && !self.supply_revive && Party::helper_near(w) { self.profile.party.revive_wait_s.max(5) } else { 5 };
            let waited = now.duration_since(since) > Duration::from_secs(wait);
            // The resurrection scroll: when the town revive is due (after the party's wait: a member's resurrection is free), up where it died
            // instead. opensro admits only this family while dead (itemuse.go:168-173) and revives
            // in place (resurrectionscroll.go:110-156, resurrection.go:385 reviveWhereDead). A
            // refusal, or no revival within RES_SCROLL_WAIT, is the town revive.
            if waited && self.revive_sent.is_none() {
                if let Some(sent) = self.res_scroll {
                    let refused = w.combat.item_reply.and_then(|(t, ok, code)| (t >= sent && !ok).then_some(code));
                    if refused.is_none() && now.duration_since(sent) <= RES_SCROLL_WAIT {
                        return out;
                    }
                    let why = match refused {
                        Some(code) => format!("the resurrection scroll was refused ({code:#04x})"),
                        None => format!("the resurrection scroll did nothing in {} s", RES_SCROLL_WAIT.as_secs()),
                    };
                    self.event(format!("dead: {why}; revive at return point"));
                    self.res_scroll = None;
                    self.res_scroll_skip = Some(why);
                    self.res_scroll_noted = true;
                    self.item_sent = None;
                } else if self.res_scroll_skip.is_none() {
                    if let Some((slot, tf)) = town::resurrection_scroll(w, refs) {
                        self.event("dead: resurrection scroll (back up where it died)".into());
                        self.res_scroll = Some(now);
                        self.item_sent = Some(now);
                        self.last_revive = Some(now);
                        // Up where it died, it hunts there: no town round, no way back.
                        if matches!(self.mode, Mode::Reversing { .. }) {
                            self.mode = Mode::Hunting;
                        }
                        self.walk = None;
                        out.push(cmd::use_item(slot, tf));
                        return out;
                    }
                } else if !self.res_scroll_noted {
                    self.res_scroll_noted = true;
                    if let (Some(why), Some(_)) = (&self.res_scroll_skip, town::resurrection_scroll(w, refs)) {
                        self.event(format!("dead: no resurrection scroll ({why}); revive at return point"));
                    }
                }
            }
            if waited {
                out.extend(trips::revive(self, w, now));
            }
            return out;
        }
        self.dead_since = None;
        self.revive_sent = None;
        // Up again (the town revive, or anything else): the next death waits for the party again.
        self.supply_revive = false;
        if self.res_scroll.take().is_some() {
            self.event("dead: up again where it died (resurrection scroll); hunting on".into());
        }
        self.res_scroll_skip = None;
        self.trap_clock(w, now);
        // The recall anchor's use-and-cancel: the cancel once the cast starts.
        if let Some(f) = self.mark_tick(w, now) {
            out.extend(f);
            return out;
        }
        if w.combat.teleporting {
            return out;
        }

        // Any item use (potion, scroll) answered 0x89, or a move refused "characterDead": the server holds this character dead
        // (itemuse.go ErrCodeItemUseDead) though no death reached the bot. Revive as after a
        // death it saw; not right after a revive, which the server can still answer so.
        let dead_item = w.combat.item_reply.and_then(|(t, ok, code)| (!ok && code == 0x89 && self.dead_reply.is_none_or(|s| t > s)).then_some(t));
        if let Some(t) = dead_item.or_else(|| self.dead_move.take()) {
            {
                if dead_item.is_some() {
                    self.dead_reply = Some(t);
                }
                // Not within 20 s of a death the bot saw: an answer to a use sent while dead, read
                // after a party resurrection, sent a town revive that never came (and parked).
                let recent_death = self.last_dead.is_some_and(|d| now.duration_since(d) < Duration::from_secs(20));
                if !recent_death && self.last_revive.is_none_or(|r| now.duration_since(r) > Duration::from_secs(30)) {
                    self.event("dead: the server says this character is dead; revive at return point".into());
                    self.last_revive = Some(now);
                    self.item_sent = None;
                    self.scroll = None;
                    self.walk = None;
                    self.travel = None;
                    self.mode = Mode::Recalling { since: now, resets: w.combat.resets, revived: true };
                    out.push(cmd::revive(1));
                    return out;
                }
            }
        }

        // Item use replies (one transaction in flight; 10 s timeout).
        if let Some(sent) = self.item_sent {
            let answered = w.combat.item_reply.is_some_and(|(t, ..)| t >= sent);
            if answered || now.duration_since(sent) > Duration::from_secs(10) {
                if let Some((_, false, code)) = w.combat.item_reply {
                    self.event(format!("item use refused ({code:#04x}) at HP {}/{}", w.me.hp, w.me.max_hp));
                }
                self.item_sent = None;
            }
        }

        // Potions and pills.
        if let Some(f) = potions::drink(self, w, refs, now) {
            out.push(f);
            return out;
        }
        let has_hp_potion = potions::has_hp_potion(self, w, refs);
        // The pickup pet the Item Mall bought: summoned and kept out (from level 5).
        if self.profile.mall.pet && matches!(self.mode, Mode::Hunting) {
            if let Some(f) = self.pet_tick(w, refs, now) {
                out.push(f);
                return out;
            }
        }
        self.center_level(w, nav);
        // The pet collects beside everything the character does (only the character's
        // own loot is suspended when attacked): casts, buffs, heals and walks never hold it.
        // The hunting area bounds it only while the character hunts there, not on a walk.
        if matches!(self.mode, Mode::Hunting) && !w.me.dead {
            let area = (self.walk.is_none() && self.travel.is_none()).then_some((&self.center, self.profile.radius));
            if let Some(f) = self.looter.pet_tick(w, refs, &self.profile.pickup, area, now) {
                out.push(f);
            }
        }
        // The beginner's speed scroll while hunting or walking, after the potions.
        if self.profile.speed_scroll && matches!(self.mode, Mode::Hunting) {
            if let Some(f) = self.speed_tick(w, refs, now) {
                out.push(f);
                return out;
            }
        }
        // Leveling's build: a stat point, a mastery level or a skill.
        if self.profile.leveling.on && self.profile.leveling.skills {
            self.skills_tick(w, refs, now);
            if let Some(f) = self.train_tick(w, refs, now) {
                out.push(f);
                return out;
            }
        } else {
            // The player's own shares of STR and INT, where leveling's build does not spend the points.
            let (frame, line) = self.stat_points.tick(&self.profile.stat_points, w, now);
            if let Some(line) = line {
                self.event(line);
            }
            if let Some(f) = frame {
                out.push(f);
                return out;
            }
        }
        if !has_hp_potion && self.profile.hp_pct.is_some() && !self.warned_no_potions {
            self.warned_no_potions = true;
            self.event("no HP potions in the bag".into());
        }
        // A return scroll trip: use the scroll, then wait for the town.
        if let Mode::Recalling { revived: false, .. } = self.mode {
            out.extend(trips::scroll_step(self, w, refs, now));
            return out;
        }
        // Test switch: one town trip now, whatever the triggers say.
        if self.town_now && self.mode == Mode::Hunting && self.walk.is_none() && self.swap.is_none() {
            self.town_now = false;
            trips::to_town(self, w, refs, TripCause::Test, "--town-now test switch", now);
            return out;
        }
        // Leaving town: the Item Mall's reverse scroll (on foot while the protocol is unchecked).
        if matches!(self.mode, Mode::MallReverse { .. }) && crate::client::protocol_unchecked().is_some() {
            self.event("leaving town on foot: Item Mall buys wait (the server's protocol is newer than this build)".to_string());
            self.mode = Mode::Hunting;
            self.start_walk(w, now);
            return out;
        }
        if let Mode::MallReverse { since } = self.mode {
            let busy = self.mall_busy(w);
            let set = self.mall_settings(w);
            let step = self.mall.town_reverse(w, refs, &set, since, busy, now);
            self.mall_log();
            match step {
                TownReverse::Wait(f) => out.extend(f),
                TownReverse::Done => out.extend(self.way_back(w, refs, now)),
                TownReverse::Walk(why) => {
                    self.event(format!("leaving town on foot: {why}"));
                    self.mode = Mode::Hunting;
                    self.start_walk(w, now);
                }
            }
            return out;
        }
        // The town round in progress (potions above still run).
        if self.mode == Mode::Town {
            return self.town_tick(w, refs, nav, now);
        }
        // Zero-setup leveling: the spot for the level (every 3 s while hunting).
        if self.profile.leveling.spots_on() && self.mode == Mode::Hunting {
            // The registry claim is refreshed while hunting (walks to the spot too).
            if let Some(key) = self.spots.current.as_ref().map(|c| c.key.clone()) {
                if self.spot_claim.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(3)) {
                    self.claim_spot(w, &key, now);
                }
            }
        }
        let spot_free = self.profile.leveling.spots_on() && self.mode == Mode::Hunting && self.walk.is_none() && self.travel.is_none() && self.town_move.is_none() && self.swap.is_none();
        if !spot_free {
            self.spot_idle = None;
        } else if self.empty_spot(w, now) {
            return out;
        }
        if spot_free {
            if self.spot_check.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(3)) {
                self.spot_check = Some(now);
                let home = self.home_pos(w);
                // A leveling group's leader: a member passed over the spot (no monsters, deaths).
                if let Some(v) = self.group.as_ref().filter(|v| v.lead && !v.solo()) {
                    let flagged = self.spots.current.as_ref().and_then(|c| crate::groups::take_flag(&v.leader, &c.key, now));
                    if let Some((member, why)) = flagged {
                        if let Some(next) = self.advance_spot(w, "", now) {
                            self.event(format!("leveling: {member} reports {why} at the group's spot; moving the group"));
                            self.move_spot(w, &next, now, "leveling", &format!("{member} reports {why}"));
                            return out;
                        }
                    }
                }
                let why = match self.group.as_ref().filter(|v| !v.solo()) {
                    Some(v) if !v.lead => format!("following {}", v.leader),
                    Some(v) => format!("group level {}", v.min),
                    None => format!("level {}", w.me.level),
                };
                if let Some(pick) = self.choose_spot(w, &home, now) {
                    let reason = self.spot_why();
                    self.move_spot(w, &pick, now, &why, &reason);
                }
            }
        }
        if !self.profile.town.enabled {
            if let Some(why) = potions::stop_reason(self, w, refs) {
                self.park(&why);
                return out;
            }
        } else if self.walk.is_none() && self.travel.is_none() && self.town_move.is_none() && self.swap.is_none() && !self.looter.looting() && self.mode == Mode::Hunting {
            // The deck's "Deposit gold now": the next town trip, now (the deposit ends its round).
            if self.deposit_asked && !self.deposit_trip {
                self.deposit_trip = true;
                trips::to_town(self, w, refs, TripCause::Gold, "deposit gold with the storage character (asked from the deck)", now);
                if self.mode == Mode::Hunting && self.walk.is_none() {
                    self.deposit_asked = false;
                    self.deposit_trip = false;
                    self.event("gold storage: no way to town right now; ask again from the deck".into());
                }
                return out;
            }
            // The reasons for a trip to town, while hunting.
            let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
            let c = Ctx { w, refs, nav, s: &self.profile.town, rules, now };
            self.trip_reasons.watch(&c, true);
            let found = self.trip_reasons.due(&c).map(|r| (r, r.text(&c)));
            if found.is_none() {
                if let Some((target, why)) = self.move_due(w, now) {
                    self.town_move = Some(TownMove { target, phase: MovePhase::Recall });
                    trips::to_town(self, w, refs, TripCause::Move, &why, now);
                    // No way to town (no return scroll): the move waits for the next try.
                    if self.mode == Mode::Hunting {
                        self.move_failed_now("no way to the home town (a return scroll?)", now);
                    }
                    return out;
                }
                if let Some(why) = self.gear_due(w, refs, now) {
                    trips::to_town(self, w, refs, TripCause::Gear, &why, now);
                    return out;
                }
                if let Some(f) = self.recall_mark(w, refs, now) {
                    out.push(f);
                    return out;
                }
            }
            // With zero-setup spots, no XP moves to another spot;
            // the town only when no other spot is left.
            if let Some((TripReason::NoExperience, why)) = &found {
                if self.profile.leveling.spots_on() {
                    // A leveling group's member: the leader moves the group (no town trip).
                    if self.following().is_some() {
                        self.advance_spot(w, "no XP", now);
                        self.trip_reasons.hold(TripReason::NoExperience);
                        return out;
                    }
                    if let Some(next) = self.advance_spot(w, "no XP", now) {
                        self.trip_reasons.hold(TripReason::NoExperience);
                        let why = why.clone();
                        self.move_spot(w, &next, now, &why, "no XP");
                        return out;
                    }
                }
            }
            if let Some((reason, why)) = found {
                trips::to_town(self, w, refs, TripCause::Reason(reason), &why, now);
                return out;
            }
        }

        // Mid weapon cycle: nothing else but survival.
        if self.swap.is_some() {
            return out;
        }
        // Leveling's move: landed within reach of the new town's statue (rebirth.go allows 800 from
        // a gate), the return point is set from here: the trip's
        // last walk to the statue itself is not needed and could only fail.
        if self.town_move.as_ref().is_some_and(|m| m.phase == MovePhase::Travel) {
            let target = self.town_move.as_ref().map(|m| m.target.clone()).unwrap_or_default();
            let gate = town::towns().iter().find(|t| t.key == target).and_then(|t| t.services.get("gate")).map(|s| s.pos);
            if gate.is_some_and(|g| w.me.pos.dist(&g).is_some_and(|d| d <= APPOINT_RANGE)) && !w.combat.teleporting {
                self.travel = None;
                self.walk = None;
                if let Some(m) = self.town_move.as_mut() {
                    m.phase = MovePhase::Appoint { since: now, selected: None, sent: None, tries: 0 };
                }
                self.event("leveling: landed by the world statue; making it the return point".into());
            }
        }
        // Leveling's move: at the new town's statue, make it the return point.
        if matches!(self.town_move.as_ref().map(|m| &m.phase), Some(MovePhase::Appoint { .. })) && self.walk.is_none() {
            out.extend(self.appoint_tick(w, refs, now));
            return out;
        }
        // A journey's ride (select the teleporter, the portal, the arrival); its walks are the walker's.
        if let Some(trip) = self.travel.as_mut().filter(|t| !t.walking()) {
            let step = trip.tick(w, now);
            out.extend(self.travel_step(step, w, now));
            return out;
        }
        // Walking back to the spot holds the hunt (survival above still runs).
        // Arriving means fighting, or it dies near the hunt point without fighting back: the walk to the hunting spot ends
        // inside the radius, or once attacked within ATTACKED_NEAR radii of the center. Farther
        // off, walks go on as before. A carried member's hunt is its standoff (carry_tick).
        let early = self.walk.as_ref().filter(|wk| wk.label == "the hunting spot" && !self.square_walk && !self.round_after_walk).and_then(|_| {
            let d = w.me.pos.dist(&self.center)?;
            if d <= self.profile.radius {
                Some(false)
            } else if d <= self.profile.radius * ATTACKED_NEAR && combat::being_hit(w, now, Duration::from_secs(5)) {
                Some(true)
            } else {
                None
            }
        });
        if let Some(walk) = &mut self.walk {
            self.party.cancel();
            let step = if early.is_some() { Step::Done } else { walk.tick(nav, &w.me.pos, now) };
            let notes: Vec<String> = walk.notes.drain(..).collect();
            for n in notes {
                self.event(n);
            }
            let Some(walk) = &mut self.walk else { return out };
            match step {
                Step::Move(p) => {
                    self.move_id += 1;
                    out.push(cmd::move_to(self.move_id, p));
                }
                Step::Idle => {}
                Step::Done => {
                    let label = walk.label.clone();
                    self.walk = None;
                    self.spots.walk_fails = 0;
                    let square = std::mem::take(&mut self.square_walk);
                    // Arrived (or attacked near it): at the spot for the group (note_spot).
                    if label == "the hunting spot" && !square {
                        self.spot_here = true;
                        self.town_stuck = 0;
                    }
                    if early == Some(true) {
                        self.event("attacked near the hunting spot; fighting".into());
                    } else {
                        self.event(format!("arrived at {label}"));
                    }
                    if label == "the hunting spot" && self.regular(w) {
                        self.recall_arrival = Some((self.center, now));
                    }
                    if std::mem::take(&mut self.round_after_walk) {
                        self.start_round(now);
                        return out;
                    }
                    if let Some(trip) = self.travel.as_mut() {
                        let step = trip.walked(now);
                        out.extend(self.travel_step(step, w, now));
                    }
                }
                Step::Stop(why) => {
                    let spot_walk = walk.label == "the hunting spot" && !self.square_walk;
                    self.walk = None;
                    // A trip's walk up to its teleporter that stops short: select from where it stands.
                    if let Some(trip) = self.travel.as_mut().filter(|t| t.approaching()) {
                        let step = trip.walked(now);
                        self.event(format!("travel: the walk up to the teleporter stopped ({why}); selecting from here"));
                        out.extend(self.travel_step(step, w, now));
                        return out;
                    }
                    // The walk into town gave up: the round from here all the same.
                    if std::mem::take(&mut self.round_after_walk) {
                        self.event(format!("town: could not walk into town ({why}); the round from here"));
                        self.start_round(now);
                        return out;
                    }
                    // The walk to the new town's statue (no trip: already in that town) gave up.
                    if self.travel.is_none() && self.town_move.as_ref().is_some_and(|m| m.phase == MovePhase::Travel) {
                        self.move_failed_now(&format!("the walk to the world statue stopped: {why}"), now);
                        self.walk_retry = Some(now + Duration::from_secs(60));
                        return out;
                    }
                    // A leveling trip's walk that gives up is a walk that gave up: never a park.
                    if self.profile.leveling.on && self.travel.take().is_some() && self.town_move.as_ref().is_some_and(|m| m.phase == MovePhase::Travel) {
                        self.move_failed_now(&format!("the trip's walk stopped: {why}"), now);
                        self.walk_retry = Some(now + Duration::from_secs(60));
                        return out;
                    }
                    if self.profile.leveling.spots_on() && self.travel.is_none() {
                        self.spots.walk_fails += 1;
                        // Inside a town away from its square: the trouble is where it stands, not the spot.
                        let town_corner = town::detect_town(&w.me.pos).filter(|t| w.me.pos.dist(&t.arrival).is_some_and(|d| d > 150.0));
                        // The fleet's memory (leveling.rs walk_failed): a second character that
                        // cannot walk to this spot within the hour skips it for everyone for a day.
                        if spot_walk && town_corner.is_none() {
                            self.fleet_walk_failed(w, now);
                        }
                        // Zero-setup leveling has nobody to unpark it. Inside a town away from its
                        // square (a new character's palace courtyard, where the route data starts
                        // nowhere), first the walk to the square; else the spots start again and the
                        // walk is tried in a minute.
                        // Out in the field with no walkable way (a river, a cliff pocket): two failed
                        // walks in a row, then a return scroll home and a fresh start from the town.
                        if self.spots.walk_fails >= 2 && town::detect_town(&w.me.pos).is_none() {
                            self.spots.walk_fails = 0;
                            self.spots.restart();
                            trips::to_town(self, w, refs, TripCause::Stuck, &format!("no way out of here ({why}): back to town"), now);
                            if self.mode != Mode::Hunting {
                                return out;
                            }
                        }
                        let tried = std::mem::take(&mut self.square_walk);
                        if let Some(t) = town_corner {
                            if !tried {
                                if let Ok(walk) = Walk::start(t.arrival, &w.me.pos, &format!("the {} square", t.name), now) {
                                    self.square_walk = true;
                                    self.event(format!("leveling: could not walk to a spot ({why}); walking to the {} square first", t.name));
                                    self.walk = Some(walk);
                                    return out;
                                }
                            }
                            // The square's walk failed too. A return scroll is refused this near the
                            // return point's town: back the way it came, once, then a park the deck
                            // and the parked alert show instead of trying every minute for good.
                            self.town_stuck += 1;
                            if self.town_stuck == 1 {
                                if let Some(walk) = self.steps.back_toward(&t.arrival, &w.me.pos, &format!("the {} square", t.name), now) {
                                    self.square_walk = true;
                                    self.event(format!("leveling: no way from here to the {} square ({why}); walking back the way it came", t.name));
                                    self.walk = Some(walk);
                                    return out;
                                }
                            }
                            if self.town_stuck >= TOWN_STUCK_PARK {
                                self.town_stuck = 0;
                                let p = &w.me.pos;
                                self.park(&format!("stuck in {} at region {:#06x} ({}, {}): no walkable way out ({why})", t.name, p.region, p.x.round(), p.z.round()));
                                return out;
                            }
                        }
                        let level = w.me.level.min(255) as u8;
                        // A leveling group's member keeps the leader's spot (advance_spot: nothing).
                        if self.spots.walk_fails <= 5 && self.following().is_none() {
                            if let Some(next) = self.advance_spot(w, "", now) {
                                self.event(format!("leveling: could not walk to the level {level} spot ({why}); trying another"));
                                self.move_spot(w, &next, now, "leveling", "could not walk there");
                                return out;
                            }
                        }
                        // The failed walks in a row survive the restart: a member (and anyone out of
                        // other spots) stranded in the field still reaches the return scroll above.
                        let fails = self.spots.walk_fails;
                        self.spots.restart();
                        self.spots.walk_fails = fails;
                        self.walk_retry = Some(now + Duration::from_secs(60));
                        self.event(format!("leveling: could not walk to a spot ({why}); trying again in a minute"));
                        return out;
                    }
                    let travelling = self.travel.take().is_some();
                    // Out in the field with no walkable way on: by return scroll to town and out
                    // again from there, before parking.
                    if trips::walk_rescue(self, w, refs, &why, now) {
                        return out;
                    }
                    if travelling {
                        self.park(&format!("travel stopped: walk: {why}"));
                    } else {
                        self.park(&format!("walk stopped: {why}"));
                    }
                }
            }
            return out;
        }

        // The Item Mall tops up beside the hunt.
        let busy = self.mall_busy(w);
        let free = self.mode == Mode::Hunting && self.walk.is_none() && self.swap.is_none();
        let set = self.mall_settings(w);
        // Held while the server's protocol is newer than this build checked.
        let order = if crate::client::protocol_unchecked().is_some() { None } else { self.mall.tick(w, refs, &set, free, busy, now) };
        self.mall_log();
        if let Some(f) = order {
            out.push(f);
            return out;
        }

        // A resurrection cast the server refused (0xB245 [2][code]) within 3 s.
        if let Some((at, id)) = self.raise_cast {
            if let Some((t, code)) = w.combat.last_cast_refusal.filter(|(t, _)| *t >= at) {
                self.combat.consume_refusal(t);
                self.party.cancel_raise_hold();
                if code == gear::WRONG_WEAPON {
                    let why = gear::wrong_weapon_text(w, refs, refs.skill(id));
                    self.event(format!("resurrect: skill {id} refused: {why}"));
                } else {
                    self.event(format!("resurrect: skill {id} refused ({code:#04x})"));
                }
                self.raise_cast = None;
            } else if now.duration_since(at) > Duration::from_secs(3) {
                self.raise_cast = None;
            }
        }
        self.release_cast(w);
        // Raise a fallen party member: walk into range, cast, walk back.
        let casting = self.busy_until.is_some_and(|t| now < t);
        let gap_ok = self.last_press.is_none_or(|t| now.duration_since(t).as_millis() >= self.profile.cast_gap_ms as u128);
        let rescue = self.party.resurrect(w, refs, &self.profile.party, &self.center, nav, casting, gap_ok, now);
        self.report_caster(w, refs, now);
        for n in std::mem::take(&mut self.party.notices) {
            self.event(format!("resurrect: {n}"));
        }
        // Giving up and any order end the step: no second command goes out in it.
        if let Some(why) = rescue.gave_up {
            // A park nobody lifts would cost the whole run: the walk back to the spot instead (the route
            // data's walker, which parks only if it fails too).
            self.event(format!("resurrect: {why}; walking back to the hunting spot"));
            self.target = None;
            self.start_walk(w, now);
            return out;
        }
        match rescue.order {
            Some(Order::Walk(p)) => {
                self.target = None;
                self.move_id += 1;
                out.push(cmd::move_to(self.move_id, p));
                return out;
            }
            Some(Order::Raise { gid, select, skill }) => {
                let id = skill.1.get(2..6).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0);
                let s = refs.skill(id);
                self.event(format!(
                    "resurrect: skill {id} {} (level {}, mp {}, range {}, needs items {}) on {gid:#x}",
                    s.map(|s| &*s.name).unwrap_or("?"),
                    s.map(|s| s.level).unwrap_or(0),
                    s.map(|s| s.mp).unwrap_or(0),
                    s.map(|s| s.range).unwrap_or(0),
                    s.map(|s| s.required_items.is_some()).unwrap_or(false)
                ));
                if let Some(why) = s.and_then(|s| gear::mismatch_text(w, refs, s)) {
                    self.event_once(format!("weapon:{id}"), format!("resurrect: skill {id} {} {why}", s.map(|s| &*s.name).unwrap_or("?")));
                }
                self.note_unswappable(refs, id);
                self.raise_cast = Some((now, id));
                self.target = None;
                self.selected = Some(gid);
                self.last_press = Some(now);
                out.push(select);
                out.push(skill);
                return out;
            }
            None => {}
        }
        if rescue.hold {
            return out;
        }

        // Busy with a cast? With "imbue before attack", the imbue
        // goes in mid-cast on the selected target (a cast reads it when it releases).
        let gap_ok = self.last_press.is_none_or(|t| now.duration_since(t).as_millis() >= self.profile.cast_gap_ms as u128);
        // Over at the hit, a refusal or the target's death.
        self.release_cast(w);
        if self.busy_until.is_some_and(|t| now < t) {
            if self.profile.imbue_before_attack && gap_ok && self.target.is_some_and(|g| w.target == Some(g)) {
                if let Some(f) = combat::imbue(self, w, refs, now) {
                    out.push(f);
                }
            }
            return out;
        }
        if !gap_ok {
            return out;
        }
        combat::after_press(self, w, refs, now);

        // Party support heals (after the resurrection, before the hunt).
        if let Some(f) = self.support(w, refs, now) {
            out.extend(f);
            return out;
        }

        // The weapon guard: no weapon worn, or one the attack rotation cannot use, is fixed from the bag.
        if let Some(f) = self.weapon_guard(w, refs, now) {
            out.push(f);
            return out;
        }

        // Buffs.
        if let Some(f) = self.buff(w, refs, now) {
            out.push(f);
            return out;
        }

        // A carry group's carried member: no attacks, no loot, a standoff from the carrier.
        if let Some(f) = self.carry_tick(w, nav, now) {
            out.extend(f);
            return out;
        }
        let carried = self.group.as_ref().is_some_and(|v| v.carried());

        match combat::fight(self, w, refs, carried, now) {
            Fight::Busy(f) => out.extend(f),
            Fight::Idle => out.extend(trips::home_step(self, w, nav, now)),
        }
        out
    }

    pub(crate) fn press(&mut self, id: u32, gid: u32, action_ms: u32, now: Instant) {
        self.last_press = Some(now);
        self.last_skill = Some((now, id, gid));
        self.busy_until = Some(now + Duration::from_millis(action_ms.clamp(0, 3000) as u64));
        self.pressed = Some((now, gid));
    }

    /// Our cast is over once its result (the hit) arrives, not at the end
    /// of its animation (the server sends the hit when the cast starts and queues a press made
    /// during the rest: actionsession.go queueObjectAction). Nothing casts either when the press
    /// was refused, or when its target died or left before the server began it (a queued press on
    /// a dead target never casts). The skill's action time stays the longest wait.
    pub(crate) fn release_cast(&mut self, w: &World) {
        let (Some(_), Some((p, gid))) = (self.busy_until, self.pressed) else { return };
        let result = w.combat.my_cast_result.is_some_and(|r| r >= p);
        let refused = w.combat.last_cast_refusal.is_some_and(|(t, _)| t >= p);
        let gone = gid != 0 && gid != w.me.gid && w.ents.get(&gid).is_none_or(|e| e.dead);
        if result || refused || gone {
            self.busy_until = None;
            self.pressed = None;
        }
    }

    /// The learned skill for a profile entry: the highest learned level of its group.
    pub(crate) fn learned(&self, w: &World, refs: &RefView, id: u32, group: u32) -> Option<u32> {
        if group == 0 {
            return w.combat.learned.contains(&id).then_some(id);
        }
        w.combat
            .learned
            .iter()
            .filter_map(|&k| refs.skill(k).filter(|s| s.group == group).map(|s| (s.level, k)))
            .max()
            .map(|(_, k)| k)
    }

    pub(crate) fn have<'a>(&self, w: &'a World, refs: &RefView) -> crate::training::Have<'a> {
        crate::training::Have {
            level: w.me.level,
            sp: w.me.sp,
            stat_points: w.me.stat_points,
            strength: w.me.strength,
            intellect: w.me.intellect,
            masteries: &w.me.masteries,
            mastery_total: w.me.mastery_total.unwrap_or(crate::training::CHINESE_MASTERY_TOTAL),
            learned: crate::training::Have::learned_levels(&w.combat.learned, refs),
        }
    }

    /// The skill catalogue, rebuilt when the references grow.
    pub(crate) fn catalog(&mut self, refs: &RefView) -> &crate::training::Catalog {
        let n = refs.skill_rows();
        if self.catalog.as_ref().is_none_or(|(k, _)| *k != n) {
            self.catalog = Some((n, crate::training::Catalog::new(refs)));
        }
        &self.catalog.as_ref().unwrap().1
    }

    /// One request at a time, 1.5 s apart (0.5 s for stat points).
    /// Confirmed when the stat points drop, the mastery level rises or the skill is learned; a
    /// refusal or 10 s without it sets that request aside for a minute.
    pub(crate) fn train_tick(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        use crate::training::Train;
        if w.me.dead || w.combat.teleporting {
            return None;
        }
        if let Some((at, t, before)) = self.train_pending {
            let done = match t {
                Train::StatInt => w.me.stat_points < before,
                Train::Mastery(id) => w.me.masteries.get(&id).copied().unwrap_or(0) > before,
                Train::Learn(id) => w.combat.learned.contains(&id),
            };
            let refused = w.combat.train_refusal.filter(|(r, ..)| *r >= at);
            if done {
                self.train_pending = None;
                let what = match t {
                    Train::StatInt => "a stat point on INT".to_string(),
                    Train::Mastery(id) => format!("mastery {id} to level {}", w.me.masteries.get(&id).copied().unwrap_or(0)),
                    Train::Learn(id) => format!("learned {}", refs.skill(id).map(|s| crate::profile_edit::pretty(&s.name)).unwrap_or_else(|| id.to_string())),
                };
                self.event(format!("leveling: {what}"));
            } else if refused.is_some() || now.duration_since(at) > Duration::from_secs(10) {
                self.train_pending = None;
                self.train_block.insert(t, now + Duration::from_secs(60));
                self.event(format!("leveling: {t:?} {}; set aside for a minute", refused.map(|(_, op, c)| format!("refused ({op:#06x} code {c:#04x})")).unwrap_or_else(|| "not confirmed".into())));
            } else {
                return None;
            }
        }
        let gap = if self.train_last.is_some_and(|_| w.me.stat_points > 0) { 500 } else { 1500 };
        if self.train_last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(gap)) {
            return None;
        }
        self.train_block.retain(|_, until| now < *until);
        let have = self.have(w, refs);
        let block = self.train_block.clone();
        let blocked = |t: Train| block.contains_key(&t);
        self.catalog(refs);
        let cat = &self.catalog.as_ref().unwrap().1;
        let t = crate::training::next(&crate::training::NUKER, cat, refs, &have, &blocked)?;
        let (frame, before) = match t {
            Train::StatInt => (cmd::stat_int(), w.me.stat_points),
            Train::Mastery(id) => (cmd::raise_mastery(id), w.me.masteries.get(&id).copied().unwrap_or(0)),
            Train::Learn(id) => (cmd::learn_skill(id), 0),
        };
        self.train_pending = Some((now, t, before));
        self.train_last = Some(now);
        Some(frame)
    }

    /// Every 5 s, the build's skills in use become the rotation for
    /// every monster class and the buffs, saved in the profile when they change.
    pub(crate) fn skills_tick(&mut self, w: &World, refs: &RefView, now: Instant) {
        if self.skills_check.is_some_and(|t| now.duration_since(t) < Duration::from_secs(5)) {
            return;
        }
        self.skills_check = Some(now);
        let have = self.have(w, refs);
        self.catalog(refs);
        let cat = &self.catalog.as_ref().unwrap().1;
        let (rotation, buffs) = crate::training::skills_in_use(&crate::training::NUKER, cat, refs, &have);
        let current_rotation = self.profile.rotations.get("normal").cloned().unwrap_or_default();
        let current_buffs: Vec<(u32, u32)> = self.profile.buffs.iter().map(|(id, g, _)| (*id, *g)).collect();
        let others_empty = self.profile.rotations.iter().all(|(k, v)| k == "normal" || v.is_empty());
        let imbue = crate::training::imbue_in_use(&crate::training::NUKER, cat, &have);
        if current_rotation == rotation && current_buffs == buffs && others_empty && (imbue.is_none() || (self.profile.imbue == imbue && self.profile.imbue_before_attack)) {
            return;
        }
        let entry = |(id, g): &(u32, u32)| serde_json::json!({ "id": id, "group": g });
        let buff_entry = |(id, g): &(u32, u32)| serde_json::json!({ "id": id, "group": g, "enabled": true, "mode": "hunt", "refreshS": 3, "gearSet": 0 });
        let mut edits: Vec<(String, serde_json::Value)> = vec![("macro.rotations.normal".into(), serde_json::Value::Array(rotation.iter().map(entry).collect()))];
        for class in ["champion", "giant", "party", "elite", "unique"] {
            edits.push((format!("macro.rotations.{class}"), serde_json::json!([])));
        }
        edits.push(("macro.buffs".into(), serde_json::Value::Array(buffs.iter().map(buff_entry).collect())));
        if let Some((id, g)) = imbue {
            edits.push(("macro.imbue".into(), serde_json::json!({ "id": id, "group": g })));
            edits.push(("macro.imbueBeforeAttack".into(), serde_json::json!(true)));
            self.profile.imbue = Some((id, g));
            self.profile.imbue_before_attack = true;
        }
        let saved = crate::profile_edit::edit(&w.me.name, &edits);
        self.profile.rotations.clear();
        self.profile.rotations.insert("normal".into(), rotation.clone());
        self.profile.buffs = buffs.iter().map(|(id, g)| (*id, *g, 3)).collect();
        let names = |l: &[(u32, u32)]| l.iter().map(|(id, _)| refs.skill(*id).map(|s| crate::profile_edit::pretty(&s.name)).unwrap_or_else(|| id.to_string())).collect::<Vec<_>>().join(", ");
        self.event(format!(
            "leveling: rotation {} · buffs {} · imbue {}{}",
            if rotation.is_empty() { "normal attack only".to_string() } else { names(&rotation) },
            if buffs.is_empty() { "none".to_string() } else { names(&buffs) },
            imbue.map(|i| names(&[i])).unwrap_or_else(|| "none".into()),
            saved.err().map(|e| format!(" (not saved: {e:#})")).unwrap_or_default()
        ));
    }

    /// The next town whose gear is open for the
    /// level, unless the move there failed within 10 minutes or this session moved away from it.
    pub(crate) fn move_due(&mut self, w: &World, now: Instant) -> Option<(String, String)> {
        let l = &self.profile.leveling;
        if !l.on || !l.move_town || self.move_check.is_some_and(|t| now.duration_since(t) < Duration::from_secs(10)) {
            return None;
        }
        self.move_check = Some(now);
        let home = self.home_key(w)?;
        let who = crate::leveling::who(w.me.model_ref)?;
        let target = crate::leveling::next_town(crate::leveling::data(), &home, w.me.level.min(255) as u8, who)?;
        if self.moved_from.contains(&target) || self.move_failed.get(&target).is_some_and(|t| now < *t) {
            return None;
        }
        let name = town::towns().iter().find(|t| t.key == target).map(|t| t.name.clone()).unwrap_or_else(|| target.clone());
        Some((target, format!("moving to {name} (its gear is next for level {})", w.me.level)))
    }

    pub(crate) fn move_failed_now(&mut self, why: &str, now: Instant) {
        if let Some(m) = self.town_move.take() {
            self.move_failed.insert(m.target.clone(), now + MOVE_RETRY);
            self.event(format!("leveling: move to {} stopped: {why}; the return point is unchanged, tried again in 10 minutes", m.target));
        }
    }

    /// After the round in the home town: the teleport trip to the new town's world statue.
    pub(crate) fn start_move_trip(&mut self, w: &World, now: Instant) -> Option<Frame> {
        self.mode = Mode::Hunting;
        let target = self.town_move.as_ref()?.target.clone();
        let Some(gate) = town::towns().iter().find(|t| t.key == target).and_then(|t| t.services.get("gate")).map(|s| s.pos) else {
            self.move_failed_now("that town has no world statue", now);
            return None;
        };
        match Journey::begin(&w.me.pos, &gate, "the world statue", w.me.gold, w.me.level, now) {
            Some((trip, step)) => {
                self.event(format!("leveling: travelling to {target}"));
                self.travel = Some(trip);
                if let Some(m) = self.town_move.as_mut() {
                    m.phase = MovePhase::Travel;
                }
                self.travel_step(step, w, now)
            }
            None if town::detect_town(&w.me.pos).is_some_and(|t| t.key == target) => {
                // Already in the new town (a trip that landed, then lost its way): no teleport,
                // the walk to its statue, and the return point from within reach.
                if let Some(m) = self.town_move.as_mut() {
                    m.phase = MovePhase::Travel;
                }
                match Walk::start_routed(gate, &w.me.pos, "the world statue", now, ROUND_FROM) {
                    Ok(walk) => {
                        self.event(format!("leveling: in {target} already; walking to its world statue"));
                        self.walk = Some(walk);
                    }
                    Err(e) => self.move_failed_now(&format!("cannot walk to the world statue: {e}"), now),
                }
                None
            }
            None => {
                self.move_failed_now("no teleport route there (or not enough gold for it)", now);
                self.start_walk(w, now);
                None
            }
        }
    }

    /// rebirth.go: select the statue (its menu offers the return point, 0x40), send 0x720D, wait
    /// for 0xB20D [01]. The server answers nothing to a refusal: 15 s without the answer is a try.
    pub(crate) fn appoint_tick(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        let target = self.town_move.as_ref()?.target.clone();
        let MovePhase::Appoint { since, selected, sent, tries } = self.town_move.as_ref()?.phase.clone() else { return None };
        let town = town::towns().iter().find(|t| t.key == target)?;
        let gate_ref = town.services.get("gate").map(|s| s.ref_id).unwrap_or(0);
        let set = |m: &mut Option<TownMove>, p: MovePhase| {
            if let Some(m) = m.as_mut() {
                m.phase = p;
            }
        };
        if sent.is_some() && w.combat.return_points > self.appoint_base {
            // The new home: saved, spots and gear start again there, then a first round in it.
            let old = self.home_key(w);
            let saved = crate::profile_edit::edit(&w.me.name, &[("leveling.home".into(), serde_json::json!(target))]);
            self.profile.home_town = Some(target.clone());
            if let Some(o) = old.filter(|o| *o != target) {
                self.moved_from.push(o);
            }
            self.town_move = None;
            self.spots.restart();
            self.gear_key.clear();
            self.event(format!("leveling: {} is the return point now{}", town.name, saved.err().map(|e| format!(" (not saved: {e:#})")).unwrap_or_default()));
            let level = w.me.level.min(255) as u8;
            // The new home town regroups through the plan (groups.rs): its own spot until then.
            self.group = None;
            self.party_set = None;
            if let Some(pick) = self.choose_spot(w, &town.arrival, now) {
                let reason = self.spot_why();
                self.move_spot(w, &pick, now, &format!("level {level} in {}", town.name), &reason);
            }
            if self.profile.town.enabled {
                self.start_round(now);
            } else {
                self.start_walk(w, now);
            }
            return None;
        }
        // The town's statue by its ref; else the nearest teleport structure within reach (on the
        // landing spot that can only be the statue, whatever ref the game spawned it with).
        let statue = w.ents.iter().find(|(_, e)| e.ref_id == gate_ref).or_else(|| {
            w.ents
                .iter()
                .filter(|(_, e)| e.kind == Kind::Teleport)
                .filter_map(|(g, e)| w.me.pos.dist(&e.pos).filter(|d| *d <= APPOINT_RANGE + 50.0).map(|d| (d, (g, e))))
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, x)| x)
        });
        let Some((&gid, e)) = statue else {
            // Not in view yet (the landing can be past the game's view of it): step toward where
            // the town data puts it, until it spawns.
            let gate_pos = town.services.get("gate").map(|s| s.pos);
            if now.duration_since(since) <= APPOINT_FIND {
                if let Some(g) = gate_pos.filter(|g| w.me.pos.dist(g).is_some_and(|d| d > 60.0)) {
                    if self.last_home.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(1500)) {
                        self.last_home = Some(now);
                        self.move_id += 1;
                        return Some(cmd::move_to(self.move_id, cmd::toward(&w.me.pos, &g, 300.0)));
                    }
                }
                return None;
            }
            {
                // What the game shows here, for the log: teleports and structures with their refs.
                let near: Vec<String> = w
                    .ents
                    .values()
                    .filter(|e| matches!(e.kind, Kind::Teleport | Kind::Structure | Kind::Npc))
                    .filter_map(|e| w.me.pos.dist(&e.pos).filter(|d| *d <= 2000.0).map(|d| format!("{:?} {} at {:.0}", e.kind, e.ref_id, d)))
                    .take(12)
                    .collect();
                self.event(format!("leveling: no world statue {gate_ref} in view at {:04x}:{:.0},{:.0} ({} objects; nearby: {})", w.me.pos.region, w.me.pos.x, w.me.pos.z, w.ents.len(), if near.is_empty() { "none".into() } else { near.join(", ") }));
                self.move_failed_now("the world statue is not in view", now);
                self.start_walk(w, now);
            }
            return None;
        };
        if w.me.pos.dist(&e.pos).is_none_or(|d| d > APPOINT_RANGE) {
            if self.last_home.is_some_and(|t| now.duration_since(t) < Duration::from_millis(1500)) {
                return None;
            }
            self.last_home = Some(now);
            self.move_id += 1;
            return Some(cmd::move_to(self.move_id, cmd::toward(&w.me.pos, &e.pos, 300.0)));
        }
        if let Some(s) = sent {
            if now.duration_since(s) < APPOINT_ANSWER {
                return None;
            }
            if tries + 1 >= APPOINT_TRIES {
                self.move_failed_now("the world statue did not set the return point", now);
                self.start_walk(w, now);
                return None;
            }
            // Try again from a fresh selection (the server checks the selection, not a menu).
            set(&mut self.town_move, MovePhase::Appoint { since, selected: None, sent: None, tries: tries + 1 });
            return None;
        }
        if w.target != Some(gid) || w.target_caps & 0x40 == 0 {
            if selected.is_some_and(|t| now.duration_since(t) < Duration::from_secs(2)) {
                return None;
            }
            if selected.is_some() && w.target == Some(gid) && w.target_caps & 0x40 == 0 {
                self.move_failed_now("this world statue offers no return point", now);
                self.start_walk(w, now);
                return None;
            }
            set(&mut self.town_move, MovePhase::Appoint { since, selected: Some(now), sent: None, tries });
            self.selected = Some(gid);
            return Some(cmd::select(gid));
        }
        let _ = refs;
        set(&mut self.town_move, MovePhase::Appoint { since, selected, sent: Some(now), tries });
        self.appoint_base = w.combat.return_points;
        self.event(format!("leveling: make the {} world statue the return point", town.name));
        Some(cmd::appoint_return(gid))
    }

    /// The pickup pet (cossummoning.go): with none out and the summoner in the bag, use it
    /// (0x75BD, instant). Never while the summoner says the pet is out: the same use dismisses it.
    /// Level 5 and up, out of combat. The summon counts once the pet shows within 8 s; else it is
    /// tried again after 30 s, then 60 s, and after three tries in 10 minutes.
    pub(crate) fn pet_tick(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        let note = |b: &mut Self, n: &str| {
            if b.pet_note != n {
                b.pet_note = n.to_string();
                b.event(format!("pet: {n}"));
            }
        };
        if crate::loot::pickup_pet(w).is_some() {
            if self.pet_pending.take().is_some() {
                note(self, "pickup pet out");
            }
            self.pet_tries = 0;
            self.pet_next = None;
            return None;
        }
        if w.me.level < 5 || w.me.dead || w.combat.teleporting || self.item_sent.is_some() || self.scroll.is_some() {
            return None;
        }
        if w.combat.attackers.values().any(|t| now.duration_since(*t) < Duration::from_secs(6)) {
            return None;
        }
        if let Some(at) = self.pet_pending {
            if now.duration_since(at) < Duration::from_secs(8) {
                return None;
            }
            self.pet_pending = None;
            let wait = if self.pet_tries >= 3 { 600 } else { 30 * self.pet_tries as u64 };
            if self.pet_tries >= 3 {
                self.pet_tries = 0;
            }
            self.pet_next = Some(now + Duration::from_secs(wait));
            let code = w.combat.item_reply.filter(|(t, ok, _)| *t >= at && !ok).map(|(_, _, c)| format!(" (refused {c:#04x})")).unwrap_or_default();
            note(self, &format!("the pet did not show{code}; trying again later"));
        }
        if self.pet_next.is_some_and(|t| now < t) {
            return None;
        }
        let summoner = w.bag.range(w.equipment_slots..).find_map(|(k, s)| {
            let tf = refs.item(s.ref_id)?.type_flags;
            crate::mall::is_pickup_summoner(tf).then_some((*k, tf, s.cos))
        });
        let Some((slot, tf, cos)) = summoner else {
            note(self, "no pickup pet in the bag yet (the Item Mall buys one)");
            return None;
        };
        match cos {
            // Out already: the pet is on its way into view; a use would send it away.
            Some((2, _)) => return None,
            Some((4, _)) => {
                note(self, "the pickup pet is dead (Grass of life revives it)");
                return None;
            }
            Some((3, rental)) if rental <= 0 => {
                note(self, "the pickup pet's time is up (an extension clock renews it)");
                return None;
            }
            _ => {}
        }
        self.pet_tries += 1;
        self.pet_pending = Some(now);
        self.item_sent = Some(now);
        self.pet_note.clear();
        self.event("pet: summoning the pickup pet".into());
        Some(cmd::use_item(slot, tf))
    }

    /// Without a movement-speed buff, the beginner's +100% scroll from the bag (item
    /// 24198, buff 31107, one hour; never a paid scroll). The use counts once the buff shows within
    /// 8 s; else it is tried again after 30 s, then 60 s, and given up after three tries.
    pub(crate) fn speed_tick(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        const ITEM: u32 = 24198;
        const BUFFS: [u32; 2] = [31107, 5411];
        let note = |b: &mut Self, n: &str| {
            if b.speed_note != n {
                b.speed_note = n.to_string();
                b.event(format!("speed scroll: {n}"));
            }
        };
        if w.combat.buffs.values().any(|(sk, until)| BUFFS.contains(sk) && until.is_none_or(|u| u > now)) {
            if self.speed_pending.take().is_some() {
                note(self, "+100% movement speed on");
            }
            self.speed_tries = 0;
            self.speed_next = None;
            return None;
        }
        if self.item_sent.is_some() || w.combat.teleporting || self.scroll.is_some() {
            return None;
        }
        if let Some(at) = self.speed_pending {
            if now.duration_since(at) < Duration::from_secs(8) {
                return None;
            }
            self.speed_pending = None;
            self.speed_next = Some(now + Duration::from_secs(30 * self.speed_tries as u64));
            note(self, "the buff did not show; trying again later");
        }
        if self.speed_tries >= 3 {
            note(self, "not confirmed after 3 tries; switch it off and on to try again");
            return None;
        }
        if self.speed_next.is_some_and(|t| now < t) {
            return None;
        }
        let Some((slot, tf)) = w.bag.range(w.equipment_slots..).find(|(_, s)| s.ref_id == ITEM && s.qty > 0).and_then(|(k, s)| refs.item(s.ref_id).map(|i| (*k, i.type_flags))) else {
            note(self, "no beginner speed scroll in the bag");
            return None;
        };
        self.speed_tries += 1;
        self.speed_pending = Some(now);
        self.item_sent = Some(now);
        self.speed_note.clear();
        Some(cmd::use_item(slot, tf))
    }

    /// The return point's town key (or the nearest town's).
    pub(crate) fn home_key(&self, w: &World) -> Option<String> {
        if let Some(k) = &self.profile.home_town {
            return Some(k.clone());
        }
        town::towns().iter().filter_map(|t| w.me.pos.dist(&t.arrival).map(|d| (d, t))).min_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, t)| t.key.clone())
    }

    /// leveling.rs gear_plan for a town, within the gold above the reserve.
    pub(crate) fn gear_plan(&self, w: &World, refs: &RefView, town: Option<&str>) -> Vec<crate::leveling::GearBuy> {
        let (Some(town), Some(who)) = (town, crate::leveling::who(w.me.model_ref)) else { return vec![] };
        let l = &self.profile.leveling;
        // Auto-equip on: a carried piece it would wear counts against the NPC piece (equip.rs).
        let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
        let kept = |id: u32, i: &crate::refs::ItemRef| rules.kept(id, i);
        let carried: Option<&dyn Fn(u32, &crate::refs::ItemRef) -> bool> = self.profile.town.auto_equip.then_some(&kept);
        crate::leveling::gear_plan(crate::leveling::data(), town, w, refs, w.me.level.min(255) as u8, who, l.accessories, w.me.gold.saturating_sub(l.reserve), carried)
    }

    /// A town trip when the home town has a better
    /// piece than one worn (fills alone never start one), once per plan, and not while the next
    /// tier is still opening.
    pub(crate) fn gear_due(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<String> {
        let l = &self.profile.leveling;
        if !l.on || !l.gear || self.gear_check.is_some_and(|t| now.duration_since(t) < Duration::from_secs(20)) {
            return None;
        }
        self.gear_check = Some(now);
        let home = self.home_key(w)?;
        let who = crate::leveling::who(w.me.model_ref)?;
        let plan = self.gear_plan(w, refs, Some(&home));
        if !crate::leveling::gear_trip(&plan) || crate::leveling::unlocking(crate::leveling::data(), &home, w.me.level.min(255) as u8, who) {
            return None;
        }
        let key = plan.iter().map(|g| format!("{}:{}", g.socket, g.ref_id)).collect::<Vec<_>>().join(",");
        if key == self.gear_key {
            return None;
        }
        self.gear_key = key;
        Some(format!("new gear for level {}", w.me.level))
    }

    /// Where leveling's spots are measured from: the return point's town once
    /// known, else the town nearest the character.
    pub(crate) fn home_pos(&self, w: &World) -> Pos {
        let towns = town::towns();
        if let Some(t) = self.profile.home_town.as_ref().and_then(|k| towns.iter().find(|t| &t.key == k)) {
            return t.arrival;
        }
        towns
            .iter()
            .filter_map(|t| w.me.pos.dist(&t.arrival).map(|d| (d, t)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, t)| t.arrival)
            .unwrap_or(w.me.pos)
    }

    /// A death at leveling's spot: one too many there (leveling.rs DEATH_SKIP) passes over the spot for the session and hunting moves to the next one. Deaths
    /// away from the spot (on the road, in another place) do not count. True when this death passed
    /// over the spot (the resurrection scroll is not used there then).
    pub(crate) fn spot_death(&mut self, w: &World, now: Instant) -> bool {
        if !self.profile.leveling.spots_on() {
            return false;
        }
        let Some(cur) = &self.spots.current else { return false };
        let near = (self.profile.radius * 2.0).max(500.0);
        if !w.me.pos.dist(&cur.spot.pos).is_some_and(|d| d <= near) {
            return false;
        }
        let Some(gone) = self.spots.died(now) else { return false };
        let follows = self.following().is_some();
        // A leveling group's member: the leader is told (advance_spot flags) and moves the group.
        let next = self.advance_spot(w, "deaths", now);
        self.event(format!(
            "leveling: died {} times at the level {} spot within {} minutes; {}",
            crate::leveling::DEATH_SKIP,
            gone.spot.level,
            crate::leveling::DEATH_WINDOW.as_secs() / 60,
            if follows {
                "told the group leader"
            } else if next.is_none() {
                "skipping it for this session (no other spot)"
            } else {
                "skipping it for this session"
            }
        ));
        if let Some(next) = next {
            self.move_spot(w, &next, now, "leveling", &format!("died {} times", crate::leveling::DEATH_SKIP));
        }
        true
    }

    /// The process-wide registry (leveling.rs claim): this character hunts at this spot now.
    pub(crate) fn claim_spot(&mut self, w: &World, key: &str, now: Instant) {
        if w.me.name.is_empty() {
            return;
        }
        crate::leveling::claim(&w.me.name, key, now);
        self.spot_claim = Some(now);
        self.claim_name = Some(w.me.name.clone());
    }

    pub(crate) fn release_spot(&mut self) {
        if let Some(name) = self.claim_name.take() {
            crate::leveling::release(&name);
        }
        self.spot_claim = None;
    }

    /// Leveling's empty spot (characters crowding a few spots clear them for each other): at the spot,
    /// alive, not walking and not in a town round (the caller: hunting, no walk, trip, move or weapon cycle; spots near a town's walls
    /// count, so no town test), no monster targeted, hitting us or looted for EMPTY_SPOT passes over
    /// the spot for the session, as `advance`. A fresh arrival (any time away from the spot) starts the clock again.
    pub(crate) fn empty_spot(&mut self, w: &World, now: Instant) -> bool {
        // A carried member hunts nothing itself: the carrier's spot is the carrier's to judge.
        if self.group.as_ref().is_some_and(|v| v.carried()) {
            self.spot_idle = None;
            return false;
        }
        let at_spot = self.spots.current.as_ref().is_some_and(|c| c.spot.pos.region == self.center.region && c.spot.pos.x == self.center.x && c.spot.pos.z == self.center.z)
            && w.me.pos.dist(&self.center).is_some_and(|d| d <= self.profile.radius);
        if !at_spot {
            self.spot_idle = None;
            return false;
        }
        // A party member fighting here counts too (a leveling group shares the spot).
        let busy = self.target.is_some()
            || self.looter.looting()
            || w.combat.attackers.values().any(|t| now.saturating_duration_since(*t) < Duration::from_secs(6))
            || w.combat.party_hit.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(6));
        if busy {
            self.spot_idle = Some(now);
            return false;
        }
        let since = *self.spot_idle.get_or_insert(now);
        // The minimum stay first (SPOT_MIN_STAY; the clock keeps running meanwhile).
        if now.saturating_duration_since(since) < crate::leveling::EMPTY_SPOT || self.staying(now) {
            return false;
        }
        self.spot_idle = Some(now);
        let mins = now.saturating_duration_since(since).as_secs() / 60;
        if self.following().is_some() {
            self.advance_spot(w, "no monsters", now);
            self.event(format!("leveling: no monsters here for {mins} minutes; told the group leader"));
            return false;
        }
        match self.advance_spot(w, "", now) {
            Some(next) => {
                self.event(format!("leveling: no monsters here for {mins} minutes; moving to another spot"));
                self.move_spot(w, &next, now, "leveling", &format!("empty for {mins} minutes"));
                true
            }
            None => {
                self.event(format!("leveling: no monsters here for {mins} minutes and no other spot; staying"));
                false
            }
        }
    }

    /// Publish this character's resurrection capability/state so peers in the same party know who can raise.
    fn report_caster(&mut self, w: &World, refs: &RefView, now: Instant) {
        if w.social.leader == 0 || w.me.name.is_empty() {
            if let Some(name) = self.caster_name.take() {
                crate::party::forget_caster(&name);
            }
            return;
        }
        let hunting_free = !w.me.dead && !w.combat.teleporting && self.mode == Mode::Hunting && self.walk.is_none() && self.travel.is_none() && self.town_move.is_none() && self.swap.is_none();
        let skill = crate::raise::best_raise(w, refs).filter(|_| self.profile.party.auto_res);
        let ready = hunting_free
            && skill.as_ref().is_some_and(|(id, s)| {
                !crate::gear::mismatch(w, refs, s)
                    && crate::party::under_pressure(w, now).is_none()
                    && w.combat.ready_at.get(&crate::world::cooldown_key(refs, *id)).is_none_or(|t| now >= *t)
                    && (w.me.mp as u64) >= s.mp as u64 + s.mp_percent as u64 * w.me.max_mp as u64 / 100
            });
        let handling = self.party.active_raise_target(now);
        let skipped = self.party.skipped_raise_targets(now);
        crate::party::report_caster(w.social.leader, &w.me.name, crate::party::CasterReport::new(ready || handling.is_some(), handling, skipped));
        self.caster_name = Some(w.me.name.clone());
    }

    /// Leveling parties (groups.rs), every REPORT_EVERY: report this character to the plan, take
    /// its place there and the party settings that place gives (sparse log lines on a change).
    pub(crate) fn group_tick(&mut self, w: &World, now: Instant) {
        if w.me.gid == 0 || w.me.name.is_empty() || self.group_report.is_some_and(|t| now.saturating_duration_since(t) < crate::groups::REPORT_EVERY) {
            return;
        }
        self.group_report = Some(now);
        let p = &self.profile.party;
        let main = (p.join_main && !p.main_name.is_empty()).then(|| p.main_name.clone());
        // A main to join wins over leveling groups; it is still reported, so the main stays out too.
        let wants = self.profile.leveling.on && p.level_groups && main.is_none();
        if !wants && main.is_none() && self.group_name.is_none() {
            return;
        }
        crate::groups::report(
            crate::groups::Report {
                name: w.me.name.clone(),
                level: w.me.level.min(255) as u8,
                town: self.home_key(w),
                alive: !w.me.dead,
                wants,
                main,
                spot: self.report_spot(w),
                arrived: self.spot_here,
            },
            now,
        );
        self.group_name = Some(w.me.name.clone());
        let view = if wants { crate::groups::view(&w.me.name, now) } else { None };
        // The place changed (leader, role, or the leader's members): a log line, and a new plan
        // generation when the role or the leader changed.
        let place = |v: &Option<crate::groups::View>| v.as_ref().map(|v| (v.lead, v.solo(), v.leader.clone()));
        let members = |v: &Option<crate::groups::View>| v.as_ref().filter(|v| v.lead).map(|v| v.members.clone());
        let (old_place, new_place) = (place(&self.group), place(&view));
        if old_place != new_place || members(&self.group) != members(&view) {
            if old_place != new_place {
                self.group_plan += 1;
                // A walk to the old group's spot (a leader gone to another town leaves its spot
                // behind, across the map) stops: the spot check picks for the new place.
                if self.mode == Mode::Hunting && self.town_move.is_none() && self.walk.as_ref().is_some_and(|wk| wk.label == "the hunting spot") {
                    self.walk = None;
                    self.spot_check = None;
                }
            }
            let changed = if self.group.is_some() { "group changed: " } else { "" };
            let line = match &view {
                Some(v) if v.carry && v.lead => {
                    self.event(format!("carry: carrying {} (exp share on; hunting at its own level)", v.members.iter().filter(|m| **m != v.leader).cloned().collect::<Vec<_>>().join(", ")));
                    None
                }
                Some(v) if v.carried() => {
                    let at = v.leader_spot.as_ref().map(|p| format!("the level {} spot {}", p.spot.level, p.key)).unwrap_or_else(|| "its spot".into());
                    self.event(format!("carry: carried by {} at {at}; no attacks, standing off {}-{} from it", v.leader, crate::groups::STANDOFF_MIN, crate::groups::STANDOFF_MAX));
                    None
                }
                Some(v) if v.solo() => Some(format!("{changed}no leveling group within {} levels; hunting alone", crate::groups::LEVEL_GAP)),
                Some(v) if v.lead => Some(format!("{changed}leading {} (members: {})", v.title(), v.members.iter().filter(|m| **m != v.leader).cloned().collect::<Vec<_>>().join(", "))),
                Some(v) => Some(format!("{changed}joining {}'s group", v.leader)),
                None if self.group.is_some() => Some("group changed: no leveling group; the profile's party settings".into()),
                None => None,
            };
            if let Some(l) = line {
                self.event(format!("party: {l}"));
            }
        }
        self.party_set = view.as_ref().map(|v| v.settings(&self.profile.party, self.group_plan));
        self.group = view;
    }

    /// The spot reported to the plan (groups.rs Report.spot): leveling's, or for a character whose
    /// spot is set by hand (leveling's spot moves off: a carrier played by hand), its hunt center.
    pub(crate) fn report_spot(&self, w: &World) -> Option<crate::leveling::Pick> {
        if self.profile.leveling.spots_on() {
            return self.spots.current.clone();
        }
        let p = self.center;
        let level = w.me.level.min(255) as u8;
        Some(crate::leveling::Pick {
            spot: crate::leveling::Spot { pos: p, level, low: level, high: level, spawns: 0 },
            key: format!("{}:{}:{}", p.region, p.x, p.z),
            score: 0.0,
        })
    }

    /// A carry group's carried member (groups.rs carry): it never attacks first and never loots;
    /// it stands off from the carrier (groups.rs standoff: 300-600 away, on the side away from the
    /// monsters, within 900) and follows it. Hit, it fights back (the hunt's own targeting, the
    /// attackers only). Some(frames): handled this tick; None: on to the fight. Buffs, potions and
    /// town trips run before this as for every character.
    pub(crate) fn carry_tick(&mut self, w: &World, nav: Option<&Product>, now: Instant) -> Option<Vec<Frame>> {
        let leader = self.group.as_ref().filter(|v| v.carried())?.leader.clone();
        let hitting = |g: &u32| w.combat.attackers.get(g).is_some_and(|t| now.saturating_duration_since(*t) < Duration::from_secs(6)) && w.ents.get(g).is_some_and(|e| !e.dead);
        if self.target.is_some_and(|g| !hitting(&g)) {
            self.target = None;
        }
        if combat::being_hit(w, now, Duration::from_secs(6)) {
            if !self.carry_fight {
                self.carry_fight = true;
                self.event("carry: attacked; fighting back".into());
            }
            return None;
        }
        self.carry_fight = false;
        let carrier = w
            .ents
            .values()
            .find(|e| e.kind == Kind::Player && !e.dead && e.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&leader)))
            .map(|e| e.pos);
        // Not in sight: to the carrier's spot (the hunt center), as any hunt goes back to it.
        let Some(c) = carrier else { return Some(trips::home_step(self, w, nav, now).into_iter().collect()) };
        let d = w.me.pos.dist(&c).unwrap_or(f32::INFINITY);
        if d > crate::groups::CARRY_LEASH {
            if !self.carry_far {
                self.carry_far = true;
                self.event(format!("carry: out of range of {leader} ({} away); moving closer", d.round()));
            }
        } else if d <= crate::groups::STANDOFF_MAX {
            self.carry_far = false;
        }
        let mobs: Vec<Pos> = w.ents.values().filter(|e| e.kind == Kind::Monster && !e.dead).map(|e| e.pos).collect();
        let Some(to) = crate::groups::standoff(&c, &w.me.pos, &mobs) else { return Some(vec![]) };
        if self.carry_move.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(1500)) {
            return Some(vec![]);
        }
        self.carry_move = Some(now);
        self.move_id += 1;
        Some(vec![cmd::move_to(self.move_id, cmd::toward(&w.me.pos, &to, 600.0))])
    }

    /// A leveling group's member: Some(the leader's spot, None while it has none).
    pub(crate) fn following(&self) -> Option<Option<crate::leveling::Pick>> {
        self.group.as_ref().filter(|v| !v.lead && !v.solo()).map(|v| v.leader_spot.clone())
    }

    /// The character's leveling party (not counted as crowding the spot).
    pub(crate) fn mates(&self) -> Vec<String> {
        self.group.as_ref().map(|v| v.members.clone()).unwrap_or_default()
    }

    /// The level spots are chosen for.
    pub(crate) fn spot_level(&self, w: &World) -> u8 {
        match &self.group {
            // A carry group's spot is the carrier's own level's (groups.rs).
            // A group hunts at its highest member's level.
            Some(v) if v.lead && !v.solo() && !v.carry => v.max,
            _ => w.me.level.min(255) as u8,
        }
    }

    /// Leveling's spot (Spots::spot_with): a group member's is the leader's spot.
    pub(crate) fn choose_spot(&mut self, w: &World, home: &Pos, now: Instant) -> Option<crate::leveling::Pick> {
        if let Some(lead) = self.following() {
            let pick = lead?;
            self.spots.current = Some(pick.clone());
            self.spots.why = Some("the leader moved".into());
            return Some(pick);
        }
        let (level, mates) = (self.spot_level(w), self.mates());
        self.spots.avoid = crate::leveling::unreachable(now);
        self.spots.staying = self.staying(now);
        self.spots.waiting = self.leader_waits(now);
        let pick = self.spots.spot_with(&crate::leveling::data().spots, level, home, &w.me.pos, &self.center, &crowd(w, &mates, now));
        pick
    }

    /// Leveling's next spot (Spots::advance_with). A group member advances nothing: with `why` it
    /// flags the leader's spot for the leader (groups.rs flag).
    pub(crate) fn advance_spot(&mut self, w: &World, why: &str, now: Instant) -> Option<crate::leveling::Pick> {
        if self.following().is_some() {
            if let Some(c) = self.spots.current.as_ref().filter(|_| !why.is_empty()) {
                crate::groups::flag(&w.me.name, &c.key, why, now);
            }
            return None;
        }
        let (home, level, mates) = (self.home_pos(w), self.spot_level(w), self.mates());
        self.spots.avoid = crate::leveling::unreachable(now);
        let next = self.spots.advance_with(&crate::leveling::data().spots, level, &home, &w.me.pos, &self.center, &crowd(w, &mates, now));
        next
    }

    /// A walk to leveling's spot gave up: the fleet's unreachable memory (leveling.rs walk_failed)
    /// hears of it, and says once when the spot becomes unreachable for every character.
    pub(crate) fn fleet_walk_failed(&mut self, w: &World, now: Instant) {
        let Some(cur) = self.spots.current.clone() else { return };
        let at_center = cur.spot.pos.region == self.center.region && cur.spot.pos.x == self.center.x && cur.spot.pos.z == self.center.z;
        if !at_center || w.me.name.is_empty() {
            return;
        }
        if crate::leveling::walk_failed(&w.me.name, &cur.key, now) {
            self.event(format!(
                "leveling: the level {} spot at {} could not be reached by {} characters within an hour; every character skips it for {} hours",
                cur.spot.level,
                cur.key,
                crate::leveling::UNREACHABLE_CHARS,
                crate::leveling::UNREACHABLE_FOR.as_secs() / 3600
            ));
        }
    }

    /// Within SPOT_MIN_STAY of arriving at the spot in use, or not arrived there yet (leveling.rs).
    pub(crate) fn staying(&self, now: Instant) -> bool {
        let Some(cur) = &self.spots.current else { return false };
        !self.spots.arrived.as_ref().is_some_and(|(k, t)| *k == cur.key && now.saturating_duration_since(*t) >= crate::leveling::SPOT_MIN_STAY)
    }

    /// A leveling group's leader whose member is still walking to its spot (groups.rs View::away),
    /// within LEADER_WAIT of its last move: the spot is kept (Spots::waiting).
    pub(crate) fn leader_waits(&self, now: Instant) -> bool {
        self.group.as_ref().is_some_and(|v| v.lead && !v.solo() && !v.away.is_empty()) && self.spot_moved.is_some_and(|t| now.saturating_duration_since(t) < crate::groups::LEADER_WAIT)
    }

    /// Why the last choice moved the hunt (Spots::why), for move_spot's log line.
    pub(crate) fn spot_why(&self) -> String {
        self.spots.why.clone().filter(|w| !w.is_empty()).unwrap_or_else(|| "a new spot".into())
    }

    /// At leveling's spot: the walk there ended (arrived, or
    /// attacked near it: the walk's end sets `spot_here`), or standing inside the radius with no
    /// walk or trip under way. Then the spot is arrived at for the group (groups.rs
    /// Report.arrived) and its SPOT_MIN_STAY runs from the first arrival there. Leaving (away
    /// past ATTACKED_NEAR radii, out of the hunt, dead, another spot) clears `spot_here`.
    pub(crate) fn note_spot(&mut self, w: &World, now: Instant) {
        let c = self.center;
        let key = self.spots.current.as_ref().filter(|p| p.spot.pos.region == c.region && p.spot.pos.x == c.x && p.spot.pos.z == c.z).map(|p| p.key.clone());
        let d = w.me.pos.dist(&c);
        let near = self.mode == Mode::Hunting && !w.me.dead && d.is_some_and(|d| d <= self.profile.radius * ATTACKED_NEAR);
        let Some(key) = key.filter(|_| near) else {
            self.spot_here = false;
            return;
        };
        let walking = self.walk.as_ref().is_some_and(|wk| wk.label == "the hunting spot") || self.travel.is_some();
        if !self.spot_here && !walking && d.is_some_and(|d| d <= self.profile.radius) {
            self.spot_here = true;
        }
        if self.spot_here && self.spots.arrived.as_ref().is_none_or(|(k, _)| *k != key) {
            self.spots.arrived = Some((key, now));
        }
    }

    /// Leveling's new spot becomes the hunting spot, saved in the profile as
    /// "Set spot here" would; the hunt walks there when it is far. `reason` is why the
    /// hunt moves, in the log line.
    pub(crate) fn move_spot(&mut self, w: &World, pick: &crate::leveling::Pick, now: Instant, why: &str, reason: &str) {
        let p = pick.spot.pos;
        self.claim_spot(w, &pick.key, now);
        self.spot_moved.get_or_insert(now);
        if p.region == self.center.region && p.x == self.center.x && p.z == self.center.z {
            return;
        }
        self.spot_moved = Some(now);
        self.spot_here = false;
        self.center = p;
        self.profile.center = Some(p);
        self.target = None;
        // A new spot: its empty-spot clock starts on arrival, and the trap breaker starts afresh.
        self.spot_idle = None;
        self.clear_trap();
        let saved = crate::profile_edit::edit(&w.me.name, &[("hunt.center".into(), serde_json::json!({ "regionId": p.region, "x": p.x, "y": p.y, "z": p.z }))]);
        self.event(format!(
            "{why}: hunting moves to a level {} spot ({} spawns; {reason}){}",
            pick.spot.level,
            pick.spot.spawns,
            saved.err().map(|e| format!("; not saved: {e:#}")).unwrap_or_default()
        ));
    }

    /// One heal or party buff on the party or the character, or nothing.
    pub(crate) fn support(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Vec<Frame>> {
        let s = self.profile.support.clone();
        if !s.enabled || self.item_sent.is_some() {
            return None;
        }
        let members = support::members(w, s.range);
        let note = if members.len() == 1 && !s.heal.self_too && !s.mp_heal.self_too && s.buffs.is_empty() { "not in a party" } else { "" };
        if note != self.support_note {
            self.support_note = note.to_string();
            if !note.is_empty() {
                self.event(format!("party support: {note}"));
            }
        }
        if note == "not in a party" {
            return None;
        }
        // Heals first; a party buff only when no heal is due.
        let mut book = std::mem::take(&mut self.support_buffs);
        let party: Vec<u32> = members.iter().map(|m| m.gid).filter(|g| *g != 0).collect();
        book.settle(now, &party, &|gid, key| buff_shows(w, refs, gid, key, now));
        let skills = SupportSkills { bot: self, w, refs, now };
        let heal = support::choose(&s, &members, &skills);
        let pick = if heal.is_none() { support::choose_buff(&s, &members, &skills, &book, now) } else { Default::default() };
        let mut lines = vec![];
        for id in &pick.other_weapon {
            let Some(sk) = refs.skill(*id) else { continue };
            let why = gear::mismatch_text(w, refs, sk).unwrap_or_else(|| "needs a different weapon".into());
            lines.push((
                format!("weapon:{id}"),
                format!("party buff: {} {why}, so it is not cast; it will be cast with a weapon change in a later version", sk.name),
            ));
        }
        self.support_buffs = book;
        for (key, line) in lines {
            self.event_once(key, line);
        }
        let is_buff = heal.is_none();
        let cast = heal.or(pick.cast)?;
        let sk = refs.skill(cast.skill)?.clone();
        // The game refuses a heal the worn weapon cannot cast; say so once (it is still tried).
        // Party casts do not join the weapon cycle yet.
        if let Some(why) = gear::mismatch_text(w, refs, &sk).filter(|_| !is_buff) {
            self.event_once(format!("weapon:{}", cast.skill), format!("party support: {} {why}", sk.name));
        }
        self.note_unswappable(refs, cast.skill);
        // Select the member and cast at them; a skill without a target is
        // simply cast (at ourselves when it needs a target). Held max(800, action) + 300 ms.
        let hold = sk.action_ms.max(if sk.action_ms == 0 { 1000 } else { 800 }) + 300;
        let mut out = vec![];
        let target = if sk.target_required && !cast.member.me {
            out.push(cmd::select(cast.member.gid));
            self.selected = Some(cast.member.gid);
            Some(cast.member.gid)
        } else {
            sk.target_required.then_some(w.me.gid)
        };
        self.press(cast.skill, target.unwrap_or(0), hold, now);
        out.push(cmd::skill(cast.skill, target));
        if is_buff {
            let key = buff_key(refs, cast.skill);
            self.support_buffs.cast(cast.member.gid, key, now);
            self.party_buff_press = Some((now, cast.member.gid, key));
            self.event(format!("party buff: {} on {}", sk.name, cast.why));
        } else {
            self.event(format!("party support: {}", cast.why));
        }
        Some(out)
    }

    /// The weapon kinds the buff weapon cycle needs, as `combat::buffs` would ask for them, for the town round to keep
    /// the weapon (town_rules.rs `buff_kept`).
    pub(crate) fn refresh_buff_weapons(&mut self, w: &World, refs: &RefView) {
        let mut kinds: Vec<Vec<u8>> = vec![];
        if self.profile.buff_swap {
            for (id, group, _) in &self.profile.buffs {
                let Some(sk) = self.learned(w, refs, *id, *group).and_then(|l| refs.skill(l)) else { continue };
                if let Some(k) = gear::needs(sk).filter(|k| !sk.ground && !kinds.contains(k)) {
                    kinds.push(k);
                }
            }
        }
        if self.profile.town.buff_weapons != kinds {
            self.profile.town.buff_weapons = kinds;
        }
    }

    pub(crate) fn buff(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        let swap_due = match combat::buffs(self, w, refs, now) {
            Buffs::Wait => return None,
            Buffs::Cast(f) => return Some(f),
            Buffs::OtherWeapon(due) => due,
        };
        // Buffs that need another weapon: one cycle per weapon kind set, only while nothing hits us
        // and no cast/action is open on the server (0xB06D moves fail while action_open).
        let quiet = !w.combat.attackers.values().any(|t| now.duration_since(*t) < Duration::from_secs(4));
        let may_swap = !w.combat.action_open && self.busy_until.is_none_or(|t| now >= t);
        if let Some((_, kinds)) = swap_due.first().cloned() {
            if quiet && may_swap && self.swap_skip_until.is_none_or(|t| now >= t) {
                let buffs: Vec<u32> = swap_due.iter().filter(|(_, k)| *k == kinds).map(|(id, _)| *id).collect();
                match Swap::start(w, refs, &kinds, buffs, now) {
                    Ok(swap) => {
                        self.event(format!("weapon cycle for {} buff(s)", swap_due.iter().filter(|(_, k)| *k == kinds).count()));
                        self.home_gear = swap.home();
                        self.combat_gear = swap.home();
                        self.swap = Some(swap);
                        self.target = None;
                        self.last_buff = Some(now);
                        // Stand still first.
                        self.move_id += 1;
                        return Some(cmd::move_to(self.move_id, w.me.pos));
                    }
                    Err(why) => {
                        self.event(format!("weapon cycle skipped: {why}"));
                        self.swap_skip_until = Some(now + Duration::from_secs(120));
                    }
                }
            }
        }
        None
    }

    /// While hunting: when slot 6 is empty, or holds a weapon none of the attack rotation's skills
    /// can be cast with (admit.weaponKinds), wear one from the bag that can: the remembered combat
    /// weapon first, else the best fitting one (with a bag shield when it is one-handed). Only after
    /// 4 s without attackers, at most every 30 s.
    pub(crate) fn weapon_guard(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        if self.mode != Mode::Hunting || self.swap.is_some() || self.item_sent.is_some() || self.walk.is_some() || self.travel.is_some() || self.town_move.is_some() || w.combat.action_open {
            return None;
        }
        if self.guard_at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(30)) {
            return None;
        }
        // The weapon kinds each rotation skill needs (skills any weapon casts do not count).
        let mut needs: Vec<Vec<u8>> = vec![];
        for (id, group) in self.profile.rotations.values().flatten().copied().collect::<Vec<_>>() {
            let Some(id) = self.learned(w, refs, id, group) else { continue };
            self.note_unswappable(refs, id);
            if let Some(k) = refs.skill(id).and_then(gear::needs) {
                if !needs.contains(&k) {
                    needs.push(k);
                }
            }
        }
        if needs.is_empty() {
            return None;
        }
        let score = |tf: u32| if gear::is_weapon(tf) { needs.iter().filter(|k| k.contains(&gear::weapon_kind(tf))).count() } else { 0 };
        let worn = gear::tf_at(w, refs, gear::WEAPON_SLOT);
        if let Some((r, tf)) = worn.filter(|(_, tf)| score(*tf) > 0) {
            let _ = tf;
            self.combat_gear = Some((r, w.bag.get(&gear::OFFHAND_SLOT).map(|s| s.ref_id)));
            return None;
        }
        if w.combat.attackers.values().any(|t| now.duration_since(*t) < Duration::from_secs(4)) {
            return None;
        }
        self.guard_at = Some(now);
        let why = match worn {
            None => "no weapon worn".to_string(),
            Some((r, _)) => format!("{} cannot cast the attack skills", refs.item(r).map(|i| &*i.name).unwrap_or("the worn weapon")),
        };
        let in_bag = |r: u32| w.bag.range(w.equipment_slots..).any(|(_, s)| s.ref_id == r);
        let remembered = self.combat_gear.filter(|(r, _)| in_bag(*r) && refs.item(*r).is_some_and(|i| score(i.type_flags) > 0));
        let (weapon, offhand) = match remembered {
            Some(g) => g,
            None => {
                let best = w
                    .bag
                    .range(w.equipment_slots..)
                    .filter_map(|(slot, s)| {
                        let i = refs.item(s.ref_id)?;
                        let sc = score(i.type_flags);
                        (sc > 0).then_some((sc, i.fields.required_level[0], std::cmp::Reverse(*slot), s.ref_id, i.type_flags))
                    })
                    .max();
                let Some((_, _, _, r, tf)) = best else {
                    self.event(format!("weapon guard: {why}, and no bag weapon fits the attack skills"));
                    return None;
                };
                // A one-handed weapon takes a bag shield when nothing is in the off-hand.
                let shield = (gear::one_handed(gear::weapon_kind(tf)) && !w.bag.contains_key(&gear::OFFHAND_SLOT))
                    .then(|| w.bag.range(w.equipment_slots..).find(|(_, s)| refs.item(s.ref_id).is_some_and(|i| gear::is_shield(i.type_flags))).map(|(_, s)| s.ref_id))
                    .flatten();
                (r, shield)
            }
        };
        let name = refs.item(weapon).map(|i| i.name.to_string()).unwrap_or_else(|| format!("item {weapon}"));
        let from = w.bag.range(w.equipment_slots..).find(|(_, s)| s.ref_id == weapon).map(|(k, _)| *k).unwrap_or(0);
        self.event(format!(
            "weapon guard: {why}; wearing {}{name} from slot {from}{}",
            if remembered.is_some() { "the combat weapon " } else { "" },
            if offhand.is_some() { " with its shield" } else { "" }
        ));
        self.combat_gear = Some((weapon, offhand));
        self.swap = Some(Swap::wear(weapon, offhand, now));
        self.target = None;
        // Stand still first, as the weapon cycle does.
        self.move_id += 1;
        Some(cmd::move_to(self.move_id, w.me.pos))
    }

    pub(crate) fn name(&self, w: &World, refs: &RefView, g: u32) -> String {
        w.ents.get(&g).map(|e| e.name.as_deref().or(refs.obj(e.ref_id).map(|r| &*r.name)).unwrap_or("?").to_string()).unwrap_or_default()
    }

    /// A round from where the character stands: far from the town's arrival point (outside its
    /// walls, still within the town's reach), first the walk there along the game's routes (through
    /// a gate), then the round; the round's own short walks go straight and catch on walls.
    pub(crate) fn begin_round(&mut self, w: &World, now: Instant) {
        if let Some(t) = town::detect_town(&w.me.pos) {
            if w.me.pos.dist(&t.arrival).is_some_and(|d| d > ROUND_FROM) {
                if let Ok(walk) = Walk::start_routed(t.arrival, &w.me.pos, &format!("{} (for the town round)", t.name), now, ROUND_FROM) {
                    self.event(format!("town: walking into {} first ({} away)", t.name, w.me.pos.dist(&t.arrival).map(|d| d.round()).unwrap_or(0.0)));
                    self.walk = Some(walk);
                    self.round_after_walk = true;
                    self.mode = Mode::Hunting;
                    self.target = None;
                    return;
                }
            }
        }
        self.start_round(now);
    }

    pub(crate) fn start_round(&mut self, now: Instant) {
        self.event("town: starting the round".into());
        self.round = Some(Round::default());
        self.deposit_looked = false;
        self.gear_planned = false;
        self.mode = Mode::Town;
        self.walk = None;
        self.target = None;
        let _ = now;
    }

    pub(crate) fn town_tick(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Vec<Frame> {
        let mut out = vec![];
        // The gold deposit at the end of the round, then the way out as usual.
        if self.deposit.is_some() {
            return self.deposit_tick(w, refs, nav, now);
        }
        // Leveling: what this town's NPCs sell for the character, bought on this round.
        if !self.gear_planned && self.profile.leveling.on && self.profile.leveling.gear {
            self.gear_planned = true;
            let plan = self.gear_plan(w, refs, town::detect_town(&w.me.pos).map(|t| t.key.as_str()));
            if !plan.is_empty() {
                let names: Vec<String> = plan.iter().map(|g| format!("{} (level {})", refs.item(g.ref_id).map(|i| i.name.to_string()).unwrap_or_else(|| g.ref_id.to_string()), g.level)).collect();
                self.event(format!("leveling: gear to buy here: {}", names.join(", ")));
            }
            if let Some(r) = self.round.as_mut() {
                r.gear.buys = plan;
                r.gear.reserve = self.profile.leveling.reserve;
                r.gear.sell_old = self.profile.leveling.sell_old;
            }
        }
        // Gold storage takes items: decided once, when the round starts (a storage character
        // coming or going mid-round changes nothing until the next round).
        if self.round.as_ref().is_none_or(|r| !r.keeper_decided) {
            let to_keeper = self.items_to_keeper(w, now);
            let r = self.round.get_or_insert_with(Round::default);
            r.keeper_decided = true;
            r.to_keeper = to_keeper;
            r.held_for_keeper = std::mem::take(&mut self.held_for_keeper);
        }
        if let Some(r) = self.round.as_mut() {
            r.hunt_when_poor = self.profile.leveling.on;
            // Pieces the game refused to equip stay refused for the session.
            r.refused.extend(self.equip_bad.iter().cloned());
            // Items the game would not trade stay with the warehouse for the session.
            r.untradeable.extend(self.trade_bad.iter().copied());
        }
        let mut log = vec![];
        let frame = {
            let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
            let c = Ctx { w, refs, nav, s: &self.profile.town, rules, now };
            self.round.get_or_insert_with(Round::default).tick(&c, &mut log)
        };
        for l in log {
            self.event(l);
        }
        if let Some(r) = self.round.as_ref() {
            self.equip_bad.extend(r.refused.iter().cloned());
        }
        out.extend(self.round_frame(frame));
        let ended = self.round.as_ref().and_then(|r| r.ended()).cloned();
        if ended.is_some() {
            // Pet loot held for the storage character: the next round still knows it.
            if let Some(r) = self.round.as_ref().filter(|r| r.to_keeper) {
                let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
                let c = Ctx { w, refs, nav, s: &self.profile.town, rules, now };
                self.held_for_keeper = r.pet_loot_held(&c);
            }
        }
        match ended {
            None => {}
            Some(VisitEnd::Stay { why }) => {
                self.round = None;
                self.park(&why);
            }
            Some(VisitEnd::Leave { .. }) => {
                // Gold storage: at or above the trigger (or asked from the deck), the deposit
                // first, after the selling (exchange.rs Deposit); the round ends with it.
                if !std::mem::replace(&mut self.deposit_looked, true) {
                    if let Some(d) = self.deposit_due(w, refs, nav, now) {
                        self.deposit = Some(d);
                        return out;
                    }
                }
                out.extend(self.leave_town(w, refs, nav, now));
            }
        }
        out
    }

    /// The end of the round, then a leveling move or the way back.
    pub(crate) fn leave_town(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Vec<Frame> {
        let mut out = vec![];
        // Left without the potions for want of gold: the low-potion trigger waits (10 min,
        // or a new level) instead of sending the character straight back.
        if matches!(self.round.as_ref().and_then(|r| r.ended()), Some(VisitEnd::Leave { poor: true })) {
            self.trip_reasons.hold(TripReason::Potions);
            self.event("town: no gold for potions yet; hunting without them".into());
        }
        self.round = None;
        {
            let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
            let c = Ctx { w, refs, nav, s: &self.profile.town, rules, now };
            self.trip_reasons.after_round(&c);
        }
        self.event("town: round done".into());
        // A move that is due now (a level-up during the hunt, a round started for anything
        // else) leaves from this round, instead of walking out to a spot first.
        if self.town_move.is_none() && self.profile.leveling.on {
            self.move_check = None;
            if let Some((target, why)) = self.move_due(w, now) {
                self.event(format!("going to town: {why}"));
                self.town_move = Some(TownMove { target, phase: MovePhase::Recall });
            }
        }
        if self.town_move.as_ref().is_some_and(|m| m.phase == MovePhase::Recall) {
            out.extend(self.start_move_trip(w, now));
        } else {
            out.extend(self.way_back(w, refs, now));
        }
        out
    }

    /// A town round's frame; its moves carry this session's increasing id.
    fn round_frame(&mut self, frame: Option<Frame>) -> Option<Frame> {
        match frame {
            Some((0x0009, p)) => {
                self.move_id += 1;
                let to = crate::wire::Pos {
                    region: u16::from_le_bytes([p[6], p[7]]),
                    x: i16::from_le_bytes([p[8], p[9]]) as f32,
                    y: i16::from_le_bytes([p[10], p[11]]) as f32,
                    z: i16::from_le_bytes([p[12], p[13]]) as f32,
                };
                Some(cmd::move_to(self.move_id, to))
            }
            f => f,
        }
    }

    // ───────────── gold storage (exchange.rs) ─────────────

    /// The storage character's warehouse trip, one tick (a town round at the warehouse only). With
    /// the bag still short of room afterwards it takes no more items; gold goes on.
    fn keeper_trip(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, gold: &crate::exchange::GoldSettings, now: Instant) -> Vec<Frame> {
        let mut out = vec![];
        let mut log = vec![];
        let frame = {
            let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
            let c = Ctx { w, refs, nav, s: &self.profile.town, rules, now };
            self.keeper_round.as_mut().and_then(|r| r.tick(&c, &mut log))
        };
        for l in log {
            self.event(l);
        }
        out.extend(self.round_frame(frame));
        if self.keeper_round.as_ref().and_then(|r| r.ended()).is_none() {
            return out;
        }
        let full = self.keeper_round.take().is_some_and(|r| r.storage_full());
        let gone: Vec<(String, u32)> = std::mem::take(&mut self.keeper_carried)
            .into_iter()
            .filter(|(k, r, q)| w.bag.get(k).is_none_or(|s| s.ref_id != *r || s.qty.max(1) != *q))
            .map(|(_, r, q)| (refs.item(r).map(|i| i.name.to_string()).unwrap_or_else(|| format!("item {r}")), q))
            .collect();
        if !gone.is_empty() {
            let n = gone.len();
            self.event(format!("gold storage: stored {n} item{} at its warehouse ({})", if n == 1 { "" } else { "s" }, crate::exchange::item_list(gone.iter().map(|(n, q)| (n.as_str(), *q)))));
        }
        let free = town::open_slots(w).count();
        if (free as u64) < keep_free(w, gold) {
            let why = if full { "its bag and its warehouse are full".to_string() } else { format!("its bag has {free} free slots and nothing more of it goes to the warehouse") };
            self.event(format!(
                "gold storage: back from the warehouse; {why}: it takes no items now (gold still). Empty its warehouse or its bag by hand; it tries again when the gold storage settings change or at its next login"
            ));
            self.keeper.items_closed = Some(why);
        } else {
            self.event(format!("gold storage: back from the warehouse with {free} free bag slots; it takes items again"));
        }
        out
    }

    /// Pins the gold storage settings (tests): the deck's file is not read.
    pub fn pin_gold_settings(&mut self, s: crate::exchange::GoldSettings) {
        self.gold_pinned = Some(s);
    }

    /// The deck's gold storage settings, read again every 10 s (the deck saves them any time).
    pub(crate) fn gold_settings(&mut self, now: Instant) -> crate::exchange::GoldSettings {
        if let Some(s) = &self.gold_pinned {
            return s.clone();
        }
        if self.gold_set.as_ref().is_none_or(|(t, _)| now.saturating_duration_since(*t) >= Duration::from_secs(10)) {
            self.gold_set = Some((now, crate::exchange::load()));
        }
        self.gold_set.as_ref().map(|(_, s)| s.clone()).unwrap_or_default()
    }

    /// The deck's "Deposit gold now": the next town trip now, and a deposit down to the keep
    /// amount at its end, below the trigger too.
    pub(crate) fn ask_deposit(&mut self, gold: &crate::exchange::GoldSettings) {
        if !gold.on() {
            self.event("gold storage: deposit asked from the deck, but no storage character is set".into());
        } else if !self.profile.town.enabled {
            self.event("gold storage: deposit asked from the deck, but this character's town round is off".into());
        } else {
            self.deposit_asked = true;
            // In town or on the way there, this trip's round deposits; else a trip now.
            self.deposit_trip = matches!(self.mode, Mode::Town | Mode::Recalling { .. });
            self.event(format!("gold storage: deposit asked from the deck; {}", if self.mode == Mode::Town { "at the end of this round" } else { "the next town trip starts now" }));
        }
    }

    /// Gold storage takes this depositor's warehouse items (GoldSettings.items), seen when the round
    /// starts: only while the storage character runs in this process and takes items (it reports
    /// free bag slots; none when its bag is full, it is away at its warehouse or its items are
    /// closed), and while trades are not held for an unchecked protocol. Else the warehouse takes
    /// them as with items off, so they do not pile up in the bag.
    pub(crate) fn items_to_keeper(&mut self, w: &World, now: Instant) -> bool {
        let gold = self.gold_settings(now);
        gold.on()
            && gold.items
            && !gold.is_storage(&w.me.name)
            && crate::client::protocol_unchecked().is_none()
            && crate::exchange::keeper_at(&gold.storage, now).is_some()
            && crate::exchange::keeper_free(&gold.storage, now).is_some_and(|f| f > 0)
    }

    /// At the end of a round: the deposit, when gold is at or above the trigger (or the deck asked)
    /// and above the keep amount, or when the round left items for the storage character.
    pub(crate) fn deposit_due(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Option<crate::exchange::Deposit> {
        let gold = self.gold_settings(now);
        let asked = std::mem::take(&mut self.deposit_asked);
        self.deposit_trip = false;
        if !gold.on() || gold.is_storage(&w.me.name) {
            return None;
        }
        // Gold trades wait while the server's protocol is newer than this build checked.
        if crate::client::protocol_unchecked().is_some() {
            return None;
        }
        // The items this round kept back from the warehouse for the storage character.
        let items = match self.round.as_ref().filter(|r| r.to_keeper) {
            Some(r) => {
                let rules = ItemRules { settings: &self.profile.town, by_item: &self.profile.pickup.rules };
                let c = Ctx { w, refs, nav, s: &self.profile.town, rules, now };
                r.for_keeper(&c)
            }
            None => vec![],
        };
        let gold_due = w.me.gold > gold.keep && (asked || w.me.gold >= gold.trigger);
        if asked && w.me.gold <= gold.keep && items.is_empty() {
            self.event(format!("gold storage: {} gold is not above the {} kept; nothing to deposit", crate::exchange::gold_text(w.me.gold), crate::exchange::gold_text(gold.keep)));
        }
        if !gold_due && items.is_empty() {
            return None;
        }
        // The storage character says it takes no items now: no trip to it for items alone.
        if !gold_due && crate::exchange::keeper_free(&gold.storage, now) == Some(0) {
            self.event(format!(
                "gold storage: {} takes no items now (its bag is full); {} item{} for the next town trip",
                gold.storage,
                items.len(),
                if items.len() == 1 { " stays" } else { "s stay" }
            ));
            return None;
        }
        let n = items.len();
        let plural = if n == 1 { "" } else { "s" };
        let names = crate::exchange::item_list(items.iter().map(|i| (i.name.as_str(), i.qty)));
        if gold_due {
            self.event(format!(
                "gold storage: {} gold {}; depositing down to {}{} with {}",
                crate::exchange::gold_text(w.me.gold),
                if asked { "(asked from the deck)".to_string() } else { format!("(the trigger is {})", crate::exchange::gold_text(gold.trigger)) },
                crate::exchange::gold_text(gold.keep),
                if n > 0 { format!(" and {n} item{plural} ({names})") } else { String::new() },
                gold.storage
            ));
        } else {
            self.event(format!("gold storage: handing {n} item{plural} to {} ({names}); the gold stays (below the trigger)", gold.storage));
        }
        Some(crate::exchange::Deposit::with_items(&gold.storage, w.me.gold, gold.keep, gold_due, items, now))
    }

    /// The deposit under way (exchange.rs Deposit), then the end of the round.
    pub(crate) fn deposit_tick(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, now: Instant) -> Vec<Frame> {
        let Some(d) = self.deposit.as_mut() else { return vec![] };
        let act = d.tick(w, now);
        self.trade_bad.extend(d.untradeable.drain(..));
        let notes: Vec<String> = d.notes.drain(..).collect();
        for n in notes {
            self.event(n);
        }
        match act {
            crate::exchange::Act::Send(f) => vec![f],
            crate::exchange::Act::Move(p) => {
                self.move_id += 1;
                vec![cmd::move_to(self.move_id, p)]
            }
            crate::exchange::Act::Wait => vec![],
            crate::exchange::Act::Done { send, note, deposited } => {
                self.deposit = None;
                // Handed over, not lost: the hunter's stats count it back (stats.rs handed).
                self.stats.handed(deposited as i64);
                self.event(note);
                let mut out: Vec<Frame> = send.into_iter().collect();
                out.extend(self.leave_town(w, refs, nav, now));
                out
            }
        }
    }

    /// The storage character (exchange.rs Keeper): it stands at its point in town and answers
    /// exchanges; it never hunts, buys or sells, and stores only with items on (its warehouse trip,
    /// keeper_trip). It revives as every bot does (a town
    /// revive) and reconnects with the session.
    pub(crate) fn storage_tick(&mut self, w: &World, refs: &RefView, nav: Option<&Product>, gold: &crate::exchange::GoldSettings, now: Instant) -> Vec<Frame> {
        let allow = &gold.allow[..];
        let mut out = vec![];
        let free = town::open_slots(w).count();
        // Items switched off during its warehouse trip: the trip ends, its window closed.
        if !gold.items {
            if self.keeper_round.take().is_some() {
                self.event("gold storage: items switched off; the warehouse trip ends here".into());
                if let Some(g) = w.target.filter(|g| w.ents.get(g).is_some_and(|e| e.kind == Kind::Npc)) {
                    out.push(cmd::npc_close(g));
                }
            }
            self.keeper.items_closed = None;
        }
        // Not taking items: tried again when the settings change (and with each new session's bot).
        let seen = (gold.items, gold.keep_free);
        if self.keeper_seen.replace(seen).is_some_and(|s| s != seen) && self.keeper.items_closed.take().is_some() {
            self.event("gold storage: trying its warehouse again (the settings changed)".into());
        }
        let away = self.keeper_round.is_some();
        let busy = if away { Some("its warehouse".to_string()) } else { self.keeper.busy_with() };
        let open = gold.items && !away && self.keeper.items_closed.is_none();
        crate::exchange::keeper_alive(&w.me.name, busy, w.me.pos, if open { free } else { 0 }, now);
        if gold.items && !away && w.me.gid != 0 && !w.need_ready {
            // It takes items again once the bag has room (someone emptied it).
            if self.keeper.items_closed.is_some() && free as u64 >= keep_free(w, gold).max(1) {
                self.keeper.items_closed = None;
                self.event(format!("gold storage: the bag has room again ({free} free slots); it takes items again"));
            }
            if free == 0 && !std::mem::replace(&mut self.keeper_full_noted, true) {
                self.event("gold storage: the bag is full; depositors starting a round now store their items in their warehouse, and items already held wait for their next trip".into());
            } else if free > 0 {
                self.keeper_full_noted = false;
            }
        }
        if !self.storage_noted {
            self.storage_noted = true;
            self.mode = Mode::Hunting;
            self.target = None;
            self.walk = None;
            self.travel = None;
            self.round = None;
            self.release_spot();
            self.event(format!(
                "gold storage: {} is the storage character; it stands here and takes gold{} by exchange from {}",
                w.me.name,
                if gold.items { " and items" } else { "" },
                if allow.is_empty() { "the characters of this deck".to_string() } else { allow.join(", ") }
            ));
        }
        if w.me.dead {
            let since = *self.dead_since.get_or_insert(now);
            if since == now {
                self.event("dead: died".into());
            }
            if self.keeper_round.take().is_some() {
                self.event("gold storage: the warehouse trip ends with the death".into());
            }
            if now.duration_since(since) > Duration::from_secs(5) && trips::may_revive(self.revive_sent, now) {
                self.revive_sent = Some(now);
                self.storage_point = None;
                self.event("dead: revive at return point".into());
                out.push(cmd::revive(1));
            }
            return out;
        }
        self.dead_since = None;
        self.revive_sent = None;
        if w.combat.teleporting {
            return out;
        }
        // A new trade waits while the server's protocol is newer than this build checked; one under
        // way finishes.
        let hold = crate::client::protocol_unchecked().is_some() && self.keeper.busy_with().is_none() && w.exchange.partner.is_none();
        let f = if away {
            // Away: depositors try again next trip.
            self.keeper.refuse_prompt(w, "away at its warehouse")
        } else if hold {
            None
        } else {
            self.keeper.tick(w, refs, allow, gold.items, now)
        };
        let notes: Vec<String> = self.keeper.notes.drain(..).collect();
        for n in notes {
            self.event(n);
        }
        // Received from the deck's hunters: not farmed by the storage character.
        let got = std::mem::take(&mut self.keeper.received);
        if got > 0 {
            self.stats.handed(-(got as i64));
        }
        if let Some(f) = f {
            out.push(f);
            return out;
        }
        if self.keeper.busy_with().is_some() || w.exchange.partner.is_some() {
            return out;
        }
        // Items on, the bag below keep_free and no exchange under way: its warehouse trip. One under
        // way goes on under a protocol hold (the round stores nothing then); none starts.
        if gold.items {
            let k = keep_free(w, gold);
            if !hold && !away && self.keeper.items_closed.is_none() && (free as u64) < k {
                self.event(format!("gold storage: {free} free bag slots (fewer than {k}); taking what it received to its warehouse"));
                self.keeper_carried = w.bag.range(w.equipment_slots..).map(|(k, s)| (*k, s.ref_id, s.qty.max(1))).collect();
                let mut r = Round::default();
                r.only = Some("storage");
                r.store_all = true;
                self.keeper_round = Some(r);
            }
            if self.keeper_round.is_some() {
                out.extend(self.keeper_trip(w, refs, nav, gold, now));
                return out;
            }
        }
        // Where it stands: its hunt center when that is near (the deck's "Set to where it
        // stands"), else where it entered the world.
        let point = *self.storage_point.get_or_insert_with(|| self.profile.center.filter(|c| w.me.pos.dist(c).is_some_and(|d| d < 1500.0)).unwrap_or(w.me.pos));
        let d = w.me.pos.dist(&point).unwrap_or(f32::INFINITY);
        // After a warehouse trip (keeper_trip) this is the walk back: only from 40 to 1500 away;
        // farther, it stays where it is, and depositors find it by its registry position.
        if d > 40.0 && d < 1500.0 && self.storage_move.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(3)) {
            self.storage_move = Some(now);
            self.move_id += 1;
            out.push(cmd::move_to(self.move_id, point));
        }
        out
    }

    /// Stay, reverse scroll (far), or walk.
    pub(crate) fn way_back(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        self.mode = Mode::Hunting;
        if self.profile.leveling.spots_on() && self.town_move.is_none() {
            let (home, level) = (self.home_pos(w), w.me.level.min(255) as u8);
            if let Some(pick) = self.choose_spot(w, &home, now) {
                let reason = self.spot_why();
                self.move_spot(w, &pick, now, &format!("level {level}"), &reason);
            }
        }
        let d = w.me.pos.dist(&self.center).unwrap_or(f32::INFINITY);
        if d <= self.profile.radius {
            return None;
        }
        // Zero-setup leveling always walks (until leveling.regularFrom: then as the
        // player's own characters); far, a reverse scroll in the bag goes; far without one
        // (returnBy not "walk"), the Item Mall sells one first.
        let far = d > (self.profile.radius * 1.5).max(600.0);
        let (set, return_by, death_return) = (self.mall_settings(w), self.return_by(w).to_string(), self.death_return(w).to_string());
        // The regular way back reverses to the last recall point only when that point is this
        // hunt's (within RECALL_NEAR radii of the center): one left at the previous spot lands off the
        // new one, often among stronger monsters. From a stale recall point, the walk from town (the new
        // spot is marked on arrival, recall_mark).
        // After a death near this hunt (at the spot, or on the last stretch to it), the reverse
        // scroll's death point, since a long walk from town may never arrive to mark a recall point. Not
        // into blocked spots.
        // A death point the trap breaker passed over: still better than the walk from town when this
        // hunt has no recall point.
        let mut death_fallback: Option<Pos> = None;
        // The trap breaker: not after a streak of deaths (DEATH_STREAK_MAX), and not to a death
        // point the last reverse there died at again within REVERSE_DEATH (it would die again at once);
        // then the recall point, or the walk.
        // The death point only when the profile asks for it (town.deathReturn "death"); "recall" (the
        // player's own characters' setting) goes back to the last recall point only.
        if far && !set.walks_back && self.regular(w) && self.revival_trip && self.profile.town.death_return == "death" {
            let near_death = self.death_at.filter(|p| p.dist(&self.center).is_some_and(|d| d <= DEATH_POINT_NEAR));
            let in_blocked = near_death.is_some_and(|p| {
                crate::leveling::BLOCKED.iter().any(|(r, x, z, _)| {
                    let spot = Pos { region: *r, x: *x, y: p.y, z: *z };
                    spot.dist(&p).is_some_and(|d| d <= 400.0)
                })
            });
            let died_again = near_death.is_some_and(|p| self.bad_death.is_some_and(|b| b.dist(&p).is_some_and(|d| d <= DEATH_CHAIN)));
            let streak = self.death_streak >= DEATH_STREAK_MAX;
            if let (Some(p), false, false, false) = (near_death, in_blocked, died_again, streak) {
                if let Some((slot, tf)) = town::reverse_scroll(w, refs) {
                    self.event("reverse return scroll to the death point (near this hunting spot)".into());
                    self.mode = Mode::Reversing { since: now, resets: w.combat.resets };
                    self.item_sent = Some(now);
                    self.last_reverse = Some((3, Some(p), None));
                    return Some(cmd::use_reverse(slot, tf, 3));
                }
            } else if near_death.is_some() {
                if !in_blocked {
                    death_fallback = near_death;
                }
                self.event(format!(
                    "regular way back: not to the death point ({})",
                    if in_blocked {
                        "it is in a blocked area".to_string()
                    } else if died_again {
                        "the last reverse there died again within a minute".to_string()
                    } else {
                        format!("death streak {}", self.death_streak)
                    }
                ));
            }
        }
        if far && !set.walks_back && self.regular(w) {
            let near = self.profile.radius * RECALL_NEAR;
            let off = self.profile.recall.and_then(|r| r.dist(&self.center));
            if !off.is_some_and(|o| o <= near) {
                if let Some(p) = death_fallback {
                    if let Some((slot, tf)) = town::reverse_scroll(w, refs) {
                        self.event("reverse return scroll to the death point (no recall point at this hunting spot; better than the walk from town)".into());
                        self.mode = Mode::Reversing { since: now, resets: w.combat.resets };
                        self.item_sent = Some(now);
                        self.last_reverse = Some((3, Some(p), None));
                        return Some(cmd::use_reverse(slot, tf, 3));
                    }
                }
                self.event(match off {
                    Some(o) => format!("regular way back: the recall point is {} from this hunting spot; walking from town instead of a reverse return scroll", o.round()),
                    None => "regular way back: no recall point at this hunting spot yet; walking from town instead of a reverse return scroll".into(),
                });
                self.start_walk(w, now);
                return None;
            }
        }
        if far && !set.walks_back {
            if let Some((slot, tf)) = town::reverse_scroll(w, refs) {
                // deathReturn: after a death, back to where it died.
                let choice = if self.revival_trip && death_return == "death" { 3 } else { 2 };
                self.event(format!("reverse return scroll to the {}", if choice == 3 { "death point" } else { "last recall point" }));
                self.mode = Mode::Reversing { since: now, resets: w.combat.resets };
                self.item_sent = Some(now);
                self.last_reverse = Some((choice, (choice == 3).then_some(self.death_at).flatten(), None));
                return Some(cmd::use_reverse(slot, tf, choice));
            }
            let blocked = self.mall.reverse_blocked(&set, now);
            if return_by != "walk" && blocked.is_empty() {
                self.event("leaving town: buying a Reverse Return Scroll from the Item Mall".into());
                self.mode = Mode::MallReverse { since: now };
                return None;
            }
            if return_by != "walk" {
                self.event(format!("no reverse return scroll: walking ({blocked})"));
            }
        }
        self.start_walk(w, now);
        None
    }

    /// Leveling's regular way back (leveling.regularFrom): at the live level.
    pub fn regular(&self, w: &World) -> bool {
        self.profile.leveling.regular_at(w.me.level)
    }

    /// The Item Mall settings in force: the profile's, or the regular way back's (mall.rs regular).
    pub(crate) fn mall_settings(&self, w: &World) -> crate::mall::MallSettings {
        if self.regular(w) {
            self.profile.mall.regular()
        } else {
            self.profile.mall.clone()
        }
    }

    /// returnBy and deathReturn in force: the regular way back is the reverse scroll to the last
    /// recall point, after a death too.
    pub(crate) fn return_by(&self, w: &World) -> &str {
        if self.regular(w) { "reverse" } else { &self.profile.town.return_by }
    }
    pub(crate) fn death_return(&self, w: &World) -> &str {
        if self.regular(w) { "recall" } else { &self.profile.town.death_return }
    }

    /// A return scroll took the character to town from `p`: the game's recall point now (what a
    /// reverse scroll's choice 2 goes back to), kept in the profile as leveling.recall.
    pub(crate) fn save_recall(&mut self, w: &World, p: Pos) {
        if !self.profile.leveling.on {
            return;
        }
        self.profile.recall = Some(p);
        let saved = crate::profile_edit::edit(&w.me.name, &[("leveling.recall".into(), serde_json::json!({ "regionId": p.region, "x": p.x, "y": p.y, "z": p.z }))]);
        if let Err(e) = saved {
            self.event(format!("return scroll: the recall point was not saved: {e:#}"));
        }
    }

    /// The recall anchor: a regular leveling character that reached
    /// its hunting spot, with the recall point elsewhere, makes the spot its recall point, so the
    /// reverse scroll after each town round (and after a death) comes back to it. By use and
    /// cancel: returnscroll.go saves the recall point when a return scroll's cast starts, and a
    /// cancel (0x72DD) keeps it, so the character never leaves the spot (mark_tick). Not while
    /// under attack, not before the spot has settled (RECALL_SETTLE), at most RECALL_CANCELS tries
    /// per spot, and quietly nothing without a return scroll.
    pub(crate) fn recall_mark(&mut self, w: &World, refs: &RefView, now: Instant) -> Option<Frame> {
        let (center, at) = self.recall_arrival?;
        let same = |a: &Pos, b: &Pos| a.region == b.region && a.x == b.x && a.z == b.z;
        if !same(&center, &self.center) || !self.regular(w) {
            self.recall_arrival = None;
            return None;
        }
        let key = (center.region, center.x.round() as i32, center.z.round() as i32);
        let marked = self.profile.recall.is_some_and(|r| r.dist(&center).is_some_and(|d| d <= self.profile.radius));
        if marked || self.recall_tried.contains(&key) || town::detect_town(&w.me.pos).is_some() {
            self.recall_arrival = None;
            return None;
        }
        // Quiet: no attacker at all (living or dead) for RECALL_QUIET, and no monster it fights
        // (its target, or one it hit within RECALL_QUIET) within RECALL_CLEAR. The world has no
        // monster-target field: hits both ways are what it sees of a monster on the character.
        let attacked = w.combat.attackers.values().any(|t| now.saturating_duration_since(*t) < RECALL_QUIET);
        let near_mob = |g: &u32| w.ents.get(g).is_some_and(|e| e.kind == Kind::Monster && !e.dead && w.me.pos.dist(&e.pos).is_some_and(|d| d <= RECALL_CLEAR));
        let fighting = self.target.as_ref().is_some_and(near_mob) || w.combat.my_hits.iter().any(|(g, t)| now.saturating_duration_since(*t) < RECALL_QUIET && near_mob(g));
        let here = w.me.pos.dist(&center).is_some_and(|d| d <= self.profile.radius);
        let casting = w.combat.action_open || self.busy_until.is_some_and(|t| now < t);
        // Only when quiet: no skill can be cast while the scroll's cast is open (actionsession.go)
        // and marking mid-fight kills.
        if now.saturating_duration_since(at) < RECALL_SETTLE || attacked || fighting || casting || !here || self.looter.looting() || self.item_sent.is_some() || w.combat.teleporting {
            return None;
        }
        self.recall_arrival = None;
        self.recall_tried.push(key);
        let (slot, tf) = self.return_scroll(w, refs)?;
        let (ref_id, qty) = w.bag.get(&slot).map(|it| (it.ref_id, it.qty)).unwrap_or((0, 1));
        self.event("return scroll: marking this spot as the recall point".into());
        self.recall_marking = Some(RecallMark { since: now, resets: w.combat.resets, scroll: (slot, ref_id, qty), center, key, from: w.me.pos, cancel: None });
        self.item_sent = Some(now);
        self.target = None;
        Some(cmd::use_item(slot, tf))
    }

    /// The recall anchor's use-and-cancel under way (recall_mark). The cast accepted (channel 11
    /// shows the return, the use is answered ok, or the scroll left the bag): the cancel (0x72DD),
    /// the point saved as the recall point (save_recall), hunting on. Refused, or no answer within
    /// MARK_ANSWER: given up for now and tried again later (RECALL_CANCELS per spot). Landed in
    /// town anyway (the cancel too late): a town trip like any other. Some(frames): this tick is
    /// handled (a hold while the answer is awaited).
    pub(crate) fn mark_tick(&mut self, w: &World, now: Instant) -> Option<Vec<Frame>> {
        let m = self.recall_marking.as_ref()?;
        let (since, key, center) = (m.since, m.key, m.center);
        if w.combat.resets > m.resets && !w.combat.teleporting {
            self.recall_marking = None;
            self.item_sent = None;
            self.revival_trip = false;
            if town::detect_town(&w.me.pos).is_some() {
                self.event("return scroll: the mark's cast was not cancelled in time; in town, so the round".into());
                if self.profile.town.enabled {
                    self.start_round(now);
                } else {
                    self.start_walk(w, now);
                }
            } else {
                self.event("return scroll: the mark's cast was not cancelled in time".into());
                if w.me.pos.dist(&self.center).is_none_or(|d| d > self.profile.radius) {
                    self.start_walk(w, now);
                }
            }
            return Some(vec![]);
        }
        match m.cancel {
            None => {
                let (slot, ref_id, qty) = m.scroll;
                let reply = w.combat.item_reply.filter(|(t, ..)| *t >= since);
                let left_bag = w.bag.get(&slot).is_none_or(|it| it.ref_id != ref_id || it.qty < qty);
                if w.combat.teleporting || left_bag || reply.is_some_and(|(_, ok, _)| ok) {
                    let from = m.from;
                    if let Some(m) = self.recall_marking.as_mut() {
                        m.cancel = Some((now, now));
                    }
                    self.save_recall(w, from);
                    self.recall_cancels.remove(&key);
                    self.event("return scroll: the cast started; cancelled, this spot is the recall point now (hunting on)".into());
                    return Some(vec![cmd::return_cancel()]);
                }
                let refused = reply.and_then(|(_, ok, code)| (!ok).then_some(code));
                if refused.is_none() && now.saturating_duration_since(since) < MARK_ANSWER {
                    return Some(vec![]);
                }
                self.recall_marking = None;
                let n = self.recall_cancels.entry(key).or_default();
                *n += 1;
                let again = *n < RECALL_CANCELS;
                if again {
                    self.recall_tried.retain(|k| *k != key);
                    self.recall_arrival = Some((center, now));
                }
                self.event(format!(
                    "return scroll: the mark {}; {}",
                    match refused {
                        Some(code) => format!("was refused ({code:#04x})"),
                        None => format!("was not accepted within {} s", MARK_ANSWER.as_secs()),
                    },
                    if again { "trying again later" } else { "not trying this spot again" }
                ));
                None
            }
            Some((first, last)) => {
                // The cancel took (channel 11 ended): the mark is done.
                if !w.combat.teleporting {
                    self.recall_marking = None;
                    return None;
                }
                if now.saturating_duration_since(first) < MARK_ANSWER && now.saturating_duration_since(last) >= MARK_CANCEL_RESEND {
                    if let Some(m) = self.recall_marking.as_mut() {
                        m.cancel = Some((first, now));
                    }
                    return Some(vec![cmd::return_cancel()]);
                }
                // Past MARK_ANSWER: the cast runs out to a landing (above), or the mark is dropped.
                if trips::cast_over(first, now) {
                    self.recall_marking = None;
                }
                Some(vec![])
            }
        }
    }

    /// The trap breaker's count of a death (way_back): within REVERSE_DEATH of a reverse landing
    /// +2 (and a death point reverse that died again there is not used again), within DEATH_CHAIN
    /// of the previous death +1; the first death of a streak counts 1.
    pub(crate) fn count_death(&mut self, at: &Pos, now: Instant) {
        let mut add = 0;
        if let Some((choice, point, Some(landed))) = self.last_reverse.take() {
            if now.saturating_duration_since(landed) < REVERSE_DEATH {
                add += 2;
                if choice == 3 {
                    self.bad_death = point;
                }
            }
        }
        if add == 0 && self.death_at.is_some_and(|p| p.dist(at).is_some_and(|d| d <= DEATH_CHAIN)) {
            add += 1;
        }
        if add == 0 && self.death_streak == 0 {
            add = 1;
        }
        self.death_streak += add;
        self.inside_since = None;
    }

    /// The trap breaker clears after TRAP_CLEAR alive inside the radius.
    pub(crate) fn trap_clock(&mut self, w: &World, now: Instant) {
        let inside = self.mode == Mode::Hunting && !w.me.dead && w.me.pos.dist(&self.center).is_some_and(|d| d <= self.profile.radius);
        if !inside {
            self.inside_since = None;
            return;
        }
        let since = *self.inside_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= TRAP_CLEAR && (self.death_streak > 0 || self.bad_death.is_some()) {
            self.event(format!("leveling: {} minutes alive at the spot; the death streak is cleared", TRAP_CLEAR.as_secs() / 60));
            self.clear_trap();
        }
    }

    pub(crate) fn clear_trap(&mut self) {
        self.death_streak = 0;
        self.bad_death = None;
        self.last_reverse = None;
        self.inside_since = None;
    }

    /// An inventory transaction, a shop or the storage open.
    pub(crate) fn mall_busy(&self, w: &World) -> bool {
        self.item_sent.is_some() || w.shop.as_ref().is_some_and(|s| w.target == Some(s.npc)) || w.storage.as_ref().is_some_and(|s| s.open)
    }

    pub(crate) fn mall_log(&mut self) {
        for line in std::mem::take(&mut self.mall.log) {
            self.event(line);
        }
    }

    /// One step of a travel trip: start its walk, send its frame, or end it.
    pub(crate) fn travel_step(&mut self, step: TripStep, w: &World, now: Instant) -> Option<Frame> {
        if let Some(trip) = self.travel.as_mut() {
            for n in trip.take_notes() {
                self.events.push(format!("{}s {n}", self.started.elapsed().as_secs()));
                if let Some(log) = self.log.as_mut() {
                    log.line('E', &n);
                }
            }
        }
        match step {
            TripStep::Wait => None,
            TripStep::Send(f) => Some(f),
            TripStep::Walk { to, label, stop } => match Walk::start(to, &w.me.pos, &label, now) {
                Ok(walk) => {
                    self.event(format!("travel: walking to {label} ({} away)", w.me.pos.dist(&to).map(|d| d.round()).unwrap_or(0.0)));
                    self.walk = Some(walk.with_stop(stop));
                    self.target = None;
                    None
                }
                Err(e) => {
                    self.travel = None;
                    self.park(&format!("travel stopped: cannot walk to {label}: {e}"));
                    None
                }
            },
            TripStep::Done => {
                self.travel = None;
                if let Some(m) = self.town_move.as_mut().filter(|m| m.phase == MovePhase::Travel) {
                    m.phase = MovePhase::Appoint { since: now, selected: None, sent: None, tries: 0 };
                    self.event("leveling: at the world statue; making it the return point".into());
                }
                None
            }
            TripStep::Fail(why) => {
                self.travel = None;
                self.walk = None;
                if self.town_move.as_ref().is_some_and(|m| m.phase == MovePhase::Travel) {
                    self.move_failed_now(&format!("the trip failed: {why}"), now);
                    self.start_walk(w, now);
                    return None;
                }
                if self.profile.leveling.on {
                    // Nobody unparks a leveling character. The spot behind a refused trip (a
                    // teleporter's level condition, 0x15) is dropped for the session; another one in
                    // a few seconds.
                    if let Some(cur) = self.spots.current.take() {
                        self.spots.skipped.insert(cur.key);
                    }
                    self.walk_retry = Some(now + Duration::from_secs(5));
                    self.event(format!("leveling: the trip stopped ({why}); that spot is dropped, another one next"));
                    return None;
                }
                self.park(&format!("travel stopped: {why}"));
                None
            }
        }
    }

    pub(crate) fn start_walk(&mut self, w: &World, now: Instant) {
        // No walk joins here and the spot, a journey with rides may.
        if self.profile.travel {
            if let Some((trip, step)) = Journey::begin(&w.me.pos, &self.center, "the hunting spot", w.me.gold, w.me.level, now) {
                self.travel = Some(trip);
                if let Some(f) = self.travel_step(step, w, now) {
                    // A trip's first step is a walk or a wait; a frame would come from a later tick.
                    let _ = f;
                }
                return;
            }
        }
        match Walk::start(self.center, &w.me.pos, "the hunting spot", now) {
            Ok(walk) => {
                self.event(format!("walking to the hunting spot ({} away)", w.me.pos.dist(&self.center).map(|d| d.round()).unwrap_or(0.0)));
                self.walk = Some(walk);
                self.target = None;
            }
            Err(e) => self.park(&format!("cannot walk to the spot: {e}")),
        }
    }

    /// Where this character waits for targets: the hunt center, or for a group member its own
    /// point on a ring at half the radius, spread by its place in the group (scattered,
    /// each takes the targets nearest it).
    pub fn anchor(&self, w: &World) -> Pos {
        // The planner's group, else the party in the game (a party by "join main"), names in a fixed order.
        let names: Vec<String> = match self.group.as_ref().filter(|v| !v.solo() && v.members.len() > 1) {
            Some(v) if v.carried() => return self.center,
            Some(v) => v.members.clone(),
            // The in-game party only for leveling characters (the player's own keep the center).
            None if !self.profile.leveling.on => return self.center,
            None => {
                let mut ns: Vec<String> = w.social.members.iter().map(|m| m.name.clone()).filter(|n| !n.is_empty()).collect();
                ns.sort_by_key(|n| n.to_lowercase());
                ns
            }
        };
        if names.len() < 2 {
            return self.center;
        }
        let Some(i) = names.iter().position(|m| m.eq_ignore_ascii_case(&w.me.name)) else { return self.center };
        let n = names.len() as f32;
        let a = std::f32::consts::TAU * i as f32 / n;
        let r = self.profile.radius * ANCHOR_RING;
        cmd::canonical(Pos { region: self.center.region, x: self.center.x + r * a.cos(), y: self.center.y, z: self.center.z + r * a.sin() })
    }

    pub(crate) fn return_scroll(&self, w: &World, refs: &RefView) -> Option<(u8, u32)> {
        w.bag.range(w.equipment_slots..).find_map(|(slot, s)| {
            let r = refs.item(s.ref_id)?;
            is_return_scroll(r.type_flags, &r.params).then_some((*slot, r.type_flags))
        })
    }

    pub fn status(&self, w: &World, refs: &RefView) -> String {
        let mode = match &self.mode {
            Mode::Hunting => "hunting".to_string(),
            Mode::Recalling { .. } => "recalling".to_string(),
            Mode::Parked(why) => format!("parked ({why})"),
            Mode::Town => format!("town round · {}", self.round.as_ref().map(|r| r.message()).unwrap_or("")),
            Mode::Reversing { .. } => "reverse scroll to the spot".to_string(),
            Mode::MallReverse { .. } => format!("town round · item mall: {}", self.mall.message()),
        };
        let mode = if self.storage_mode {
            format!("gold storage{}", self.keeper.busy_with().map(|n| format!(" · exchanging with {n}")).unwrap_or_default())
        } else if let Some(d) = &self.deposit {
            format!("town round · depositing gold with {}", d.storage)
        } else {
            mode
        };
        let target = self.target.map(|g| self.name(w, refs, g)).unwrap_or_else(|| "-".into());
        format!(
            "{mode} · target {target} · kills {} · loot {} (pet {}) · {}",
            w.combat.kills, self.looter.pickups, self.looter.pet_pickups, self.looter.message
        )
    }
}

/// The character's skills, for the party support.
struct SupportSkills<'a> {
    bot: &'a Bot,
    w: &'a World,
    refs: &'a RefView,
    now: Instant,
}

impl support_pick::Healer for SupportSkills<'_> {
    fn learned(&self, e: &support::HealEntry) -> u32 {
        self.bot.learned(self.w, self.refs, e.id, e.group).unwrap_or(0)
    }

    fn ready(&self, id: u32) -> bool {
        let Some(sk) = self.refs.skill(id) else { return false };
        !sk.ground
            && !combat::held_back(self.bot, id, None, self.now)
            && self.w.combat.ready_at.get(&cooldown_key(self.refs, id)).is_none_or(|r| self.now >= *r)
            && self.w.me.mp >= sk.mp + self.w.me.max_mp * sk.mp_percent / 100
    }

    fn may_target(&self, id: u32, gid: u32) -> bool {
        !combat::held_back(self.bot, id, Some(gid), self.now)
    }
}

/// Marks a buff key that is a skill id (a skill without a group), so it is never taken for a group number.
const KEY_IS_SKILL: u32 = 0x8000_0000;

/// What a party buff is known by: its skill group, or the skill itself when it has no group.
fn buff_key(refs: &RefView, id: u32) -> u32 {
    match refs.skill(id).map(|s| s.group) {
        Some(g) if g != 0 => g,
        _ => id | KEY_IS_SKILL,
    }
}

/// An effect of this buff key is on the player: the same group, or the very skill for a key without one.
fn buff_shows(w: &World, refs: &RefView, gid: u32, key: u32, now: Instant) -> bool {
    w.buffs_of(gid).is_some_and(|b| {
        b.values().any(|(sk, until)| {
            until.is_none_or(|u| u > now)
                && if key & KEY_IS_SKILL != 0 { *sk == key & !KEY_IS_SKILL } else { refs.skill(*sk).is_some_and(|s| s.group == key) }
        })
    })
}

impl support::BuffCaster for SupportSkills<'_> {
    fn learned(&self, e: &support::BuffEntry) -> u32 {
        self.bot.learned(self.w, self.refs, e.id, e.group).unwrap_or(0)
    }

    fn ready(&self, id: u32) -> bool {
        support_pick::Healer::ready(self, id)
    }

    fn may_target(&self, id: u32, gid: u32) -> bool {
        support_pick::Healer::may_target(self, id, gid)
    }

    fn other_weapon(&self, id: u32) -> bool {
        self.refs.skill(id).is_some_and(|sk| gear::mismatch(self.w, self.refs, sk))
    }

    fn key(&self, id: u32) -> u32 {
        buff_key(self.refs, id)
    }

    fn shows(&self, gid: u32, key: u32) -> bool {
        buff_shows(self.w, self.refs, gid, key, self.now)
    }

    fn tokens(&self, gid: u32) -> Vec<u32> {
        let mut t: Vec<u32> = self.w.buffs_of(gid).map(|b| b.keys().copied().collect()).unwrap_or_default();
        t.sort_unstable();
        t
    }
}

/// The storage character's warehouse threshold: GoldSettings.keep_free, at most its bag less 4
/// slots for its own scrolls and supplies.
fn keep_free(w: &World, gold: &crate::exchange::GoldSettings) -> u64 {
    let bag = w.inventory_slots.saturating_sub(w.equipment_slots) as u64;
    if bag == 0 { gold.keep_free } else { gold.keep_free.min(bag.saturating_sub(4)) }
}
