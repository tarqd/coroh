//! The connectivity and name walk over a quarantined pack.
//!
//! From the claimed tips, every commit and tree the pack carries is read and
//! fully decoded; every blob it names is looked up. An object the pack does
//! not carry must already be in the repository (whose own history is
//! trusted, so the walk stops there), or the pack is refused as incomplete.
//! Every tree entry is checked as git's checkout would check it, plus the
//! rules of plan section 4.4: names, modes, duplicates, order, the special
//! dot files, depth and size. At the end every object the pack carries must
//! have been reached from the tips.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use gix::bstr::ByteSlice;
use gix::object::Kind;

use crate::ObjectId;
use crate::ingest::{IngestError, IngestLimits, Rejection};

/// A tree entry's mode; nothing else is accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Blob,
    Executable,
    Link,
    Tree,
    Gitlink,
}

/// The dot files git reads from the tree itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Special {
    Gitmodules,
    Gitattributes,
    Gitignore,
    Mailmap,
}

struct Frame {
    id: ObjectId,
    subtrees: Vec<ObjectId>,
    next: usize,
    /// Height of the tallest child seen so far.
    height: u32,
}

pub(crate) struct Walker<'a> {
    /// The repository's own objects, without the quarantine.
    pub(crate) real: &'a gix::Repository,
    /// The quarantine's objects only.
    pub(crate) quarantine: &'a gix::Repository,
    /// The quarantine pack's index, or `None` for an empty pack.
    pub(crate) index: Option<&'a gix_pack::index::File>,
    pub(crate) limits: &'a IngestLimits,
    pub(crate) stop: &'a AtomicBool,
}

struct State {
    /// Quarantine objects reached.
    reached: HashSet<ObjectId>,
    commits: HashSet<ObjectId>,
    /// Trees done, with the height of the trees the pack carries under them
    /// (a tree already in the repository counts 0).
    heights: HashMap<ObjectId, u32>,
    blobs: HashSet<ObjectId>,
    entries: u64,
    ticks: u32,
}

/// What a walk that passed found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Walked {
    /// Commits the pack carries that the repository did not have (the
    /// snapshot, when one came, included). A pack built against a base may
    /// also carry the base commit itself; it is not counted.
    pub(crate) commits: u32,
    /// Whether the pack carries the tip and the repository did not have it.
    pub(crate) carries_tip: bool,
}

fn refuse<T>(r: Rejection) -> Result<T, IngestError> {
    Err(IngestError::Refused(r))
}

