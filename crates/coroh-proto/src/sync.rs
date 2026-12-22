//! Code sync (protocol v9): what the host shares of its repository
//! ([`CodeGrant`], announced in [`crate::HostMsg::Code`]), the one request
//! and one response a SYNC stream carries ([`SyncReq`], [`SyncResp`]), the
//! bounds both sides check, and the codes a SYNC stream is reset with.
//!
//! A SYNC stream is a bidi stream the guest opens with the stream-kind
//! byte `1` (coroh-net's `STREAM_SYNC`). After that byte it carries:
//! - guest to host: one length-prefixed postcard [`SyncReq`], at most
//!   [`REQ_MAX`] bytes ([`crate::codec`] framing);
//! - host to guest: one length-prefixed postcard [`SyncResp`], at most
//!   [`RESP_MAX`] bytes, then raw bytes until the stream finishes: a pack for
//!   [`SyncResp::Pack`], exactly `text_len` bytes of UTF-8 for
//!   [`SyncResp::Diff`], and none for the others.
//!
//! Nothing a peer sends names a file to open, a ref or an object to trust:
//! `Diff.path` is a lookup key the host matches by byte equality against
//! its own change list, and `haves` can only make a pack smaller.
//!
//! Every message has a `check` that enforces the bounds below; the sender
//! checks before sending and the receiver checks after decoding, and a
//! message that fails is a protocol error.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::text;

/// A git object id (SHA-1).
pub type Oid = [u8; 20];

// ---------------------------------------------------------------- bounds

/// Most bytes of one encoded [`SyncReq`] frame (excluding the 4-byte prefix).
pub const REQ_MAX: usize = 16 * 1024;
/// Most bytes of one encoded [`SyncResp`] frame (excluding the 4-byte
/// prefix). Every response within the bounds below fits; the
/// `worst_case_responses_fit` test pins it.
pub const RESP_MAX: usize = 1024 * 1024;
/// Most ids in [`SyncReq::Fetch`]'s `haves`.
pub const HAVES_MAX: usize = 256;
/// Longest path in a request or a response, in bytes (and no NUL, and not
/// empty).
pub const PATH_MAX: usize = 4096;
/// Most entries in [`SyncResp::Status`].
pub const STATUS_ENTRIES_MAX: usize = 2000;
/// Most bytes of paths in [`SyncResp::Status`], each entry counting its
/// path plus one. [`SyncResp::Diff`]'s `binary` and `left_out` together,
/// and [`SyncResp::Pack`]'s `left_out`, are held to the same two bounds
/// (they name changed paths).
pub const STATUS_BYTES_MAX: usize = 256 * 1024;
/// Most bytes of [`SyncResp::Diff`]'s text, checked before one is read.
pub const DIFF_TEXT_HARD: usize = 16 * 1024 * 1024;
/// Largest new (untracked) file taken into a diff, and the default warning
/// for one in a snapshot; larger ones are listed as left out.
pub const NEW_FILE_MAX: u64 = 8 * 1024 * 1024;
/// Largest total of new files taken into one diff, and the default warning
/// for a snapshot's.
pub const NEW_FILES_TOTAL_MAX: u64 = 64 * 1024 * 1024;
/// Most ids in [`SyncResp::Info`]'s `roots`.
pub const INFO_ROOTS_MAX: usize = 8;
/// Most ids in [`SyncResp::Info`]'s `ancestors`.
pub const INFO_ANCESTORS_MAX: usize = 64;
/// Most ids in [`SyncReq::Info`]: a HEAD, its roots and its spaced
/// ancestors, as [`SyncResp::Info`] carries them.
pub const INFO_IDS_MAX: usize = 1 + INFO_ROOTS_MAX + INFO_ANCESTORS_MAX;
/// Past this many commits the host stops looking for roots and sends none.
pub const INFO_WALK_MAX: u64 = 200_000;
/// Longest branch name in [`SyncResp::Info`], in bytes. The host cleans it ([`text::clean_line`]) and cuts it to this.
pub const BRANCH_MAX: usize = 256;
/// Default size warning: objects in one pack (its 12-byte header is checked
/// first). The receiver's alone, as every default below it: a sender never
/// refuses for its receiver.
pub const PACK_OBJECTS_MAX: u32 = 2_000_000;
/// Default size warning: bytes of a pack in the fetch direction.
pub const PACK_BYTES_DEFAULT: u64 = 512 * 1024 * 1024;
/// Largest single allocation while indexing a received pack.
pub const INGEST_ALLOC_MAX: usize = 256 * 1024 * 1024;
/// Ingest plus walk of a received pack, wall clock, while the receiver's
/// size warning is at its default.
pub const INGEST_WALL_CLOCK: Duration = Duration::from_secs(10 * 60);
/// Tree entries (and commit parent links) the walk of a received pack may
/// visit in total.
pub const WALK_ENTRIES_MAX: u64 = 5_000_000;
/// Deepest nesting of trees in a received pack (the root tree counts as 1).
pub const TREE_DEPTH_MAX: usize = 1024;
/// Most entries in one tree of a received pack.
pub const TREE_ENTRIES_MAX: usize = 100_000;
/// Largest `.gitmodules` blob in a received pack.
pub const GITMODULES_MAX: u64 = 1024 * 1024;
/// Free disk needed before an ingest starts.
pub const DISK_FLOOR: u64 = 128 * 1024 * 1024;
/// How often, in bytes received, free disk is checked again during ingest
/// (free space must stay above twice the bytes received so far).
pub const DISK_CHECK_EVERY: u64 = 16 * 1024 * 1024;
/// A SYNC stream with no byte moving for this long is ended.
pub const IDLE: Duration = Duration::from_secs(30);
/// How long the host waits for the request after the kind byte.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// SYNC streams a guest may open in a burst (token bucket, per identity).
pub const RATE_BURST: u64 = 10;
/// SYNC streams per second the bucket refills.
pub const RATE_PER_SEC: u64 = 2;

