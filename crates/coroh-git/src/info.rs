//! What a guest needs to tell "same repository" before any pack is sent:
//! HEAD, its branch, the root commits of HEAD's history and a sparse list
//! of HEAD's first-parent ancestors ([`Repo::info`]), and whether commits a
//! peer named have any history in common with HEAD ([`Repo::related`]). Read only; bounded by
//! [`limits::INFO_WALK`] commits per walk; interruptible; the walk is
//! cached per HEAD commit (the branch is read fresh every time).

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gix::bstr::BString;

use crate::open::Repo;
use crate::{Error, ObjectId, Result, limits};

/// How often (in commits) the walks look at the interrupt flag.
const CHECK_EVERY: u64 = 1024;

/// What [`Repo::info`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// The commit HEAD names.
    pub head: ObjectId,
    /// The branch HEAD is on (`main`), or `None` when detached. Not
    /// cleaned: clean it before showing or sending it.
    pub branch: Option<BString>,
    /// The commits of HEAD's history with no parent, at most
    /// [`limits::INFO_ROOTS`] (the first found). Empty when HEAD's history
    /// has more than [`limits::INFO_WALK`] commits: then
    /// `roots_complete` is `false`.
    pub roots: Vec<ObjectId>,
    /// The whole history was walked, so `roots` are its roots.
    pub roots_complete: bool,
    /// HEAD~1, HEAD~2, HEAD~4, HEAD~8, ... along first parents, at most
    /// [`limits::INFO_ANCESTORS`], none further than [`limits::INFO_WALK`]
    /// commits from HEAD.
    pub ancestors: Vec<ObjectId>,
}

/// The walk's result for one HEAD.
#[derive(Clone, Debug)]
pub(crate) struct Cached {
    head: ObjectId,
    walk: Arc<Walked>,
}

#[derive(Debug)]
pub(crate) struct Walked {
    /// Every root found (what [`Info`] lists is cut to its bound).
    pub(crate) roots: Vec<ObjectId>,
    pub(crate) roots_complete: bool,
    pub(crate) ancestors: Vec<ObjectId>,
}

impl Repo {
    /// HEAD, its branch, its history's roots and sparse first-parent
    /// ancestors. Writes nothing. [`Error::NoHead`] before the first
    /// commit; [`Error::Unavailable`] when the repository has become
    /// shallow or partial since it was opened; [`Error::Interrupted`] when
    /// `interrupt` is set during the walk. A second call for the same HEAD
    /// commit reuses the walk.
    pub fn info(&self, interrupt: &AtomicBool) -> Result<Info> {
        if let Some(u) = self.history_unavailable() {
            return Err(Error::Unavailable(u));
        }
        let head = self.head()?.ok_or(Error::NoHead)?;
        let branch = self.branch()?;
        let walk = self.walked(head, interrupt)?;
        Ok(Info {
            head,
            branch,
            roots: walk.roots.iter().take(limits::INFO_ROOTS).copied().collect(),
            roots_complete: walk.roots_complete,
            ancestors: walk.ancestors.clone(),
        })
    }

    /// The walk of `head`'s history, from the cache if it was made.
    fn walked(&self, head: ObjectId, interrupt: &AtomicBool) -> Result<Arc<Walked>> {
        let cached = self
            .info_cache
            .lock()
            .unwrap()
            .as_ref()
            .filter(|c| c.head == head)
            .map(|c| c.walk.clone());
        if let Some(w) = cached {
            return Ok(w);
        }
        let w = Arc::new(self.walk_info(head, interrupt, limits::INFO_WALK)?);
        *self.info_cache.lock().unwrap() = Some(Cached {
            head,
            walk: w.clone(),
        });
        Ok(w)
    }

    /// Whether one of `ids` names a commit here that has history in common
    /// with HEAD: an ancestor, a descendant, or any commit that shares one.
    /// A commit merely in the object store (another remote's, a deleted
    /// branch's) does not count, nor does anything before the first commit.
    /// Two histories meet exactly when they share a root, so the walk goes
    /// back from `ids` until it meets a commit [`Repo::info`]'s walk of HEAD
    /// kept. It visits at most [`limits::INFO_WALK`] commits; past that, and
    /// where parents are missing, the answer is what was found: `false`.
    pub fn related(&self, ids: &[ObjectId], interrupt: &AtomicBool) -> Result<bool> {
        self.related_within(ids, interrupt, limits::INFO_WALK)
    }

