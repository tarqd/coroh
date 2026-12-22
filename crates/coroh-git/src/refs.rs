//! The only place a ref name is made.
//!
//! A name is built from a checked [`RoomId`] (and [`PeerId`]) and a fixed
//! suffix, and the result is asserted to start with `refs/coroh/` (or
//! `refs/heads/coroh/` for the guest's own branch). gix's own name check
//! accepts `HEAD`, any `refs/heads/*` and device names, so it is not enough
//! on its own: no name ever comes from a peer.

use gix::refs::FullName;

/// The private namespace every coroh ref lives under, except the guest's
/// visible branch.
pub const PREFIX: &str = "refs/coroh/";
/// Where the branch of a guest's clone lives.
pub const BRANCH_PREFIX: &str = "refs/heads/coroh/";

/// Sixteen lowercase hex characters: the first 16 of an endpoint id.
fn is_id16(s: &str) -> bool {
    s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A room: the first 16 hex characters of the host's endpoint id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoomId(String);

impl RoomId {
    /// `None` unless `s` is exactly 16 lowercase hex characters.
    pub fn parse(s: &str) -> Option<RoomId> {
        is_id16(s).then(|| RoomId(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first 8 characters, as used in the guest's branch name.
    pub fn short(&self) -> &str {
        &self.0[..8]
    }
}

impl std::fmt::Display for RoomId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A guest: 16 lowercase hex characters, the first 16 of an endpoint id or
/// of an identity id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PeerId(String);

impl PeerId {
    /// `None` unless `s` is exactly 16 lowercase hex characters.
    pub fn parse(s: &str) -> Option<PeerId> {
        is_id16(s).then(|| PeerId(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for PeerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn build(prefix: &str, name: String) -> FullName {
    assert!(
        name.starts_with(prefix) && name.len() > prefix.len(),
        "BUG: coroh ref {name:?} outside {prefix}"
    );
    FullName::try_from(name).expect("BUG: a ref name built from checked parts is valid")
}

/// Host: the snapshot of uncommitted work, `refs/coroh/<room>/wip`.
pub fn wip(room: &RoomId) -> FullName {
    build(PREFIX, format!("{PREFIX}{room}/wip"))
}

/// Guest: the host's commits, `refs/coroh/<room>/host`.
pub fn host(room: &RoomId) -> FullName {
    build(PREFIX, format!("{PREFIX}{room}/host"))
}

/// Guest: the host's uncommitted snapshot, `refs/coroh/<room>/host-wip`.
pub fn host_wip(room: &RoomId) -> FullName {
    build(PREFIX, format!("{PREFIX}{room}/host-wip"))
}

/// Host: a guest's taken offer, `refs/coroh/<room>/from/<guest>/<id>`:
/// `guest` the first 16 hex of its proven identity, `id` the room's own
/// number for the offer.
pub fn offer(room: &RoomId, guest: &PeerId, id: u32) -> FullName {
    build(PREFIX, format!("{PREFIX}{room}/from/{guest}/{id}"))
}

/// Host: the folder of the room's taken offers, `refs/coroh/<room>/from/`.
pub(crate) fn offers(room: &RoomId) -> String {
    format!("{PREFIX}{room}/from/")
}

/// Guest: the branch its clone is on, `refs/heads/coroh/<room8>`.
pub fn guest_branch(room: &RoomId) -> FullName {
    build(BRANCH_PREFIX, format!("{BRANCH_PREFIX}{}", room.short()))
}
