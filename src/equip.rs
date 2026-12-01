//! Auto-equip: wearing carried equipment that is better than the worn piece, and comparing carried and
//! worn pieces with what an NPC sells.

use crate::{
    gear, leveling,
    refs::{ItemRef, RefView},
    world::{Slot, World},
};

/// One piece among others of the same item: item, plus, roll, options.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PieceId {
    pub ref_id: u32,
    pub plus: u8,
    pub variance: u64,
    pub magic: Vec<u64>,
}

impl From<&Slot> for PieceId {
    fn from(s: &Slot) -> PieceId {
        PieceId { ref_id: s.ref_id, plus: s.plus, variance: s.variance, magic: s.magic.to_vec() }
    }
}

/// What the tooltip shows: the mean attacks, the defences or the reinforcements; which, the item's type
/// says.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tooltip {
    pub physical: f64,
    pub magical: f64,
}

/// A carried piece must be better than the worn one by more than this share to be worth a swap.
/// 2%: an equal piece or one better by a rounding hair stays in the bag, while the options (below,
/// up to 5%) can still decide between pieces of the same stats.
pub const SWAP_MIN: f64 = 0.02;

/// What one point of an option that helps the wearer is worth, as a share of the stats compared, and
/// the most all options together may add. Strength and intelligence raise the attack they go with by
/// roughly a percent a point in the game's formula at the levels a bot levels through; the cap keeps
/// options a tie-breaker: a tier of the same item differs by well over 5%, so no options outweigh it.
const OPTION_POINT: f64 = 0.01;
const OPTION_CAP: f64 = 0.05;

/// Which of the comparable kinds a type word is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Weapon,
    Armour,
    Shield,
    Accessory,
}

fn class(tf: u32) -> Option<Class> {
    match (tf >> 7) & 15 {
        6 => Some(Class::Weapon),
        1 | 2 | 3 | 9 | 10 | 11 => Some(Class::Armour),
        4 => Some(Class::Shield),
        5 | 12 => Some(Class::Accessory),
        _ => None,
    }
}

/// One stat: (low end, high end, per plus, roll index).
type Stat = (&'static str, &'static str, &'static str, u32);

/// The authored fields of each stat (spec section 4's table; OpenSRO item-tooltip-stats.ts).
fn stats_of(c: Class) -> &'static [Stat] {
    match c {
        Class::Weapon => &[
            ("varianceIntMin240", "varianceIntMax244", "varianceFloatPerPlus250", 4),
            ("varianceIntMin248", "varianceIntMax24c", "varianceFloatPerPlus250", 4),
            ("varianceIntMin254", "varianceIntMax258", "varianceFloatPerPlus264", 5),
            ("varianceIntMin25c", "varianceIntMax260", "varianceFloatPerPlus264", 5),
        ],
        Class::Armour => &[("varianceFloatMin1c8", "varianceFloatMax1cc", "varianceFloatPerPlus1d0", 3), ("varianceFloatMin1f4", "varianceFloatMax1f8", "varianceFloatPerPlus1fc", 4)],
        Class::Shield => &[("varianceFloatMin1c8", "varianceFloatMax1cc", "varianceFloatPerPlus1d0", 4), ("varianceFloatMin1f4", "varianceFloatMax1f8", "varianceFloatPerPlus1fc", 5)],
        Class::Accessory => &[("varianceFloatMin1e0", "varianceFloatMax1e4", "varianceFloatPerPlus1e8", 0), ("varianceFloatMin200", "varianceFloatMax204", "varianceFloatPerPlus208", 1)],
    }
}

