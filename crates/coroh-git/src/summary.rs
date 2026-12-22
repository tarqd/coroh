//! What a guest needs around a fetch, read from its own repository: the
//! `haves` it names (so a pack carries only what is new), and, once a
//! checked pack is in, what the new commits are and which paths they
//! touch, including the project-settings paths a person should know about
//! before they merge or check anything out.
//!
//! Everything here reads; nothing writes. Every walk is bounded (commits,
//! commits diffed, tree entries compared) and interruptible, since the
//! objects came from a peer (checked by the ingest walk, but still the
//! peer's shape). Text read back (subjects, paths) is raw: the caller
//! cleans it before showing it.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use gix::bstr::{BStr, BString, ByteSlice};
use gix::object::Kind;

use crate::open::Repo;
use crate::{Error, ObjectId, Result, RoomId, limits, refs};

/// Most commits a summary counts (past this it says "more than").
pub const SUMMARY_COMMITS: usize = 10_000;
/// Most commits whose changed paths are read.
pub const SUMMARY_DIFFS: usize = 2_000;
/// Most tree entries compared while reading changed paths.
pub const SUMMARY_ENTRIES: u64 = 1_000_000;
/// Most subjects kept.
pub const SUMMARY_SUBJECTS: usize = 30;
/// Longest subject kept, in bytes (before cleaning).
pub const SUBJECT_BYTES: usize = 400;
/// Most changed paths kept.
pub const SUMMARY_PATHS: usize = 100;
/// Most project-settings paths kept.
pub const SUMMARY_SETTINGS: usize = 50;
/// Most distinct paths counted (the counts say "at least" past it).
const DISTINCT_MAX: usize = 100_000;
/// Most local branches an offered commit is looked for on.
const BRANCHES_LOOKED_AT: usize = 256;

/// Most local branches [`Repo::branch_tips`] lists.
pub const BRANCH_TIPS: usize = 200;

/// See [`Repo::own_work`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnWork {
    pub commits: usize,
    /// Sorted.
    pub paths: Vec<BString>,
    /// Whether that is all of it.
    pub complete: bool,
}

/// The commits reachable from `tip` and not from `base` in `repo`, with
/// [`Repo::offer_plan`]'s refusals for the walk.
fn count_offer(repo: &gix::Repository, tip: ObjectId, base: ObjectId, interrupt: &AtomicBool) -> Result<u32, OfferRefusal> {
    let mut commits = 0u32;
    for info in repo.rev_walk([tip]).with_hidden([base]).all().map_err(Error::git)? {
        if interrupt.load(Ordering::Relaxed) {
            return Err(OfferRefusal::Interrupted);
        }
        let info = info.map_err(Error::git)?;
        if info.parent_ids.is_empty() {
            return Err(OfferRefusal::Unrelated);
        }
        commits += 1;
        if commits > limits::OFFER_COMMITS {
            return Err(OfferRefusal::TooMany);
        }
    }
    if commits == 0 {
        return Err(OfferRefusal::NothingNew);
    }
    Ok(commits)
}

/// Most bytes of names read and paths built while reading changed paths.
/// A tree's entries count their names; each changed path counts its length
/// (a folder's path again for every path built under it). This bounds the
/// memory the paths held take as well as the work, since the objects came
/// from a peer: a few long names nested deep, or one tree reached by many
/// paths, would otherwise build gigabytes of paths from a small pack.
pub const SUMMARY_BYTES: u64 = 32 * 1024 * 1024;

/// The budgets one summary spends; [`Default`] is the public constants.
#[derive(Clone, Debug)]
pub(crate) struct Bounds {
    /// Tree entries compared ([`SUMMARY_ENTRIES`]).
    pub(crate) entries: u64,
    /// Name and path bytes ([`SUMMARY_BYTES`]).
    pub(crate) bytes: u64,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            entries: SUMMARY_ENTRIES,
            bytes: SUMMARY_BYTES,
        }
    }
}

/// What [`Repo::fetch_summary`] found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchSummary {
    /// Commits reachable from the tips and not from `hidden`, counted up
    /// to [`SUMMARY_COMMITS`].
    pub commits: usize,
    /// `commits` is exact (the walk ended before the bound).
    pub commits_complete: bool,
    /// The first [`SUMMARY_SUBJECTS`] of those commits in walk order
    /// (nearest the tips first): id and raw first line of the message.
    pub subjects: Vec<(ObjectId, BString)>,
    /// Paths those commits add, change or remove (each against its first
    /// parent; a root commit against nothing), first
    /// [`SUMMARY_PATHS`] found.
    pub paths: Vec<BString>,
    /// Distinct changed paths found (at least, when not `paths_complete`).
    pub paths_total: usize,
    /// Every commit counted had all its paths read, within the entry and
    /// byte budgets, and no path was longer than
    /// [`limits::PATH_BYTES`](crate::limits::PATH_BYTES) (a longer one is
    /// neither listed nor looked into).
    pub paths_complete: bool,
    /// Of the changed paths, the project-settings ones
    /// ([`is_project_setting`]), first [`SUMMARY_SETTINGS`] found.
    pub settings: Vec<BString>,
    /// Distinct project-settings paths found.
    pub settings_total: usize,
}

