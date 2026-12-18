//! Blanking what legitimately differs between runs, and what must never be
//! saved.
//!
//! Two rule sets:
//! - [`private_bytes`] / [`private_text`]: machine-identifying data — IP
//!   addresses and coroh tickets (which embed the machine's direct
//!   addresses). Applied to everything the harness writes to disk (raw
//!   output, copied logs), so a recording made on a laptop is safe to attach
//!   to an issue or commit as a baseline.
//! - [`screen_row`] (via [`Screen::normalized`](crate::Screen::normalized)):
//!   the private rules plus what varies run to run or version to version even
//!   with [`ClaudeHome`](crate::claude::ClaudeHome)'s deterministic settings:
//!   Claude Code's version, the model line, coroh's chat clock, identity ids,
//!   join codes, elapsed counters, temp paths.

use std::sync::LazyLock;

use regex::{Regex, bytes};

const TICKET: &str = r"coroh[a-z2-7]{20,}|\b[a-z2-7]{40,}\b";
const IPV4: &str = r"\b(?:25[0-5]|2[0-4]\d|1?\d?\d)(?:\.(?:25[0-5]|2[0-4]\d|1?\d?\d)){3}\b";
/// Hex groups with at least two colons; [`is_ipv6`] filters out clock times.
const IPV6: &str = r"\b(?:[0-9a-fA-F]{0,4}:){2,7}[0-9a-fA-F]{0,4}\b";

static TICKET_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(TICKET).unwrap());
static IPV4_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(IPV4).unwrap());
static IPV6_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(IPV6).unwrap());
static TICKET_B: LazyLock<bytes::Regex> = LazyLock::new(|| bytes::Regex::new(TICKET).unwrap());
static IPV4_B: LazyLock<bytes::Regex> = LazyLock::new(|| bytes::Regex::new(IPV4).unwrap());
static IPV6_B: LazyLock<bytes::Regex> = LazyLock::new(|| bytes::Regex::new(IPV6).unwrap());

/// A colon-separated hex run that is an address, not `15:53` or `15:53:07`:
/// it has `::`, or at least four groups with a letter or 3+ digit group.
fn is_ipv6(s: &[u8]) -> bool {
    let groups = s.split(|&b| b == b':').count();
    s.windows(2).any(|w| w == b"::")
        || (groups >= 4 && (s.iter().any(u8::is_ascii_alphabetic) || s.split(|&b| b == b':').any(|g| g.len() >= 3)))
}

/// Blank addresses and tickets in raw output (escape sequences untouched).
pub fn private_bytes(b: &[u8]) -> Vec<u8> {
    let b = TICKET_B.replace_all(b, &b"<ticket>"[..]);
    let b = IPV4_B.replace_all(&b, &b"<ip>"[..]);
    IPV6_B
        .replace_all(&b, |c: &bytes::Captures<'_>| if is_ipv6(&c[0]) { b"<ip>".to_vec() } else { c[0].to_vec() })
        .into_owned()
}

/// [`private_bytes`] for text (logs).
pub fn private_text(s: &str) -> String {
    let s = TICKET_RE.replace_all(s, "<ticket>");
    let s = IPV4_RE.replace_all(&s, "<ip>");
    IPV6_RE
        .replace_all(&s, |c: &regex::Captures<'_>| if is_ipv6(c[0].as_bytes()) { "<ip>".to_owned() } else { c[0].to_owned() })
        .into_owned()
}

static SCREEN_RULES: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"Claude Code v\d+\.\d+\.\d+", "Claude Code vX"),
        // "Opus 5.5 · API Usage Billing" (after the logo glyphs).
        (r"[A-Za-z][\w.-]*(?: [\w.-]+)* · API Usage Billing", "<model> · API Usage Billing"),
        // coroh's chat rows start with the local time.
        (r"^\d\d:\d\d ", "HH:MM "),
        // Identity ids: "gus (5982c9fa)", peer="5982c9fa".
        (r"\b[0-9a-f]{8}\b", "<id>"),
        // Join codes: K7QM-3XPD.
        (r"\b[0-9A-Z]{4}-[0-9A-Z]{4}\b", "XXXX-XXXX"),
        // Elapsed / token counters on long turns: "(12s · ↓ 1.2k tokens)".
        (r"\(\d+m? ?\d*s · [^)]*\)", "(<elapsed>)"),
        (r"(?:/private)?/var/folders/\S+|/tmp/\S+", "<tmp>"),
    ]
    .into_iter()
    .map(|(re, to)| (Regex::new(re).unwrap(), to))
    .collect()
});

/// One screen row with everything that varies blanked.
pub fn screen_row(row: &str) -> String {
    let mut s = private_text(row);
    for (re, to) in SCREEN_RULES.iter() {
        s = re.replace_all(&s, *to).into_owned();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_rules_blank_addresses_and_tickets_only() {
        let s = "remote: [2601:42:900:2a60:866:451f:11e5:a45]:55683 local 192.168.1.166:62014 fe80::1 \
                 corohahfhetiqzxoi4fsk5yqsjr5erbkxps6iz24p6 at 15:53 and 15:53:07";
        assert_eq!(private_text(s), "remote: [<ip>]:55683 local <ip>:62014 <ip> <ticket> at 15:53 and 15:53:07");
        assert_eq!(private_bytes(b"\x1b[1mip 10.0.0.7\x1b[0m"), b"\x1b[1mip <ip>\x1b[0m");
    }

    #[test]
    fn screen_rules() {
        assert_eq!(screen_row(" ▐▛███▛█   Claude Code v2.1.353"), " ▐▛███▛█   Claude Code vX");
        assert_eq!(screen_row("▝▜██████▀  Opus 5.5 · API Usage Billing"), "▝▜██████▀  <model> · API Usage Billing");
        assert_eq!(screen_row("15:53 gus (5982c9fa) joined"), "HH:MM gus (<id>) joined");
        assert_eq!(screen_row("  <coroh-message from=\"gus\" peer=\"5982c9fa\">"), "  <coroh-message from=\"gus\" peer=\"<id>\">");
        assert_eq!(screen_row("    join code 830D-HBFV"), "    join code XXXX-XXXX");
        assert_eq!(screen_row("✻ Working… (12s · ↓ 1.2k tokens)"), "✻ Working… (<elapsed>)");
        assert_eq!(screen_row("❯ hello from host"), "❯ hello from host");
    }
}
