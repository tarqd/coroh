//! The list of changed files, relative to HEAD, from gix status. Writes
//! nothing.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gix::bstr::{BString, ByteSlice};
use gix::index::entry::Mode;
use gix::status::index_worktree::Item as IwItem;
use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};

use crate::open::{Attrs, Repo};
use crate::read::Expect;
use crate::{Error, Refusal, Result, limits};

/// One changed path, relative to HEAD.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub state: State,
    /// The repository-relative path, `/`-separated, as git stores it (not
    /// always UTF-8). Clean it before showing it.
    pub path: BString,
}

/// How a path differs from HEAD, the way `git add -A` would record it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum State {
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

impl State {
    /// A short fixed word for the wire and the frames.
    pub fn code(self) -> &'static str {
        match self {
            State::Modified => "modified",
            State::TypeChange => "typechange",
            State::Deleted => "deleted",
            State::Added => "added",
            State::Untracked => "untracked",
        }
    }
}

/// The changed paths, bounded by [`limits::STATUS_ENTRIES`] and
/// [`limits::STATUS_BYTES`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Sorted by path bytes.
    pub entries: Vec<Entry>,
    /// More changed paths exist than are listed.
    pub truncated: bool,
    /// Paths left out because they are longer than [`limits::PATH_BYTES`].
    pub omitted: usize,
    /// Every changed path, listed or not.
    pub total: usize,
    /// Of `total`, the paths that are not in HEAD ([`State::Added`] and
    /// [`State::Untracked`]): new files, which a snapshot carries whole.
    pub new_files: usize,
}

/// What the index-to-worktree walk found at one path.
#[derive(Clone, Debug)]
pub(crate) enum Found {
    /// A tracked path is gone from the working tree (or is no longer a file
    /// or link, which `git add -A` also records as a removal).
    Removed,
    /// A tracked path changed; read it as `expect`.
    Changed { expect: Expect, type_change: bool },
    /// An entry added with `--intent-to-add`; read it as `expect`.
    IntentToAdd { expect: Expect },
    /// Not in the index, not ignored.
    Untracked { expect: Expect },
}

/// How the index differs from HEAD at one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Staged {
    Added,
    Deleted,
    Modified,
}

pub(crate) struct Walk {
    /// Index-to-worktree findings, with the index entry's mode if tracked.
    pub found: Vec<(BString, Found, Option<Mode>)>,
    /// HEAD-to-index differences.
    pub staged: HashMap<BString, Staged>,
}

fn expect_for(mode: Mode) -> Option<Expect> {
    if mode == Mode::SYMLINK {
        Some(Expect::Link)
    } else if mode == Mode::FILE || mode == Mode::FILE_EXECUTABLE {
        Some(Expect::File)
    } else {
        None
    }
}

/// The repository's own folders (its git dir and common dir) as paths
/// relative to the working tree, for those inside it under a name other
/// than `.git` (`git init --separate-git-dir=./gitdata`, say: `.git` is
/// then a file naming `gitdata`). git status lists their files as
/// untracked; coroh never reads them, so no byte of a config, index, hook
/// or loose object goes to a guest.
fn own_dirs(repo: &Repo, local: &gix::Repository) -> Vec<BString> {
    let top = repo.work_tree();
    let mut out: Vec<BString> = [local.git_dir(), local.common_dir()]
        .into_iter()
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .filter_map(|d| {
            let rel = d.strip_prefix(top).ok()?;
            let bytes = BString::from(std::os::unix::ffi::OsStrExt::as_bytes(rel.as_os_str()));
            (!bytes.is_empty()).then_some(bytes)
        })
        .collect();
    out.dedup();
    out
}

/// Whether `path` is `dir` or under it.
fn at_or_under(path: &[u8], dir: &[u8]) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.is_empty() || rest[0] == b'/')
}