/// Whether a path, if merged or checked out, can change how a Claude Code
/// session in that folder behaves: an engine setting
/// ([`is_engine_setting`]), or a file named `.gitmodules` or
/// `.gitattributes`, at any depth. Compared as [`is_engine_setting`]
/// compares.
pub fn is_project_setting(path: &BStr) -> bool {
    if is_engine_setting(path) {
        return true;
    }
    let last = path.rsplit(|b| *b == b'/').next().map(fold_name).unwrap_or_default();
    matches!(last.as_str(), ".gitmodules" | ".gitattributes")
}

/// The file names Claude Code loads from a project by itself, compared
/// folded ([`fold_name`]).
const ENGINE_FILES: [&str; 4] = [".mcp.json", "claude.md", "claude.local.md", "agents.md"];

/// Whether a path is one Claude Code loads by itself when a session starts
/// in the folder holding it: a component named `.claude`, or a file named
/// `.mcp.json`, `CLAUDE.md`, `CLAUDE.local.md`, `AGENTS.md` or `.env…`
/// (`.env`, `.envrc`, `.env.local`), at any depth. Compared folded
/// ([`fold_name`]): without case (Unicode, as case-insensitive APFS folds
/// it, so `ſ` is `s` and the Kelvin sign is `k`), trailing dots and
/// spaces, and the code points HFS+ ignores, since a checkout on macOS or
/// Windows would treat those as the same name. One table drives the fetch
/// warning ([`is_project_setting`]) and what a clone leaves out.
fn is_engine_setting(path: &BStr) -> bool {
    let parts: Vec<String> = path.split(|b| *b == b'/').map(fold_name).collect();
    let Some(last) = parts.last() else {
        return false;
    };
    parts.iter().any(|p| p == ".claude") || ENGINE_FILES.contains(&last.as_str()) || last.starts_with(".env")
}

/// A name as a case-insensitive, HFS+/NTFS-tolerant file system sees it:
/// the HFS+-ignored code points dropped, each character mapped through
/// upper case then lower case, trailing dots and spaces trimmed.
fn fold_name(raw: &[u8]) -> String {
    let lossy = String::from_utf8_lossy(raw);
    let kept: String = lossy
        .chars()
        .filter(|c| !is_hfs_ignorable(*c))
        .flat_map(char::to_uppercase)
        .flat_map(char::to_lowercase)
        .collect();
    kept.trim_end_matches(['.', ' ']).to_string()
}

/// The code points HFS+ drops when it compares names (as git's
/// `is_hfs_dotgit` does).
fn is_hfs_ignorable(c: char) -> bool {
    matches!(c,
        '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}')
}

/// What an offer of a commit would send (guest side): counted before the
/// offer is made, and again when the host asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfferPlan {
    /// Commits reachable from the tip and not from the base.
    pub commits: u32,
    /// Objects in the pack those commits make.
    pub objects: u32,
    /// Distinct project-settings paths those commits change (a count only).
    pub settings: usize,
}

/// Why a commit can't be offered. Fixed codes; none carries repository
/// text.
#[derive(Debug, thiserror::Error)]
pub enum OfferRefusal {
    /// The tip is not a commit in this repository.
    #[error("that is not a commit here")]
    BadCommit,
    /// The base (the host's commit this builds on) is not a commit here.
    #[error("the host's commit is not here")]
    NoBase,
    /// The tip is the base, or behind it: nothing to send.
    #[error("nothing new to offer")]
    NothingNew,
    /// More than [`limits::OFFER_COMMITS`] commits to send.
    #[error("too many commits")]
    TooMany,
    /// A commit to send has no parent: the tip's history does not build on
    /// the host's.
    #[error("unrelated history")]
    Unrelated,
    /// The tip is neither HEAD nor on a local branch (a stash, a commit no
    /// branch holds any more): only work on a branch is offered.
    #[error("not on a branch")]
    NotOnBranch,
    /// The pack would hold more than [`limits::OFFER_PACK_OBJECTS`] objects.
    #[error("too big")]
    TooBig,
    /// The interrupt flag was set.
    #[error("interrupted")]
    Interrupted,
    /// Something failed on this side (the repository changed shape, a read
    /// failed).
    #[error(transparent)]
    Local(Error),
}

