//! Opening exactly one folder, and the reasons a folder is not served.

use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;
use gix::sec::Permission;

use crate::{Error, Result};

/// What [`Repo::checkout_of`] found for a folder.
#[derive(Debug)]
pub enum Checkout {
    /// The checkout this repository is opened at.
    This,
    /// Another checkout of the same repository, opened there.
    Other(Box<Repo>),
    /// No checkout of this repository holds the folder.
    Elsewhere,
}

/// Why code sharing is off for a whole repository (every level).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// No folder given, or the folder is not itself the top of a working
    /// copy (no upward search is done), or it could not be opened.
    NoRepo,
    /// A bare repository: there is no working tree to read.
    Bare,
    /// Not a SHA-1 repository.
    Sha256,
    /// A shallow clone: its haves have no full history behind them.
    Shallow,
    /// A partial (promisor) clone: objects may be missing on purpose.
    Partial,
}

impl Unavailable {
    /// The fixed reason code on the wire and in the pane.
    pub fn code(self) -> &'static str {
        match self {
            Unavailable::NoRepo => "no_repo",
            Unavailable::Bare => "bare",
            Unavailable::Sha256 => "sha256",
            Unavailable::Shallow => "shallow",
            Unavailable::Partial => "partial",
        }
    }
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// Why the uncommitted level (status, diff, snapshot) is refused while
/// commits can still be shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `core.autocrlf`, or an `eol`, `text`, `crlf`, `filter`, `ident` or
    /// `working-tree-encoding` attribute applies to a file: hashing raw
    /// bytes would give other blobs than `git add`.
    Filters,
    /// A sparse index.
    Sparse,
    /// Unmerged index entries. This clears by itself, so it is checked on
    /// every request.
    Unmerged,
}

impl Refusal {
    /// The fixed reason code on the wire and in the pane.
    pub fn code(self) -> &'static str {
        match self {
            Refusal::Filters => "filters",
            Refusal::Sparse => "sparse",
            Refusal::Unmerged => "unmerged",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// The attributes that change bytes between the working tree and a blob.
pub(crate) const FILTER_ATTRIBUTES: [&str; 6] = [
    "text",
    "crlf",
    "eol",
    "filter",
    "ident",
    "working-tree-encoding",
];

/// Which configuration files are read besides the repository's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    /// The user's and the system's git configuration and attributes too,
    /// found through `HOME` and `XDG_CONFIG_HOME` only. This is what a person
    /// gets: their global excludes hide files here as they do in git.
    User,
    /// The repository's own configuration only: no user or system
    /// configuration or attributes, no `GIT_*` variable. A coroh clone is
    /// made and checked out this way (and tests use it).
    Isolated,
}

pub(crate) fn options(scope: Scope) -> gix::open::Options {
    let mut p = gix::open::Permissions::isolated();
    if scope == Scope::User {
        p.config = gix::open::permissions::Config {
            git_binary: false,
            system: true,
            git: true,
            user: true,
            // `GIT_CONFIG_*` variables: no.
            env: false,
            includes: true,
        };
        p.attributes = gix::open::permissions::Attributes {
            git_binary: false,
            system: true,
            git: true,
        };
        // Only to find the user's configuration files. Every `GIT_*`
        // variable (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_OBJECT_DIRECTORY`,
        // `GIT_ALTERNATE_OBJECT_DIRECTORIES`, ...) stays denied.
        p.env.home = Permission::Allow;
        p.env.xdg_config_home = Permission::Allow;
    }
    gix::open::Options::default()
        .permissions(p)
        // A repository git itself would refuse (owned by someone else) is
        // not served.
        .bail_if_untrusted(true)
        // The committer gix needs for reflog lines; coroh's own commits set
        // their author and committer explicitly.
        .config_overrides(["user.name=coroh", "user.email=coroh@coroh.invalid"])
        // Objects are what they are: `refs/replace/*` never stands in for
        // one (as `git -c`, over any configuration file).
        .cli_overrides(["core.useReplaceRefs=false"])
}

/// One repository, opened at exactly the folder it was asked for, with the
/// working copy chosen at open.
pub struct Repo {
    repo: gix::ThreadSafeRepository,
    work_tree: PathBuf,
    common_dir: PathBuf,
    /// How it was opened, so [`Repo::reopen`] can do it again.
    opened: Opened,
    /// The configuration files read at open, as they were then.
    config: Vec<(PathBuf, Option<Stamp>)>,
    /// [`Repo::info`]'s walk, for the HEAD it was made for.
    pub(crate) info_cache: std::sync::Mutex<Option<crate::info::Cached>>,
}

#[derive(Clone, Debug)]
enum Opened {
    /// [`open`]: a repository root and the worktree asked for.
    Root {
        root: PathBuf,
        work_tree: Option<PathBuf>,
        scope: Scope,
    },
    /// `open_checkout`: one working copy, no history checks.
    Checkout { root: PathBuf, scope: Scope },
}

/// What a configuration file looked like: modified time and length.
type Stamp = (std::time::SystemTime, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let md = std::fs::metadata(path).ok()?;
    Some((md.modified().ok()?, md.len()))
}

/// The configuration files whose change [`Repo::config_changed`] notices:
/// the repository's own (`config`, and the worktree's `config.worktree`)
/// and, for a person's scope, the user's and the system's. Files reached
/// through `include.path` are not watched.
fn config_files(repo: &gix::Repository, scope: Scope) -> Vec<PathBuf> {
    let mut out = vec![
        repo.common_dir().join("config"),
        repo.git_dir().join("config.worktree"),
    ];
    if scope == Scope::User {
        out.push(PathBuf::from("/etc/gitconfig"));
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(h) = &home {
            out.push(h.join(".gitconfig"));
        }
        match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            Some(x) => out.push(PathBuf::from(x).join("git").join("config")),
            None => {
                if let Some(h) = &home {
                    out.push(h.join(".config").join("git").join("config"));
                }
            }
        }
    }
    out
}