// ---------------------------------------------------------------- reset codes

// Application error codes a SYNC stream is reset (and stopped) with. Code
// 2 is coroh-net's `STREAM_REFUSED`: an unknown stream kind, or a SYNC
// stream from a peer that is not an admitted guest or while nothing is
// shared. It says nothing more, and the host has read no request byte.

/// This guest already has a SYNC stream open, or the host's queue of new
/// SYNC streams is full.
pub const SYNC_BUSY: u32 = 3;
/// The grant was turned off (or narrowed) while the stream was open.
pub const SYNC_REVOKED: u32 = 4;
/// Over the per-guest rate ([`RATE_BURST`], [`RATE_PER_SEC`]).
pub const SYNC_RATE: u32 = 5;
/// The request was too big, didn't decode, or broke a bound.
pub const SYNC_BAD_REQUEST: u32 = 6;
/// The request didn't arrive within [`REQUEST_TIMEOUT`], or the stream
/// stalled past [`IDLE`].
pub const SYNC_TIMEOUT: u32 = 7;
/// The host could not finish a [`SyncResp::Pack`] after its header was
/// sent: reading its repository failed.
/// What arrived is incomplete and must be thrown away.
pub const SYNC_ABORTED: u32 = 8;

// ---------------------------------------------------------------- grant

/// What the host shares of its repository with admitted guests. Two
/// independent levels; empty means nothing is shared and every SYNC stream
/// is refused unread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CodeGrant {
    /// Every commit HEAD builds on, with its history: `Info` and `Fetch`.
    pub commits: bool,
    /// The list and content of uncommitted changes: `Status` and `Diff`
    /// (and, with `commits` too, a snapshot commit in `Fetch`).
    pub uncommitted: bool,
}

impl CodeGrant {
    /// Nothing shared.
    pub const NONE: CodeGrant = CodeGrant { commits: false, uncommitted: false };
    /// Both levels.
    pub const ALL: CodeGrant = CodeGrant { commits: true, uncommitted: true };

    pub fn is_empty(self) -> bool {
        !self.commits && !self.uncommitted
    }

    /// Whether this grant covers `req`. `Fetch { uncommitted: true }`
    /// needs only `commits`: without `uncommitted` the host serves HEAD
    /// and answers `wip: None`.
    pub fn allows(self, req: &SyncReq) -> bool {
        match req {
            SyncReq::Info { .. } | SyncReq::Fetch { .. } => self.commits,
            SyncReq::Status | SyncReq::Diff { .. } => self.uncommitted,
        }
    }

    /// Whether `self` turns on a level `before` had off.
    pub fn widens(self, before: CodeGrant) -> bool {
        (self.commits && !before.commits) || (self.uncommitted && !before.uncommitted)
    }
}

