//! Line IO for line-mode `coroh host` and `coroh join`: stdin lines in,
//! chat lines out on stdout, one flushed line at a time.
//!
//! Output formats (tests and scripts read them):
//! - a chat line: `[name] text`; further lines of a multi-line message are
//!   indented four spaces,
//! - a system line (joins, leaves, room changes, for everyone): `* text`,
//! - a notice (only for you): `- text`.
//!
//! Names pass through [`clean`] and text through
//! [`coroh_proto::text::clean_multiline`], so nothing a peer sends can write
//! terminal escapes. The room strips `[` and `]` from names, so a name can't
//! forge the `[name]` prefix.

use std::io::{BufRead, Write};

use coroh_proto::text::{clean_line, clean_multiline};
use coroh_proto::{ChatEntry, ChatKind};
use tokio::sync::mpsc;

/// Lines typed on stdin. The channel closes at EOF. Read on a plain thread:
/// `tokio::io::stdin` would hold up runtime shutdown on a blocked read.
pub fn stdin_lines() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(64);
    std::thread::Builder::new()
        .name("coroh-stdin".into())
        .spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                if tx.blocking_send(line).is_err() {
                    break;
                }
            }
        })
        .expect("spawn stdin thread");
    rx
}

/// How a chat entry prints (no trailing newline).
pub fn entry_text(e: &ChatEntry) -> String {
    match e.kind {
        ChatKind::System => format!("* {}", clean_line(&e.text)),
        ChatKind::Human => {
            let text = clean_multiline(&e.text).replace('\n', "\n    ");
            format!("[{}] {text}", clean(&e.from_name))
        }
    }
}

/// How a notice prints (no trailing newline).
pub fn notice_text(text: &str) -> String {
    format!("- {}", clean_line(text))
}

pub fn print_entry(e: &ChatEntry) {
    print_line(&entry_text(e));
}

pub fn print_notice(text: &str) {
    print_line(&notice_text(text));
}

fn print_line(line: &str) {
    let mut out = std::io::stdout().lock();
    // A closed stdout (the reader went away) is not worth ending the room.
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// Peer-supplied text printed as one item (a name, a reason): drop C0/C1
/// controls and DEL, and cap the length.
pub fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use coroh_proto::EndpointId;

    fn entry(kind: ChatKind, name: &str, text: &str) -> ChatEntry {
        ChatEntry {
            seq: 1,
            ts_ms: 0,
            from: Some(EndpointId([1; 32])),
            from_name: name.into(),
            kind,
            text: text.into(),
            signed: None,
        }
    }

    #[test]
    fn formats() {
        assert_eq!(entry_text(&entry(ChatKind::Human, "gus", "hello")), "[gus] hello");
        assert_eq!(entry_text(&entry(ChatKind::Human, "gus", "one\ntwo")), "[gus] one\n    two");
        assert_eq!(entry_text(&entry(ChatKind::System, "coroh", "gus (abababab) joined")), "* gus (abababab) joined");
        assert_eq!(notice_text("1 in room: hana (cdcdcdcd, host)"), "- 1 in room: hana (cdcdcdcd, host)");
    }

    #[test]
    fn peer_text_cannot_write_escapes() {
        let e = entry(ChatKind::Human, "ev\x1b[31mil", "a\x1b]52;c;x\x07b\r\n\x1b[2Jc");
        let out = entry_text(&e);
        assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
        assert_eq!(out, "[ev[31mil] a ]52;c;x b\n    [2Jc");
        assert!(!notice_text("x\ny\x1bz").contains(['\n', '\x1b']));
        assert!(!entry_text(&entry(ChatKind::System, "", "x\ny")).contains('\n'));
    }
}