impl OfferRefusal {
    /// The fixed code.
    pub fn code(&self) -> &'static str {
        match self {
            OfferRefusal::BadCommit => "bad_commit",
            OfferRefusal::NoBase => "no_base",
            OfferRefusal::NothingNew => "nothing_new",
            OfferRefusal::TooMany => "too_many",
            OfferRefusal::Unrelated => "unrelated",
            OfferRefusal::NotOnBranch => "not_on_branch",
            OfferRefusal::TooBig => "too_big",
            OfferRefusal::Interrupted => "interrupted",
            OfferRefusal::Local(Error::Unavailable(u)) => u.code(),
            OfferRefusal::Local(_) => "local",
        }
    }
}

impl From<Error> for OfferRefusal {
    fn from(e: Error) -> Self {
        match e {
            Error::Interrupted => OfferRefusal::Interrupted,
            Error::TooBig => OfferRefusal::TooBig,
            e => OfferRefusal::Local(e),
        }
    }
}

impl Repo {
    /// What offering `tip` to a host that has `base` would send: the commits
    /// reachable from `tip` and not from `base`, at most
    /// [`limits::OFFER_COMMITS`] (past it [`OfferRefusal::TooMany`]), none
    /// of them a root commit ([`OfferRefusal::Unrelated`]), at least one
    /// ([`OfferRefusal::NothingNew`]), and a pack of at most
    /// [`limits::OFFER_PACK_OBJECTS`] objects ([`OfferRefusal::TooBig`];
    /// never thin). The tip must be HEAD or on a local branch
    /// ([`OfferRefusal::NotOnBranch`]: never a stash or a commit no branch
    /// holds). Reads only.
    pub fn offer_plan(&self, tip: ObjectId, base: ObjectId, interrupt: &AtomicBool) -> Result<OfferPlan, OfferRefusal> {
        if let Some(u) = self.history_unavailable() {
            return Err(OfferRefusal::Local(Error::Unavailable(u)));
        }
        if !self.has_commit(tip) {
            return Err(OfferRefusal::BadCommit);
        }
        if !self.has_commit(base) {
            return Err(OfferRefusal::NoBase);
        }
        if !self.on_a_branch(tip)? {
            return Err(OfferRefusal::NotOnBranch);
        }
        let commits = count_offer(&self.local(), tip, base, interrupt)?;
        let objects = self.build_pack(&[tip], &[base], interrupt)?.objects();
        if objects > limits::OFFER_PACK_OBJECTS {
            return Err(OfferRefusal::TooBig);
        }
        let settings = self.fetch_summary(&[tip], &[base], interrupt)?.settings_total;
        Ok(OfferPlan { commits, objects, settings })
    }

    /// The host's side of [`Repo::offer_plan`]'s count, on a pack still in
    /// quarantine (its objects seen together with this repository's): the
    /// commits reachable from the pack's tip and not from `base`, with the
    /// same refusals (no base here, a root commit among them, past
    /// [`limits::OFFER_COMMITS`], none). An honest guest counted exactly
    /// this on its side, so a different count is not what was offered.
    pub fn offer_count(&self, q: &crate::Quarantined, base: ObjectId, interrupt: &AtomicBool) -> Result<u32, OfferRefusal> {
        if !self.has_commit(base) {
            return Err(OfferRefusal::NoBase);
        }
        let mut repo = self.local();
        repo.objects = q.objects_with(self.common_dir()).map_err(|e| OfferRefusal::Local(Error::Io(e)))?;
        count_offer(&repo, q.tip(), base, interrupt)
    }

    /// Whether `tip` is HEAD or an ancestor of it, or of a local branch's
    /// tip (at most [`BRANCHES_LOOKED_AT`] branches).
    fn on_a_branch(&self, tip: ObjectId) -> Result<bool, OfferRefusal> {
        let repo = self.local();
        let mut tips = Vec::new();
        if let Some(head) = self.head()? {
            tips.push(head);
        }
        let platform = repo.references().map_err(Error::git)?;
        for r in platform.local_branches().map_err(Error::git)? {
            if tips.len() > BRANCHES_LOOKED_AT {
                break;
            }
            let Ok(mut r) = r else { continue };
            if let Ok(id) = r.peel_to_id() {
                tips.push(id.detach());
            }
        }
        if tips.contains(&tip) {
            return Ok(true);
        }
        let cache = repo.commit_graph_if_enabled().map_err(Error::git)?;
        let mut graph = repo.revision_graph(cache.as_ref());
        for t in tips {
            if repo.merge_base_with_graph(tip, t, &mut graph).map_err(Error::git)?.is_some_and(|b| b.detach() == tip) {
                return Ok(true);
            }
            graph.clear();
        }
        Ok(false)
    }

