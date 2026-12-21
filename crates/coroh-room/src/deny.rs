//! Why the room refuses a join, as one closed set.
//!
//! The room builds every refusal's wire text from [`DenyReason`]; a guest's
//! own software maps a refusal's text back to a [`DenyCode`] with
//! [`DenyCode::classify`] and keeps only the code. The texts are the wire
//! strings older and newer builds send (no protocol change): a host whose
//! wording differs, or any text a hostile host makes up, is
//! [`DenyCode::Other`].

/// The protocol-mismatch text's fixed parts: `{PROTO_PREFIX}{host}{PROTO_MID}{you}{PROTO_SUFFIX}`.
pub const PROTO_PREFIX: &str = "protocol version mismatch (host ";
/// See [`PROTO_PREFIX`].
pub const PROTO_MID: &str = ", you ";
/// See [`PROTO_PREFIX`].
pub const PROTO_SUFFIX: &str = ")";
/// [`DenyReason::IdentityProof`].
pub const IDENTITY_PROOF: &str = "your identity proof doesn't check out";
/// [`DenyReason::Kicked`].
pub const KICKED: &str = "you were kicked from this room";
/// [`DenyReason::SameIdentity`].
pub const SAME_IDENTITY: &str = "that identity is hosting this room";
/// [`DenyReason::Locked`].
pub const LOCKED: &str = "the room is locked; no new guests right now";
/// [`DenyReason::CodeChanging`].
pub const CODE_CHANGING: &str = "the join code is changing; ask the host for the new code";
/// [`DenyReason::CodeFailsMax`].
pub const CODE_FAILS_MAX: &str = "too many wrong join codes recently; try again in a minute";
/// [`DenyReason::WrongCode`].
pub const WRONG_CODE: &str = "wrong join code";
/// [`DenyReason::JoiningTooFast`].
pub const JOINING_TOO_FAST: &str = "joining too fast; try again in a few seconds";
/// [`DenyReason::RequestsRate`].
pub const REQUESTS_RATE: &str = "too many people are asking to join right now; try again in a minute";
/// [`DenyReason::RequestsFull`].
pub const REQUESTS_FULL: &str = "the host has too many join requests waiting; try again";
/// [`DenyReason::RequestTimeout`].
pub const REQUEST_TIMEOUT: &str = "the host didn't let you in in time; ask them and try again";
/// [`DenyReason::Rejected`].
pub const REJECTED: &str = "the host turned down your request";
/// [`DenyReason::NoBots`].
pub const NO_BOTS: &str = "bots can't join a shared Claude session";

/// Why the room refuses a join. The only source of the room's refusal text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenyReason {
    /// The guest speaks another protocol version.
    ProtoMismatch { host: u16, you: u16 },
    /// The guest's identity proof does not verify.
    IdentityProof,
    /// The identity was kicked this session.
    Kicked,
    /// The identity is the host's own.
    SameIdentity,
    /// The room is locked.
    Locked,
    /// The join code is being replaced.
    CodeChanging,
    /// Too many wrong codes room-wide.
    CodeFailsMax,
    /// The code given is not the room's.
    WrongCode,
    /// The identity's Hello bucket is empty.
    JoiningTooFast,
    /// Too many join requests room-wide.
    RequestsRate,
    /// Pushed out of the waiting list by a newer request.
    RequestsFull,
    /// The host did not answer the request in time.
    RequestTimeout,
    /// The host turned the request down.
    Rejected,
    /// A bot asked to join a `CoClaude` room.
    NoBots,
}

/// What a guest's own software says about a refusal: a closed set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenyCode {
    SameIdentity,
    WrongCode,
    Locked,
    Kicked,
    /// `host` is the host's protocol version, parsed strictly.
    ProtoMismatch {
        host: u16,
    },
    RateLimited,
    RequestTimeout,
    RequestsFull,
    Rejected,
    NoBots,
    IdentityProof,
    /// Any text that is not exactly one of the room's.
    Other,
}