impl Walker<'_> {
    /// Walk from `tip` (and `wip`, whose only parent must be `tip`).
    pub(crate) fn run(&self, tip: ObjectId, wip: Option<ObjectId>) -> Result<Walked, IngestError> {
        let mut st = State {
            reached: HashSet::new(),
            commits: HashSet::new(),
            heights: HashMap::new(),
            blobs: HashSet::new(),
            entries: 0,
            ticks: 0,
        };
        match self.kind(tip) {
            None => return refuse(Rejection::TipMissing),
            Some(Kind::Commit) => {}
            Some(_) => return refuse(Rejection::TipNotCommit),
        }
        if let Some(wip) = wip {
            if self.kind(wip) != Some(Kind::Commit) {
                return refuse(Rejection::BadWip);
            }
            let data = self.read(wip)?;
            // Counted before the full decode, so a flood of parent lines is
            // never collected.
            if parent_lines(&data) != 1 {
                return refuse(Rejection::BadWip);
            }
            let c = decode_commit(&data)?;
            if !c.parents().eq([tip]) {
                return refuse(Rejection::BadWip);
            }
        }

        // A commit is recorded and checked when it is pushed, not when it is
        // popped: the stack holds each carried commit at most once, and a
        // parent nobody has is refused at once rather than after the walk
        // has gone down the rest of the history.
        let mut stack: Vec<ObjectId> = Vec::new();
        for id in std::iter::once(tip).chain(wip) {
            self.enqueue(&mut st, &mut stack, id)?;
        }
        let mut carried_commits = 0u32;
        while let Some(id) = stack.pop() {
            if self.real_kind(id).is_none() {
                carried_commits = carried_commits.saturating_add(1);
            }
            self.tick(&mut st)?;
            let obj = self.quarantine_object(id)?;
            if obj.0 != Kind::Commit {
                return refuse(Rejection::WrongKind);
            }
            // Every parent line is work: count them against the walk's
            // budget before the full decode collects them.
            st.entries += parent_lines(&obj.1);
            if st.entries > self.limits.tree_entries {
                return refuse(Rejection::WalkTooLarge);
            }
            let c = decode_commit(&obj.1)?;
            st.reached.insert(id);
            self.tree(&mut st, c.tree())?;
            for parent in c.parents() {
                self.tick(&mut st)?;
                self.enqueue(&mut st, &mut stack, parent)?;
            }
        }

        if let Some(index) = self.index
            && st.reached.len() != index.num_objects() as usize
        {
            return refuse(Rejection::Unreferenced);
        }
        Ok(Walked {
            commits: carried_commits,
            carries_tip: self.carried(tip) && self.real_kind(tip).is_none(),
        })
    }

    /// Push `id` unless it was seen already. A commit the pack does not
    /// carry must be a commit in the repository, where the walk stops.
    fn enqueue(
        &self,
        st: &mut State,
        stack: &mut Vec<ObjectId>,
        id: ObjectId,
    ) -> Result<(), IngestError> {
        if !st.commits.insert(id) {
            return Ok(());
        }
        if self.carried(id) {
            stack.push(id);
            return Ok(());
        }
        match self.real_kind(id) {
            Some(Kind::Commit) => Ok(()),
            Some(_) => refuse(Rejection::WrongKind),
            None => refuse(Rejection::Missing),
        }
    }

    fn carried(&self, id: ObjectId) -> bool {
        self.index.is_some_and(|i| i.lookup(id).is_some())
    }

    fn real_kind(&self, id: ObjectId) -> Option<Kind> {
        self.real.find_header(id).ok().map(|h| h.kind())
    }

    fn kind(&self, id: ObjectId) -> Option<Kind> {
        if self.carried(id) {
            self.quarantine.find_header(id).ok().map(|h| h.kind())
        } else {
            self.real_kind(id)
        }
    }

    fn read(&self, id: ObjectId) -> Result<Vec<u8>, IngestError> {
        let repo = if self.carried(id) {
            self.quarantine
        } else {
            self.real
        };
        match repo.find_object(id) {
            Ok(o) => Ok(o.detach().data),
            Err(_) => refuse(Rejection::Missing),
        }
    }

    fn quarantine_object(&self, id: ObjectId) -> Result<(Kind, Vec<u8>), IngestError> {
        match self.quarantine.find_object(id) {
            Ok(o) => {
                let o = o.detach();
                Ok((o.kind, o.data))
            }
            // The pack was verified, so this is not the peer's doing.
            Err(_) => refuse(Rejection::Corrupt),
        }
    }

    fn tick(&self, st: &mut State) -> Result<(), IngestError> {
        st.ticks = st.ticks.wrapping_add(1);
        if st.ticks.is_multiple_of(1024) && self.stop.load(Ordering::Relaxed) {
            // Settled by the caller into `Interrupted` or `TimedOut`.
            return refuse(Rejection::Interrupted);
        }
        Ok(())
    }

    /// A tree the pack does not carry: it must be a tree in the repository.
    fn local_tree(&self, st: &mut State, id: ObjectId) -> Result<(), IngestError> {
        match self.real_kind(id) {
            Some(Kind::Tree) => {
                st.heights.insert(id, 0);
                Ok(())
            }
            Some(_) => refuse(Rejection::WrongKind),
            None => refuse(Rejection::Missing),
        }
    }

    /// Visit `root` and every tree under it that the pack carries, depth
    /// first without recursion, keeping each tree's height so a tree seen
    /// twice is decoded once and still counts toward the depth bound.
    fn tree(&self, st: &mut State, root: ObjectId) -> Result<(), IngestError> {
        if st.heights.contains_key(&root) {
            return Ok(());
        }
        if !self.carried(root) {
            return self.local_tree(st, root);
        }
        let max = self.limits.tree_depth;
        if max == 0 {
            return refuse(Rejection::TooDeep);
        }
        let mut stack = vec![self.open_tree(st, root)?];
        loop {
            let depth = stack.len();
            let Some(top) = stack.last_mut() else { break };
            if let Some(&child) = top.subtrees.get(top.next) {
                top.next += 1;
                if let Some(&h) = st.heights.get(&child) {
                    top.height = top.height.max(h);
                    if depth + h as usize > max {
                        return refuse(Rejection::TooDeep);
                    }
                    continue;
                }
                if !self.carried(child) {
                    self.local_tree(st, child)?;
                    continue;
                }
                if depth + 1 > max {
                    return refuse(Rejection::TooDeep);
                }
                let frame = self.open_tree(st, child)?;
                stack.push(frame);
            } else {
                let done = stack.pop().expect("BUG: the frame just looked at");
                let h = done.height + 1;
                st.heights.insert(done.id, h);
                if let Some(parent) = stack.last_mut() {
                    parent.height = parent.height.max(h);
                }
            }
        }
        Ok(())
    }

    /// Decode and check one tree the pack carries; look up its blobs; return
    /// its subtrees.
    fn open_tree(&self, st: &mut State, id: ObjectId) -> Result<Frame, IngestError> {
        self.tick(st)?;
        let (kind, data) = self.quarantine_object(id)?;
        if kind != Kind::Tree {
            return refuse(Rejection::WrongKind);
        }
        st.reached.insert(id);

        let mut subtrees = Vec::new();
        let mut names: HashSet<&[u8]> = HashSet::new();
        let mut prev: Option<(&[u8], Mode)> = None;
        let mut count = 0usize;
        let mut rest = data.as_slice();
        while !rest.is_empty() {
            let ((mode, name, child), tail) = parse_entry(rest)?;
            rest = tail;
            count += 1;
            if count > self.limits.entries_per_tree {
                return refuse(Rejection::TreeTooLarge);
            }
            st.entries += 1;
            if st.entries > self.limits.tree_entries {
                return refuse(Rejection::WalkTooLarge);
            }
            self.tick(st)?;

            check_name(name, mode)?;
            if !names.insert(name) {
                return refuse(Rejection::Duplicate);
            }
            if let Some((p, pm)) = prev
                && git_order(p, pm, name, mode) != std::cmp::Ordering::Less
            {
                return refuse(Rejection::BadTree);
            }
            prev = Some((name, mode));

            let special = special(name);
            if special.is_some() && !matches!(mode, Mode::Blob | Mode::Executable) {
                return refuse(Rejection::SpecialFile);
            }
            match mode {
                Mode::Blob | Mode::Executable | Mode::Link => {
                    self.blob(st, child, special == Some(Special::Gitmodules))?;
                }
                Mode::Tree => subtrees.push(child),
                // A submodule's commit lives in another repository.
                Mode::Gitlink => {}
            }
        }
        Ok(Frame {
            id,
            subtrees,
            next: 0,
            height: 0,
        })
    }

    fn blob(&self, st: &mut State, id: ObjectId, gitmodules: bool) -> Result<(), IngestError> {
        if !gitmodules && st.blobs.contains(&id) {
            return Ok(());
        }
        let header = if self.carried(id) {
            st.reached.insert(id);
            self.quarantine.find_header(id)
        } else {
            self.real.find_header(id)
        };
        let Ok(header) = header else {
            return refuse(Rejection::Missing);
        };
        if header.kind() != Kind::Blob {
            return refuse(Rejection::WrongKind);
        }
        if gitmodules && header.size() > self.limits.gitmodules_bytes {
            return refuse(Rejection::GitmodulesTooLarge);
        }
        st.blobs.insert(id);
        Ok(())
    }
}

