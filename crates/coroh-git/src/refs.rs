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
/// Where the guest's visible workspace branch lives.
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

/// Guest: the workspace branch, `refs/heads/coroh/<room8>`, and for `n` of
/// 2 or more the next free name `refs/heads/coroh/<room8>-<n>`.
pub fn guest_branch(room: &RoomId, n: u32) -> FullName {
    let name = if n < 2 {
        format!("{BRANCH_PREFIX}{}", room.short())
    } else {
        format!("{BRANCH_PREFIX}{}-{n}", room.short())
    };
    build(BRANCH_PREFIX, name)
}

/// The most branch names tried for one workspace (`<stem>`, then
/// `<stem>-2` up to `<stem>-99`).
pub const BRANCH_TRIES: u32 = 99;

/// Guest: the workspace branch for a workspace `name`,
/// `refs/heads/coroh/<stem>` and for `n` of 2 or more
/// `refs/heads/coroh/<stem>-<n>`, where the stem is the name without a
/// leading `coroh-` (so the workspace `coroh-<room8>` gets
/// `coroh/<room8>`).
pub fn workspace_branch(name: &crate::workspace::Name, n: u32) -> FullName {
    let stem = name.stem();
    let name = if n < 2 {
        format!("{BRANCH_PREFIX}{stem}")
    } else {
        format!("{BRANCH_PREFIX}{stem}-{n}")
    };
    build(BRANCH_PREFIX, name)
}

/// Whether `full` is one of the names [`workspace_branch`] gives `name`.
pub fn is_workspace_branch(name: &crate::workspace::Name, full: &gix::bstr::BStr) -> bool {
    (1..=BRANCH_TRIES).any(|n| workspace_branch(name, n).as_bstr() == full)
}