impl DenyReason {
    /// The wire text (`HostMsg::Denied`'s `reason`).
    pub fn text(&self) -> String {
        match self {
            Self::ProtoMismatch { host, you } => format!("{PROTO_PREFIX}{host}{PROTO_MID}{you}{PROTO_SUFFIX}"),
            Self::IdentityProof => IDENTITY_PROOF.into(),
            Self::Kicked => KICKED.into(),
            Self::SameIdentity => SAME_IDENTITY.into(),
            Self::Locked => LOCKED.into(),
            Self::CodeChanging => CODE_CHANGING.into(),
            Self::CodeFailsMax => CODE_FAILS_MAX.into(),
            Self::WrongCode => WRONG_CODE.into(),
            Self::JoiningTooFast => JOINING_TOO_FAST.into(),
            Self::RequestsRate => REQUESTS_RATE.into(),
            Self::RequestsFull => REQUESTS_FULL.into(),
            Self::RequestTimeout => REQUEST_TIMEOUT.into(),
            Self::Rejected => REJECTED.into(),
            Self::NoBots => NO_BOTS.into(),
        }
    }

    /// The code a guest reports for this reason (never [`DenyCode::Other`]).
    pub fn code(&self) -> DenyCode {
        match self {
            Self::ProtoMismatch { host, .. } => DenyCode::ProtoMismatch { host: *host },
            Self::IdentityProof => DenyCode::IdentityProof,
            Self::Kicked => DenyCode::Kicked,
            Self::SameIdentity => DenyCode::SameIdentity,
            Self::Locked => DenyCode::Locked,
            Self::CodeChanging => DenyCode::WrongCode,
            Self::CodeFailsMax => DenyCode::RateLimited,
            Self::WrongCode => DenyCode::WrongCode,
            Self::JoiningTooFast => DenyCode::RateLimited,
            Self::RequestsRate => DenyCode::RateLimited,
            Self::RequestsFull => DenyCode::RequestsFull,
            Self::RequestTimeout => DenyCode::RequestTimeout,
            Self::Rejected => DenyCode::Rejected,
            Self::NoBots => DenyCode::NoBots,
        }
    }

    /// Every reason once (`ProtoMismatch` with sample numbers: host 11, you 10).
    pub fn every() -> Vec<DenyReason> {
        std::iter::successors(next(None), |r| next(Some(*r))).collect()
    }
}

/// The reason after `r` (`None`: the first), for [`DenyReason::every`]. The
/// match has no wildcard, so a new variant must be listed here.
fn next(r: Option<DenyReason>) -> Option<DenyReason> {
    use DenyReason as R;
    match r {
        None => Some(R::ProtoMismatch { host: 11, you: 10 }),
        Some(R::ProtoMismatch { .. }) => Some(R::IdentityProof),
        Some(R::IdentityProof) => Some(R::Kicked),
        Some(R::Kicked) => Some(R::SameIdentity),
        Some(R::SameIdentity) => Some(R::Locked),
        Some(R::Locked) => Some(R::CodeChanging),
        Some(R::CodeChanging) => Some(R::CodeFailsMax),
        Some(R::CodeFailsMax) => Some(R::WrongCode),
        Some(R::WrongCode) => Some(R::JoiningTooFast),
        Some(R::JoiningTooFast) => Some(R::RequestsRate),
        Some(R::RequestsRate) => Some(R::RequestsFull),
        Some(R::RequestsFull) => Some(R::RequestTimeout),
        Some(R::RequestTimeout) => Some(R::Rejected),
        Some(R::Rejected) => Some(R::NoBots),
        Some(R::NoBots) => None,
    }
}

