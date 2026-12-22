//! What this session changed in its repository, and telling the others of it
//! when it matters to them: the two things only the side that has them can
//! say.
//!
//! - **Overlaps** ([`Changes::on_activity`]). When another member's Claude
//!   starts an edit or a write of a path this session changed, the room is
//!   told, by default and with no watch, so that both hear of it. Changed is:
//!   a path this session's own Claude edited or wrote since the role began
//!   ([`Changes::touch`]); a path with an uncommitted change in the
//!   repository's checkout; or a path changed by a commit of its own between
//!   HEAD when the role began and HEAD now. The last two are the
//!   repository's word: they answer only as far as [`May`] says, asked
//!   before the look and again before anything is sent.
//! - **Commits** ([`Changes::poll`]). A tip that moved to a descendant since
//!   the last look is matched here against each other member's `commits`
//!   patterns, and only matching paths are sent, to that member alone. A tip
//!   that moved any other way, a new branch and a deleted one say nothing.
//!
//! A commit that came from the other side of this room (what the room's refs
//! hold, [`Repo::received_tips`]) is not one's own, and is left out of both:
//! the side it came from has it, and mostly made it.
//!
//! Paths are compared as text, each from the top of its own repository. A
//! repository that can't be read counts as unchanged. Git work runs off the
//! async threads, one look at a time, and stops at [`Changes::end`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coroh_git::{BString, ObjectId, Repo, RoomId};
use coroh_proto::{Activity, EndpointId, UPDATE_PATHS_MAX, Verb, check_path, glob_matches};
use coroh_room::OVERLAP_QUIET_MS;

/// Most paths remembered as edited by this session's Claude; the oldest go.
pub(crate) const TOUCHED_MAX: usize = 2000;
/// How long a reading of the uncommitted changes is used.
const CHANGED_CACHE: Duration = Duration::from_secs(5);
/// Most paths taken from one comparison of two commits.
const PATHS_MAX: usize = 2000;
/// Most commits looked at in one move of a tip; more is this many.
const COMMITS_MAX: usize = 500;
/// The same overlap is not sent again sooner.
const QUIET: Duration = Duration::from_millis(OVERLAP_QUIET_MS);

/// Which tips [`Changes::poll`] looks at.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Tips {
    /// The checkout's own, as long as it stays on its branch.
    Head,
    /// Every local branch.
    Branches,
}

/// New commits here touch these paths, which `to` watches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Commits {
    pub to: EndpointId,
    pub count: u32,
    pub paths: Vec<String>,
    pub more: bool,
}

/// Which of the repository's changes may answer another member's edit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct May {
    pub committed: bool,
    pub uncommitted: bool,
}

impl May {
    pub const ALL: May = May { committed: true, uncommitted: true };

    fn and(self, o: May) -> May {
        May { committed: self.committed && o.committed, uncommitted: self.uncommitted && o.uncommitted }
    }

    fn any(self) -> bool {
        self.committed || self.uncommitted
    }
}

#[derive(Default)]
struct Held {
    /// Oldest first, and the same as a set.
    order: VecDeque<String>,
    touched: HashSet<String>,
    /// Overlaps sent (or being looked into), and when.
    sent: HashMap<(EndpointId, String), Instant>,
}

/// HEAD and the commits received.
type Seen = (ObjectId, Vec<ObjectId>);

/// The repository as last read. Another repository (a guest's new clone)
/// starts anew.
#[derive(Default)]
struct Look {
    repo: PathBuf,
    /// HEAD when this repository was first looked at.
    entry: Option<ObjectId>,
    uncommitted: Option<(Instant, HashSet<String>)>,
    /// HEAD and the commits received, and what one's own commits changed
    /// between `entry` and that HEAD.
    committed: Option<(Seen, HashSet<String>)>,
    /// `None`: the next look only notes where the tips are.
    tips: Option<HashMap<BString, ObjectId>>,
}

#[derive(Default)]
pub(crate) struct Changes {
    /// Whose refs hold the commits received (`None`: none are known).
    room: Option<RoomId>,
    held: Mutex<Held>,
    look: Arc<tokio::sync::Mutex<Look>>,
    stop: Arc<AtomicBool>,
}

