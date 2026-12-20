//! Building the pack a guest fetches: the commits from the wanted tips that
//! are not behind the guest's haves, with their new trees and blobs.
//!
//! The pack is never thin (every delta base is in the pack), so the
//! receiver can index it without looking at its own objects. Objects are
//! read from a plain object store with no `refs/replace/*` substitution
//! (and the repository is opened with replace refs off), so what is sent is
//! what is stored.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use gix_pack::data::output;

use crate::open::Repo;
use crate::{Error, ObjectId, Result, limits};

/// Threads gix may use for one pack build or ingest.
pub(crate) fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(4)
}

/// A counted pack, ready to write. [`PackBuild::objects`] is known before a
/// byte is written, so it can go into the response header.
pub struct PackBuild {
    counts: Vec<output::Count>,
    db: gix::odb::HandleArc,
    objects: u32,
    commits: u32,
}

impl std::fmt::Debug for PackBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PackBuild")
            .field("objects", &self.objects)
            .field("commits", &self.commits)
            .finish()
    }
}

impl Repo {
    /// Count the pack holding `wants` (commits of this repository, chosen by
    /// the caller, never by a peer) and their history, less what is behind
    /// `haves`.
    ///
    /// `haves` come from the peer: only the first [`limits::HAVES`] are
    /// looked at, and of those only ids that name a commit here are used.
    /// Unknown ids, blobs, trees and tags are ignored. Refused with
    /// [`Error::TooBig`] past [`limits::PACK_OBJECTS`] objects.
    pub fn build_pack(
        &self,
        wants: &[ObjectId],
        haves: &[ObjectId],
        interrupt: &AtomicBool,
    ) -> Result<PackBuild> {
        if let Some(why) = self.history_unavailable() {
            return Err(Error::Unavailable(why));
        }
        let repo = self.local();
        for want in wants {
            if !is_commit(&repo, want) {
                return Err(Error::NotACommit(*want));
            }
        }
        let haves: Vec<ObjectId> = haves
            .iter()
            .take(limits::HAVES)
            .filter(|h| is_commit(&repo, h))
            .copied()
            .collect();

        let mut commits = Vec::new();
        for info in repo
            .rev_walk(wants.iter().copied())
            .with_hidden(haves)
            .all()
            .map_err(Error::git)?
        {
            if interrupt.load(Ordering::Relaxed) {
                return Err(Error::Interrupted);
            }
            commits.push(info.map_err(Error::git)?.id);
            if commits.len() > limits::PACK_OBJECTS as usize {
                return Err(Error::TooBig);
            }
        }

        // At most PACK_OBJECTS (checked in the loop above).
        let commit_count = commits.len() as u32;
        let mut store = gix::odb::at(self.common_dir().join("objects"), gix::hash::Kind::Sha1)?;
        store.prevent_pack_unload();
        let db = store.into_arc()?;
        let (counts, _) = output::count::objects(
            db.clone(),
            Box::new(commits.into_iter().map(Ok)),
            &gix::progress::Discard,
            interrupt,
            output::count::objects::Options {
                thread_limit: Some(threads()),
                input_object_expansion:
                    output::count::objects::ObjectExpansion::TreeAdditionsComparedToAncestor,
                ..Default::default()
            },
        )
        .map_err(|e| interrupted_or(e, interrupt))?;
        let objects = u32::try_from(counts.len()).map_err(|_| Error::TooBig)?;
        if objects > limits::PACK_OBJECTS {
            return Err(Error::TooBig);
        }
        Ok(PackBuild {
            counts,
            db,
            objects,
            commits: commit_count,
        })
    }
}

impl PackBuild {
    /// How many objects the pack holds (its header says the same).
    pub fn objects(&self) -> u32 {
        self.objects
    }

    /// How many of those objects are commits (the wanted tips included):
    /// what the host's activity notice counts.
    pub fn commits(&self) -> u32 {
        self.commits
    }

    /// Write the whole pack (header, entries, trailer) to `out`, returning
    /// the bytes written. Checks `interrupt` between chunks of entries.
    pub fn write_to(self, out: &mut dyn Write, interrupt: &AtomicBool) -> Result<u64> {
        let entries = output::entry::iter_from_counts(
            self.counts,
            self.db,
            Box::new(gix::progress::Discard),
            output::entry::iter_from_counts::Options {
                allow_thin_pack: false,
                thread_limit: Some(threads()),
                ..Default::default()
            },
        )?;
        let entries = gix::parallel::InOrderIter::from(entries);
        let mut written = 0u64;
        let bytes = output::bytes::FromEntriesIter::new(
            entries,
            out,
            self.objects,
            gix_pack::data::Version::V2,
            gix::hash::Kind::Sha1,
        );
        for step in bytes {
            if interrupt.load(Ordering::Relaxed) {
                return Err(Error::Interrupted);
            }
            written += step.map_err(|e| interrupted_or(e, interrupt))?;
        }
        if interrupt.load(Ordering::Relaxed) {
            return Err(Error::Interrupted);
        }
        Ok(written)
    }
}

fn is_commit(repo: &gix::Repository, id: &ObjectId) -> bool {
    repo.find_header(*id)
        .is_ok_and(|h| h.kind() == gix::object::Kind::Commit)
}

fn interrupted_or(e: gix::Error, interrupt: &AtomicBool) -> Error {
    if interrupt.load(Ordering::Relaxed) {
        Error::Interrupted
    } else {
        Error::Git(e)
    }
}