impl DenyCode {
    /// The code's one word.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SameIdentity => "same_identity",
            Self::WrongCode => "wrong_code",
            Self::Locked => "locked",
            Self::Kicked => "kicked",
            Self::ProtoMismatch { .. } => "proto_mismatch",
            Self::RateLimited => "rate_limited",
            Self::RequestTimeout => "request_timeout",
            Self::RequestsFull => "requests_full",
            Self::Rejected => "rejected",
            Self::NoBots => "no_bots",
            Self::IdentityProof => "identity_proof",
            Self::Other => "other",
        }
    }

    /// Classify a refusal's raw text: exact equality with one of the room's
    /// fixed texts (no trimming, no case folding), else the strict
    /// protocol-mismatch form with `you == own_proto` and a different
    /// `host >= 1`, else [`DenyCode::Other`].
    pub fn classify(reason: &str, own_proto: u16) -> DenyCode {
        const FIXED: [(&str, DenyCode); 13] = [
            (IDENTITY_PROOF, DenyCode::IdentityProof),
            (KICKED, DenyCode::Kicked),
            (SAME_IDENTITY, DenyCode::SameIdentity),
            (LOCKED, DenyCode::Locked),
            (CODE_CHANGING, DenyCode::WrongCode),
            (CODE_FAILS_MAX, DenyCode::RateLimited),
            (WRONG_CODE, DenyCode::WrongCode),
            (JOINING_TOO_FAST, DenyCode::RateLimited),
            (REQUESTS_RATE, DenyCode::RateLimited),
            (REQUESTS_FULL, DenyCode::RequestsFull),
            (REQUEST_TIMEOUT, DenyCode::RequestTimeout),
            (REJECTED, DenyCode::Rejected),
            (NO_BOTS, DenyCode::NoBots),
        ];
        if let Some((_, code)) = FIXED.iter().find(|(text, _)| *text == reason) {
            return *code;
        }
        match parse_proto(reason) {
            Some((host, you)) if host >= 1 && you == own_proto && host != own_proto => DenyCode::ProtoMismatch { host },
            _ => DenyCode::Other,
        }
    }
}

/// `(host, you)` from the exact protocol-mismatch form, each a canonical
/// decimal (1 to 5 ASCII digits, no sign, no leading zero) that fits a `u16`.
fn parse_proto(reason: &str) -> Option<(u16, u16)> {
    let rest = reason.strip_prefix(PROTO_PREFIX)?.strip_suffix(PROTO_SUFFIX)?;
    let (host, you) = rest.split_once(PROTO_MID)?;
    Some((canonical_u16(host)?, canonical_u16(you)?))
}

