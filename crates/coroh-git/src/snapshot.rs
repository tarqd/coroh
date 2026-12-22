//! The snapshot commit: the working tree as `git add -A` would record it,
//! as one commit whose only parent is HEAD, written without touching HEAD,
//! the index or any branch.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gix::bstr::{BString, ByteSlice};
use gix::index::entry::{Flags, Mode};
use gix::object::tree::EntryKind;

use crate::open::Repo;
use crate::read::{self, Expect, Read};
use crate::status::{self, Found, Walk};
use crate::{Error, ObjectId, Result, RoomId, limits, refs};

/// The fixed identity of every snapshot commit.
pub const SNAPSHOT_NAME: &str = "coroh";
pub const SNAPSHOT_EMAIL: &str = "coroh@coroh.invalid";
const SNAPSHOT_MESSAGE: &str = "coroh snapshot of uncommitted work\n";

/// A file the snapshot does not carry in its current state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub path: BString,
    pub reason: LeftOutReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeftOutReason {
    /// Larger than the bound on reading one file. In a snapshot a tracked
    /// file keeps its staged version; a new file is not in it.
    TooLarge { size: u64 },
    /// Would take a diff past what it reads in all.
    TotalTooLarge { size: u64 },
    /// Gone, or swapped for another kind of file (or a folder above it for
    /// a link), between the walk and the read.
    ChangedWhileReading,
    /// The read failed (permissions, say).
    Unreadable,
    /// A new file over a snapshot's [`NewFiles::one`].
    OverWarning { size: u64, threshold: u64 },
    /// A new file that would take a snapshot past its [`NewFiles::total`].
    OverWarningTotal { size: u64, threshold: u64 },
}

/// How much a snapshot takes of new (untracked) files: the size warning of
/// the person sharing. [`Default`] is [`limits`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NewFiles {
    /// Largest one file; never above [`limits::TRACKED_FILE_BYTES`].
    pub one: u64,
    /// Largest total (`None`: any).
    pub total: Option<u64>,
}

impl Default for NewFiles {
    fn default() -> Self {
        NewFiles { one: limits::NEW_FILE_BYTES, total: Some(limits::NEW_FILES_TOTAL_BYTES) }
    }
}

/// What [`Repo::snapshot`] made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// The snapshot commit; its only parent is `head`.
    pub commit: ObjectId,
    pub tree: ObjectId,
    pub head: ObjectId,
    /// The tree equals HEAD's: nothing uncommitted.
    pub clean: bool,
    /// The room's current `wip` commit already had this tree and parent and
    /// was returned instead of writing a new one.
    pub reused: bool,
    pub left_out: Vec<LeftOut>,
}

impl Repo {
    /// Write the working tree (tracked changes and new files that are not
    /// ignored, up to [`NewFiles`]' defaults) as blobs, trees and one commit
    /// whose only parent is HEAD. No ref is moved: see [`Repo::set_wip`].
    /// If the room's `wip` commit already has the same tree on the same
    /// HEAD, it is returned and nothing is written but blobs and trees.
    pub fn snapshot(&self, room: &RoomId) -> Result<Snapshot> {
        let walk = status::walk(self, None)?;
        self.snapshot_from(room, walk, NewFiles::default(), None)
    }

    /// [`Repo::snapshot`] with new files up to `new_files`, stopping with [`Error::Interrupted`] once
    /// `interrupt` is set (looked at during the status walk and before each
    /// file is read). Stopped part way, it may leave blobs and trees in the
    /// object store, never a commit or a ref.
    pub fn snapshot_interruptible(
        &self,
        room: &RoomId,
        new_files: NewFiles,
        interrupt: &Arc<AtomicBool>,
    ) -> Result<Snapshot> {
        let walk = status::walk(self, Some(interrupt))?;
        self.snapshot_from(room, walk, new_files, Some(interrupt))
    }