    /// The `haves` a fetch for `room` names: the room's last fetched host
    /// commit, HEAD, then local branch tips, each a commit here, at most
    /// [`limits::HAVES`], no repeats. Only commits this repository has in
    /// full (it is neither shallow nor partial, or [`Error::Unavailable`]).
    pub fn haves(&self, room: &RoomId) -> Result<Vec<ObjectId>> {
        if let Some(u) = self.history_unavailable() {
            return Err(Error::Unavailable(u));
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut take = |id: ObjectId, out: &mut Vec<ObjectId>| {
            if out.len() < limits::HAVES && seen.insert(id) && self.has_commit(id) {
                out.push(id);
            }
        };
        if let Some(prev) = self.read_ref(refs::host(room))? {
            take(prev, &mut out);
        }
        if let Some(head) = self.head()? {
            take(head, &mut out);
        }
        let repo = self.local();
        let platform = repo.references().map_err(Error::git)?;
        for r in platform.local_branches().map_err(Error::git)? {
            if out.len() >= limits::HAVES {
                break;
            }
            let Ok(mut r) = r else { continue };
            if let Ok(id) = r.peel_to_id() {
                take(id.detach(), &mut out);
            }
        }
        Ok(out)
    }

    /// The local branches and the commit each is at, at most
    /// [`BRANCH_TIPS`]. Linked worktrees share them, so a commit made in any
    /// of them on a branch moves one.
    pub fn branch_tips(&self) -> Result<Vec<(BString, ObjectId)>> {
        let repo = self.local();
        let platform = repo.references().map_err(Error::git)?;
        let mut out = Vec::new();
        for r in platform.local_branches().map_err(Error::git)?.take(BRANCH_TIPS) {
            let Ok(mut r) = r else { continue };
            let name = r.name().as_bstr().to_owned();
            if let Ok(id) = r.peel_to_id() {
                out.push((name, id.detach()));
            }
        }
        Ok(out)
    }

    /// Whether `new` is a descendant of `old` (not `old` itself).
    pub fn moved_on(&self, old: ObjectId, new: ObjectId) -> Result<bool> {
        let repo = self.local();
        if old == new || !self.has_commit(old) || !self.has_commit(new) {
            return Ok(false);
        }
        let cache = repo.commit_graph_if_enabled().map_err(Error::git)?;
        let mut graph = repo.revision_graph(cache.as_ref());
        Ok(repo.merge_base_with_graph(old, new, &mut graph).map_err(Error::git)?.is_some_and(|b| b.detach() == old))
    }

    /// The commits here that came from the other side of `room`: what a
    /// guest fetched of the host's, and the offers a host took. (Not the
    /// host's own snapshot, `wip`, which sits on its own HEAD.)
    pub fn received_tips(&self, room: &RoomId) -> Result<Vec<ObjectId>> {
        let mut out = Vec::new();
        for name in [refs::host(room), refs::host_wip(room)] {
            out.extend(self.read_ref(name)?);
        }
        let repo = self.local();
        let platform = repo.references().map_err(Error::git)?;
        for r in platform.prefixed(refs::offers(room).as_str()).map_err(Error::git)? {
            let Ok(mut r) = r else { continue };
            if let Ok(id) = r.peel_to_id() {
                out.push(id.detach());
            }
        }
        Ok(out)
    }

    /// What `new` has that neither `old` nor any of `received` does: at most
    /// `commits` commits are looked at, and `paths` paths listed. A merge
    /// counts, with the paths in which it differs from every parent, only
    /// when there is one: the rest of it is its parents' work. A path that
    /// is in `new` as it was in `old` is left out.
    pub fn own_work(
        &self,
        old: ObjectId,
        new: ObjectId,
        received: &[ObjectId],
        (commits, paths): (usize, usize),
        interrupt: &AtomicBool,
    ) -> Result<OwnWork> {
        let repo = self.local();
        let mut out = OwnWork { complete: true, ..OwnWork::default() };
        let hidden: Vec<ObjectId> =
            std::iter::once(old).chain(received.iter().copied()).filter(|h| self.has_commit(*h)).collect();
        let mut budget = Bounds::default();
        let mut found: HashSet<BString> = HashSet::new();
        for (n, info) in repo.rev_walk([new]).with_hidden(hidden).all().map_err(Error::git)?.enumerate() {
            if interrupt.load(Ordering::Relaxed) {
                return Err(Error::Interrupted);
            }
            if n == commits {
                out.complete = false;
                break;
            }
            let info = info.map_err(Error::git)?;
            let tree = read_commit(&repo, info.id)?.0;
            let mut parents = info.parent_ids.iter().map(|p| read_commit(&repo, *p).map(|c| c.0));
            let first = parents.next().transpose()?;
            let mut touched = Vec::new();
            out.complete &= changed_paths(&repo, first, Some(tree), &mut budget, &mut touched, interrupt)?;
            for p in parents {
                let mut other = Vec::new();
                out.complete &= changed_paths(&repo, Some(p?), Some(tree), &mut budget, &mut other, interrupt)?;
                let other: HashSet<BString> = other.into_iter().collect();
                touched.retain(|t| other.contains(t));
            }
            if info.parent_ids.len() < 2 || !touched.is_empty() {
                out.commits += 1;
            }
            found.extend(touched);
        }
        let tree = |id| -> Result<gix::Tree<'_>> { repo.find_tree(read_commit(&repo, id)?.0).map_err(Error::git) };
        let (was, now) = (tree(old)?, tree(new)?);
        let mut found: Vec<BString> = found.into_iter().collect();
        found.sort();
        for p in found {
            let at = |t: &gix::Tree<'_>| -> Result<Option<_>> {
                let e = t.lookup_entry(p.split(|b| *b == b'/')).map_err(Error::git)?;
                Ok(e.map(|e| (e.mode().kind(), e.object_id())))
            };
            if at(&was)? == at(&now)? {
                continue;
            }
            if out.paths.len() == paths {
                out.complete = false;
                break;
            }
            out.paths.push(p);
        }
        Ok(out)
    }