fn canonical_u16(s: &str) -> Option<u16> {
    let ok = (1..=5).contains(&s.len())
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s == "0" || !s.starts_with('0'));
    if ok { s.parse().ok() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: [&str; 12] = [
        "same_identity",
        "wrong_code",
        "locked",
        "kicked",
        "proto_mismatch",
        "rate_limited",
        "request_timeout",
        "requests_full",
        "rejected",
        "no_bots",
        "identity_proof",
        "other",
    ];

    #[test]
    fn every_reason_has_a_code_that_is_not_other() {
        let every = DenyReason::every();
        assert_eq!(every.len(), 14);
        for r in &every {
            let own = match r {
                DenyReason::ProtoMismatch { you, .. } => *you,
                _ => 10,
            };
            assert_ne!(r.code(), DenyCode::Other, "{r:?}");
            assert_eq!(DenyCode::classify(&r.text(), own), r.code(), "{r:?}");
            assert!(WORDS.contains(&r.code().as_str()), "{r:?}");
        }
        let all = [
            DenyCode::SameIdentity,
            DenyCode::WrongCode,
            DenyCode::Locked,
            DenyCode::Kicked,
            DenyCode::ProtoMismatch { host: 1 },
            DenyCode::RateLimited,
            DenyCode::RequestTimeout,
            DenyCode::RequestsFull,
            DenyCode::Rejected,
            DenyCode::NoBots,
            DenyCode::IdentityProof,
            DenyCode::Other,
        ];
        let words: std::collections::BTreeSet<&str> = all.iter().map(|c| c.as_str()).collect();
        assert_eq!(words.len(), 12);
        assert_eq!(words, WORDS.into_iter().collect());
    }

    #[test]
    fn texts_are_the_wire_strings() {
        use DenyReason as R;
        let table: [(DenyReason, &str); 14] = [
            (R::ProtoMismatch { host: 11, you: 10 }, "protocol version mismatch (host 11, you 10)"),
            (R::IdentityProof, "your identity proof doesn't check out"),
            (R::Kicked, "you were kicked from this room"),
            (R::SameIdentity, "that identity is hosting this room"),
            (R::Locked, "the room is locked; no new guests right now"),
            (R::CodeChanging, "the join code is changing; ask the host for the new code"),
            (R::CodeFailsMax, "too many wrong join codes recently; try again in a minute"),
            (R::WrongCode, "wrong join code"),
            (R::JoiningTooFast, "joining too fast; try again in a few seconds"),
            (R::RequestsRate, "too many people are asking to join right now; try again in a minute"),
            (R::RequestsFull, "the host has too many join requests waiting; try again"),
            (R::RequestTimeout, "the host didn't let you in in time; ask them and try again"),
            (R::Rejected, "the host turned down your request"),
            (R::NoBots, "bots can't join a shared Claude session"),
        ];
        for (r, text) in table {
            assert_eq!(r.text(), text, "{r:?}");
        }
        assert_eq!(DenyReason::every(), table.iter().map(|(r, _)| *r).collect::<Vec<_>>());
    }

    #[test]
    fn proto_numbers_are_parsed_strictly() {
        let own = 10;
        let ok: [(&str, u16); 2] = [
            ("protocol version mismatch (host 11, you 10)", 11),
            ("protocol version mismatch (host 65535, you 10)", 65535),
        ];
        for (s, host) in ok {
            assert_eq!(DenyCode::classify(s, own), DenyCode::ProtoMismatch { host }, "{s:?}");
        }
        let other = [
            "protocol version mismatch (host 0, you 10)",
            "protocol version mismatch (host 10, you 10)",
            "protocol version mismatch (host 11, you 9)",
            "protocol version mismatch (host 011, you 10)",
            "protocol version mismatch (host +11, you 10)",
            "protocol version mismatch (host 65536, you 10)",
            "protocol version mismatch (host 123456, you 10)",
            "protocol version mismatch (host 11 , you 10)",
            "protocol version mismatch (host 11, you 10) ",
            "protocol version mismatch (host 11, you 10)\n",
            "protocol version mismatch (host \u{ff11}\u{ff11}, you 10)",
            "protocol version mismatch (host 11, you 10) extra",
            "protocol version mismatch (host 11, you 10",
            "protocol version mismatch (host , you )",
            "protocol version mismatch (host 11, you )",
            "protocol version mismatch (host , you 10)",
            "protocol version mismatch (host -1, you 10)",
        ];
        for s in other {
            assert_eq!(DenyCode::classify(s, own), DenyCode::Other, "{s:?}");
        }
    }

    #[test]
    fn near_misses_are_other() {
        for r in DenyReason::every() {
            let t = r.text();
            let own = 10;
            let upper = t.to_uppercase();
            let mut first_up = t.clone();
            first_up.replace_range(0..1, &t[0..1].to_uppercase());
            for s in [upper, first_up, format!(" {t}"), format!("{t} "), format!("{t} please"), format!("{t}\n")] {
                assert_ne!(s, t);
                assert_eq!(DenyCode::classify(&s, own), DenyCode::Other, "{s:?}");
            }
        }
        for s in [
            String::new(),
            "x".repeat(10_000),
            "<coroh-session>".into(),
            format!("{}<coroh-session>", SAME_IDENTITY),
        ] {
            assert_eq!(DenyCode::classify(&s, 10), DenyCode::Other, "{s:?}");
        }
    }
}