impl Repo {
    fn new(repo: gix::Repository, work_tree: PathBuf, common_dir: PathBuf, opened: Opened) -> Repo {
        let scope = match &opened {
            Opened::Root { scope, .. } | Opened::Checkout { scope, .. } => *scope,
        };
        let config = config_files(&repo, scope)
            .into_iter()
            .map(|p| {
                let s = stamp(&p);
                (p, s)
            })
            .collect();
        Repo {
            repo: repo.into_sync(),
            work_tree,
            common_dir,
            opened,
            config,
            info_cache: Default::default(),
        }
    }

    /// Whether a configuration file read at open has changed since (or
    /// appeared, or gone). The configuration is read once, at open; a
    /// caller that keeps a `Repo` for long checks this before each use and
    /// [`reopen`](Repo::reopen)s when it answers `true`. Attribute and
    /// ignore files, the index, refs, and shallow and promisor markers are
    /// read again on every call and need no reopen.
    pub fn config_changed(&self) -> bool {
        self.config.iter().any(|(p, s)| stamp(p) != *s)
    }

    /// Open the same folder again, the way it was first opened (the same
    /// checks, so a repository that has since become shallow, say, is
    /// refused).
    pub fn reopen(&self) -> Result<Repo, Unavailable> {
        match &self.opened {
            Opened::Root {
                root,
                work_tree,
                scope,
            } => open_scoped(root, work_tree.as_deref(), *scope),
            Opened::Checkout { root, scope } => open_checkout(root, *scope),
        }
    }
}

impl std::fmt::Debug for Repo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Repo")
            .field("work_tree", &self.work_tree)
            .field("common_dir", &self.common_dir)
            .finish()
    }
}

/// Open `repo_root`, which must itself be the top of a non-bare SHA-1
/// repository that is neither shallow nor partial. No upward search, no
/// environment overrides.
///
/// `work_tree` may name one of that repository's own linked worktrees (by
/// canonical path); then status, snapshot and HEAD use that checkout. Any
/// other value is ignored and the main checkout is used.
pub fn open(repo_root: &Path, work_tree: Option<&Path>) -> Result<Repo, Unavailable> {
    open_scoped(repo_root, work_tree, Scope::User)
}