    /// The commits reachable from `tips` and not from `hidden`, at most
    /// [`SUMMARY_COMMITS`], and whether that is all of them.
    fn new_commits(&self, tips: &[ObjectId], hidden: &[ObjectId], interrupt: &AtomicBool) -> Result<(Vec<ObjectId>, bool)> {
        let hidden: Vec<ObjectId> = hidden.iter().copied().filter(|h| self.has_commit(*h)).collect();
        let mut commits = Vec::new();
        for info in self.local().rev_walk(tips.iter().copied()).with_hidden(hidden).all().map_err(Error::git)? {
            if interrupt.load(Ordering::Relaxed) {
                return Err(Error::Interrupted);
            }
            if commits.len() >= SUMMARY_COMMITS {
                return Ok((commits, false));
            }
            commits.push(info.map_err(Error::git)?.id);
        }
        Ok((commits, true))
    }

    /// How many commits are reachable from `tips` and not from `hidden`, as
    /// [`FetchSummary::commits`] counts them (at most [`SUMMARY_COMMITS`]).
    pub fn count_commits(&self, tips: &[ObjectId], hidden: &[ObjectId], interrupt: &AtomicBool) -> Result<usize> {
        self.new_commits(tips, hidden, interrupt).map(|(commits, _)| commits.len())
    }

    /// The commits reachable from `tips` and not from `hidden`, and the
    /// paths they touch (see [`FetchSummary`]). Reads only; bounded by
    /// [`SUMMARY_COMMITS`], [`SUMMARY_DIFFS`], [`SUMMARY_ENTRIES`],
    /// [`SUMMARY_BYTES`] and [`limits::PATH_BYTES`];
    /// [`Error::Interrupted`] when `interrupt` is set.
    pub fn fetch_summary(
        &self,
        tips: &[ObjectId],
        hidden: &[ObjectId],
        interrupt: &AtomicBool,
    ) -> Result<FetchSummary> {
        self.fetch_summary_within(tips, hidden, interrupt, &Bounds::default())
    }

    pub(crate) fn fetch_summary_within(
        &self,
        tips: &[ObjectId],
        hidden: &[ObjectId],
        interrupt: &AtomicBool,
        bounds: &Bounds,
    ) -> Result<FetchSummary> {
        let repo = self.local();
        let stopped = || interrupt.load(Ordering::Relaxed);
        let (commits, complete) = self.new_commits(tips, hidden, interrupt)?;

        let mut out = FetchSummary {
            commits: commits.len(),
            commits_complete: complete,
            paths_complete: complete,
            ..Default::default()
        };
        let mut distinct: HashSet<BString> = HashSet::new();
        let mut settings: HashSet<BString> = HashSet::new();
        let mut budget = bounds.clone();
        for (n, id) in commits.iter().enumerate() {
            if stopped() {
                return Err(Error::Interrupted);
            }
            let (tree, first_parent, subject) = read_commit(&repo, *id)?;
            if out.subjects.len() < SUMMARY_SUBJECTS {
                out.subjects.push((*id, subject));
            }
            if n >= SUMMARY_DIFFS || budget.entries == 0 || budget.bytes == 0 {
                out.paths_complete = false;
                continue;
            }
            let parent_tree = match first_parent {
                Some(p) => Some(read_commit(&repo, p)?.0),
                None => None,
            };
            let mut found = Vec::new();
            if !changed_paths(&repo, parent_tree, Some(tree), &mut budget, &mut found, interrupt)? {
                out.paths_complete = false;
            }
            for p in found {
                if is_project_setting(p.as_ref())
                    && settings.len() < DISTINCT_MAX
                    && settings.insert(p.clone())
                    && out.settings.len() < SUMMARY_SETTINGS
                {
                    out.settings.push(p.clone());
                }
                if distinct.len() < DISTINCT_MAX {
                    if distinct.insert(p.clone()) && out.paths.len() < SUMMARY_PATHS {
                        out.paths.push(p);
                    }
                } else {
                    out.paths_complete = false;
                }
            }
        }
        out.paths_total = distinct.len();
        out.settings_total = settings.len();
        Ok(out)
    }
}