/// None when the references do not hold everything needed.
pub fn tooltip(refs: &RefView, piece: &Slot) -> Option<Tooltip> {
    let item = refs.item(piece.ref_id)?;
    let c = class(item.type_flags)?;
    let f = &item.fields;
    let mut v = [0.0f64; 4];
    for (k, (lo, hi, per, roll)) in stats_of(c).iter().enumerate() {
        let (lo, hi, per) = (f.stat(lo)?, f.stat(hi)?, f.stat(per)?);
        // Roll n is bits 5n..5n+4: 0 the low end, 31 the high end.
        let r = ((piece.variance >> (5 * roll)) & 31) as f64;
        v[k] = lo + (hi - lo) * r / 31.0 + per * piece.plus as f64;
    }
    Some(match c {
        // Damage falls evenly between the two ends: the mean of each attack.
        Class::Weapon => Tooltip { physical: (v[0] + v[1]) / 2.0, magical: (v[2] + v[3]) / 2.0 },
        _ => Tooltip { physical: v[0], magical: v[1] },
    })
}

/// On armour, shields and accessories, options are a large part of a piece's worth: a blue piece is
/// not given up for a plain one a few percent better. STR and INT count whatever the fighting style
/// (each raises HP or MP and an attack), 1% of the piece's stats a point; HP and MP options come in
/// hundreds, 1% per 100. So STR 6 and HP 850 are worth 14.5%, more than the 3% a slightly better
/// plain piece adds, while one small option (STR 2: 2%) does not hold off a plain piece 20% better.
/// All options together count at most 15%: a piece many levels lower, whose stats fall far more
/// short than that, never wins by its options.
const GEAR_STAT_POINT: f64 = 0.01;
const GEAR_POOL_POINT: f64 = 0.0001;
const GEAR_OPTION_CAP: f64 = 0.15;

/// The options' share. A weapon judged on its physical (or magical) attack: strength goes with
/// physical attack, intelligence with magical. Other pieces: see GEAR_STAT_POINT. Unknown options,
/// and options whose use depends on the fight (parry, block, resistances, durability, luck...),
/// count nothing.
fn option_share(refs: &RefView, piece: &Slot, weapon: bool, physical: bool) -> f64 {
    let opts = crate::town_rules::options(refs, piece);
    let sum = |names: &[&str]| -> f64 { opts.iter().filter(|(n, _)| names.contains(n)).map(|(_, a)| *a as f64).sum() };
    if weapon {
        let want = if physical { "MATTR_STR" } else { "MATTR_INT" };
        return (sum(&[want]) * OPTION_POINT).min(OPTION_CAP);
    }
    (sum(&["MATTR_STR", "MATTR_INT"]) * GEAR_STAT_POINT + sum(&["MATTR_HP", "MATTR_MP"]) * GEAR_POOL_POINT).min(GEAR_OPTION_CAP)
}

/// How much better `other` is for a wearer of `worn`, as a share of `worn` (0.05: 5% better; negative:
/// worse; infinite: `worn` has none of it). A weapon is judged on `worn`'s larger attack. None: unknown
/// stats, or not both weapons, both armour (any of the six kinds), both shields or both accessories.
pub fn gain(refs: &RefView, worn: &Slot, other: &Slot) -> Option<f64> {
    let (cw, co) = (class(refs.item(worn.ref_id)?.type_flags)?, class(refs.item(other.ref_id)?.type_flags)?);
    if cw != co {
        return None;
    }
    let (tw, to) = (tooltip(refs, worn)?, tooltip(refs, other)?);
    // The measure: a weapon's one attack, else the sum of the two stats (both count, neither alone
    // decides); each times one plus its options' share.
    let (w, o) = match cw {
        Class::Weapon => {
            let physical = tw.physical >= tw.magical;
            let pick = |t: &Tooltip| if physical { t.physical } else { t.magical };
            (pick(&tw) * (1.0 + option_share(refs, worn, true, physical)), pick(&to) * (1.0 + option_share(refs, other, true, physical)))
        }
        _ => ((tw.physical + tw.magical) * (1.0 + option_share(refs, worn, false, true)), (to.physical + to.magical) * (1.0 + option_share(refs, other, false, true))),
    };
    if w <= 0.0 {
        return Some(if o > 0.0 { f64::INFINITY } else { 0.0 });
    }
    Some(o / w - 1.0)
}

