//! Offering work back (protocol v11): a guest offers the host one commit,
//! and the host, if it takes the offer, receives that commit and the
//! commits under it that it does not have as one pack.
//!
//! On the control stream:
//! - guest to host: [`crate::GuestMsg::Offer`] (`n`, `tip`, `base`,
//!   `commits`: ids and a count, no text) and
//!   [`crate::GuestMsg::OfferWithdraw`];
//! - host to guest: [`crate::HostMsg::Offers`] (whether the host takes
//!   offers now) and [`crate::HostMsg::OfferState`] (what became of one of
//!   the guest's offers, or the host's ask to send it: [`OfferState::Take`]);
//! - host to its own client only: [`crate::HostMsg::OfferList`].
//!
//! The pack travels on a **PUSH stream**: a bidi stream the guest opens
//! with the stream-kind byte `3` (coroh-net's `STREAM_PUSH`), and only after
//! the host sent `OfferState { n, Take }` for that offer. After the kind
//! byte it carries:
//! - guest to host: one length-prefixed postcard [`PushHead`], at most
//!   [`PUSH_HEAD_MAX`] bytes ([`crate::codec`] framing), then raw pack bytes
//!   until the guest finishes its side;
//! - host to guest: nothing. A clean finish of the host's side means the
//!   offer was taken; anything else is a reset with one of the codes below.
//!
//! The guest opens every stream; the host never opens one. Nothing the
//! host sends selects objects: `Take` names only the guest's own offer
//! number, and the pack was fixed when the offer was made (the commits
//! reachable from `tip` and not from `base`).

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sync::{Oid, OutOfBounds};
use crate::{EndpointId, IdentityId};

// ---------------------------------------------------------------- bounds

/// Most commits one offer may carry.
pub const OFFER_COMMITS_MAX: u32 = 1000;
/// Byte cap of one offer's pack.
pub const OFFER_PACK_BYTES: u64 = 256 * 1024 * 1024;
/// Most objects one offer's pack may hold.
pub const OFFER_PACK_OBJECTS: u32 = 200_000;
/// What the packs a room's taken offers kept may add up to.
pub const OFFER_ROOM_BYTES: u64 = 1024 * 1024 * 1024;
/// Open offers one guest identity may hold in a room.
pub const OFFERS_PER_GUEST: usize = 4;
/// Open offers a room holds, all guests together.
pub const OFFERS_PER_ROOM: usize = 16;
/// Taken offers a room keeps entries for.
pub const OFFERS_TAKEN_MAX: usize = 32;
/// Take attempts one offer gets before the room drops it.
pub const OFFER_TAKES_MAX: u8 = 3;
/// Offers an identity may make in a burst (token bucket).
pub const OFFER_RATE_BURST: u64 = 4;
/// One more offer every this many milliseconds.
pub const OFFER_RATE_EVERY_MS: u64 = 15_000;
/// Most bytes of one encoded [`PushHead`] frame (excluding the 4-byte prefix).
pub const PUSH_HEAD_MAX: usize = 16;
/// How long the host waits for the PUSH stream after it sent `Take`.
pub const PUSH_WAIT: Duration = Duration::from_secs(30);
/// How long the host waits for the [`PushHead`] after the kind byte.
pub const PUSH_HEAD_TIMEOUT: Duration = Duration::from_secs(10);
/// A PUSH stream with no byte arriving for this long is reset.
pub const PUSH_IDLE: Duration = Duration::from_secs(30);
/// The whole pack, received and checked, wall clock.
pub const PUSH_WALL_CLOCK: Duration = Duration::from_secs(10 * 60);

// ---------------------------------------------------------------- reset codes

// Application error codes a PUSH stream is reset (and stopped) with. They
// share one space with coroh-net's `STREAM_REFUSED` (2), the SYNC codes (3
// to 8) and the forward codes (16 to 22). `STREAM_REFUSED` on a PUSH stream
// means the peer is not a joined guest or the host is not taking offers;
// the host has read nothing.