/// Run gix status once: tracked changes, untracked files (ignore rules
/// honoured, nested repositories skipped, links not followed), and the
/// HEAD-to-index differences. Submodules are not looked into, nor the
/// repository's own git dir when it is in the working tree ([`own_dirs`]:
/// nothing at or under it is listed, read or diffed). Refuses when
/// the uncommitted level is refused, including when an untracked file has a
/// byte-changing attribute. With `interrupt`, gix's walk watches the flag
/// and a set flag answers [`Error::Interrupted`].
pub(crate) fn walk(repo: &Repo, interrupt: Option<&Arc<AtomicBool>>) -> Result<Walk> {
    if let Some(r) = repo.uncommitted_refusal()? {
        return Err(Error::Refused(r));
    }
    let stopped = || interrupt.is_some_and(|f| f.load(Ordering::Relaxed));
    let local = repo.local();
    let index = local.index_or_empty()?;
    let mut platform = local.status(gix::progress::Discard)?;
    if let Some(flag) = interrupt {
        platform = platform.should_interrupt_owned(flag.clone());
    }
    let iter = platform
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_rewrites(None)
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        .index_worktree_submodules(gix::status::Submodule::Given {
            ignore: gix::submodule::config::Ignore::All,
            check_dirty: false,
        })
        .into_iter(Vec::<BString>::new())?;

    let mut found = Vec::new();
    let mut staged = HashMap::new();
    for item in iter {
        let item = match item {
            Ok(i) => i,
            Err(_) if stopped() => return Err(Error::Interrupted),
            Err(e) => return Err(e.into()),
        };
        match item {
            gix::status::Item::IndexWorktree(item) => match item {
                IwItem::Modification {
                    entry,
                    rela_path,
                    status,
                    ..
                } => {
                    let mode = entry.mode;
                    let f = match status {
                        EntryStatus::Conflict { .. } => {
                            return Err(Error::Refused(Refusal::Unmerged));
                        }
                        EntryStatus::NeedsUpdate(_) => continue,
                        EntryStatus::IntentToAdd => match expect_for(mode) {
                            Some(expect) => Found::IntentToAdd { expect },
                            None => continue,
                        },
                        EntryStatus::Change(Change::Removed) => Found::Removed,
                        EntryStatus::Change(Change::Type { worktree_mode }) => {
                            match expect_for(worktree_mode) {
                                Some(expect) => Found::Changed {
                                    expect,
                                    type_change: true,
                                },
                                None => Found::Removed,
                            }
                        }
                        EntryStatus::Change(Change::Modification { .. }) => {
                            match expect_for(mode) {
                                Some(expect) => Found::Changed {
                                    expect,
                                    type_change: false,
                                },
                                None => continue,
                            }
                        }
                        EntryStatus::Change(Change::SubmoduleModification(_)) => continue,
                    };
                    found.push((rela_path, f, Some(mode)));
                }
                IwItem::DirectoryContents { entry, .. } => {
                    if entry.status != gix::dir::entry::Status::Untracked {
                        continue;
                    }
                    let expect = match entry.disk_kind {
                        Some(gix::dir::entry::Kind::File) => Expect::File,
                        Some(gix::dir::entry::Kind::Symlink) => Expect::Link,
                        // Nested repositories, folders, FIFOs, sockets.
                        _ => continue,
                    };
                    found.push((entry.rela_path, Found::Untracked { expect }, None));
                }
                // Rewrites are turned off.
                IwItem::Rewrite { .. } => {}
            },
            gix::status::Item::TreeIndex(change) => {
                use gix::diff::index::ChangeRef;
                let (path, s) = match change {
                    ChangeRef::Addition { location, .. } => (location, Staged::Added),
                    ChangeRef::Deletion { location, .. } => (location, Staged::Deleted),
                    ChangeRef::Modification { location, .. } => (location, Staged::Modified),
                    // Renames are turned off.
                    ChangeRef::Rewrite { .. } => continue,
                };
                staged.insert(path.into_owned(), s);
            }
        }
    }

    if stopped() {
        return Err(Error::Interrupted);
    }
    let own = own_dirs(repo, &local);
    if !own.is_empty() {
        let ours = |p: &BString| own.iter().any(|d| at_or_under(p, d));
        found.retain(|(p, _, _)| !ours(p));
        staged.retain(|p, _| !ours(p));
    }
    let mut attrs = Attrs::new(&local, &index)?;
    for (path, f, _) in &found {
        if let Found::Untracked { .. } = f
            && attrs.filters(path.as_bstr(), None)?
        {
            return Err(Error::Refused(Refusal::Filters));
        }
    }
    Ok(Walk { found, staged })
}

impl Walk {
    /// Every changed path relative to HEAD, unbounded and unsorted.
    pub(crate) fn changes(&self) -> Vec<Entry> {
        let mut by_path: HashMap<&BString, State> = HashMap::new();
        for (path, f, _) in &self.found {
            let staged = self.staged.get(path).copied();
            let state = match f {
                // Added then deleted from disk: nothing relative to HEAD.
                Found::Removed if staged == Some(Staged::Added) => continue,
                Found::Removed => State::Deleted,
                Found::Changed { .. } | Found::IntentToAdd { .. }
                    if staged == Some(Staged::Added) =>
                {
                    State::Added
                }
                Found::IntentToAdd { .. } => State::Added,
                Found::Changed {
                    type_change: true, ..
                } => State::TypeChange,
                Found::Changed { .. } => State::Modified,
                // Removed from the index but still on disk: in HEAD and here.
                Found::Untracked { .. } if staged == Some(Staged::Deleted) => State::Modified,
                Found::Untracked { .. } => State::Untracked,
            };
            by_path.insert(path, state);
        }
        for (path, s) in &self.staged {
            by_path.entry(path).or_insert(match s {
                Staged::Added => State::Added,
                Staged::Deleted => State::Deleted,
                Staged::Modified => State::Modified,
            });
        }
        by_path
            .into_iter()
            .map(|(path, state)| Entry {
                state,
                path: path.clone(),
            })
            .collect()
    }
}

/// Apply the listing bounds to `entries`.
pub(crate) fn bound(mut entries: Vec<Entry>) -> Status {
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    let mut out = Status {
        total: entries.len(),
        new_files: entries
            .iter()
            .filter(|e| matches!(e.state, State::Added | State::Untracked))
            .count(),
        ..Status::default()
    };
    let mut bytes = 0usize;
    for e in entries {
        if e.path.len() > limits::PATH_BYTES || e.path.contains(&0) {
            out.omitted += 1;
            continue;
        }
        if out.truncated {
            continue;
        }
        let cost = e.path.len() + 1;
        if out.entries.len() == limits::STATUS_ENTRIES || bytes + cost > limits::STATUS_BYTES {
            out.truncated = true;
            continue;
        }
        bytes += cost;
        out.entries.push(e);
    }
    out
}

impl Repo {
    /// The changed paths relative to HEAD: tracked changes, staged changes
    /// and untracked files that are not ignored. Writes nothing to the
    /// repository. Refused (with the reason) when the uncommitted level is.
    pub fn status(&self) -> Result<Status> {
        Ok(bound(walk(self, None)?.changes()))
    }

    /// [`Repo::status`], stopping with [`Error::Interrupted`] once
    /// `interrupt` is set.
    pub fn status_interruptible(&self, interrupt: &Arc<AtomicBool>) -> Result<Status> {
        Ok(bound(walk(self, Some(interrupt))?.changes()))
    }
}
