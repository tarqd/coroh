//! What a guest needs to tell "same repository" before any pack is sent:
//! HEAD, its branch, the root commits of HEAD's history and a sparse list
//! of HEAD's first-parent ancestors. Read only; bounded by
//! [`limits::INFO_WALK`] commits per walk; interruptible; the walk is
//! cached per HEAD commit (the branch is read fresh every time).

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
        let cached = self
            .info_cache
            .lock()
            .unwrap()
            .as_ref()
            .filter(|c| c.head == head)
            .map(|c| c.walk.clone());
        let walk = match cached {
            Some(w) => w,
            None => {
                let w = Arc::new(self.walk_info(head, interrupt, limits::INFO_WALK)?);
                *self.info_cache.lock().unwrap() = Some(Cached {
                    head,
                    walk: w.clone(),
                });
                w
            }
        };
        Ok(Info {
            head,
            branch,
            roots: walk.roots.clone(),
            roots_complete: walk.roots_complete,
            ancestors: walk.ancestors.clone(),
        })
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
            if info.parent_ids.is_empty() && roots.len() < limits::INFO_ROOTS {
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