/// No take is outstanding for this guest connection.
pub const PUSH_NOT_ASKED: u32 = 23;
/// A second PUSH stream, another push already running in the room, or the
/// host's queue of new PUSH streams is full.
pub const PUSH_BUSY: u32 = 24;
/// The head was too big, did not decode, named another offer, or claimed
/// more objects than the cap.
pub const PUSH_BAD_REQUEST: u32 = 25;
/// The head was late, the stream sat idle, or the wall clock ran out.
pub const PUSH_TIMEOUT: u32 = 26;
/// Taking offers was turned off, the guest left or was kicked, the offer
/// was dropped or withdrawn, the take was cancelled, or the room ended.
pub const PUSH_REVOKED: u32 = 27;
/// The pack failed a check or a bound, or the host failed locally. One
/// code for all of them, so a guest learns nothing of what the host has.
pub const PUSH_REJECTED: u32 = 28;

// ---------------------------------------------------------------- messages

/// The head of a PUSH stream (guest to host): which offer the pack is for
/// and how many objects its own header claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PushHead {
    pub n: u32,
    pub objects: u32,
}

impl PushHead {
    /// The bounds: at most [`OFFER_PACK_OBJECTS`] objects.
    pub fn check(&self) -> Result<(), OutOfBounds> {
        if self.objects > OFFER_PACK_OBJECTS {
            return Err(OutOfBounds("objects"));
        }
        Ok(())
    }
}

/// Why the host refused an offer. A fixed set: the guest learns nothing
/// else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OfferRefusal {
    /// The host is not taking offers.
    Closed,
    /// Too many offers are open (this guest's, or the room's), or the room
    /// keeps too many taken ones.
    TooMany,
    /// Over the per-identity offer rate. Not sent: an offer over the rate
    /// is dropped silently. Kept for the wire's sake.
    Rate,
    /// Out of bounds: a commit count outside 1 to [`OFFER_COMMITS_MAX`], or
    /// an offer number not above this guest's last one.
    Bad,
}

impl OfferRefusal {
    /// A short fixed code (never peer text).
    pub fn code(self) -> &'static str {
        match self {
            OfferRefusal::Closed => "closed",
            OfferRefusal::TooMany => "too_many",
            OfferRefusal::Rate => "rate",
            OfferRefusal::Bad => "bad",
        }
    }
}

/// What became of one of a guest's offers, as the host tells that guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OfferState {
    /// The host listed it.
    Listed,
    /// The host refused it; nothing was stored.
    Refused(OfferRefusal),
    /// The host asks for it now: open a PUSH stream for it.
    Take,
    /// The host took it.
    Taken,
    /// A take failed; the offer is open again.
    Failed,
    /// The host dropped it (or it was withdrawn, or the guest's take
    /// attempts ran out).
    Dropped,
}

/// Where an offer stands, in the host's own list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OfferPhase {
    Open,
    /// The host asked for it and is waiting for, or receiving, its pack.
    Taking,
    Taken,
}

/// One entry of [`crate::HostMsg::OfferList`] (host's own client only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OfferEntry {
    /// Room-assigned, ascending from 1, never reused.
    pub id: u32,
    /// The instance that offered; `Take` goes to it.
    pub peer: EndpointId,
    pub identity: IdentityId,
    /// The guest's own number for it.
    pub n: u32,
    pub tip: Oid,
    pub base: Oid,
    pub commits: u32,
    pub phase: OfferPhase,
    /// Failed take attempts.
    pub fails: u8,
}

