//! Chat text cleaning, shared by senders and the room.
//!
//! A chat line is signed by its sender, so the room can't change it. The
//! sender applies [`clean_chat`] before signing; the room checks the text is
//! already clean and refuses it otherwise.
//!
//! Transcript rows ([`crate::Row`]) carry prompts, replies and tool output,
//! where indentation and blank lines matter: they use [`clean_block`], which
//! makes text terminal-safe without reflowing it.

/// Characters a terminal shows as nothing (or that reorder what it shows)
/// but a model still reads: every Unicode format character (category Cf:
/// bidi controls, zero-width chars, BOM, soft hyphen, interlinear
/// annotation, the Tag block, …), plus invisible non-Cf characters with the
/// same effect (combining grapheme joiner, Hangul fillers, the supplementary
/// variation selectors), plus the Unicode line and paragraph separators.
/// The Tag block and supplementary variation selectors matter most: either
/// can carry a hidden ASCII message inside text that looks harmless. Removed
/// from all chat text, names and transcript rows.
///
/// Kept on purpose: U+FE00..=U+FE0F (emoji/text presentation selectors),
/// which are everywhere in ordinary emoji text.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        // Cf, Unicode 16.
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            // Whole Tag block (Cf, plus its unassigned slots).
            | '\u{E0000}'..='\u{E007F}'
            // Invisible, not Cf.
            | '\u{034F}'
            | '\u{115F}'..='\u{1160}'
            | '\u{3164}'
            | '\u{FFA0}'
            | '\u{E0100}'..='\u{E01EF}'
            // Line and paragraph separators.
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

/// Terminal-safe text that keeps its layout, for transcript rows: `\r\n`
/// and `\r` become `\n`, a tab becomes four spaces, every other C0/C1
/// control (ESC, NEL, …) is removed, and so are the invisible characters
/// ([`clean_line`]'s set: format chars incl. the Tag block, Hangul fillers,
/// supplementary variation selectors, U+2028/2029).
/// Leading and inner spaces are kept, nothing is trimmed, blank lines stay.
pub fn clean_block(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() || is_invisible_format(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Whether `s` is already [`clean_block`]ed: no control but `\n`, no tab,
/// no invisible format character.
pub fn is_clean_block(s: &str) -> bool {
    s.chars().all(|c| c == '\n' || !(c.is_control() || is_invisible_format(c)))
}

/// Whether a line is a command: it starts with `/`.
pub fn is_command(raw: &str) -> bool {
    clean_line(raw).starts_with('/')
}

/// A chat line as the room relays it: commands are one line, anything else
/// may span lines. Senders sign this.
pub fn clean_chat(raw: &str) -> String {
    if is_command(raw) { clean_line(raw) } else { clean_multiline(raw) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_chat_is_idempotent() {
        for raw in ["  hi \u{202E}there\r\n\r\n\n x\t y  \n\n", "/kick  bob\nnow", "\u{1b}[31mred"] {
            let once = clean_chat(raw);
            assert_eq!(clean_chat(&once), once, "{raw:?}");
        }
        assert_eq!(clean_chat("/kick  bob\nnow"), "/kick bob now");
        assert_eq!(clean_chat("hi  bob\nnow"), "hi bob\nnow");
    }

    #[test]
    fn clean_block_keeps_layout() {
        let code = "fn main() {\n    if x {\n        y();\n    }\n}\n\n\n// end  \n";
        assert_eq!(clean_block(code), code);
        assert!(is_clean_block(code));
        let table = "| a   | b |\n|-----|---|\n|  1  | 2 |\n";
        assert_eq!(clean_block(table), table);
        assert_eq!(clean_block("a\r\nb\rc\td"), "a\nb\nc    d");
        assert_eq!(clean_block("  lead\n\n  \n"), "  lead\n\n  \n");
    }

    #[test]
    fn clean_block_removes_controls_and_format_chars() {
        let raw = "\u{1b}[31mred\u{1b}[0m \u{202E}evil\u{202C} \u{200B}z\u{FEFF}\u{2028}\u{85}\u{7}\0end";
        let out = clean_block(raw);
        assert_eq!(out, "[31mred[0m evil zend");
        assert!(is_clean_block(&out));
        for bad in ["\u{1b}", "\t", "\r", "a\u{202E}b", "\u{2029}", "\u{9b}"] {
            assert!(!is_clean_block(bad), "{bad:?}");
        }
    }

    /// Text a terminal shows as nothing but a model reads: a Tag-block
    /// message ("ignore" spelled in U+E0069…), variation-selector smuggling,
    /// soft hyphen, Mongolian vowel separator, interlinear annotation,
    /// grapheme joiner, Hangul fillers, deprecated format chars.
    #[test]
    fn hidden_text_carriers_are_removed() {
        let tags: String = "ignore".chars().map(|c| char::from_u32(0xE0000 + c as u32).unwrap()).collect();
        let carriers = [
            tags.as_str(),
            "\u{E0001}\u{E007F}\u{E0000}",
            "\u{E0100}\u{E01EF}",
            "\u{00AD}",
            "\u{180E}",
            "\u{FFF9}\u{FFFA}\u{FFFB}",
            "\u{034F}",
            "\u{115F}\u{1160}\u{3164}\u{FFA0}",
            "\u{206A}\u{206F}",
            "\u{0600}\u{06DD}\u{070F}\u{08E2}",
            "\u{110BD}\u{13430}\u{1BCA0}\u{1D173}",
        ];
        for hidden in carriers {
            let raw = format!("look{hidden} here");
            assert!(!is_clean_block(&raw), "{hidden:?}");
            assert_eq!(clean_block(&raw), "look here", "{hidden:?}");
            assert_eq!(clean_line(&raw), "look here", "{hidden:?}");
            assert_eq!(clean_chat(&raw), "look here", "{hidden:?}");
        }
        // Ordinary text keeps its emoji presentation selector and accents.
        for fine in ["\u{2764}\u{FE0F} café", "日本語", "e\u{301}"] {
            assert!(is_clean_block(fine), "{fine:?}");
            assert_eq!(clean_block(fine), fine);
        }
    }

    #[test]
    fn clean_block_is_idempotent() {
        for raw in ["\r\n\r\n\t x \u{202E}\u{1b}[2J", "plain", "", "\n\n", "\t\t|a|\r"] {
            let once = clean_block(raw);
            assert_eq!(clean_block(&once), once, "{raw:?}");
            assert!(is_clean_block(&once), "{raw:?}");
        }
    }
}