    pub(crate) fn snapshot_from(
        &self,
        room: &RoomId,
        mut walk: Walk,
        new_files: NewFiles,
        interrupt: Option<&AtomicBool>,
    ) -> Result<Snapshot> {
        let stopped = || interrupt.is_some_and(|f| f.load(Ordering::Relaxed));
        let repo = self.local();
        let head = self.head()?.ok_or(Error::NoHead)?;
        let head_tree = repo.find_commit(head)?.tree_id()?.detach();
        let index = repo.index_or_empty()?;
        let filemode = repo
            .config_snapshot()
            .boolean("core.filemode")
            .unwrap_or(true);

        let mut ed = repo.edit_tree(ObjectId::empty_tree(gix::hash::Kind::Sha1))?;
        for e in index.entries() {
            if e.stage_raw() != 0 || e.flags.contains(Flags::INTENT_TO_ADD) {
                continue;
            }
            let Some(mode) = e.mode.to_tree_entry_mode() else {
                continue;
            };
            ed.upsert(e.path(&index), mode.kind(), e.id)
                .map_err(Error::git)?;
        }

        // Removals first: a file that became a folder is removed before the
        // folder's new files are added. Then by path, so which new file
        // meets the shared cap does not depend on the walk's thread timing.
        walk.found.sort_by(|(pa, fa, _), (pb, fb, _)| {
            let removed = |f: &Found| !matches!(f, Found::Removed);
            (removed(fa), pa).cmp(&(removed(fb), pb))
        });
        let one = new_files.one.min(limits::TRACKED_FILE_BYTES);
        let mut left_out = Vec::new();
        let mut new_total = 0u64;
        for (path, found, index_mode) in walk.found {
            if stopped() {
                return Err(Error::Interrupted);
            }
            let (expect, new) = match found {
                Found::Removed => {
                    ed.remove(path.as_bstr()).map_err(Error::git)?;
                    continue;
                }
                Found::Changed { expect, .. } => (expect, false),
                Found::IntentToAdd { expect } | Found::Untracked { expect } => (expect, true),
            };
            let cap = match (expect, new) {
                (Expect::Link, _) => limits::LINK_TARGET_BYTES,
                (Expect::File, false) => limits::TRACKED_FILE_BYTES,
                (Expect::File, true) => one,
            };
            let got = match read::read(self.work_tree(), path.as_bstr(), expect, cap) {
                Ok(r) => r,
                Err(_) => {
                    left_out.push(LeftOut {
                        path,
                        reason: LeftOutReason::Unreadable,
                    });
                    continue;
                }
            };
            let (bytes, kind) = match got {
                Read::File { bytes, executable } => {
                    let exec = if filemode {
                        executable
                    } else {
                        index_mode == Some(Mode::FILE_EXECUTABLE)
                    };
                    let kind = if exec {
                        EntryKind::BlobExecutable
                    } else {
                        EntryKind::Blob
                    };
                    (bytes, kind)
                }
                Read::Link(target) => (target, EntryKind::Link),
                Read::TooLarge { size } => {
                    let warning = new && expect == Expect::File && size <= limits::TRACKED_FILE_BYTES;
                    left_out.push(LeftOut {
                        path,
                        reason: if warning {
                            LeftOutReason::OverWarning { size, threshold: one }
                        } else {
                            LeftOutReason::TooLarge { size }
                        },
                    });
                    continue;
                }
                Read::Changed => {
                    left_out.push(LeftOut {
                        path,
                        reason: LeftOutReason::ChangedWhileReading,
                    });
                    continue;
                }
            };
            if new {
                let size = bytes.len() as u64;
                if let Some(threshold) = new_files.total
                    && new_total + size > threshold
                {
                    left_out.push(LeftOut {
                        path,
                        reason: LeftOutReason::OverWarningTotal { size, threshold },
                    });
                    continue;
                }
                new_total += size;
            }
            let id = repo.write_blob(&bytes)?.detach();
            ed.upsert(path.as_bstr(), kind, id).map_err(Error::git)?;
        }
        let tree = ed.write().map_err(Error::git)?.detach();
        if stopped() {
            return Err(Error::Interrupted);
        }
        left_out.sort_by(|a, b| a.path.cmp(&b.path));

        let reusable = self.wip(room)?.and_then(|prev| {
            let c = repo.find_commit(prev).ok()?;
            let same_tree = c.tree_id().ok()? == tree;
            let parents: Vec<_> = c.parent_ids().map(|p| p.detach()).collect();
            (same_tree && parents == [head]).then_some(prev)
        });
        let (commit, reused) = match reusable {
            Some(prev) => (prev, true),
            None => {
                let sig = gix::actor::Signature {
                    name: SNAPSHOT_NAME.into(),
                    email: SNAPSHOT_EMAIL.into(),
                    time: gix::date::Time::now_utc(),
                };
                let c = gix::objs::Commit {
                    tree,
                    parents: vec![head].into(),
                    author: sig.clone(),
                    committer: sig,
                    encoding: None,
                    message: SNAPSHOT_MESSAGE.into(),
                    extra_headers: vec![],
                };
                (repo.write_object(&c)?.detach(), false)
            }
        };
        Ok(Snapshot {
            commit,
            tree,
            head,
            clean: tree == head_tree,
            reused,
            left_out,
        })
    }

    /// The room's `wip` commit, if the ref exists.
    pub fn wip(&self, room: &RoomId) -> Result<Option<ObjectId>> {
        let repo = self.local();
        let name = refs::wip(room);
        let Some(mut r) = repo.try_find_reference(name.as_ref())? else {
            return Ok(None);
        };
        Ok(Some(r.peel_to_id()?.detach()))
    }
}