/// A full decode of a commit.
fn decode_commit(data: &[u8]) -> Result<gix::objs::CommitRef<'_>, IngestError> {
    match gix::objs::CommitRef::from_bytes(data, gix::hash::Kind::Sha1) {
        Ok(c) => Ok(c),
        Err(_) => refuse(Rejection::BadCommit),
    }
}

/// How many `parent ` lines follow a commit's first line, without decoding
/// them. Never fewer than a full decode would collect (it stops at the
/// first line that is not a well-formed parent).
fn parent_lines(data: &[u8]) -> u64 {
    let Some(nl) = data.iter().position(|b| *b == b'\n') else {
        return 0;
    };
    let mut rest = &data[nl + 1..];
    let mut n = 0;
    while rest.starts_with(b"parent ") {
        n += 1;
        match rest.iter().position(|b| *b == b'\n') {
            Some(nl) => rest = &rest[nl + 1..],
            None => break,
        }
    }
    n
}

/// One raw tree entry: `<mode> SP <name> NUL <20-byte id>`.
/// One parsed tree entry and the bytes after it.
type Parsed<'d> = ((Mode, &'d [u8], ObjectId), &'d [u8]);

fn parse_entry(data: &[u8]) -> Result<Parsed<'_>, IngestError> {
    let Some(sp) = data.iter().position(|b| *b == b' ') else {
        return refuse(Rejection::BadTree);
    };
    let mode = match &data[..sp] {
        b"100644" => Mode::Blob,
        b"100755" => Mode::Executable,
        b"120000" => Mode::Link,
        b"40000" => Mode::Tree,
        b"160000" => Mode::Gitlink,
        _ => return refuse(Rejection::BadMode),
    };
    let rest = &data[sp + 1..];
    let Some(nul) = rest.iter().position(|b| *b == 0) else {
        return refuse(Rejection::BadTree);
    };
    let name = &rest[..nul];
    let rest = &rest[nul + 1..];
    if rest.len() < 20 {
        return refuse(Rejection::BadTree);
    }
    let id = ObjectId::try_from(&rest[..20]).expect("BUG: 20 bytes make a SHA-1 id");
    Ok(((mode, name, id), &rest[20..]))
}

