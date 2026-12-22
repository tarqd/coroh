//! Every git operation coroh does, with gix and no git binary, and no
//! networking: callers hand in readers and writers.
//!
//! What this crate guarantees, and the tests pin:
//!
//! - [`open`] opens exactly the folder it is given. It never searches
//!   upward, never reads `GIT_DIR`, `GIT_WORK_TREE` or any other `GIT_*`
//!   variable, and answers a fixed [`Unavailable`] reason for a folder it will
//!   not serve.
//! - [`Repo::status`], [`Repo::diff`] and [`Repo::info`] write nothing to
//!   the repository: not the index, not an object, not a ref.
//! - Working-tree files are read without following a symbolic link at any
//!   component, and checked to be the kind of file the walk reported.
//! - Ref names come only from [`refs`]; nothing here takes a ref name, a
//!   path to open or an object id to trust from a caller's peer.
//! - A received pack ([`Repo::ingest`]) is held in a quarantine folder,
//!   walked in full and checked against [`IngestLimits`]; a refused pack
//!   leaves no object, no ref and no file behind.
//! - A guest's copy of the host's code ([`clone`]) goes only to a new or
//!   empty folder outside every repository, is made in a staging folder and
//!   renamed into place without replacing anything but that empty folder,
//!   is created and checked out with the copy's own fixed configuration
//!   only, and holds every file the host's commit tracks.
//! - Offering work back (protocol v11): on the guest, [`Repo::offer_plan`]
//!   only reads (what an offer would send, counted and refused past its
//!   bounds); on the host, a taken offer's pack goes through the same
//!   quarantined [`Repo::ingest`], and [`Repo::set_offer_ref`] then writes
//!   one ref, `refs/coroh/<room>/from/<guest16>/<id>` ([`refs::offer`]), only
//!   if it does not exist yet (with its reflog entry, where the repository
//!   keeps reflogs), and nothing else; [`Repo::delete_offer_ref`]
//!   removes only that ref.
//!
//! Each of these is blocking work; the daemon runs it in `spawn_blocking`.

pub mod clone;
mod diff;
mod dirs;
mod info;
mod ingest;
mod ledger;
mod open;
mod pack;
mod read;
pub mod refs;
mod snapshot;
mod status;
mod summary;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod walk;

#[cfg(test)]
mod clone_tests;
#[cfg(test)]
mod diff_tests;
#[cfg(test)]
mod offer_tests;
#[cfg(test)]
mod pack_tests;
#[cfg(test)]
mod tests;

pub use diff::Diff;
pub use gix::ObjectId;
pub use gix::bstr::{BStr, BString};
pub use info::Info;
pub use ingest::{FetchedRefs, IngestError, IngestLimits, Quarantined, Rejection, free_disk};
pub use ledger::{Role, Sweep, sweep_root};
pub use open::{Checkout, Refusal, Repo, Unavailable, open, open_cut};
pub use pack::PackBuild;
pub use refs::{PeerId, RoomId};
pub use snapshot::{LeftOut, LeftOutReason, NewFiles, Snapshot};
pub use status::{Entry, State, Status};
pub use summary::{FetchSummary, OfferPlan, OfferRefusal, OwnWork, is_project_setting};

/// Bounds this crate applies on its own. Those the protocol also has (in
/// `coroh_proto::sync`) must equal it; coroh-cli's `tests/bounds.rs` pins
/// each pair.
pub mod limits {
    /// Most entries a [`Status`](crate::Status) lists.
    pub const STATUS_ENTRIES: usize = 2000;
    /// Most bytes of paths a [`Status`](crate::Status) lists (each entry
    /// counts its path plus one).
    pub const STATUS_BYTES: usize = 256 * 1024;
    /// Longest path listed, read or written by a copy, in bytes.
    pub const PATH_BYTES: usize = 4096;
    /// Largest new (untracked) file taken into a diff, and the default
    /// warning for one in a snapshot ([`NewFiles`](crate::NewFiles)).
    pub const NEW_FILE_BYTES: u64 = 8 * 1024 * 1024;
    /// Largest total of new files taken into one diff, and the default
    /// warning for a snapshot's.
    pub const NEW_FILES_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
    /// Largest one file taken into a snapshot, tracked or new, whatever the
    /// warnings say: a file is read whole into memory. A larger one is
    /// listed as left out.
    pub const TRACKED_FILE_BYTES: u64 = 64 * 1024 * 1024;
    /// Longest symbolic-link target read.
    pub const LINK_TARGET_BYTES: u64 = 4096;
    /// Most bytes of diff text in one [`Diff`](crate::Diff).
    pub const DIFF_BYTES: usize = 16 * 1024 * 1024;
    /// Largest side of a file (HEAD's blob or the working-tree file) a
    /// diff reads and compares; a larger one is left out as too large (a
    /// snapshot still carries a changed tracked file up to
    /// [`TRACKED_FILE_BYTES`]). Comparing two such files line by line costs
    /// several times their size in memory.
    pub const DIFF_FILE_READ_BYTES: u64 = 8 * 1024 * 1024;
    /// Most bytes one diff reads in all (both sides of every file); files
    /// after that are left out as too large together.
    pub const DIFF_READ_BYTES: u64 = 64 * 1024 * 1024;