/// A commit's tree, first parent and raw subject.
fn read_commit(repo: &gix::Repository, id: ObjectId) -> Result<(ObjectId, Option<ObjectId>, BString)> {
    let obj = repo.find_object(id).map_err(Error::git)?;
    if obj.kind != Kind::Commit {
        return Err(Error::NotACommit(id));
    }
    let c = gix::objs::CommitRef::from_bytes(&obj.data, gix::hash::Kind::Sha1).map_err(|_| Error::NotACommit(id))?;
    let first = c.parents().next();
    let msg = c.message;
    let line = msg.lines().map(|l| l.trim()).find(|l| !l.is_empty()).unwrap_or_default();
    let line = &line[..line.len().min(SUBJECT_BYTES)];
    Ok((c.tree(), first, line.into()))
}

/// One raw tree as (name, is a tree, id), or empty for `None`.
fn tree_entries(repo: &gix::Repository, id: Option<ObjectId>) -> Result<Vec<(BString, bool, ObjectId)>> {
    let Some(id) = id else { return Ok(Vec::new()) };
    let obj = repo.find_object(id).map_err(Error::git)?;
    if obj.kind != Kind::Tree {
        return Err(Error::git(std::io::Error::other("not a tree")));
    }
    let mut out = Vec::new();
    for e in gix::objs::TreeRefIter::from_bytes(&obj.data, gix::hash::Kind::Sha1) {
        let e = e.map_err(Error::git)?;
        out.push((e.filename.to_owned(), e.mode.is_tree(), e.oid.to_owned()));
    }
    Ok(out)
}