pub(crate) fn open_scoped(
    repo_root: &Path,
    work_tree: Option<&Path>,
    scope: Scope,
) -> Result<Repo, Unavailable> {
    let (repo, root) = open_exact(repo_root, scope)?;
    check_repository(&repo)?;

    let mut chosen = repo;
    let mut chosen_dir = root.clone();
    if let Some(wanted) = work_tree.and_then(|w| std::fs::canonicalize(w).ok())
        && wanted != root
        && let Some((linked, dir)) = linked_worktree(&chosen, &wanted)
    {
        check_repository(&linked)?;
        chosen = linked;
        chosen_dir = dir;
    }
    let common_dir = std::fs::canonicalize(chosen.common_dir()).map_err(|_| Unavailable::NoRepo)?;
    let opened = Opened::Root {
        root: repo_root.to_path_buf(),
        work_tree: work_tree.map(Path::to_path_buf),
        scope,
    };
    Ok(Repo::new(chosen, chosen_dir, common_dir, opened))
}

/// Open `root`, which must itself be the top of a non-bare working copy (the
/// main checkout or a linked worktree), with no upward search and no
/// environment overrides. Returns the repository and the canonical folder.
fn open_exact(root: &Path, scope: Scope) -> Result<(gix::Repository, PathBuf), Unavailable> {
    let root = std::fs::canonicalize(root).map_err(|_| Unavailable::NoRepo)?;
    if !root.is_dir() {
        return Err(Unavailable::NoRepo);
    }
    let repo = match gix::open_opts(&root, options(scope)) {
        Ok(r) => r,
        Err(_) if declares_sha256(&root) => return Err(Unavailable::Sha256),
        Err(_) => return Err(Unavailable::NoRepo),
    };
    if repo.is_bare() {
        return Err(Unavailable::Bare);
    }
    // Exactly this folder: not a `.git` directory, not a folder whose
    // `core.worktree` points elsewhere.
    let top = repo.workdir().and_then(|w| std::fs::canonicalize(w).ok());
    if top.as_deref() != Some(root.as_path()) {
        return Err(Unavailable::NoRepo);
    }
    if repo.object_hash() != gix::hash::Kind::Sha1 {
        return Err(Unavailable::Sha256);
    }
    Ok((repo, root))
}

/// Open `repo_root` for [`Repo::cut_history`] only, where [`open`] refused
/// it as shallow or partial (`work_tree` as there): the same exact folder,
/// no upward search, no environment overrides. Everything that needs whole
/// history still refuses it.
pub fn open_cut(repo_root: &Path, work_tree: Option<&Path>) -> Result<Repo, Unavailable> {
    let (repo, root) = open_exact(repo_root, Scope::User)?;
    let linked = work_tree
        .and_then(|w| std::fs::canonicalize(w).ok())
        .filter(|w| *w != root)
        .and_then(|w| linked_worktree(&repo, &w));
    open_checkout(linked.map_or(root, |(_, dir)| dir).as_path(), Scope::User)
}

/// Open exactly the working copy at `root` (a main checkout or a linked
/// worktree, using that checkout's own index and HEAD) for local work that
/// needs no history guarantee: a shallow or partial clone is fine here.
pub(crate) fn open_checkout(root: &Path, scope: Scope) -> Result<Repo, Unavailable> {
    let asked = root.to_path_buf();
    let (repo, root) = open_exact(root, scope)?;
    let common_dir = std::fs::canonicalize(repo.common_dir()).map_err(|_| Unavailable::NoRepo)?;
    let opened = Opened::Checkout { root: asked, scope };
    Ok(Repo::new(repo, root, common_dir, opened))
}

/// Open a git dir as it is (a common dir, say), with the same options.
pub(crate) fn open_git_dir(dir: &Path, scope: Scope) -> Result<gix::Repository> {
    gix::open_opts(dir, options(scope).open_path_as_is(true)).map_err(Error::git)
}

/// The linked worktree of `repo` whose checkout is `wanted` (canonical).
fn linked_worktree(repo: &gix::Repository, wanted: &Path) -> Option<(gix::Repository, PathBuf)> {
    for proxy in repo.worktrees().ok()? {
        let Some(base) = proxy
            .base()
            .ok()
            .and_then(|b| std::fs::canonicalize(b).ok())
        else {
            continue;
        };
        if base != wanted {
            continue;
        }
        let linked = proxy.into_repo().ok()?;
        let top = linked
            .workdir()
            .and_then(|w| std::fs::canonicalize(w).ok())?;
        return (top == wanted).then_some((linked, top));
    }
    None
}