/// What git's checkout refuses, with the HFS+ and NTFS protections on (as
/// `core.protectHFS` and `core.protectNTFS`), plus our own NUL and `/`, and
/// a name longer than [`limits::NAME_BYTES`](crate::limits::NAME_BYTES).
///
/// Windows device names and characters (`aux.c`, `a:b`) are legal in a tree
/// and harmless on the Unix systems coroh runs on, so gix's Windows checks
/// are off; the `.git` look-alikes they would also catch are caught by the
/// NTFS checks.
fn check_name(name: &[u8], mode: Mode) -> Result<(), IngestError> {
    use gix::validate::path::component;
    if name.is_empty() || name.len() > crate::limits::NAME_BYTES || name.contains(&b'/') || name.contains(&0) {
        return refuse(Rejection::BadName);
    }
    let opts = component::Options {
        protect_windows: false,
        protect_hfs: true,
        protect_ntfs: true,
    };
    let link = (mode == Mode::Link).then_some(component::Mode::Symlink);
    match gix::validate::path::component(name.as_bstr(), link, opts) {
        Ok(_) => Ok(()),
        Err(component::Error::SymlinkedGitModules) => refuse(Rejection::SpecialFile),
        Err(_) => refuse(Rejection::BadName),
    }
}

/// git's tree order: names compared as bytes, a tree's name as if it ended
/// in `/`.
fn git_order(a: &[u8], am: Mode, b: &[u8], bm: Mode) -> std::cmp::Ordering {
    let len = a.len().min(b.len());
    match a[..len].cmp(&b[..len]) {
        std::cmp::Ordering::Equal => {}
        o => return o,
    }
    let end = |name: &[u8], m: Mode| {
        name.get(len)
            .copied()
            .unwrap_or(if m == Mode::Tree { b'/' } else { 0 })
    };
    end(a, am).cmp(&end(b, bm))
}

/// Code points HFS+ ignores in names (as git's `is_hfs_dotgit` lists them).
const HFS_IGNORED: [&str; 16] = [
    "\u{200c}", "\u{200d}", "\u{200e}", "\u{200f}", "\u{202a}", "\u{202b}", "\u{202c}", "\u{202d}",
    "\u{202e}", "\u{206a}", "\u{206b}", "\u{206c}", "\u{206d}", "\u{206e}", "\u{206f}", "\u{feff}",
];