/// An offer's commit count: 1 to [`OFFER_COMMITS_MAX`].
pub fn check_offer(commits: u32) -> Result<(), OutOfBounds> {
    if commits == 0 || commits > OFFER_COMMITS_MAX {
        return Err(OutOfBounds("commits"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn push_head_is_pinned_and_fits() {
        assert_eq!(postcard::to_allocvec(&PushHead { n: 1, objects: 3 }).unwrap(), [1, 3]);
        assert_eq!(postcard::to_allocvec(&PushHead { n: 300, objects: 128 }).unwrap(), [0xac, 0x02, 0x80, 0x01]);
        for head in [PushHead { n: u32::MAX, objects: u32::MAX }, PushHead { n: 1, objects: OFFER_PACK_OBJECTS }] {
            let b = codec::encode(&head).unwrap();
            assert!(b.len() - 4 <= PUSH_HEAD_MAX, "{} bytes", b.len());
            assert_eq!(codec::decode::<PushHead>(&b).unwrap().unwrap().0, head);
        }
    }

    #[test]
    fn push_head_bounds() {
        assert_eq!(PushHead { n: 1, objects: 0 }.check(), Ok(()));
        assert_eq!(PushHead { n: 1, objects: OFFER_PACK_OBJECTS }.check(), Ok(()));
        assert_eq!(PushHead { n: 1, objects: OFFER_PACK_OBJECTS + 1 }.check(), Err(OutOfBounds("objects")));
    }

    #[test]
    fn offer_bounds() {
        assert_eq!(check_offer(0), Err(OutOfBounds("commits")));
        assert_eq!(check_offer(1), Ok(()));
        assert_eq!(check_offer(OFFER_COMMITS_MAX), Ok(()));
        assert_eq!(check_offer(OFFER_COMMITS_MAX + 1), Err(OutOfBounds("commits")));
    }

    #[test]
    fn reset_codes_are_distinct_and_new() {
        let codes = [PUSH_NOT_ASKED, PUSH_BUSY, PUSH_BAD_REQUEST, PUSH_TIMEOUT, PUSH_REVOKED, PUSH_REJECTED];
        assert_eq!(codes, [23, 24, 25, 26, 27, 28]);
        let mut seen = std::collections::HashSet::new();
        assert!(codes.iter().all(|c| seen.insert(*c)), "distinct");
        use crate::forward::*;
        use crate::sync::*;
        let taken = [
            2,
            SYNC_BUSY,
            SYNC_REVOKED,
            SYNC_RATE,
            SYNC_BAD_REQUEST,
            SYNC_TIMEOUT,
            SYNC_ABORTED,
            FWD_NOT_SHARED,
            FWD_BUSY,
            FWD_RATE,
            FWD_REVOKED,
            FWD_BAD_REQUEST,
            FWD_TIMEOUT,
            FWD_CONNECT,
        ];
        for c in codes {
            assert!(!taken.contains(&c), "{c}");
        }
    }

    #[test]
    fn refusal_codes() {
        let all = [OfferRefusal::Closed, OfferRefusal::TooMany, OfferRefusal::Rate, OfferRefusal::Bad];
        assert_eq!(all.map(OfferRefusal::code), ["closed", "too_many", "rate", "bad"]);
    }

    #[test]
    fn limits_hold_together() {
        assert_eq!((OFFER_COMMITS_MAX, OFFER_PACK_OBJECTS), (1000, 200_000));
        assert_eq!((OFFER_PACK_BYTES, OFFER_ROOM_BYTES), (256 << 20, 1 << 30));
        assert_eq!((OFFERS_PER_GUEST, OFFERS_PER_ROOM, OFFERS_TAKEN_MAX, OFFER_TAKES_MAX), (4, 16, 32, 3));
        assert_eq!((OFFER_RATE_BURST, OFFER_RATE_EVERY_MS), (4, 15_000));
        const { assert!(OFFERS_PER_GUEST <= OFFERS_PER_ROOM) };
        const { assert!(OFFER_PACK_BYTES <= OFFER_ROOM_BYTES) };
        assert_eq!(PUSH_WAIT, Duration::from_secs(30));
        assert_eq!(PUSH_HEAD_TIMEOUT, Duration::from_secs(10));
        assert_eq!(PUSH_IDLE, Duration::from_secs(30));
        assert_eq!(PUSH_WALL_CLOCK, Duration::from_secs(600));
    }
}