fn check_repository(repo: &gix::Repository) -> Result<(), Unavailable> {
    if repo.object_hash() != gix::hash::Kind::Sha1 {
        return Err(Unavailable::Sha256);
    }
    if repo.is_shallow().unwrap_or(true) {
        return Err(Unavailable::Shallow);
    }
    if is_partial(repo) {
        return Err(Unavailable::Partial);
    }
    Ok(())
}

/// A promisor remote, `extensions.partialClone`, or a `.promisor` pack.
fn is_partial(repo: &gix::Repository) -> bool {
    let config = repo.config_snapshot();
    if config.string("extensions.partialClone").is_some() {
        return true;
    }
    let file = config.plumbing();
    if let Some(sections) = file.sections_by_name("remote") {
        for section in sections {
            if section
                .value("promisor")
                .is_some_and(|v| truthy(v.as_ref()))
            {
                return true;
            }
        }
    }
    let pack_dir = repo.common_dir().join("objects").join("pack");
    match std::fs::read_dir(&pack_dir) {
        Ok(entries) => entries
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "promisor")),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

fn truthy(v: &gix::bstr::BStr) -> bool {
    let v = v.to_str_lossy().trim().to_ascii_lowercase();
    !matches!(v.as_str(), "" | "false" | "no" | "off" | "0")
}

/// Whether the folder's own config asks for SHA-256 objects (gix built for
/// SHA-1 only refuses to open such a repository at all).
fn declares_sha256(root: &Path) -> bool {
    let config = root.join(".git").join("config");
    let Ok(bytes) = read_small(&config, 1024 * 1024) else {
        return false;
    };
    let Ok(file) = gix::config::File::from_bytes_no_includes(
        &bytes,
        gix::config::file::Metadata::from(gix::config::Source::Local),
        Default::default(),
    ) else {
        return false;
    };
    file.string("extensions.objectFormat")
        .is_some_and(|v| v.eq_ignore_ascii_case(b"sha256"))
}

/// A regular file, not through a symbolic link, at most `cap` bytes.
fn read_small(path: &Path, cap: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let md = std::fs::symlink_metadata(path)?;
    if !md.is_file() || md.len() > cap {
        return Err(std::io::Error::other("not a small regular file"));
    }
    let mut out = Vec::new();
    std::fs::File::open(path)?.take(cap).read_to_end(&mut out)?;
    Ok(out)
}

impl Repo {
    pub(crate) fn local(&self) -> gix::Repository {
        self.repo.to_thread_local()
    }

    /// The working copy in use (canonical): the folder given at open, or the
    /// linked worktree it selected.
    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    /// Which checkout of this repository holds `folder`: the main checkout
    /// or one of its own linked worktrees, the deepest when one is inside
    /// another. [`Checkout::This`] when that is the one in use here, else the
    /// repository opened again at it the way this one was (the same checks);
    /// [`Checkout::Elsewhere`] for a folder of no checkout of this
    /// repository (or one that can't be read). Only a repository opened at
    /// a root ([`open`]) knows its worktrees; any other answers `This` for
    /// its own folder only.
    pub fn checkout_of(&self, folder: &Path) -> Result<Checkout, Unavailable> {
        let Ok(folder) = std::fs::canonicalize(folder) else {
            return Ok(Checkout::Elsewhere);
        };
        let Opened::Root { root, scope, .. } = &self.opened else {
            return Ok(if folder.starts_with(&self.work_tree) { Checkout::This } else { Checkout::Elsewhere });
        };
        let Ok(main) = std::fs::canonicalize(root) else {
            return Ok(Checkout::Elsewhere);
        };
        let mut best: Option<PathBuf> = folder.starts_with(&main).then(|| main.clone());
        if let Ok(worktrees) = self.local().worktrees() {
            for proxy in worktrees {
                let Some(base) = proxy.base().ok().and_then(|b| std::fs::canonicalize(b).ok()) else { continue };
                if folder.starts_with(&base) && best.as_ref().is_none_or(|b| base.starts_with(b)) {
                    best = Some(base);
                }
            }
        }
        let Some(best) = best else { return Ok(Checkout::Elsewhere) };
        if best == self.work_tree {
            return Ok(Checkout::This);
        }
        let other = open_scoped(root, Some(&best), *scope)?;
        Ok(if other.work_tree == best { Checkout::Other(Box::new(other)) } else { Checkout::Elsewhere })
    }

