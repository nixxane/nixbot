//! Who hit whom: casts and their targets, read for the combat state (the character's own casts and
//! hits, its attackers, other players' hits, the party's, kills).

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use anyhow::Result;

use crate::{
    refs::RefView,
    wire::Rd,
    world::{cooldown_key, Kind, World},
};

/// The fixed part of a cast answer: [1][kind][skill][caster][token][target][flags].
const CAST_LEN: usize = 19;
/// The token table keeps at most this many casts. B505 releases follow their cast within seconds,
/// so a few hundred of the latest casts cover every cast still running.
const TOKENS_MAX: usize = 1024;
/// Hit tables (`my_hits`, `others_hits`, `attackers`) are pruned past this size: entries older
/// than HIT_KEEP are of no use to anything (the longest reader looks back 15 s).
const HITS_MAX: usize = 256;
const HIT_KEEP: Duration = Duration::from_secs(60);

fn kind_of(w: &World, gid: u32) -> Option<Kind> {
    w.ents.get(&gid).map(|e| e.kind)
}

fn is_monster(w: &World, gid: u32) -> bool {
    kind_of(w, gid) == Some(Kind::Monster)
}

/// A player in view that is not this character and not in its party.
fn stranger(w: &World, gid: u32) -> bool {
    gid != 0 && gid != w.me.gid && kind_of(w, gid) == Some(Kind::Player) && !w.party_member(gid)
}

/// Past twice HITS_MAX (so the work is spread over many casts): old entries go, and if a burst
/// still leaves too many, only the newest HITS_MAX stay.
fn prune(map: &mut HashMap<u32, Instant>, now: Instant) {
    if map.len() <= 2 * HITS_MAX {
        return;
    }
    map.retain(|_, t| now.saturating_duration_since(*t) < HIT_KEEP);
    if map.len() > HITS_MAX {
        let mut times: Vec<Instant> = map.values().copied().collect();
        let cut = times.len() - HITS_MAX;
        let (_, nth, _) = times.select_nth_unstable(cut);
        let oldest_kept = *nth;
        map.retain(|_, t| *t >= oldest_kept);
    }
}

fn remember_token(w: &mut World, token: u32, caster: u32) {
    let tokens = &mut w.combat.cast_tokens;
    if tokens.len() >= TOKENS_MAX && !tokens.contains_key(&token) {
        // Tokens are the server's running count: keep the latest ones. Should they not be (any
        // order at all), the table starts afresh rather than grow.
        tokens.retain(|k, _| token.wrapping_sub(*k) < (TOKENS_MAX / 2) as u32);
        if tokens.len() >= TOKENS_MAX {
            tokens.clear();
        }
    }
    tokens.insert(token, caster);
}

/// 0xB245, a cast's answer: [1][u8 kind][u32 skill][u32 caster][u32 token][u32 target][u8 flags], then
/// a targets block (`World::targets`) when flags has bit 0; or [2][u8 code], our cast refused.
pub(crate) fn cast_answer(w: &mut World, p: &[u8], refs: &RefView) -> Result<()> {
    let now = Instant::now();
    match p.first() {
        Some(2) if p.len() >= 2 => {
            w.combat.last_cast_refusal = Some((now, p[1]));
            return Ok(());
        }
        Some(1) if p.len() >= CAST_LEN => {}
        _ => return Ok(()),
    }
    let mut r = Rd::at(p, 2);
    let skill = r.u32()?;
    let caster = r.u32()?;
    let token = r.u32()?;
    let target = r.u32()?;
    let flags = r.u8()?;
    let me = w.me.gid;

    remember_token(w, token, caster);
    if caster == me && me != 0 {
        w.combat.last_cast_accept = Some((now, skill));
        if let Some(cd) = refs.skill(skill).map(|s| s.cooldown_ms).filter(|cd| *cd > 0) {
            w.combat.ready_at.insert(cooldown_key(refs, skill), now + Duration::from_millis(cd as u64));
        }
        if target != 0 && target != me {
            w.combat.my_hits.insert(target, now);
            w.combat.my_cast = Some(token);
            if flags & 1 != 0 {
                w.combat.my_cast_result = Some(now);
            }
        }
    } else if stranger(w, caster) {
        if target != 0 {
            w.combat.others_hits.insert(target, now);
        }
    } else if w.party_member(caster) {
        if target != 0 && is_monster(w, target) {
            w.combat.party_hit = Some(now);
        }
    } else if is_monster(w, caster) && target == me && me != 0 {
        w.combat.attackers.insert(caster, now);
    }
    prune(&mut w.combat.my_hits, now);
    prune(&mut w.combat.others_hits, now);
    prune(&mut w.combat.attackers, now);

    // The targets block last: its hits are judged on what is stored above.
    if flags & 1 != 0 {
        let mut r = Rd::at(p, CAST_LEN);
        w.targets(&mut r, caster)?;
    }
    Ok(())
}

/// A cast of `caster`'s landed on `target`. `fatal`: it died of it.
pub(crate) fn landed(w: &mut World, caster: u32, target: u32, fatal: bool) {
    let now = Instant::now();
    let me = w.me.gid;
    if caster != 0 && target != 0 {
        if target == me && is_monster(w, caster) {
            w.combat.attackers.insert(caster, now);
        } else if is_monster(w, target) {
            if caster == me {
                w.combat.my_hits.insert(target, now);
            } else if stranger(w, caster) {
                w.combat.others_hits.insert(target, now);
            }
        }
    }
    if fatal {
        if let Some(e) = w.ents.get_mut(&target) {
            let was_dead = e.dead;
            e.dead = true;
            if caster == me && me != 0 && !was_dead && e.kind == Kind::Monster {
                w.combat.kills += 1;
            }
        }
    }
}
