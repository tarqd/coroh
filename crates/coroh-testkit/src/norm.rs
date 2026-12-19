//! Blanking what must never be saved: IP addresses and coroh tickets (which
//! embed the machine's direct addresses). [`Term`](crate::Term) applies
//! [`private_bytes`] to the raw output it writes to disk, so a recording made
//! on a laptop is safe to attach to an issue.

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
}