    /// The git common dir (canonical), shared by every worktree.
    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    /// Why history can't be shared now, if it can't: the repository was
    /// made shallow or partial after it was opened. Checked again before
    /// every pack build and ingest.
    pub fn history_unavailable(&self) -> Option<Unavailable> {
        check_repository(&self.local()).err()
    }

    /// The commit HEAD names, or `None` before the first commit.
    pub fn head(&self) -> Result<Option<gix::ObjectId>> {
        let repo = self.local();
        let mut head = repo.head()?;
        Ok(head.try_peel_to_id()?.map(|id| id.detach()))
    }

    /// The branch HEAD is on (`main`, not `refs/heads/main`), or `None` when
    /// detached.
    pub fn branch(&self) -> Result<Option<gix::bstr::BString>> {
        let repo = self.local();
        Ok(repo.head_name()?.map(|n| n.shorten().to_owned()))
    }

    /// The index file of the working copy in use (a linked worktree has
    /// its own). For callers that cache a status by the index's stamp.
    pub fn index_path(&self) -> PathBuf {
        self.local().index_path()
    }

    /// Whether `id` names a commit in this repository's object store.
    pub fn has_commit(&self, id: gix::ObjectId) -> bool {
        self.local()
            .try_find_header(id)
            .ok()
            .flatten()
            .is_some_and(|h| h.kind() == gix::object::Kind::Commit)
    }

    /// Why the uncommitted level is refused now, if it is. Unmerged entries
    /// come and go, so callers check this on every request. Status and
    /// snapshot also check every untracked file's attributes.
    pub fn uncommitted_refusal(&self) -> Result<Option<Refusal>> {
        let repo = self.local();
        if autocrlf(&repo) {
            return Ok(Some(Refusal::Filters));
        }
        let index = repo.index_or_empty()?;
        if index.is_sparse() {
            return Ok(Some(Refusal::Sparse));
        }
        if index.entries().iter().any(|e| e.stage_raw() != 0) {
            return Ok(Some(Refusal::Unmerged));
        }
        let mut attrs = Attrs::new(&repo, &index)?;
        for entry in index.entries() {
            if attrs.filters(entry.path(&index), Some(entry.mode))? {
                return Ok(Some(Refusal::Filters));
            }
        }
        Ok(None)
    }
}

/// `core.autocrlf` set to anything but false.
fn autocrlf(repo: &gix::Repository) -> bool {
    repo.config_snapshot()
        .string("core.autocrlf")
        .is_some_and(|v| truthy(v.as_ref()))
}

/// Attribute lookups for [`FILTER_ATTRIBUTES`].
pub(crate) struct Attrs<'r> {
    stack: gix::AttributeStack<'r>,
    out: gix::attrs::search::Outcome,
}

impl<'r> Attrs<'r> {
    pub(crate) fn new(repo: &'r gix::Repository, index: &gix::index::State) -> Result<Attrs<'r>> {
        let stack = repo.attributes_only(
            index,
            gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping,
        )?;
        let out = stack.selected_attribute_matches(FILTER_ATTRIBUTES);
        Ok(Attrs { stack, out })
    }

    /// Whether any byte-changing attribute applies to `path`.
    pub(crate) fn filters(
        &mut self,
        path: &gix::bstr::BStr,
        mode: Option<gix::index::entry::Mode>,
    ) -> Result<bool> {
        self.out.reset();
        let platform = self.stack.at_entry(path, mode).map_err(Error::Git)?;
        platform.matching_attributes(&mut self.out);
        Ok(self.out.iter_selected().any(|m| {
            !matches!(
                m.assignment.state,
                gix::attrs::StateRef::Unset | gix::attrs::StateRef::Unspecified
            )
        }))
    }
}