fn check_branch(branch: &str) -> Result<(), OutOfBounds> {
    if branch.len() > BRANCH_MAX || text::clean_line(branch) != branch {
        return Err(OutOfBounds("branch"));
    }
    Ok(())
}

/// A sync or forward message broke one of the bounds; the field it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0} is out of bounds")]
pub struct OutOfBounds(pub &'static str);

/// A path in a request or response: not empty, at most [`PATH_MAX`]
/// bytes, no NUL.
pub fn check_path(path: &[u8]) -> Result<(), OutOfBounds> {
    if path.is_empty() || path.len() > PATH_MAX || path.contains(&0) {
        return Err(OutOfBounds("path"));
    }
    Ok(())
}

/// A list of paths: at most [`STATUS_ENTRIES_MAX`] and [`STATUS_BYTES_MAX`]
/// (each path plus one), every one passing [`check_path`].
fn check_paths<'a>(paths: impl Iterator<Item = &'a [u8]>) -> Result<(), OutOfBounds> {
    let (mut n, mut bytes) = (0usize, 0usize);
    for p in paths {
        check_path(p)?;
        n += 1;
        bytes += p.len() + 1;
        if n > STATUS_ENTRIES_MAX || bytes > STATUS_BYTES_MAX {
            return Err(OutOfBounds("path list"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- messages

/// The one request on a SYNC stream (guest to host).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncReq {
    /// The guest proves it works in the host's repository, and asks where
    /// the host's HEAD is. `ids`: commits the guest's own repository has
    /// (its HEAD, roots and spaced ancestors), at most [`INFO_IDS_MAX`],
    /// empty when it has none to show. The host answers with its own ids
    /// only once one of these is related to its HEAD (or it allows full
    /// clones); otherwise [`SyncRefusal::NotSame`], which names
    /// nothing. Needs `commits`.
    Info { ids: Vec<Oid> },
    /// The list of changed files. Needs `uncommitted`.
    Status,
    /// The uncommitted diff: of every changed file, or of the one whose
    /// path is exactly these bytes. Needs `uncommitted`.
    Diff { path: Option<Vec<u8>> },
    /// A pack of every commit HEAD builds on, minus what `haves` already
    /// has; with `uncommitted` also a snapshot commit of the working tree
    /// when the grant has both levels. Needs `commits`.
    Fetch { haves: Vec<Oid>, uncommitted: bool },
}

impl SyncReq {
    /// The bounds: at most [`INFO_IDS_MAX`] ids and [`HAVES_MAX`] haves; a
    /// `Diff` path passes [`check_path`].
    pub fn check(&self) -> Result<(), OutOfBounds> {
        match self {
            SyncReq::Info { ids } if ids.len() > INFO_IDS_MAX => Err(OutOfBounds("ids")),
            SyncReq::Info { .. } | SyncReq::Status => Ok(()),
            SyncReq::Diff { path: None } => Ok(()),
            SyncReq::Diff { path: Some(p) } => check_path(p),
            SyncReq::Fetch { haves, .. } if haves.len() > HAVES_MAX => Err(OutOfBounds("haves")),
            SyncReq::Fetch { .. } => Ok(()),
        }
    }
}

/// How a path differs from HEAD, the way `git add -A` would record it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeState {
    /// In HEAD, and different now (content or executable bit).
    Modified,
    /// In HEAD, and now another kind of file (a regular file and a link).
    TypeChange,
    /// In HEAD, gone now.
    Deleted,
    /// Not in HEAD, in the index.
    Added,
    /// Not in HEAD, not in the index, not ignored.
    Untracked,
}

/// One changed path. The path is bytes (git paths are not always UTF-8);
/// clean it before showing it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusEntry {
    pub state: ChangeState,
    pub path: Vec<u8>,
}

/// Why a changed file's current content is not in a diff or a snapshot.
/// `size` is the file's own, `threshold` the host's size warning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LeftOutReason {
    /// Over the host's bound on reading one file.
    TooLarge { size: u64 },
    /// Would take a diff past the host's bound on what it reads in all.
    TotalTooLarge { size: u64 },
    /// Gone or swapped for another kind of file between the walk and the
    /// read.
    ChangedWhileReading,
    /// The host could not read it.
    Unreadable,
    /// A new file over the host's size warning for one, in a snapshot.
    OverWarning { size: u64, threshold: u64 },
    /// Would take a snapshot's new files past the host's size warning for
    /// all of them.
    OverWarningTotal { size: u64, threshold: u64 },
}

/// A changed path whose current content was not read, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    pub path: Vec<u8>,
    pub reason: LeftOutReason,
}