    pub(crate) fn related_within(&self, ids: &[ObjectId], interrupt: &AtomicBool, max: u64) -> Result<bool> {
        let mut queue: VecDeque<ObjectId> = ids.iter().copied().filter(|id| self.has_commit(*id)).collect();
        if queue.is_empty() {
            return Ok(false);
        }
        let Some(head) = self.head()? else {
            return Ok(false);
        };
        let walk = self.walked(head, interrupt)?;
        let known: HashSet<ObjectId> = std::iter::once(head)
            .chain(walk.ancestors.iter().copied())
            .chain(walk.roots.iter().copied())
            .collect();
        // Most often one of the ids is one of these itself.
        if queue.iter().any(|id| known.contains(id)) {
            return Ok(true);
        }
        let repo = self.local();
        let mut seen: HashSet<ObjectId> = queue.iter().copied().collect();
        let mut n = 0u64;
        while let Some(id) = queue.pop_front() {
            n += 1;
            if n > max {
                return Ok(false);
            }
            if n.is_multiple_of(CHECK_EVERY) && interrupt.load(Ordering::Relaxed) {
                return Err(Error::Interrupted);
            }
            // A shallow history ends here; what else was named goes on.
            let Ok(commit) = repo.find_commit(id) else { continue };
            for parent in commit.parent_ids() {
                let parent = parent.detach();
                if known.contains(&parent) {
                    return Ok(true);
                }
                if seen.insert(parent) {
                    queue.push_back(parent);
                }
            }
        }
        Ok(false)
    }

    /// Commits to name for a repository whose history is cut short (a
    /// shallow or partial clone, which [`Repo::info`] refuses): HEAD, then
    /// HEAD~1, ~2, ~4, ... along first parents, as far as commits are here,
    /// and the first parent the last one names. At most
    /// `1 + `[`limits::INFO_ANCESTORS`]; empty before the first commit.
    /// Writes and fetches nothing.
    pub fn cut_history(&self) -> Result<Vec<ObjectId>> {
        let Some(head) = self.head()? else {
            return Ok(Vec::new());
        };
        let repo = self.local();
        let mut out = vec![head];
        let mut at = head;
        for n in 1..=limits::INFO_WALK {
            let parent = repo.find_commit(at).ok().and_then(|c| c.parent_ids().next().map(|p| p.detach()));
            let Some(parent) = parent else { break };
            let here = self.has_commit(parent);
            if (n.is_power_of_two() || !here) && out.len() <= limits::INFO_ANCESTORS {
                out.push(parent);
            }
            if !here {
                break;
            }
            at = parent;
        }
        Ok(out)
    }

    /// The two walks, each bounded by `max` commits.
    pub(crate) fn walk_info(
        &self,
        head: ObjectId,
        interrupt: &AtomicBool,
        max: u64,
    ) -> Result<Walked> {
        let repo = self.local();
        let stopped = || interrupt.load(Ordering::Relaxed);

        // Every commit HEAD builds on, each once, until the bound.
        let mut roots = Vec::new();
        let mut seen = 0u64;
        let mut roots_complete = true;
        let all = repo
            .rev_walk([head])
            .sorting(gix::revision::walk::Sorting::BreadthFirst)
            .all()
            .map_err(Error::git)?;
        for info in all {
            let info = info.map_err(Error::git)?;
            seen += 1;
            if seen.is_multiple_of(CHECK_EVERY) && stopped() {
                return Err(Error::Interrupted);
            }
            if seen > max {
                roots_complete = false;
                break;
            }
            if info.parent_ids.is_empty() {
                roots.push(info.id);
            }
        }
        if !roots_complete {
            roots.clear();
        }

        // HEAD~1, ~2, ~4, ... along first parents.
        let mut ancestors = Vec::new();
        let first = repo
            .rev_walk([head])
            .first_parent_only()
            .sorting(gix::revision::walk::Sorting::BreadthFirst)
            .all()
            .map_err(Error::git)?;
        for (n, info) in (0u64..).zip(first) {
            let info = info.map_err(Error::git)?;
            if n > 0 && n.is_multiple_of(CHECK_EVERY) && stopped() {
                return Err(Error::Interrupted);
            }
            if n > max || ancestors.len() == limits::INFO_ANCESTORS {
                break;
            }
            if n > 0 && n.is_power_of_two() {
                ancestors.push(info.id);
            }
        }
        if stopped() {
            return Err(Error::Interrupted);
        }
        Ok(Walked {
            roots,
            roots_complete,
            ancestors,
        })
    }
}
