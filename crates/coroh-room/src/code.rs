//! Join codes: the short secret that admits a guest (shared-code rooms), and
//! pairing codes, which tie the host's approval to one waiting guest.
//!
//! A ticket says *where* the room is; the join code says you're *invited*.
//! The host shares both (ideally over different channels) and the room rotates
//! the code on every kick, so a removed guest — or anyone they forwarded the
//! ticket+code to — can't rejoin, even with a fresh identity.
//!
//! Format: 8 symbols of Crockford base32 (`0-9 A-Z` minus `I L O U`), shown as
//! `XXXX-XXXX` (40 bits). Input is forgiving: case-insensitive, `-`/spaces
//! ignored, and look-alikes mapped (`O→0`, `I/L→1`). Online guessing is bounded
//! by the room's global wrong-code limiter ([`crate::CODE_FAIL_MAX`] per
//! [`crate::CODE_FAIL_WINDOW_MS`]), which puts brute force at ~10⁴ years.

use std::fmt;

/// Crockford base32 alphabet.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Symbols in a code.
pub const CODE_LEN: usize = 8;

/// A normalized join code (always exactly [`CODE_LEN`] alphabet symbols).
#[derive(Clone, PartialEq, Eq)]
pub struct JoinCode([u8; CODE_LEN]);

impl JoinCode {
    /// A fresh random code (OS randomness).
    pub fn random() -> Self {
        let mut out = [0u8; CODE_LEN];
        for b in &mut out {
            *b = ALPHABET[(rand::random::<u8>() & 31) as usize];
        }
        JoinCode(out)
    }

    /// Parse user input. `None` if it isn't a well-formed code.
    pub fn parse(input: &str) -> Option<Self> {
        let mut out = [0u8; CODE_LEN];
        let mut n = 0;
        for c in input.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) || n == CODE_LEN {
                return None;
            }
            out[n] = c as u8;
            n += 1;
        }
        (n == CODE_LEN).then_some(JoinCode(out))
    }

    /// Constant-time check of user input against this code.
    pub fn matches(&self, input: &str) -> bool {
        let Some(got) = JoinCode::parse(input) else {
            return false;
        };
        let mut diff = 0u8;
        for (a, b) in self.0.iter().zip(got.0.iter()) {
            diff |= a ^ b;
        }
        diff == 0
    }
}

impl fmt::Display for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = std::str::from_utf8(&self.0).expect("alphabet is ascii");
        write!(f, "{}-{}", &s[..4], &s[4..])
    }
}

/// Redacted: codes must not end up in logs.
impl fmt::Debug for JoinCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JoinCode(****-****)")
    }
}

/// Symbols in a pairing code.
pub const PAIR_LEN: usize = 4;

/// A pairing code: what a waiting guest's screen shows and the host types
/// (`/admit K7QM`) to let that guest in. 4 symbols of the same alphabet and
/// forgiving input as [`JoinCode`]. It isn't a secret against guessing: the
/// host types it, matching it against the few requests waiting, so it only
/// has to tell those apart and tie the host's decision to one connection.
#[derive(Clone, PartialEq, Eq)]
pub struct PairCode([u8; PAIR_LEN]);

impl PairCode {
    pub fn random() -> Self {
        let mut out = [0u8; PAIR_LEN];
        for b in &mut out {
            *b = ALPHABET[(rand::random::<u8>() & 31) as usize];
        }
        PairCode(out)
    }

    /// Whether `input` (as the host typed it) is this code.
    pub fn matches(&self, input: &str) -> bool {
        let mut n = 0;
        for c in input.chars().filter(|c| *c != '-' && !c.is_whitespace()) {
            let c = match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                c => c,
            };
            if n == PAIR_LEN || !c.is_ascii() || self.0[n] != c as u8 {
                return false;
            }
            n += 1;
        }
        n == PAIR_LEN
    }
}

impl fmt::Display for PairCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(std::str::from_utf8(&self.0).expect("alphabet is ascii"))
    }
}

impl fmt::Debug for PairCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PairCode({self})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_roundtrips_and_is_well_formed() {
        for _ in 0..200 {
            let c = JoinCode::random();
            let shown = c.to_string();
            assert_eq!(shown.len(), CODE_LEN + 1);
            assert_eq!(JoinCode::parse(&shown), Some(c.clone()));
            assert!(c.matches(&shown));
        }
    }

    #[test]
    fn parse_is_forgiving() {
        let c = JoinCode::parse("K7QM-3XPD").unwrap();
        for ok in ["k7qm3xpd", " K7QM 3XPD ", "k7qm-3xpd", "K7QM--3XPD"] {
            assert!(c.matches(ok), "{ok}");
        }
        let o = JoinCode::parse("10000000").unwrap();
        assert!(o.matches("IOOOOOOO"));
        assert!(o.matches("loooOOOO"));
    }

    #[test]
    fn parse_rejects_bad_input() {
        for bad in ["", "K7QM", "K7QM-3XPDX", "K7QM-3XPU", "K7QM-3XP!", "K7QM-3XPÉ"] {
            assert!(JoinCode::parse(bad).is_none(), "{bad}");
        }
        let c = JoinCode::parse("K7QM-3XPD").unwrap();
        assert!(!c.matches("K7QM-3XPE"));
        assert!(!c.matches(""));
    }

    #[test]
    fn debug_is_redacted() {
        let c = JoinCode::parse("K7QM-3XPD").unwrap();
        assert!(!format!("{c:?}").contains("K7QM"));
    }
}