impl Changes {
    /// For the room `host` hosts.
    pub fn of(host: EndpointId) -> Changes {
        Changes { room: RoomId::parse(&hex::encode(host.0)[..16]), ..Changes::default() }
    }

    /// This session's Claude edits or writes `path`.
    pub fn touch(&self, path: &str) {
        let mut h = self.held.lock().unwrap();
        if h.touched.insert(path.to_string()) {
            h.order.push_back(path.to_string());
            if h.order.len() > TOUCHED_MAX
                && let Some(old) = h.order.pop_front()
            {
                h.touched.remove(&old);
            }
        }
    }

    /// The role is over: nothing more is looked at or sent.
    pub fn end(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    fn ended(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Another member's Claude does `a`: `send` the path if it edits one this
    /// session changed, unless that was sent within [`QUIET`]; `may`: what
    /// `repo` may be asked for it, now. Returns at once; the looking is a
    /// task of its own.
    pub fn on_activity<F: Future<Output = ()> + Send>(
        self: &Arc<Self>,
        from: EndpointId,
        a: &Activity,
        repo: impl FnOnce() -> Option<Arc<Repo>> + Send + 'static,
        may: impl Fn() -> May + Send + Sync + 'static,
        send: impl FnOnce(String) -> F + Send + 'static,
    ) {
        let Some(d) = a.doing.as_ref().filter(|d| matches!(d.verb, Verb::Edit | Verb::Write)) else { return };
        if self.ended() || !check_path(&d.path) {
            return;
        }
        let key = (from, d.path.clone());
        let touched = {
            let mut h = self.held.lock().unwrap();
            h.sent.retain(|_, at| at.elapsed() < QUIET);
            if h.sent.contains_key(&key) {
                return;
            }
            // Kept from here, so that one path is looked into once at a time.
            h.sent.insert(key.clone(), Instant::now());
            h.touched.contains(&key.1)
        };
        let me = self.clone();
        tokio::spawn(async move {
            // The switches may move while it looks.
            if touched || me.in_git(repo, may(), key.1.clone()).await.and(may()).any() {
                send(key.1).await;
            } else {
                me.held.lock().unwrap().sent.remove(&key);
            }
        });
    }

    /// Which kinds of change the repository has of `path`, of those `may`
    /// allows: uncommitted, or committed here since the role began.
    async fn in_git(&self, repo: impl FnOnce() -> Option<Arc<Repo>> + Send + 'static, may: May, path: String) -> May {
        if !may.any() {
            return may;
        }
        let room = self.room.clone();
        self.looking(move |look, stop| {
            let Some(repo) = repo() else { return May::default() };
            look.at(&repo);
            May {
                uncommitted: may.uncommitted && look.uncommitted(&repo, stop).contains(&path),
                committed: may.committed && look.committed(&repo, room.as_ref(), stop).is_some_and(|s| s.contains(&path)),
            }
        })
        .await
    }

    /// The commits made since the last look, for each member of `asked` (its
    /// `commits` patterns) whose patterns match a path of them. Without a
    /// repository, where the tips were is forgotten.
    pub async fn poll(
        &self,
        repo: impl FnOnce() -> Option<Arc<Repo>> + Send + 'static,
        which: Tips,
        asked: Vec<(EndpointId, Vec<String>)>,
    ) -> Vec<Commits> {
        let room = self.room.clone();
        self.looking(move |look, stop| {
            let Some(repo) = repo() else {
                look.tips = None;
                return Vec::new();
            };
            look.at(&repo);
            let mut out = Vec::new();
            let moved = look.moved(&repo, which);
            // After the tips: a commit is received before a branch has it.
            let theirs = received(&repo, room.as_ref());
            for (old, new) in moved {
                if asked.is_empty() || stop.load(Ordering::Relaxed) {
                    break;
                }
                if !repo.moved_on(old, new).unwrap_or(false) {
                    continue;
                }
                let Ok(own) = repo.own_work(old, new, &theirs, (COMMITS_MAX, PATHS_MAX), stop) else { continue };
                let paths = names(own.paths);
                for (to, globs) in &asked {
                    let mut hits = paths.iter().filter(|p| globs.iter().any(|g| glob_matches(g, p)));
                    let first: Vec<String> = hits.by_ref().take(UPDATE_PATHS_MAX).cloned().collect();
                    if !first.is_empty() {
                        let more = !own.complete || hits.next().is_some();
                        out.push(Commits { to: *to, count: own.commits as u32, paths: first, more });
                    }
                }
            }
            out
        })
        .await
    }

    /// Run `f` off the async threads, one at a time; the default if it can't.
    async fn looking<T: Default + Send + 'static>(
        &self,
        f: impl FnOnce(&mut Look, &Arc<AtomicBool>) -> T + Send + 'static,
    ) -> T {
        let mut look = self.look.clone().lock_owned().await;
        if self.ended() {
            return T::default();
        }
        let stop = self.stop.clone();
        tokio::task::spawn_blocking(move || f(&mut look, &stop)).await.unwrap_or_default()
    }
}

impl Look {
    /// Start anew if `repo` is not the one looked at last.
    fn at(&mut self, repo: &Repo) {
        if self.repo != repo.work_tree() {
            *self = Look { repo: repo.work_tree().to_path_buf(), entry: repo.head().ok().flatten(), ..Look::default() };
        }
    }

