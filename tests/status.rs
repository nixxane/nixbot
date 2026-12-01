//! `nixdeck status`'s last-event column: the event's age, not the bot's seconds since it started.

use nix_native::fleet::{age_text, event_stamp, event_text};

#[test]
fn a_last_event_reads_as_how_long_ago() {
    assert_eq!(event_stamp("87886s walked to the spot"), Some(87886));
    assert_eq!(event_text("87886s walked to the spot"), "walked to the spot");
    assert_eq!(event_text("no stamps here"), "no stamps here");
    assert_eq!(event_stamp("bags full"), None);
    let ages: Vec<String> = [0, 12, 59, 60, 245, 3599, 3600, 10_800, 86_399, 87_886].into_iter().map(age_text).collect();
    assert_eq!(ages, ["0s", "12s", "59s", "1m", "4m", "59m", "1h", "3h", "23h", "1d"]);
}