/// Why the host answered a request with nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SyncRefusal {
    /// The grant does not cover this request.
    NotGranted,
    /// `Diff` named a path that is not in the host's change list.
    NotChanged,
    /// The host is busy (too many pack builds at once).
    Busy,
    /// The host has nothing to serve this from (no repository, or the
    /// level is refused for it).
    Unavailable,
    /// The uncommitted level is refused for now: the host's index has
    /// unmerged entries (a merge or rebase in progress). It clears by
    /// itself; ask again later.
    Unmerged,
    /// This guest has shown no commit of the host's repository, and the
    /// host does not allow full clones.
    NotSame,
}

impl SyncRefusal {
    /// A short fixed code (never peer text).
    pub fn code(self) -> &'static str {
        match self {
            SyncRefusal::NotGranted => "not_granted",
            SyncRefusal::NotChanged => "not_changed",
            SyncRefusal::Busy => "busy",
            SyncRefusal::Unavailable => "unavailable",
            SyncRefusal::Unmerged => "unmerged",
            SyncRefusal::NotSame => "not_same",
        }
    }
}

/// The response header on a SYNC stream (host to guest).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncResp {
    /// `roots`: the root commits of HEAD's history, at most
    /// [`INFO_ROOTS_MAX`], empty when the walk passed [`INFO_WALK_MAX`].
    /// `ancestors`: HEAD~1, ~2, ~4, ~8, …, at most [`INFO_ANCESTORS_MAX`].
    /// `same`: the guest named a commit of the host's history; `false` when
    /// only the host allowing full clones got it this answer. A guest with its whole
    /// history decides for itself; one whose history is cut short can't.
    Info { head: Oid, branch: String, roots: Vec<Oid>, ancestors: Vec<Oid>, same: bool },
    /// `truncated`: more changed paths exist than are listed, `omitted` how
    /// many.
    Status { entries: Vec<StatusEntry>, truncated: bool, omitted: u32 },
    /// A unified diff of `text_len` bytes (at most [`DIFF_TEXT_HARD`])
    /// follows. `truncated`: something was cut; `not_sent_files` and
    /// `not_sent_bytes` count what the bound kept back: whole files at the
    /// end, or (0 files) the rest of the one file asked for. `binary`:
    /// paths shown as binary; `left_out`: paths whose content was not read;
    /// `binary_more` and `left_out_more`: how many of each are not listed.
    Diff {
        text_len: u64,
        truncated: bool,
        not_sent_files: u32,
        not_sent_bytes: u64,
        binary: Vec<Vec<u8>>,
        binary_more: u32,
        left_out: Vec<LeftOut>,
        left_out_more: u32,
    },
    /// Raw pack bytes follow until the stream finishes. `tip` is HEAD (or
    /// what the pack was built to), `wip` the snapshot commit whose only
    /// parent is `tip`, `objects` the pack header's count. `left_out`: what
    /// the snapshot asked for does not hold (also when that leaves nothing
    /// to snapshot), `left_out_more` how many more.
    Pack { tip: Oid, wip: Option<Oid>, objects: u32, left_out: Vec<LeftOut>, left_out_more: u32 },
    Refused(SyncRefusal),
}