    fn uncommitted(&mut self, repo: &Repo, stop: &Arc<AtomicBool>) -> &HashSet<String> {
        if self.uncommitted.as_ref().is_none_or(|(at, _)| at.elapsed() >= CHANGED_CACHE) {
            let found = repo.status_interruptible(stop).map(|s| names(s.entries.into_iter().map(|e| e.path)));
            self.uncommitted = Some((Instant::now(), found.unwrap_or_default().into_iter().collect()));
        }
        &self.uncommitted.as_ref().expect("BUG: set above").1
    }

    fn committed(&mut self, repo: &Repo, room: Option<&RoomId>, stop: &Arc<AtomicBool>) -> Option<&HashSet<String>> {
        let (entry, head) = (self.entry?, repo.head().ok().flatten()?);
        let of = (head, received(repo, room));
        if self.committed.as_ref().is_none_or(|(was, _)| *was != of) {
            let found = match repo.own_work(entry, head, &of.1, (COMMITS_MAX, PATHS_MAX), stop) {
                Ok(own) if own.complete => names(own.paths),
                // Too much to tell: another branch, not this session's work.
                _ => Vec::new(),
            };
            self.committed = Some((of, found.into_iter().collect()));
        }
        self.committed.as_ref().map(|(_, s)| s)
    }

    /// The tips that are not where they were, each new commit once, and
    /// remember where they are.
    fn moved(&mut self, repo: &Repo, which: Tips) -> Vec<(ObjectId, ObjectId)> {
        let now = match which {
            Tips::Branches => repo.branch_tips().ok(),
            Tips::Head => repo.head().ok().map(|head| {
                // By branch, so that switching is no move.
                let on = repo.branch().ok().flatten().unwrap_or_default();
                head.map(|h| (on, h)).into_iter().collect()
            }),
        };
        let now = now.map(HashMap::from_iter);
        let was = std::mem::replace(&mut self.tips, now);
        let (Some(was), Some(now)) = (was, &self.tips) else { return Vec::new() };
        let mut seen = HashSet::new();
        now.iter()
            .filter_map(|(name, new)| Some((*was.get(name)?, *new)))
            .filter(|(old, new)| old != new && seen.insert(*new))
            .collect()
    }
}

/// The commits `repo` has from the other side of the room.
fn received(repo: &Repo, room: Option<&RoomId>) -> Vec<ObjectId> {
    room.and_then(|r| repo.received_tips(r).ok()).unwrap_or_default()
}

/// Paths as the room writes them; one it could not carry is left out.
fn names(paths: impl IntoIterator<Item = BString>) -> Vec<String> {
    paths.into_iter().filter_map(|p| String::from_utf8(p.into()).ok()).filter(|p| check_path(p)).collect()
}

#[cfg(test)]
#[path = "changes_tests.rs"]
mod tests;