/// Every stat of the piece is 0: auto-equip does not take it off (leveling buys over it).
fn bare(t: &Tooltip) -> bool {
    t.physical <= 0.0 && t.magical <= 0.0
}

/// The worn sockets a piece can go to: weapon 6, shield 7, armour by part (TID4 1 helmet 0,
/// 2 shoulders 2, 3 chest 1, 4 legs 4, 5 gloves 3, 6 boots 5), earring 9, necklace 10, rings 11 and 12.
pub fn sockets(tf: u32) -> &'static [u8] {
    match ((tf >> 7) & 15, gear::weapon_kind(tf)) {
        (6, _) => &[6],
        (4, _) => &[7],
        (1 | 2 | 3 | 9 | 10 | 11, 1) => &[0],
        (1 | 2 | 3 | 9 | 10 | 11, 2) => &[2],
        (1 | 2 | 3 | 9 | 10 | 11, 3) => &[1],
        (1 | 2 | 3 | 9 | 10 | 11, 4) => &[4],
        (1 | 2 | 3 | 9 | 10 | 11, 5) => &[3],
        (1 | 2 | 3 | 9 | 10 | 11, 6) => &[5],
        (5 | 12, 1) => &[9],
        (5 | 12, 2) => &[10],
        (5 | 12, 3) => &[11, 12],
        _ => &[],
    }
}

/// The level an item asks for: the tooltip's required level, else the leveling table's.
pub fn req_level(refs: &RefView, ref_id: u32) -> Option<u32> {
    let i = refs.item(ref_id)?;
    (0..4)
        .find(|k| i.fields.req_level_type[*k] == 1)
        .map(|k| i.fields.required_level[k].max(0) as u32)
        .or_else(|| leveling::data().gear.iter().flat_map(|(_, rows)| rows.iter()).find(|r| r.ref_id == ref_id).map(|r| r.level as u32))
}

/// The character may wear it: a known level requirement at or below its level, and its race and sex
/// (itemdata Country 0/1, ReqGender 0/1; 3 and 2 admit either).
pub fn wearable(w: &World, refs: &RefView, ref_id: u32) -> bool {
    let Some(i) = refs.item(ref_id) else { return false };
    if !req_level(refs, ref_id).is_some_and(|l| l <= w.me.level) {
        return false;
    }
    let who = leveling::who(w.me.model_ref);
    let race_ok = match i.fields.country {
        Some(c @ (0 | 1)) => who.is_some_and(|(country, _)| country as i64 == c),
        _ => true,
    };
    let sex_ok = match i.fields.req_gender {
        Some(g @ (0 | 1)) => who.is_some_and(|(_, sex)| sex as i64 == g),
        _ => true,
    };
    race_ok && sex_ok
}

/// The carried piece could be worn in `socket` instead of what is there (type, level, race, sex, not
/// broken).
pub fn fits(w: &World, refs: &RefView, carried: &Slot, socket: u8) -> bool {
    let Some(item) = refs.item(carried.ref_id) else { return false };
    let tf = item.type_flags;
    if carried.durability == Some(0) || !sockets(tf).contains(&socket) || tooltip(refs, carried).is_none() {
        return false;
    }
    // The worn piece there: the same TID3 (a garment does not replace armour), for weapons and shields
    // the same TID4 too (a sword is not a better blade); its stats known. An empty socket stays empty.
    let Some(on) = w.bag.get(&socket) else { return false };
    let Some(on_tf) = refs.item(on.ref_id).map(|i| i.type_flags) else { return false };
    let tid3 = |t: u32| (t >> 7) & 15;
    if tid3(on_tf) != tid3(tf) || (matches!(tid3(tf), 4 | 6) && gear::weapon_kind(on_tf) != gear::weapon_kind(tf)) || tooltip(refs, on).is_none() {
        return false;
    }
    wearable(w, refs, carried.ref_id) && crate::loot_rules::equipment(tf)
}