impl SyncResp {
    /// The bounds of each variant (see the constants).
    pub fn check(&self) -> Result<(), OutOfBounds> {
        match self {
            SyncResp::Info { branch, roots, ancestors, .. } => {
                check_branch(branch)?;
                if roots.len() > INFO_ROOTS_MAX {
                    return Err(OutOfBounds("roots"));
                }
                if ancestors.len() > INFO_ANCESTORS_MAX {
                    return Err(OutOfBounds("ancestors"));
                }
                Ok(())
            }
            SyncResp::Status { entries, .. } => check_paths(entries.iter().map(|e| e.path.as_slice())),
            SyncResp::Diff { text_len, binary, left_out, .. } => {
                if *text_len > DIFF_TEXT_HARD as u64 {
                    return Err(OutOfBounds("diff text"));
                }
                check_paths(binary.iter().map(Vec::as_slice).chain(left_out.iter().map(|l| l.path.as_slice())))
            }
            SyncResp::Pack { left_out, .. } => check_paths(left_out.iter().map(|l| l.path.as_slice())),
            SyncResp::Refused(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    fn enc<T: Serialize>(m: &T) -> Vec<u8> {
        postcard::to_allocvec(m).unwrap()
    }

    #[test]
    fn grant_covers_each_op() {
        let diff = SyncReq::Diff { path: None };
        let fetch = SyncReq::Fetch { haves: vec![], uncommitted: true };
        let ops = [SyncReq::Info { ids: vec![] }, SyncReq::Status, diff, fetch];
        let commits = CodeGrant { commits: true, uncommitted: false };
        let uncommitted = CodeGrant { commits: false, uncommitted: true };
        let allowed = |g: CodeGrant| ops.iter().map(|r| g.allows(r)).collect::<Vec<_>>();
        assert_eq!(allowed(CodeGrant::NONE), [false; 4]);
        assert_eq!(allowed(commits), [true, false, false, true]);
        assert_eq!(allowed(uncommitted), [false, true, true, false]);
        assert_eq!(allowed(CodeGrant::ALL), [true; 4]);
        assert!(CodeGrant::NONE.is_empty() && CodeGrant::default().is_empty());
        assert!(!commits.is_empty() && !uncommitted.is_empty());
        assert!(commits.widens(CodeGrant::NONE));
        assert!(CodeGrant::ALL.widens(commits));
        assert!(!commits.widens(CodeGrant::ALL), "narrowing");
        assert!(!uncommitted.widens(uncommitted));
    }

    /// Postcard writes a variant index as a varint, then the fields in
    /// order; these bytes are the v15 wire format.
    #[test]
    fn sync_frames_are_pinned() {
        let id = [0xab; 20];
        assert_eq!(enc(&SyncReq::Info { ids: vec![] }), [0, 0]);
        let mut want = vec![0, 2];
        want.extend_from_slice(&id);
        want.extend_from_slice(&[0xcd; 20]);
        assert_eq!(enc(&SyncReq::Info { ids: vec![id, [0xcd; 20]] }), want);
        assert_eq!(enc(&SyncReq::Status), [1]);
        assert_eq!(enc(&SyncReq::Diff { path: None }), [2, 0]);
        assert_eq!(enc(&SyncReq::Diff { path: Some(b"a/\xff".to_vec()) }), [2, 1, 3, b'a', b'/', 0xff]);
        let mut want = vec![3, 1];
        want.extend_from_slice(&id);
        want.push(1);
        assert_eq!(enc(&SyncReq::Fetch { haves: vec![id], uncommitted: true }), want);

        let mut want = vec![0];
        want.extend_from_slice(&id);
        want.extend_from_slice(&[4, b'm', b'a', b'i', b'n', 1]);
        want.extend_from_slice(&id);
        want.extend_from_slice(&[0, 1]);
        let info = SyncResp::Info { head: id, branch: "main".into(), roots: vec![id], ancestors: vec![], same: true };
        assert_eq!(enc(&info), want);
        let status = SyncResp::Status {
            entries: vec![StatusEntry { state: ChangeState::Untracked, path: b"x".to_vec() }],
            truncated: true,
            omitted: 128,
        };
        assert_eq!(enc(&status), [1, 1, 4, 1, b'x', 1, 0x80, 0x01]);
        let diff = SyncResp::Diff {
            text_len: 128,
            truncated: true,
            not_sent_files: 3,
            not_sent_bytes: 9,
            binary: vec![b"b".to_vec()],
            binary_more: 5,
            left_out: vec![LeftOut { path: b"l".to_vec(), reason: LeftOutReason::ChangedWhileReading }],
            left_out_more: 6,
        };
        assert_eq!(enc(&diff), [2, 0x80, 0x01, 1, 3, 9, 1, 1, b'b', 5, 1, 1, b'l', 2, 6]);
        let reasons = [
            (LeftOutReason::TooLarge { size: 7 }, vec![0, 7]),
            (LeftOutReason::TotalTooLarge { size: 7 }, vec![1, 7]),
            (LeftOutReason::ChangedWhileReading, vec![2]),
            (LeftOutReason::Unreadable, vec![3]),
            (LeftOutReason::OverWarning { size: 7, threshold: 8 }, vec![4, 7, 8]),
            (LeftOutReason::OverWarningTotal { size: 7, threshold: 8 }, vec![5, 7, 8]),
        ];
        for (r, want) in reasons {
            assert_eq!(enc(&r), want, "{r:?}");
        }
        let mut want = vec![3];
        want.extend_from_slice(&id);
        want.push(0);
        want.extend_from_slice(&[0x80, 0x01, 1, 1, b'l', 3, 2]);
        let left_out = vec![LeftOut { path: b"l".to_vec(), reason: LeftOutReason::Unreadable }];
        assert_eq!(enc(&SyncResp::Pack { tip: id, wip: None, objects: 128, left_out, left_out_more: 2 }), want);
        let refusals = [
            SyncRefusal::NotGranted,
            SyncRefusal::NotChanged,
            SyncRefusal::Busy,
            SyncRefusal::Unavailable,
            SyncRefusal::Unmerged,
            SyncRefusal::NotSame,
        ];
        for (i, r) in refusals.into_iter().enumerate() {
            assert_eq!(enc(&SyncResp::Refused(r)), [4, i as u8], "{r:?}");
        }
        let states = [
            ChangeState::Modified,
            ChangeState::TypeChange,
            ChangeState::Deleted,
            ChangeState::Added,
            ChangeState::Untracked,
        ];
        for (i, s) in states.into_iter().enumerate() {
            assert_eq!(enc(&s), [i as u8], "{s:?}");
        }
        assert_eq!(enc(&CodeGrant { commits: false, uncommitted: true }), [0, 1]);
    }

    #[test]
    fn roundtrip_every_message() {
        let id = [7; 20];
        let reqs = vec![
            SyncReq::Info { ids: vec![] },
            SyncReq::Info { ids: vec![id; INFO_IDS_MAX] },
            SyncReq::Status,
            SyncReq::Diff { path: None },
            SyncReq::Diff { path: Some(vec![0xff, b'/', b'x']) },
            SyncReq::Fetch { haves: vec![id; HAVES_MAX], uncommitted: false },
        ];
        for r in reqs {
            let b = codec::encode(&r).unwrap();
            assert!(b.len() - 4 <= REQ_MAX, "{} bytes", b.len());
            assert_eq!(codec::decode::<SyncReq>(&b).unwrap().unwrap().0, r);
        }
        let left = |reason| LeftOut { path: b"new".to_vec(), reason };
        let resps = vec![
            SyncResp::Info { head: id, branch: "feature/x".into(), roots: vec![id], ancestors: vec![id; 3], same: true },
            SyncResp::Status { entries: vec![], truncated: false, omitted: 0 },
            SyncResp::Diff {
                text_len: DIFF_TEXT_HARD as u64,
                truncated: true,
                not_sent_files: u32::MAX,
                not_sent_bytes: u64::MAX,
                binary: vec![vec![0xff]],
                binary_more: 1,
                left_out: vec![left(LeftOutReason::TooLarge { size: u64::MAX }), left(LeftOutReason::TotalTooLarge { size: 1 })],
                left_out_more: 2,
            },
            SyncResp::Pack {
                tip: id,
                wip: Some([8; 20]),
                objects: u32::MAX,
                left_out: vec![
                    left(LeftOutReason::OverWarning { size: 9, threshold: 8 }),
                    left(LeftOutReason::OverWarningTotal { size: 9, threshold: 8 }),
                ],
                left_out_more: 3,
            },
            SyncResp::Refused(SyncRefusal::Unavailable),
        ];
        for r in resps {
            assert_eq!(r.check(), Ok(()), "{r:?}");
            let b = codec::encode(&r).unwrap();
            assert_eq!(codec::decode::<SyncResp>(&b).unwrap().unwrap().0, r);
        }
    }

    #[test]
    fn request_bounds() {
        assert_eq!(INFO_IDS_MAX, 73);
        assert_eq!(SyncReq::Info { ids: vec![] }.check(), Ok(()));
        assert_eq!(SyncReq::Info { ids: vec![[1; 20]; INFO_IDS_MAX] }.check(), Ok(()));
        assert_eq!(SyncReq::Info { ids: vec![[1; 20]; INFO_IDS_MAX + 1] }.check(), Err(OutOfBounds("ids")));
        assert_eq!(SyncReq::Fetch { haves: vec![[0; 20]; HAVES_MAX], uncommitted: true }.check(), Ok(()));
        assert_eq!(
            SyncReq::Fetch { haves: vec![[0; 20]; HAVES_MAX + 1], uncommitted: true }.check(),
            Err(OutOfBounds("haves"))
        );
        let diff = |p: &[u8]| SyncReq::Diff { path: Some(p.to_vec()) };
        assert_eq!(diff(&vec![b'a'; PATH_MAX]).check(), Ok(()));
        // Not UTF-8 is fine: git paths are bytes.
        assert_eq!(diff(b"\xff\xfe").check(), Ok(()));
        for bad in [&vec![b'a'; PATH_MAX + 1][..], b"", b"a\0b"] {
            assert_eq!(diff(bad).check(), Err(OutOfBounds("path")), "{bad:?}");
        }
        // The most haves fit the request frame bound with room to spare.
        let b = codec::encode(&SyncReq::Fetch { haves: vec![[0xff; 20]; HAVES_MAX], uncommitted: true }).unwrap();
        assert!(b.len() - 4 <= REQ_MAX);
        let b = codec::encode(&diff(&vec![b'a'; PATH_MAX])).unwrap();
        assert!(b.len() - 4 <= REQ_MAX);
    }

    #[test]
    fn response_bounds() {
        let id = [1; 20];
        let info = |branch: &str, roots: usize, ancestors: usize| SyncResp::Info {
            head: id,
            branch: branch.into(),
            roots: vec![id; roots],
            ancestors: vec![id; ancestors],
            same: true,
        };
        assert_eq!(info(&"b".repeat(BRANCH_MAX), INFO_ROOTS_MAX, INFO_ANCESTORS_MAX).check(), Ok(()));
        assert_eq!(info(&"b".repeat(BRANCH_MAX + 1), 0, 0).check(), Err(OutOfBounds("branch")));
        assert_eq!(info("a\u{1b}[2Jb", 0, 0).check(), Err(OutOfBounds("branch")));
        assert_eq!(info("two\nlines", 0, 0).check(), Err(OutOfBounds("branch")));
        assert_eq!(info("main", INFO_ROOTS_MAX + 1, 0).check(), Err(OutOfBounds("roots")));
        assert_eq!(info("main", 0, INFO_ANCESTORS_MAX + 1).check(), Err(OutOfBounds("ancestors")));

        let entry = |p: Vec<u8>| StatusEntry { state: ChangeState::Modified, path: p };
        let status = |entries| SyncResp::Status { entries, truncated: true, omitted: 1 };
        assert_eq!(status((0..STATUS_ENTRIES_MAX).map(|i| entry(i.to_string().into_bytes())).collect()).check(), Ok(()));
        let over: Vec<_> = (0..=STATUS_ENTRIES_MAX).map(|i| entry(i.to_string().into_bytes())).collect();
        assert_eq!(status(over).check(), Err(OutOfBounds("path list")));
        // 64 paths of 4095 bytes (plus one each) are exactly
        // STATUS_BYTES_MAX: one more takes the list past it.
        let fat = |n: usize| (0..n).map(|_| entry(vec![b'p'; PATH_MAX - 1])).collect::<Vec<_>>();
        assert_eq!(status(fat(STATUS_BYTES_MAX / PATH_MAX)).check(), Ok(()));
        assert_eq!(status(fat(STATUS_BYTES_MAX / PATH_MAX + 1)).check(), Err(OutOfBounds("path list")));
        assert_eq!(status(vec![entry(b"a\0".to_vec())]).check(), Err(OutOfBounds("path")));
        assert_eq!(status(vec![entry(vec![])]).check(), Err(OutOfBounds("path")));

        let lefts = |paths: Vec<Vec<u8>>| -> Vec<LeftOut> {
            paths.into_iter().map(|path| LeftOut { path, reason: LeftOutReason::TooLarge { size: 1 } }).collect()
        };
        let diff = |text_len: usize, binary: Vec<Vec<u8>>, left: Vec<Vec<u8>>| SyncResp::Diff {
            text_len: text_len as u64,
            truncated: false,
            not_sent_files: 0,
            not_sent_bytes: 0,
            binary,
            binary_more: 0,
            left_out: lefts(left),
            left_out_more: 0,
        };
        assert_eq!(diff(DIFF_TEXT_HARD, vec![], vec![]).check(), Ok(()));
        assert_eq!(diff(DIFF_TEXT_HARD + 1, vec![], vec![]).check(), Err(OutOfBounds("diff text")));
        // binary and left_out share the path-list bounds.
        let half = STATUS_ENTRIES_MAX / 2;
        let names = |from: usize, n: usize| (from..from + n).map(|i| i.to_string().into_bytes()).collect::<Vec<_>>();
        assert_eq!(diff(0, names(0, half), names(half, half)).check(), Ok(()));
        assert_eq!(diff(0, names(0, half), names(half, half + 1)).check(), Err(OutOfBounds("path list")));
        assert_eq!(diff(0, vec![], vec![b"\0".to_vec()]).check(), Err(OutOfBounds("path")));

        // Any object count decodes: whether to take it is the receiver's.
        let pack = |objects, left| SyncResp::Pack { tip: id, wip: None, objects, left_out: lefts(left), left_out_more: 0 };
        assert_eq!(pack(PACK_OBJECTS_MAX + 1, names(0, STATUS_ENTRIES_MAX)).check(), Ok(()));
        assert_eq!(pack(1, names(0, STATUS_ENTRIES_MAX + 1)).check(), Err(OutOfBounds("path list")));
        assert_eq!(pack(1, vec![vec![b'p'; PATH_MAX + 1]]).check(), Err(OutOfBounds("path")));
    }

    /// The biggest response each bound allows still fits [`RESP_MAX`].
    #[test]
    fn worst_case_responses_fit() {
        let n = STATUS_BYTES_MAX / (PATH_MAX + 1);
        let fat = || vec![0xffu8; PATH_MAX];
        let status = SyncResp::Status {
            entries: (0..n).map(|_| StatusEntry { state: ChangeState::TypeChange, path: fat() }).collect(),
            truncated: true,
            omitted: u32::MAX,
        };
        let many = SyncResp::Status {
            entries: (0..STATUS_ENTRIES_MAX)
                .map(|_| StatusEntry { state: ChangeState::Untracked, path: vec![b'p'; STATUS_BYTES_MAX / STATUS_ENTRIES_MAX - 1] })
                .collect(),
            truncated: true,
            omitted: u32::MAX,
        };
        let reason = LeftOutReason::OverWarningTotal { size: u64::MAX, threshold: u64::MAX };
        let diff = SyncResp::Diff {
            text_len: DIFF_TEXT_HARD as u64,
            truncated: true,
            not_sent_files: u32::MAX,
            not_sent_bytes: u64::MAX,
            binary: (0..n / 2).map(|_| fat()).collect(),
            binary_more: u32::MAX,
            left_out: (0..n - n / 2).map(|_| LeftOut { path: fat(), reason }).collect(),
            left_out_more: u32::MAX,
        };
        let path = vec![b'p'; STATUS_BYTES_MAX / STATUS_ENTRIES_MAX - 1];
        let pack = SyncResp::Pack {
            tip: [0xff; 20],
            wip: Some([0xff; 20]),
            objects: u32::MAX,
            left_out: vec![LeftOut { path, reason }; STATUS_ENTRIES_MAX],
            left_out_more: u32::MAX,
        };
        let info = SyncResp::Info {
            head: [0xff; 20],
            branch: "é".repeat(BRANCH_MAX / 2),
            roots: vec![[0xff; 20]; INFO_ROOTS_MAX],
            ancestors: vec![[0xff; 20]; INFO_ANCESTORS_MAX],
            same: true,
        };
        for r in [status, many, diff, pack, info] {
            assert_eq!(r.check(), Ok(()));
            let len = codec::encode(&r).unwrap().len() - 4;
            assert!(len <= RESP_MAX, "{len} bytes");
        }
    }

    #[test]
    fn reset_codes_are_distinct_and_not_stream_refused() {
        let codes = [SYNC_BUSY, SYNC_REVOKED, SYNC_RATE, SYNC_BAD_REQUEST, SYNC_TIMEOUT, SYNC_ABORTED];
        for (i, a) in codes.iter().enumerate() {
            assert_ne!(*a, 2, "2 is coroh-net's STREAM_REFUSED");
            assert!(codes[i + 1..].iter().all(|b| b != a));
        }
    }
}
