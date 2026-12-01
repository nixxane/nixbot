//! Why the game refused a chat message.

/// A line for the player: the refusal `code` of a message. `target`: the player a whisper was for.
pub(crate) fn text(code: u8, target: &str) -> String {
    let target = target.trim();
    match code {
        3 if target.is_empty() => "The whisper was not delivered: that player does not exist or is not online.".into(),
        3 => format!("The whisper to {target} was not delivered: no such player, or not online."),
        6 => "This character is banned from chat and cannot send messages.".into(),
        8 => "The game does not know that chat command.".into(),
        10 => "Party chat needs a party, and this character is not in one.".into(),
        11 | 12 => "This character has no right to use the union channel.".into(),
        13 => "Chat is closed for this character at the moment.".into(),
        14 => "Too much union chat: wait a little before the next message.".into(),
        _ => format!("The game refused the message (code {code:#04x})."),
    }
}