/// Whether `name` is, or on HFS+ or NTFS would become, one of the dot files
/// git reads from a tree. Errs toward yes.
fn special(name: &[u8]) -> Option<Special> {
    let mut n = name.to_vec();
    for ignored in HFS_IGNORED {
        n = n.replace(ignored.as_bytes(), b"");
    }
    // NTFS: an alternate data stream (`name:stream`) and trailing dots and
    // spaces all name the same file.
    if let Some(colon) = n.iter().position(|b| *b == b':') {
        n.truncate(colon);
    }
    while n.last().is_some_and(|b| matches!(b, b' ' | b'.')) {
        n.pop();
    }
    n.make_ascii_lowercase();

    const NAMES: [(Special, &[u8], &[u8]); 4] = [
        (Special::Gitmodules, b"gitmodules", b"gi7eba"),
        (Special::Gitattributes, b"gitattributes", b"gi7d29"),
        (Special::Gitignore, b"gitignore", b"gi250a"),
        (Special::Mailmap, b"mailmap", b"maba30"),
    ];
    for (kind, word, hashed) in NAMES {
        if n.first() == Some(&b'.') && &n[1..] == word {
            return Some(kind);
        }
        // NTFS 8.3 short names: the first six letters, or git's hashed
        // prefix, then `~` and a number.
        if short_name(&n, &word[..6]) || short_name(&n, hashed) {
            return Some(kind);
        }
    }
    None
}

fn short_name(n: &[u8], prefix: &[u8]) -> bool {
    n.len() > prefix.len() + 1
        && n.starts_with(prefix)
        && n[prefix.len()] == b'~'
        && n[prefix.len() + 1] != b'0'
        && n[prefix.len() + 1..].iter().all(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_names_and_look_alikes() {
        for name in [
            ".gitmodules",
            ".GITMODULES",
            ".gitmodules ",
            ".gitmodules.",
            ".gitmodules::$DATA",
            "\u{200c}.gitmodules",
            ".git\u{200d}modules",
            "gitmod~1",
            "GITMOD~4",
            "gi7eba~1",
        ] {
            assert_eq!(
                special(name.as_bytes()),
                Some(Special::Gitmodules),
                "{name:?}"
            );
        }
        assert_eq!(special(b".gitattributes"), Some(Special::Gitattributes));
        assert_eq!(special(b"GITATT~1"), Some(Special::Gitattributes));
        assert_eq!(special(b".gitignore"), Some(Special::Gitignore));
        assert_eq!(special(b"gi250a~2"), Some(Special::Gitignore));
        assert_eq!(special(b".mailmap"), Some(Special::Mailmap));
        assert_eq!(special(b"MAILMA~1"), Some(Special::Mailmap));
        for name in [
            "gitmodules",
            "x.gitmodules",
            "gitmod~0",
            "gitmod~",
            "README",
            ".github",
        ] {
            assert_eq!(special(name.as_bytes()), None, "{name:?}");
        }
    }

    #[test]
    fn names_checkout_would_refuse() {
        for name in [
            ".git",
            ".GIT",
            ".Git",
            "git~1",
            "GIT~1",
            ".git ",
            ".git.",
            ".git::$INDEX_ALLOCATION",
            "\u{200c}.git",
            ".g\u{200c}it",
            ".git\u{200d}",
            ".",
            "..",
            "",
            "a/b",
        ] {
            assert!(check_name(name.as_bytes(), Mode::Tree).is_err(), "{name:?}");
            assert!(check_name(name.as_bytes(), Mode::Blob).is_err(), "{name:?}");
        }
        assert!(check_name(b"a\0b", Mode::Blob).is_err());
        // Legal on Unix, refused only by gix's Windows checks.
        for name in [
            "aux.c",
            "con",
            "a:b",
            "what?",
            "a\\b",
            ".gitmodules",
            "gitmod~1",
        ] {
            assert!(check_name(name.as_bytes(), Mode::Blob).is_ok(), "{name:?}");
        }
        assert!(check_name(b".gitmodules", Mode::Link).is_err());
    }

    #[test]
    fn tree_order_is_gits() {
        use std::cmp::Ordering::*;
        assert_eq!(git_order(b"a", Mode::Blob, b"a.b", Mode::Blob), Less);
        assert_eq!(git_order(b"a.b", Mode::Blob, b"a", Mode::Tree), Less);
        assert_eq!(git_order(b"a", Mode::Tree, b"a0", Mode::Blob), Less);
        assert_eq!(git_order(b"a", Mode::Blob, b"a", Mode::Blob), Equal);
        assert_eq!(git_order(b"b", Mode::Blob, b"a", Mode::Blob), Greater);
    }
}
