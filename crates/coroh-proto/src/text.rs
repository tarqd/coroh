//! Chat text cleaning, shared by senders and the room.
//!
//! A chat line is signed by its sender, so the room can't change it. The
//! sender applies [`clean_chat`] before signing; the room checks the text is
//! already clean and refuses it otherwise.

use crate::Recipient;

/// Invisible format characters that can reorder or hide text (bidi
/// overrides/isolates/marks, zero-width chars, BOM) plus the Unicode line and
/// paragraph separators. Removed from all chat text and names.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// Single-line, terminal-safe text: C0/C1 controls (incl. `\r\n\t`, ESC)
/// become spaces, invisible format chars are removed, whitespace runs
/// collapse to one ASCII space, ends are trimmed.
pub fn clean_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut gap = false;
    for c in raw.chars() {
        if is_invisible_format(c) {
            continue;
        }
        if c.is_control() || c.is_whitespace() {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            out.push(' ');
            gap = false;
        }
        out.push(c);
    }
    out
}

/// Multi-line [`clean_line`]: line breaks (`\r\n`, `\r`, `\n`) become `\n`,
/// each line is [`clean_line`]ed, blank lines at the ends are dropped and
/// inner runs of them become one.
pub fn clean_multiline(raw: &str) -> String {
    let unified = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<String> = Vec::new();
    for line in unified.split('\n') {
        let line = clean_line(line);
        if line.is_empty() && out.last().is_none_or(|l| l.is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// Whether a line for `to` is a command: a room line starting with `/`.
pub fn is_command(to: Recipient, raw: &str) -> bool {
    to == Recipient::Room && clean_line(raw).starts_with('/')
}

/// A chat line as the room relays it: commands are one line, anything else
/// may span lines. Senders sign this.
pub fn clean_chat(to: Recipient, raw: &str) -> String {
    if is_command(to, raw) { clean_line(raw) } else { clean_multiline(raw) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_chat_is_idempotent() {
        for raw in ["  hi \u{202E}there\r\n\r\n\n x\t y  \n\n", "/kick  bob\nnow", "\u{1b}[31mred"] {
            for to in [Recipient::Room, Recipient::Agent] {
                let once = clean_chat(to, raw);
                assert_eq!(clean_chat(to, &once), once, "{raw:?}");
            }
        }
        assert_eq!(clean_chat(Recipient::Room, "/kick  bob\nnow"), "/kick bob now");
        assert_eq!(clean_chat(Recipient::Agent, "/kick  bob\nnow"), "/kick bob\nnow");
    }
}