/// Push onto `out` every path that differs between trees `a` and `b`
/// (either may be absent). `false` when a budget ran out first or a path
/// would have been longer than [`limits::PATH_BYTES`] (it is skipped, and
/// nothing under it is read).
fn changed_paths(
    repo: &gix::Repository,
    a: Option<ObjectId>,
    b: Option<ObjectId>,
    budget: &mut Bounds,
    out: &mut Vec<BString>,
    interrupt: &AtomicBool,
) -> Result<bool> {
    let mut complete = true;
    let mut stack: Vec<(BString, Option<ObjectId>, Option<ObjectId>)> = vec![(BString::default(), a, b)];
    while let Some((prefix, a, b)) = stack.pop() {
        if a == b {
            continue;
        }
        if interrupt.load(Ordering::Relaxed) {
            return Err(Error::Interrupted);
        }
        let left = tree_entries(repo, a)?;
        let right = tree_entries(repo, b)?;
        let cost = (left.len() + right.len()) as u64;
        let name_bytes: u64 = left.iter().chain(&right).map(|(n, _, _)| n.len() as u64).sum();
        if cost > budget.entries || name_bytes > budget.bytes {
            budget.entries = 0;
            return Ok(false);
        }
        budget.entries -= cost;
        budget.bytes -= name_bytes;
        let mut names: Vec<&BString> = left.iter().chain(&right).map(|(n, _, _)| n).collect();
        names.sort();
        names.dedup();
        let left_map: std::collections::HashMap<&BString, (bool, ObjectId)> =
            left.iter().map(|(n, t, id)| (n, (*t, *id))).collect();
        let right_map: std::collections::HashMap<&BString, (bool, ObjectId)> =
            right.iter().map(|(n, t, id)| (n, (*t, *id))).collect();
        for n in names {
            let l = left_map.get(n).copied();
            let r = right_map.get(n).copied();
            if l == r {
                continue;
            }
            let len = prefix.len() + usize::from(!prefix.is_empty()) + n.len();
            if len > limits::PATH_BYTES {
                // No checkout could write it; it is neither listed nor
                // looked into.
                complete = false;
                continue;
            }
            if len as u64 > budget.bytes {
                budget.bytes = 0;
                return Ok(false);
            }
            budget.bytes -= len as u64;
            let mut path = BString::from(Vec::with_capacity(len));
            path.extend_from_slice(&prefix);
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(n);
            let lt = l.filter(|(t, _)| *t).map(|(_, id)| id);
            let rt = r.filter(|(t, _)| *t).map(|(_, id)| id);
            let file = l.is_some_and(|(t, _)| !t) || r.is_some_and(|(t, _)| !t);
            if lt.is_some() || rt.is_some() {
                if file {
                    stack.push((path.clone(), lt, rt));
                } else {
                    stack.push((path, lt, rt));
                    continue;
                }
            }
            // A file on either side (not a tree) is a changed path itself.
            if file {
                out.push(path);
            }
        }
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    use gix::refs::transaction::PreviousValue;

    use super::*;
    use crate::tests::{commit, fixture, op, raw, room, write};

    #[test]
    fn project_settings_paths_at_any_depth_and_look_alikes() {
        for p in [
            ".claude/settings.json",
            "a/b/.claude/commands/x.md",
            ".claude",
            ".mcp.json",
            "CLAUDE.md",
            "deep/down/CLAUDE.md",
            "claude.md",
            ".gitmodules",
            "x/.gitattributes",
            ".env",
            ".envrc",
            "app/.env.local",
            ".CLAUDE/x",
            ".claude./x",
            "\u{200c}.claude/x",
            "CLAUDE.md ",
            "CLAUDE.local.md",
            "sub/dir/claude.LOCAL.md",
            "CLAUDE.local.md.",
        ] {
            assert!(is_project_setting(p.into()), "{p}");
        }
        for p in ["README.md", "src/claude.rs", "claude/x", ".claudex/y", "env", "x.env", "CLAUDE.mdx", "my.mcp.json", "CLAUDE.local.mdx", "x.CLAUDE.local.md"] {
            assert!(!is_project_setting(p.into()), "{p}");
        }
    }

    #[test]
    fn engine_setting_table() {
        for p in [
            ".claude/settings.json",
            "sub/.claude/x",
            ".claude",
            ".mcp.json",
            "CLAUDE.md",
            "CLAUDE.local.md",
            "AGENTS.md",
            "sub/AGENTS.md",
            "agents.MD",
            ".env",
            ".envrc",
            "app/.env.local",
            ".CLAUDE/x",
            ".claude./x",
            "\u{200c}.claude/x",
            "AGENTS.md ",
            // `ſ` folds to `s` and the Kelvin sign to `k`, as on
            // case-insensitive APFS.
            ".mcp.j\u{17f}on",
            "x/.mcp.j\u{17f}on",
            "AGENT\u{17f}.md",
        ] {
            assert!(is_engine_setting(p.into()), "{p}");
            assert!(is_project_setting(p.into()), "{p}");
        }
        for p in [
            "AGENTS.mdx",
            "x.AGENTS.md",
            ".gitattributes",
            ".gitmodules",
            "x/.gitattributes",
            "README.md",
            ".claude-plugin/plugin.json",
            "bunfig.toml",
            "mise.toml",
            ".vscode/settings.json",
            "env",
        ] {
            assert!(!is_engine_setting(p.into()), "{p}");
        }
        // The Kelvin sign folds to `k`; no engine name holds a `k`, so its
        // fold is checked on the name itself.
        assert_eq!(fold_name("\u{212a}".as_bytes()), "k");
        assert_eq!(fold_name(".mcp.j\u{17f}on".as_bytes()), ".mcp.json");
        assert_eq!(fold_name("\u{212a}\u{17f}.".as_bytes()), "ks");
        // `.gitmodules` and `.gitattributes` stay project settings.
        for p in [".gitmodules", "x/.gitattributes", ".GITMODULES"] {
            assert!(is_project_setting(p.into()), "{p}");
        }
    }

    #[test]
    fn haves_name_the_last_fetch_head_and_branches_once() {
        let fx = fixture();
        write(&fx.root, "a.txt", "a\n");
        let first = commit(&fx.root, &["a.txt"]);
        write(&fx.root, "b.txt", "b\n");
        let second = commit(&fx.root, &["b.txt"]);
        let repo = raw(&fx.root);
        repo.reference("refs/heads/side", first, PreviousValue::Any, "t").unwrap();
        // Not commits, and unknown: never named.
        let blob = repo.write_blob(b"x").unwrap().detach();
        repo.reference("refs/heads/odd", blob, PreviousValue::Any, "t").unwrap();
        let r = op(&fx.root);
        assert_eq!(r.haves(&room()).unwrap(), vec![second, first]);
        repo.reference(refs::host(&room()), first, PreviousValue::Any, "t").unwrap();
        assert_eq!(r.haves(&room()).unwrap(), vec![first, second], "the last fetch first, no repeats");
    }

    #[test]
    fn a_summary_lists_new_commits_their_paths_and_settings() {
        let fx = fixture();
        write(&fx.root, "a.txt", "a\n");
        write(&fx.root, "old/CLAUDE.md", "old\n");
        let base = commit(&fx.root, &["a.txt", "old/CLAUDE.md"]);
        write(&fx.root, ".claude/settings.json", "{}\n");
        write(&fx.root, "src/x.rs", "x\n");
        write(&fx.root, "nested/deep/CLAUDE.md", "be nice\n");
        commit(&fx.root, &[".claude/settings.json", "src/x.rs", "nested/deep/CLAUDE.md"]);
        std::fs::remove_file(fx.root.join("a.txt")).unwrap();
        write(&fx.root, ".envrc", "export X=1\n");
        let tip = commit(&fx.root, &["a.txt", ".envrc"]);
        let r = op(&fx.root);
        let no = AtomicBool::new(false);

        let s = r.fetch_summary(&[tip], &[base], &no).unwrap();
        assert_eq!((s.commits, s.commits_complete, s.paths_complete), (2, true, true));
        assert_eq!(s.subjects.len(), 2);
        assert_eq!(s.subjects[0], (tip, "fixture".into()));
        let mut paths: Vec<String> = s.paths.iter().map(|p| p.to_string()).collect();
        paths.sort();
        assert_eq!(paths, [".claude/settings.json", ".envrc", "a.txt", "nested/deep/CLAUDE.md", "src/x.rs"]);
        let mut settings: Vec<String> = s.settings.iter().map(|p| p.to_string()).collect();
        settings.sort();
        assert_eq!(settings, [".claude/settings.json", ".envrc", "nested/deep/CLAUDE.md"]);
        assert_eq!((s.paths_total, s.settings_total), (5, 3));

        // Nothing new: nothing listed, no warning.
        let s = r.fetch_summary(&[tip], &[tip], &no).unwrap();
        assert_eq!((s.commits, s.paths.len(), s.settings.len()), (0, 0, 0));
        // From the start: the root commit counts against nothing, so the
        // old CLAUDE.md is listed too.
        let s = r.fetch_summary(&[tip], &[], &no).unwrap();
        assert_eq!(s.commits, 3);
        assert!(s.settings.iter().any(|p| p == "old/CLAUDE.md"), "{:?}", s.settings);
        // Interrupted.
        assert!(matches!(r.fetch_summary(&[tip], &[], &AtomicBool::new(true)), Err(Error::Interrupted)));
    }

    /// A root commit whose tree is a chain of `depth` folders, each named
    /// by `name_len` bytes, ending in `files` files that share one blob.
    fn long_chain(fx: &crate::tests::Fx, depth: usize, name_len: usize, files: usize) -> ObjectId {
        use gix::prelude::Write;

        use crate::testing::{commit_bytes, tree_bytes};
        let repo = raw(&fx.root);
        let blob = repo.write_blob(b"x").unwrap().detach();
        let names: Vec<String> = (0..files).map(|i| format!("f{i:06}")).collect();
        let rows: Vec<(&str, &[u8], ObjectId)> = names.iter().map(|n| ("100644", n.as_bytes(), blob)).collect();
        let mut tree = repo.write_buf(Kind::Tree, &tree_bytes(&rows)).unwrap();
        for level in 0..depth {
            let mut name = vec![b'a' + (level % 26) as u8; name_len];
            name[0] = b'd';
            tree = repo.write_buf(Kind::Tree, &tree_bytes(&[("40000", &name, tree)])).unwrap();
        }
        repo.write_buf(Kind::Commit, &commit_bytes(tree, &[])).unwrap()
    }

    #[test]
    fn a_summary_never_builds_a_path_past_the_path_bound() {
        // 20 folders of 1000-byte names: every file's path would be about
        // 20 KB. Nothing past the path bound is built or listed, and the
        // summary says it is incomplete.
        let fx = fixture();
        let tip = long_chain(&fx, 20, 1000, 300);
        let no = AtomicBool::new(false);
        let s = op(&fx.root).fetch_summary(&[tip], &[], &no).unwrap();
        assert_eq!(s.commits, 1);
        assert!(!s.paths_complete);
        assert!(s.paths.iter().all(|p| p.len() <= limits::PATH_BYTES), "a path past the bound");
    }

    #[test]
    fn a_summary_holds_a_bounded_number_of_path_bytes() {
        // Paths within the path bound, but many of them: the bytes built
        // and read stop at the budget, and the counts say "at least".
        let fx = fixture();
        let tip = long_chain(&fx, 3, 1000, 2000);
        let no = AtomicBool::new(false);
        let r = op(&fx.root);
        let bounds = Bounds {
            bytes: 256 * 1024,
            ..Bounds::default()
        };
        let s = r.fetch_summary_within(&[tip], &[], &no, &bounds).unwrap();
        assert!(!s.paths_complete);
        assert!(s.paths_total > 0);
        // Each path is about 3 KB; 256 KiB holds fewer than 100 of them.
        assert!(s.paths_total < 100, "{}", s.paths_total);
        // With the real budget all 2000 are counted.
        let s = r.fetch_summary(&[tip], &[], &no).unwrap();
        assert_eq!((s.paths_total, s.paths_complete), (2000, true));
    }
}
