//! When a buff weapon cycle has gone on for too long.

use std::time::{Duration, Instant};

/// The longest a cycle may cast. 90 s (the spec allows 45 s to 2 minutes): a dozen buffs of a few
/// seconds each, every one confirmed before the next, fit with room for a lost answer or two (each
/// waits up to 8 s), while a character holding the wrong weapon is not left fighting badly for long.
pub const CYCLE_LIMIT: Duration = Duration::from_secs(90);

/// A cycle that started at `started` must stop casting and put the combat gear back: the reason for
/// the log, or None while it may go on. `restoring`: it is already putting the gear back.
pub fn cut_short(started: Instant, restoring: bool, now: Instant) -> Option<String> {
    // Putting the combat gear back is never cut short: that is where a cut ends.
    if restoring {
        return None;
    }
    let ran = now.saturating_duration_since(started);
    (ran >= CYCLE_LIMIT).then(|| {
        format!(
            "the buff weapon cycle has run {} s, over its {} s limit (lost answers or too many buffs); no more casts, the combat gear goes back",
            ran.as_secs(),
            CYCLE_LIMIT.as_secs()
        )
    })
}