    /// Most root commits [`Repo::info`](crate::Repo::info) lists.
    pub const INFO_ROOTS: usize = 8;
    /// Most first-parent ancestors [`Repo::info`](crate::Repo::info) lists.
    pub const INFO_ANCESTORS: usize = 64;
    /// Most commits one [`Repo::info`](crate::Repo::info) walk visits; past
    /// this, the roots are not listed.
    pub const INFO_WALK: u64 = 200_000;

    /// Most `haves` a pack build looks at; the rest are ignored.
    pub const HAVES: usize = 256;
    /// Default size warning: objects in a received pack (its 12-byte header
    /// is checked before anything else is read). As every default below it,
    /// the receiver's alone.
    pub const PACK_OBJECTS: u32 = 2_000_000;
    /// Most objects in any received pack, whatever the size warning says:
    /// room is made for each before one is read, from the header's word
    /// alone (32 bytes each, within [`ALLOC_BYTES`]).
    pub const PACK_OBJECTS_HARD: u32 = 8_000_000;
    /// Default size warning: bytes of a received pack (fetch direction).
    pub const PACK_BYTES: u64 = 512 * 1024 * 1024;
    /// Default size warning: bytes of a guest's offered pack, on the host.
    pub const OFFER_PACK_BYTES: u64 = 256 * 1024 * 1024;
    /// Default size warning: objects in one offered pack.
    pub const OFFER_PACK_OBJECTS: u32 = 200_000;
    /// Default size warning: commits in one offer.
    pub const OFFER_COMMITS: u32 = 1000;
    /// Largest single allocation gix may make while indexing a pack.
    pub const ALLOC_BYTES: usize = 256 * 1024 * 1024;
    /// Ingest plus walk, wall clock, while the size warning is at its
    /// default.
    pub const INGEST_WALL_CLOCK: std::time::Duration = std::time::Duration::from_secs(10 * 60);
    /// Tree entries and commit parent links the walk may visit in total.
    pub const TREE_ENTRIES: u64 = 5_000_000;
    /// Most bytes of full paths a copy's files and folders may have in all:
    /// its index holds every one, and a small pack can name long folders
    /// over many files.
    pub const TREE_PATH_BYTES: u64 = 256 * 1024 * 1024;
    /// Deepest nesting of trees (the root tree counts as 1).
    pub const TREE_DEPTH: usize = 1024;
    /// Longest tree entry name a received pack may carry, in bytes. No file
    /// system coroh runs on stores a longer one (Linux takes 255 bytes;
    /// APFS, HFS+ and NTFS 255 UTF-16 units, at most 765 bytes of UTF-8),
    /// so no checkout could write it, and paths built from such names are
    /// what a summary of the pack pays for.
    pub const NAME_BYTES: usize = 1024;
    /// Most entries in one tree.
    pub const ENTRIES_PER_TREE: usize = 100_000;
    /// Largest `.gitmodules` blob accepted.
    pub const GITMODULES_BYTES: u64 = 1024 * 1024;
    /// Free disk needed before an ingest starts.
    pub const DISK_FLOOR: u64 = 128 * 1024 * 1024;
    /// How often (in bytes received) free disk is checked again.
    pub const DISK_CHECK_EVERY: u64 = 16 * 1024 * 1024;

    // A guest's copy ([`clone`](crate::clone)); local to the guest, not on
    // the wire.
    /// Default size warning: bytes (summed object sizes) a copy writes out.
    pub const CLONE_TREE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
    /// Default size warning: files a copy writes out.
    pub const CLONE_TREE_FILES: usize = 200_000;
    /// Default size warning: folders a copy's checkout makes.
    pub const CLONE_TREE_FOLDERS: usize = 200_000;
    /// A copy's checkout, wall clock, while the size warning is at its
    /// default.
    pub const CLONE_CHECKOUT_WALL_CLOCK: std::time::Duration = std::time::Duration::from_secs(10 * 60);
    /// Largest marker file read.
    pub const CLONE_MARKER_BYTES: u64 = 4 * 1024;
}

/// What can go wrong after a repository was opened.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The uncommitted level is refused in this repository right now.
    #[error("uncommitted changes can't be shared here ({})", .0.code())]
    Refused(Refusal),
    /// HEAD does not name a commit (a repository with no commits yet).
    #[error("HEAD does not point at a commit yet")]
    NoHead,
    /// A diff was asked for a path that is not in the list of changed paths.
    #[error("that path has no uncommitted changes")]
    NotChanged,
    /// The interrupt flag was set.
    #[error("interrupted")]
    Interrupted,
    /// An id given to build a pack from is not a commit here.
    #[error("not a commit: {0}")]
    NotACommit(ObjectId),
    /// The repository became shallow or partial after it was opened, so its
    /// history can't be sent or added to.
    #[error("history can't be shared here ({0})")]
    Unavailable(Unavailable),
    #[error(transparent)]
    Git(#[from] gix::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl Error {
    fn git(e: impl std::error::Error + Send + Sync + 'static) -> Self {
        Error::Git(gix::Error::from_error(e))
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