/// A swap: the bag slot of the carried piece and the socket it goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swap {
    pub from: u8,
    pub socket: u8,
}

/// The best swap now. `leave_alone(socket, piece)` is asked of the worn and of the carried piece.
pub fn next_swap(w: &World, refs: &RefView, leave_alone: &dyn Fn(u8, &Slot) -> bool) -> Option<Swap> {
    // Which worn piece a carried one would replace: the socket itself, or of the two ring sockets the
    // weaker ring among those that may be taken off (an empty socket stays empty; a ring left alone,
    // with stats 0 or unknown does not block the other socket).
    let target = |sockets: &[u8], carried: &Slot| -> Option<u8> {
        sockets
            .iter()
            .filter_map(|k| {
                let on = w.bag.get(k)?;
                let t = tooltip(refs, on)?;
                if bare(&t) || leave_alone(*k, on) || leave_alone(*k, carried) {
                    return None;
                }
                Some((*k, (t.physical + t.magical) * (1.0 + option_share(refs, on, false, true))))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k)
    };
    let mut best: Option<(f64, Swap)> = None;
    for (slot, s) in w.bag.range(w.equipment_slots..) {
        let Some(item) = refs.item(s.ref_id) else { continue };
        let socks = sockets(item.type_flags);
        let Some(socket) = target(socks, s) else { continue };
        let Some(on) = w.bag.get(&socket) else { continue };
        let Some(g) = gain(refs, on, s).filter(|g| *g > SWAP_MIN) else { continue };
        // Swapping comes to an end: the worn piece would not replace this one afterwards (a weapon
        // is judged on the worn one's larger attack, which a swap can change).
        if gain(refs, s, on).is_some_and(|back| back > SWAP_MIN) || !fits(w, refs, s, socket) {
            continue;
        }
        // The largest gain first; the lowest bag slot of equals.
        if best.as_ref().is_none_or(|(b, _)| g > *b) {
            best = Some((g, Swap { from: *slot, socket }));
        }
    }
    best.map(|(_, s)| s)
}

/// For leveling's gear plan: a worn or carried piece for this socket is at least as good as the NPC
/// piece `npc_ref` (at its lowest roll, plus 0, no options). Where the NPC piece's stats are not known,
/// a carried piece counts by required level. `carried`: the items to leave alone, None when auto-equip
/// is off (carried pieces are never worn then).
pub fn beats_npc(w: &World, refs: &RefView, socket: u8, npc_ref: u32, npc_level: u8, carried: Option<&dyn Fn(u32, &ItemRef) -> bool>) -> bool {
    let shop = Slot { ref_id: npc_ref, qty: 1, ..Default::default() };
    let shop_known = tooltip(refs, &shop).is_some();
    let worn = w.bag.get(&socket);
    // How much better the shop's is than the worn one.
    let better = worn.and_then(|s| gain(refs, s, &shop));
    if better.is_some_and(|g| g <= 0.0) {
        return true;
    }
    let Some(protected) = carried else { return false };
    w.bag.range(w.equipment_slots..).any(|(_, s)| {
        let Some(item) = refs.item(s.ref_id) else { return false };
        if protected(s.ref_id, item) || tooltip(refs, s).is_none() || !fits(w, refs, s, socket) {
            return false;
        }
        if !shop_known {
            return req_level(refs, s.ref_id).is_some_and(|l| l >= npc_level as u32);
        }
        match (worn, better) {
            (Some(on), Some(g)) if g.is_finite() => gain(refs, on, s).is_some_and(|c| c >= g),
            // Nothing worn to measure by: against the shop's piece itself.
            _ => gain(refs, &shop, s).is_some_and(|c| c >= 0.0),
        }
    })
}
