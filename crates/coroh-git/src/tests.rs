//! Repositories are made with gix in temp folders. Where the git binary is
//! on PATH it cross-checks the results; without it those checks are
//! skipped and everything else still runs.

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use gix::bstr::{BStr, BString, ByteSlice};
use gix::object::tree::EntryKind;
use gix::refs::transaction::PreviousValue;

use crate::open::{Scope, open_scoped};
use crate::read::{self, Expect, Read};
use crate::testing::rand_id;
use crate::*;

// ---- fixtures -----------------------------------------------------------

pub(crate) struct Fx {
    _tmp: tempfile::TempDir,
    /// Canonical temp folder holding `repo` and anything else a test makes.
    pub(crate) base: PathBuf,
    pub(crate) root: PathBuf,
}

pub(crate) fn fixture() -> Fx {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let root = base.join("repo");
    std::fs::create_dir(&root).unwrap();
    gix::init(&root).unwrap();
    Fx {
        _tmp: tmp,
        base,
        root,
    }
}

pub(crate) fn raw(root: &Path) -> gix::Repository {
    let opts = gix::open::Options::isolated()
        .config_overrides(["user.name=t", "user.email=t@example.invalid"]);
    gix::open_opts(root, opts).unwrap()
}

pub(crate) fn op(root: &Path) -> Repo {
    open_scoped(root, None, Scope::Isolated).unwrap()
}

pub(crate) fn write(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let p = root.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

pub(crate) fn chmod(root: &Path, path: &str, mode: u32) {
    std::fs::set_permissions(root.join(path), std::fs::Permissions::from_mode(mode)).unwrap();
}

pub(crate) fn symlink(root: &Path, path: &str, target: &str) {
    let p = root.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, p).unwrap();
}

pub(crate) fn sig() -> gix::actor::Signature {
    gix::actor::Signature {
        name: "t".into(),
        email: "t@example.invalid".into(),
        time: gix::date::Time::new(1_700_000_000, 0),
    }
}

/// Commit `paths` as they are on disk (a missing path is removed) on top of
/// HEAD, move the branch, and write an index of the new tree with fresh
/// stat data, as `git commit -a` would leave it.
pub(crate) fn commit(root: &Path, paths: &[&str]) -> ObjectId {
    let repo = raw(root);
    let head = repo.head_id().ok().map(|i| i.detach());
    let base = match head {
        Some(h) => repo.find_commit(h).unwrap().tree_id().unwrap().detach(),
        None => ObjectId::empty_tree(gix::hash::Kind::Sha1),
    };
    let mut ed = repo.edit_tree(base).unwrap();
    for p in paths {
        let full = root.join(p);
        match std::fs::symlink_metadata(&full) {
            Err(_) => {
                ed.remove(*p).unwrap();
            }
            Ok(md) if md.file_type().is_symlink() => {
                let t = std::fs::read_link(&full).unwrap();
                let id = repo
                    .write_blob(t.as_os_str().as_encoded_bytes())
                    .unwrap()
                    .detach();
                ed.upsert(*p, EntryKind::Link, id).unwrap();
            }
            Ok(md) => {
                let id = repo
                    .write_blob(std::fs::read(&full).unwrap())
                    .unwrap()
                    .detach();
                let kind = if md.permissions().mode() & 0o100 != 0 {
                    EntryKind::BlobExecutable
                } else {
                    EntryKind::Blob
                };
                ed.upsert(*p, kind, id).unwrap();
            }
        }
    }
    let tree = ed.write().unwrap().detach();
    let c = gix::objs::Commit {
        tree,
        parents: head.into_iter().collect(),
        author: sig(),
        committer: sig(),
        encoding: None,
        message: "fixture\n".into(),
        extra_headers: vec![],
    };
    let id = repo.write_object(&c).unwrap().detach();
    let branch = repo.head_name().unwrap().expect("HEAD on a branch");
    repo.reference(branch, id, PreviousValue::Any, "fixture")
        .unwrap();
    write_index(root, tree);
    id
}

pub(crate) fn write_index(root: &Path, tree: ObjectId) {
    let repo = raw(root);
    let mut index = repo.index_from_tree(&tree).unwrap();
    for (e, path) in index.entries_mut_with_paths() {
        let md = gix::index::fs::Metadata::from_path_no_follow(&root.join(path.to_path().unwrap()))
            .unwrap();
        e.stat = gix::index::entry::Stat::from_fs(&md).unwrap();
    }
    index.write(Default::default()).unwrap();
}

pub(crate) fn head_tree(root: &Path) -> ObjectId {
    let repo = raw(root);
    let head = repo.head_id().unwrap().detach();
    repo.find_commit(head).unwrap().tree_id().unwrap().detach()
}

/// path -> (kind, blob id) of every blob or link in `tree`, recursively.
pub(crate) fn flatten(root: &Path, tree: ObjectId) -> BTreeMap<BString, (EntryKind, ObjectId)> {
    let repo = raw(root);
    let mut out = BTreeMap::new();
    let mut stack = vec![(BString::default(), tree)];
    while let Some((prefix, id)) = stack.pop() {
        let t = repo.find_tree(id).unwrap();
        for e in t.iter() {
            let e = e.unwrap();
            let mut path = prefix.clone();
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(e.filename());
            let kind = e.mode().kind();
            if kind == EntryKind::Tree {
                stack.push((path, e.oid().to_owned()));
            } else {
                out.insert(path, (kind, e.oid().to_owned()));
            }
        }
    }
    out
}

pub(crate) fn blob(root: &Path, id: ObjectId) -> Vec<u8> {
    raw(root).find_object(id).unwrap().data.clone()
}

/// Every file under `dir` with its length, mtime and bytes: what "nothing
/// was written" is checked against.
pub(crate) fn files_state(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let md = std::fs::symlink_metadata(e.path()).unwrap();
            if md.is_dir() {
                stack.push(e.path());
            } else {
                let bytes = if md.is_file() {
                    std::fs::read(e.path()).unwrap()
                } else {
                    Vec::new()
                };
                out.insert(e.path(), (md.len(), md.modified().unwrap(), bytes));
            }
        }
    }
    out
}

pub(crate) fn all_refs(root: &Path) -> BTreeMap<String, String> {
    let repo = raw(root);
    let mut out = BTreeMap::new();
    for r in repo.references().unwrap().all().unwrap() {
        let mut r = r.unwrap();
        let name = r.name().as_bstr().to_string();
        let id = r.peel_to_id().unwrap().to_string();
        out.insert(name, id);
    }
    out
}

pub(crate) fn room() -> RoomId {
    RoomId::parse("0123456789abcdef").unwrap()
}

fn states(s: &Status) -> Vec<(State, String)> {
    s.entries
        .iter()
        .map(|e| (e.state, e.path.to_str_lossy().into_owned()))
        .collect()
}

// ---- the git binary, when present ---------------------------------------

pub(crate) fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Run git in `root` with no user or system configuration at all.
pub(crate) fn git(fx: &Fx, args: &[&str], envs: &[(&str, &Path)]) -> String {
    git_at(&fx.base, &fx.root, args, envs)
}

/// [`git`] in another folder, with its home under `base`.
pub(crate) fn git_at(base: &Path, root: &Path, args: &[&str], envs: &[(&str, &Path)]) -> String {
    let home = base.join("git-home");
    std::fs::create_dir_all(&home).unwrap();
    let mut cmd = Command::new("git");
    cmd.current_dir(root)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let o = cmd.output().unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}

// ---- ref names ----------------------------------------------------------

#[test]
fn ref_names_are_ours_only() {
    let r = room();
    let p = PeerId::parse("fedcba9876543210").unwrap();
    assert_eq!(refs::wip(&r).as_bstr(), "refs/coroh/0123456789abcdef/wip");
    assert_eq!(refs::host(&r).as_bstr(), "refs/coroh/0123456789abcdef/host");
    assert_eq!(
        refs::host_wip(&r).as_bstr(),
        "refs/coroh/0123456789abcdef/host-wip"
    );
    assert_eq!(
        refs::offer(&r, &p, 3).as_bstr(),
        "refs/coroh/0123456789abcdef/from/fedcba9876543210/3"
    );
    assert_eq!(
        refs::offer(&r, &p, u32::MAX).as_bstr(),
        "refs/coroh/0123456789abcdef/from/fedcba9876543210/4294967295"
    );
    assert_eq!(
        refs::guest_branch(&r).as_bstr(),
        "refs/heads/coroh/01234567"
    );
    for name in [
        refs::wip(&r),
        refs::host(&r),
        refs::host_wip(&r),
        refs::offer(&r, &p, 1),
    ] {
        assert!(name.as_bstr().starts_with(refs::PREFIX.as_bytes()));
    }

    for bad in [
        "",
        "0123456789abcde",
        "0123456789abcdef0",
        "0123456789ABCDEF",
        "0123456789abcdeg",
        "../../heads/main",
        "HEAD",
        "0123456789abcde/",
        "0123456789abcd\0f",
        " 123456789abcdef",
        "0123456789abcdé",
    ] {
        assert!(RoomId::parse(bad).is_none(), "{bad:?} accepted as a room");
        assert!(PeerId::parse(bad).is_none(), "{bad:?} accepted as a peer");
    }
}

// ---- open ---------------------------------------------------------------

#[test]
fn open_takes_exactly_the_given_folder() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    write(&fx.root, "plain/inner.txt", "x\n");
    commit(&fx.root, &["a.txt", "plain/inner.txt"]);

    let repo = op(&fx.root);
    assert_eq!(repo.work_tree(), fx.root);
    assert_eq!(repo.common_dir(), fx.root.join(".git"));
    assert!(repo.head().unwrap().is_some());

    // A plain folder inside the repository: never the outer repository.
    let e = open_scoped(&fx.root.join("plain"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e, Unavailable::NoRepo);
    // An untracked plain folder, too.
    std::fs::create_dir(fx.root.join("loose")).unwrap();
    let e = open_scoped(&fx.root.join("loose"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e, Unavailable::NoRepo);
    // The `.git` folder itself is not the top of a working copy.
    let e = open_scoped(&fx.root.join(".git"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e, Unavailable::NoRepo);
    // Not a folder at all.
    let e = open_scoped(&fx.root.join("a.txt"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e, Unavailable::NoRepo);
    let e = open_scoped(&fx.base.join("missing"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e, Unavailable::NoRepo);
    // A folder with no repository anywhere.
    std::fs::create_dir(fx.base.join("empty")).unwrap();
    let e = open_scoped(&fx.base.join("empty"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e, Unavailable::NoRepo);

    // A symlink to the top is the top (canonicalized).
    std::os::unix::fs::symlink(&fx.root, fx.base.join("link")).unwrap();
    assert_eq!(
        open_scoped(&fx.base.join("link"), None, Scope::Isolated)
            .unwrap()
            .work_tree(),
        fx.root
    );
}

#[test]
fn open_refuses_bare_sha256_shallow_and_partial() {
    let fx = fixture();
    let bare = fx.base.join("bare.git");
    gix::init_bare(&bare).unwrap();
    assert_eq!(
        open_scoped(&bare, None, Scope::Isolated).unwrap_err(),
        Unavailable::Bare
    );

    let s = fx.base.join("sha");
    std::fs::create_dir(&s).unwrap();
    gix::init(&s).unwrap();
    std::fs::write(
        s.join(".git/config"),
        "[core]\n\trepositoryformatversion = 1\n\tbare = false\n[extensions]\n\tobjectFormat = sha256\n",
    )
    .unwrap();
    assert_eq!(
        open_scoped(&s, None, Scope::Isolated).unwrap_err(),
        Unavailable::Sha256
    );

    write(&fx.root, "a.txt", "a\n");
    let head = commit(&fx.root, &["a.txt"]);
    assert!(open_scoped(&fx.root, None, Scope::Isolated).is_ok());

    // Shallow: a non-empty `shallow` file.
    let shallow = fx.root.join(".git/shallow");
    std::fs::write(&shallow, format!("{head}\n")).unwrap();
    assert_eq!(
        open_scoped(&fx.root, None, Scope::Isolated).unwrap_err(),
        Unavailable::Shallow
    );
    std::fs::remove_file(&shallow).unwrap();

    // Partial, each of the three ways it shows.
    let config = fx.root.join(".git/config");
    let original = std::fs::read_to_string(&config).unwrap();
    for extra in [
        "[extensions]\n\tpartialClone = origin\n",
        "[remote \"origin\"]\n\turl = /nowhere\n\tpromisor = true\n",
    ] {
        let text = if extra.contains("extensions") {
            format!(
                "{}{extra}",
                original.replace("repositoryformatversion = 0", "repositoryformatversion = 1")
            )
        } else {
            format!("{original}{extra}")
        };
        std::fs::write(&config, text).unwrap();
        assert_eq!(
            open_scoped(&fx.root, None, Scope::Isolated).unwrap_err(),
            Unavailable::Partial,
            "{extra}"
        );
        std::fs::write(&config, &original).unwrap();
    }
    // A promisor remote turned off is not partial.
    std::fs::write(
        &config,
        format!("{original}[remote \"origin\"]\n\turl = /nowhere\n\tpromisor = false\n"),
    )
    .unwrap();
    assert!(open_scoped(&fx.root, None, Scope::Isolated).is_ok());
    std::fs::write(&config, &original).unwrap();

    let pack = fx.root.join(".git/objects/pack");
    std::fs::create_dir_all(&pack).unwrap();
    std::fs::write(pack.join("pack-0000.promisor"), "").unwrap();
    assert_eq!(
        open_scoped(&fx.root, None, Scope::Isolated).unwrap_err(),
        Unavailable::Partial
    );
    std::fs::remove_file(pack.join("pack-0000.promisor")).unwrap();
    assert!(open_scoped(&fx.root, None, Scope::Isolated).is_ok());

    for (u, code) in [
        (Unavailable::NoRepo, "no_repo"),
        (Unavailable::Bare, "bare"),
        (Unavailable::Sha256, "sha256"),
        (Unavailable::Shallow, "shallow"),
        (Unavailable::Partial, "partial"),
    ] {
        assert_eq!(u.code(), code);
    }
}

#[test]
fn replace_refs_are_off() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    let first = commit(&fx.root, &["a.txt"]);
    let first_tree = head_tree(&fx.root);
    write(&fx.root, "a.txt", "b\n");
    let second = commit(&fx.root, &["a.txt"]);
    let second_tree = head_tree(&fx.root);
    let repo = raw(&fx.root);
    repo.reference(
        format!("refs/replace/{second}").as_str(),
        first,
        PreviousValue::MustNotExist,
        "t",
    )
    .unwrap();
    // gix's default honours the replacement...
    let replaced = raw(&fx.root)
        .find_commit(second)
        .unwrap()
        .tree_id()
        .unwrap()
        .detach();
    assert_eq!(replaced, first_tree);
    // ...ours does not, whatever the configuration says.
    let config = fx.root.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[core]\n\tuseReplaceRefs = true\n");
    std::fs::write(&config, text).unwrap();
    let ours = op(&fx.root)
        .local()
        .find_commit(second)
        .unwrap()
        .tree_id()
        .unwrap()
        .detach();
    assert_eq!(ours, second_tree);
    assert!(op(&fx.root).snapshot(&room()).unwrap().clean);
}

#[test]
fn work_tree_selects_only_a_linked_worktree_of_this_repository() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    let first = commit(&fx.root, &["a.txt"]);
    write(&fx.root, "a.txt", "a2\n");
    let second = commit(&fx.root, &["a.txt"]);

    // A branch at the first commit, checked out in a linked worktree.
    let repo = raw(&fx.root);
    repo.reference("refs/heads/side", first, PreviousValue::MustNotExist, "t")
        .unwrap();
    let linked = fx.base.join("linked");
    repo.add_worktree(
        &linked,
        gix::worktree::add::Head::Attached("refs/heads/side".try_into().unwrap()),
        gix::progress::Discard,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .map_err(|e| format!("{e:?}"))
    .unwrap();
    write(&linked, "b.txt", "only in the linked worktree\n");

    let r = open_scoped(&fx.root, Some(&linked), Scope::Isolated).unwrap();
    assert_eq!(r.work_tree(), linked);
    assert_eq!(r.common_dir(), fx.root.join(".git"));
    assert_eq!(r.head().unwrap(), Some(first));
    assert_eq!(r.branch().unwrap().unwrap(), "side");
    assert_eq!(
        states(&r.status().unwrap()),
        [(State::Untracked, "b.txt".to_owned())]
    );

    let main = op(&fx.root);
    assert_eq!(main.head().unwrap(), Some(second));
    assert!(main.status().unwrap().entries.is_empty());

    // Anything else is ignored: the main checkout is used.
    std::fs::create_dir(fx.base.join("elsewhere")).unwrap();
    let other = fx.fixture_repo("other");
    for wt in [
        fx.base.join("elsewhere"),
        fx.root.clone(),
        fx.root.join(".git"),
        fx.base.join("missing"),
        other,
    ] {
        let r = open_scoped(&fx.root, Some(&wt), Scope::Isolated).unwrap();
        assert_eq!(r.work_tree(), fx.root, "{}", wt.display());
        assert_eq!(r.head().unwrap(), Some(second));
    }
}

impl Fx {
    /// Another repository beside `repo`.
    fn fixture_repo(&self, name: &str) -> PathBuf {
        let p = self.base.join(name);
        std::fs::create_dir(&p).unwrap();
        gix::init(&p).unwrap();
        p
    }
}

// ---- status -------------------------------------------------------------

fn busy_fixture() -> Fx {
    let fx = fixture();
    write(&fx.root, ".gitignore", "ignored.txt\n*.log\n");
    write(&fx.root, "a.txt", "a\n");
    write(&fx.root, "gone.txt", "gone\n");
    write(&fx.root, "sub/b.txt", "b\n");
    write(&fx.root, "tool.sh", "#!/bin/sh\n");
    write(&fx.root, "kind.txt", "a file for now\n");
    symlink(&fx.root, "link", "a.txt");
    commit(
        &fx.root,
        &[
            ".gitignore",
            "a.txt",
            "gone.txt",
            "sub/b.txt",
            "tool.sh",
            "kind.txt",
            "link",
        ],
    );
    write(&fx.root, "a.txt", "a changed\n");
    std::fs::remove_file(fx.root.join("gone.txt")).unwrap();
    chmod(&fx.root, "tool.sh", 0o755);
    std::fs::remove_file(fx.root.join("kind.txt")).unwrap();
    symlink(&fx.root, "kind.txt", "sub/b.txt");
    std::fs::remove_file(fx.root.join("link")).unwrap();
    symlink(&fx.root, "link", "sub/b.txt");
    write(&fx.root, "new.txt", "new\n");
    write(&fx.root, "newdir/deep/c.txt", "c\n");
    symlink(&fx.root, "newlink", "../outside");
    write(&fx.root, "ignored.txt", "secret\n");
    write(&fx.root, "debug.log", "secret\n");
    // A nested repository is skipped.
    let nested = fx.root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    gix::init(&nested).unwrap();
    write(&nested, "inner.txt", "inner\n");
    fx
}

#[test]
fn status_lists_changes_and_untracked_files_relative_to_head() {
    let fx = busy_fixture();
    let s = op(&fx.root).status().unwrap();
    assert!(!s.truncated);
    assert_eq!(s.omitted, 0);
    assert_eq!(
        states(&s),
        [
            (State::Modified, "a.txt".to_owned()),
            (State::Deleted, "gone.txt".to_owned()),
            (State::TypeChange, "kind.txt".to_owned()),
            (State::Modified, "link".to_owned()),
            (State::Untracked, "new.txt".to_owned()),
            (State::Untracked, "newdir/deep/c.txt".to_owned()),
            (State::Untracked, "newlink".to_owned()),
            (State::Modified, "tool.sh".to_owned()),
        ]
    );

    if git_available() {
        let out = git(&fx, &["status", "--porcelain=v1", "-uall", "-z"], &[]);
        let mut paths: Vec<String> = out
            .split('\0')
            .filter(|l| !l.is_empty())
            .map(|l| l[3..].to_owned())
            // git lists the nested repository; it is skipped on purpose.
            .filter(|p| p != "nested/")
            .collect();
        paths.sort();
        let ours: Vec<String> = s.entries.iter().map(|e| e.path.to_string()).collect();
        assert_eq!(ours, paths, "git status --porcelain disagrees");
    }
}

#[test]
fn status_merges_staged_changes() {
    let fx = fixture();
    write(&fx.root, "keep.txt", "k\n");
    write(&fx.root, "unstaged.txt", "u\n");
    commit(&fx.root, &["keep.txt", "unstaged.txt"]);

    // Stage a new file and remove one from the index only, by editing the
    // index directly.
    write(&fx.root, "staged.txt", "s\n");
    let repo = raw(&fx.root);
    let id = repo.write_blob("s\n").unwrap().detach();
    let mut index = repo.open_index().unwrap();
    let md = gix::index::fs::Metadata::from_path_no_follow(&fx.root.join("staged.txt")).unwrap();
    index.dangerously_push_entry(
        gix::index::entry::Stat::from_fs(&md).unwrap(),
        id,
        gix::index::entry::Flags::empty(),
        gix::index::entry::Mode::FILE,
        "staged.txt".into(),
    );
    index.remove_entries(|_, path, _| path == "unstaged.txt");
    index.sort_entries();
    index.write(Default::default()).unwrap();

    let s = op(&fx.root).status().unwrap();
    assert_eq!(
        states(&s),
        [
            (State::Added, "staged.txt".to_owned()),
            // Removed from the index, still on disk, unchanged: git add -A
            // puts it back as it was, which reads as a (no-op) modification.
            (State::Modified, "unstaged.txt".to_owned()),
        ]
    );
}

#[test]
fn status_writes_nothing() {
    let fx = busy_fixture();
    // Zeroed stat data makes every entry look racy: a status that refreshes
    // the index would write it now.
    let repo = raw(&fx.root);
    let mut index = repo.open_index().unwrap();
    for e in index.entries_mut() {
        e.stat = Default::default();
    }
    index.write(Default::default()).unwrap();

    let git_dir = fx.root.join(".git");
    let before = files_state(&git_dir);
    let r = op(&fx.root);
    for _ in 0..3 {
        r.status().unwrap();
        r.uncommitted_refusal().unwrap();
        r.head().unwrap();
        r.branch().unwrap();
    }
    assert_eq!(files_state(&git_dir), before, "status changed .git");
}

#[test]
fn status_is_bounded() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    commit(&fx.root, &["a.txt"]);
    for i in 0..(limits::STATUS_ENTRIES + 5) {
        write(&fx.root, &format!("many/{i:05}.txt"), "x");
    }
    let s = op(&fx.root).status().unwrap();
    assert!(s.truncated);
    assert_eq!(s.entries.len(), limits::STATUS_ENTRIES);
    assert_eq!(s.entries[0].path, "many/00000.txt");

    // The byte bound, with long names.
    let entries: Vec<Entry> = (0..200)
        .map(|i| Entry {
            state: State::Untracked,
            path: format!("{i:04}{}", "x".repeat(2000)).into(),
        })
        .collect();
    let s = status::bound(entries);
    assert!(s.truncated);
    let bytes: usize = s.entries.iter().map(|e| e.path.len() + 1).sum();
    assert!(bytes <= limits::STATUS_BYTES);
    assert_eq!(s.entries.len(), limits::STATUS_BYTES / 2005);

    // Paths over the path bound are counted, not listed.
    let s = status::bound(vec![
        Entry {
            state: State::Untracked,
            path: "y".repeat(limits::PATH_BYTES + 1).into(),
        },
        Entry {
            state: State::Untracked,
            path: "short".into(),
        },
    ]);
    assert_eq!(s.omitted, 1);
    assert_eq!(states(&s), [(State::Untracked, "short".to_owned())]);
    assert!(!s.truncated);
}

// ---- refusals -----------------------------------------------------------

#[test]
fn filters_sparse_and_unmerged_each_refuse_the_uncommitted_level() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    write(&fx.root, "b.bin", "b\n");
    commit(&fx.root, &["a.txt", "b.bin"]);
    let r = op(&fx.root);
    assert_eq!(r.uncommitted_refusal().unwrap(), None);

    // core.autocrlf
    let config = fx.root.join(".git/config");
    let original = std::fs::read_to_string(&config).unwrap();
    for (value, refused) in [("true", true), ("input", true), ("false", false)] {
        std::fs::write(&config, format!("{original}[core]\n\tautocrlf = {value}\n")).unwrap();
        let r = op(&fx.root);
        let want = refused.then_some(Refusal::Filters);
        assert_eq!(r.uncommitted_refusal().unwrap(), want, "autocrlf={value}");
        match r.status() {
            Err(Error::Refused(Refusal::Filters)) => assert!(refused),
            Ok(_) => assert!(!refused),
            Err(e) => panic!("{e}"),
        }
    }
    std::fs::write(&config, &original).unwrap();

    // Attributes on tracked files, from a tracked .gitattributes.
    for (line, refused) in [
        ("*.txt text\n", true),
        ("*.txt text=auto\n", true),
        ("*.txt eol=lf\n", true),
        ("*.bin filter=lfs diff=lfs merge=lfs -text\n", true),
        ("*.txt ident\n", true),
        ("*.txt working-tree-encoding=UTF-16\n", true),
        ("*.txt crlf\n", true),
        ("*.bin -text\n", false),
        ("*.bin binary\n", false),
        ("*.txt diff\n", false),
        ("*.nothing text\n", false),
    ] {
        write(&fx.root, ".gitattributes", line);
        commit(&fx.root, &[".gitattributes"]);
        let want = refused.then_some(Refusal::Filters);
        assert_eq!(op(&fx.root).uncommitted_refusal().unwrap(), want, "{line}");
    }
    std::fs::remove_file(fx.root.join(".gitattributes")).unwrap();
    commit(&fx.root, &[".gitattributes"]);
    assert_eq!(op(&fx.root).uncommitted_refusal().unwrap(), None);

    // An attribute that only matches an untracked file: the index check
    // passes, status and snapshot refuse.
    std::fs::create_dir_all(fx.root.join(".git/info")).unwrap();
    std::fs::write(fx.root.join(".git/info/attributes"), "*.psd filter=lfs\n").unwrap();
    assert_eq!(op(&fx.root).uncommitted_refusal().unwrap(), None);
    assert!(op(&fx.root).status().is_ok());
    write(&fx.root, "art.psd", "pixels");
    assert!(matches!(
        op(&fx.root).status(),
        Err(Error::Refused(Refusal::Filters))
    ));
    assert!(matches!(
        op(&fx.root).snapshot(&room()),
        Err(Error::Refused(Refusal::Filters))
    ));
    std::fs::remove_file(fx.root.join("art.psd")).unwrap();
    std::fs::remove_file(fx.root.join(".git/info/attributes")).unwrap();

    // Unmerged entries (stages 1 to 3 for one path).
    let index_path = fx.root.join(".git/index");
    let clean_index = std::fs::read(&index_path).unwrap();
    let repo = raw(&fx.root);
    let id = repo.write_blob("conflict\n").unwrap().detach();
    let mut index = repo.open_index().unwrap();
    index.remove_entries(|_, path, _| path == "a.txt");
    for stage in [
        gix::index::entry::Stage::Base,
        gix::index::entry::Stage::Ours,
        gix::index::entry::Stage::Theirs,
    ] {
        index.dangerously_push_entry(
            Default::default(),
            id,
            gix::index::entry::Flags::from_stage(stage),
            gix::index::entry::Mode::FILE,
            "a.txt".into(),
        );
    }
    index.sort_entries();
    index.write(Default::default()).unwrap();
    let r = op(&fx.root);
    assert_eq!(r.uncommitted_refusal().unwrap(), Some(Refusal::Unmerged));
    assert!(matches!(r.status(), Err(Error::Refused(Refusal::Unmerged))));
    assert!(matches!(
        r.snapshot(&room()),
        Err(Error::Refused(Refusal::Unmerged))
    ));
    // It clears by itself: the same open repository answers again.
    std::fs::write(&index_path, &clean_index).unwrap();
    assert_eq!(r.uncommitted_refusal().unwrap(), None);

    // A sparse index: the same index with the `sdir` extension.
    let mut bytes = clean_index.clone();
    bytes.truncate(bytes.len() - 20);
    bytes.extend_from_slice(b"sdir");
    bytes.extend_from_slice(&0u32.to_be_bytes());
    let mut h = gix::hash::hasher(gix::hash::Kind::Sha1);
    h.update(&bytes);
    bytes.extend_from_slice(h.try_finalize().unwrap().as_bytes());
    std::fs::write(&index_path, &bytes).unwrap();
    assert_eq!(r.uncommitted_refusal().unwrap(), Some(Refusal::Sparse));
    assert!(matches!(r.status(), Err(Error::Refused(Refusal::Sparse))));
    std::fs::write(&index_path, &clean_index).unwrap();
    assert_eq!(r.uncommitted_refusal().unwrap(), None);

    for (rf, code) in [
        (Refusal::Filters, "filters"),
        (Refusal::Sparse, "sparse"),
        (Refusal::Unmerged, "unmerged"),
    ] {
        assert_eq!(rf.code(), code);
    }
}

// ---- reading working-tree files -----------------------------------------

#[test]
fn reads_never_follow_links() {
    let fx = fixture();
    let secret = fx.base.join("secret");
    std::fs::create_dir(&secret).unwrap();
    std::fs::write(secret.join("f.txt"), "SECRET").unwrap();
    write(&fx.root, "dir/f.txt", "mine");
    write(&fx.root, "plain.txt", "plain");
    chmod(&fx.root, "plain.txt", 0o755);
    symlink(&fx.root, "ln", "../secret/f.txt");
    std::os::unix::fs::symlink(&secret, fx.root.join("dirlink")).unwrap();

    let rd = |p: &str, e: Expect| read::read(&fx.root, BStr::new(p), e, 1 << 20).unwrap();
    assert_eq!(
        rd("plain.txt", Expect::File),
        Read::File {
            bytes: b"plain".to_vec(),
            executable: true
        }
    );
    assert_eq!(
        rd("dir/f.txt", Expect::File),
        Read::File {
            bytes: b"mine".to_vec(),
            executable: false
        }
    );
    assert_eq!(
        rd("ln", Expect::Link),
        Read::Link(b"../secret/f.txt".to_vec())
    );
    // A link where a file was expected, at the end or above it.
    assert_eq!(rd("ln", Expect::File), Read::Changed);
    assert_eq!(rd("dirlink/f.txt", Expect::File), Read::Changed);
    assert_eq!(rd("dirlink", Expect::File), Read::Changed);
    // A file or a folder where a link was expected.
    assert_eq!(rd("plain.txt", Expect::Link), Read::Changed);
    assert_eq!(rd("dir", Expect::Link), Read::Changed);
    assert_eq!(rd("dir", Expect::File), Read::Changed);
    assert_eq!(rd("missing", Expect::File), Read::Changed);
    assert_eq!(rd("plain.txt/x", Expect::File), Read::Changed);
    // Paths git never gives.
    for p in [
        "../secret/f.txt",
        "./plain.txt",
        "dir//f.txt",
        "/etc/hosts",
        "",
    ] {
        assert_eq!(rd(p, Expect::File), Read::Changed, "{p:?}");
    }
    // Caps.
    assert_eq!(
        read::read(&fx.root, BStr::new("plain.txt"), Expect::File, 3).unwrap(),
        Read::TooLarge { size: 5 }
    );
    assert_eq!(
        read::read(&fx.root, BStr::new("ln"), Expect::Link, 3).unwrap(),
        Read::TooLarge { size: 15 }
    );
    // A FIFO does not hang the read.
    let fifo = Command::new("mkfifo").arg(fx.root.join("fifo")).status();
    if fifo.is_ok_and(|s| s.success()) {
        assert_eq!(rd("fifo", Expect::File), Read::Changed);
    }
}

#[test]
fn a_file_swapped_for_a_link_between_walk_and_read_is_left_out() {
    let fx = fixture();
    write(&fx.root, "tracked.txt", "v1\n");
    commit(&fx.root, &["tracked.txt"]);
    let secret = fx.base.join("secret.txt");
    std::fs::write(&secret, "THE SECRET BYTES").unwrap();
    let secret_dir = fx.base.join("secretdir");
    std::fs::create_dir(&secret_dir).unwrap();
    std::fs::write(secret_dir.join("n.txt"), "THE SECRET BYTES").unwrap();

    write(&fx.root, "tracked.txt", "v2\n");
    write(&fx.root, "new.txt", "new\n");
    write(&fx.root, "d/n.txt", "nested new\n");

    let r = op(&fx.root);
    let walk = status::walk(&r, None).unwrap();
    // Swap all three after the walk.
    for p in ["tracked.txt", "new.txt"] {
        std::fs::remove_file(fx.root.join(p)).unwrap();
        std::os::unix::fs::symlink(&secret, fx.root.join(p)).unwrap();
    }
    std::fs::remove_dir_all(fx.root.join("d")).unwrap();
    std::os::unix::fs::symlink(&secret_dir, fx.root.join("d")).unwrap();

    let snap = r.snapshot_from(&room(), walk, NewFiles::default(), None).unwrap();
    let left: Vec<(String, LeftOutReason)> = snap
        .left_out
        .iter()
        .map(|l| (l.path.to_string(), l.reason))
        .collect();
    assert_eq!(
        left,
        [
            ("d/n.txt".to_owned(), LeftOutReason::ChangedWhileReading),
            ("new.txt".to_owned(), LeftOutReason::ChangedWhileReading),
            ("tracked.txt".to_owned(), LeftOutReason::ChangedWhileReading),
        ]
    );
    let tree = flatten(&fx.root, snap.tree);
    // The tracked file keeps its committed version; the new ones are absent.
    assert_eq!(tree.keys().collect::<Vec<_>>(), ["tracked.txt"]);
    let secret_path = secret.as_os_str().as_encoded_bytes();
    for (kind, id) in tree.values() {
        let b = blob(&fx.root, *id);
        assert_eq!(*kind, EntryKind::Blob);
        assert_eq!(b, b"v1\n");
        assert!(!b.contains_str("SECRET") && !b.contains_str(secret_path));
    }
}

// ---- snapshot -----------------------------------------------------------

#[test]
fn snapshot_matches_git_add_all_and_moves_nothing() {
    let fx = busy_fixture();
    let index_path = fx.root.join(".git/index");
    let index_before = std::fs::read(&index_path).unwrap();
    let head_before = std::fs::read(fx.root.join(".git/HEAD")).unwrap();
    let refs_before = all_refs(&fx.root);

    let r = op(&fx.root);
    let snap = r.snapshot(&room()).unwrap();
    assert!(!snap.clean);
    assert!(!snap.reused);
    assert!(snap.left_out.is_empty(), "{:?}", snap.left_out);
    assert_eq!(Some(snap.head), r.head().unwrap());

    // Nothing moved: HEAD, the index bytes, every ref.
    assert_eq!(std::fs::read(&index_path).unwrap(), index_before);
    assert_eq!(
        std::fs::read(fx.root.join(".git/HEAD")).unwrap(),
        head_before
    );
    assert_eq!(all_refs(&fx.root), refs_before);

    let repo = raw(&fx.root);
    let c = repo.find_commit(snap.commit).unwrap();
    assert_eq!(
        c.parent_ids().map(|p| p.detach()).collect::<Vec<_>>(),
        [snap.head]
    );
    assert_eq!(c.tree_id().unwrap(), snap.tree);
    let author = c.author().unwrap();
    assert_eq!(author.name, "coroh");
    assert_eq!(author.email, "coroh@coroh.invalid");

    let tree = flatten(&fx.root, snap.tree);
    let paths: Vec<String> = tree.keys().map(|p| p.to_string()).collect();
    assert_eq!(
        paths,
        [
            ".gitignore",
            "a.txt",
            "kind.txt",
            "link",
            "new.txt",
            "newdir/deep/c.txt",
            "newlink",
            "sub/b.txt",
            "tool.sh",
        ]
    );
    // Ignored files and the nested repository are not in it.
    assert!(
        !paths
            .iter()
            .any(|p| p.contains("ignored") || p.ends_with(".log"))
    );
    assert!(!paths.iter().any(|p| p.starts_with("nested")));
    // Links stay links (their target bytes), the exec bit is kept.
    let (k, id) = tree[BStr::new("newlink")];
    assert_eq!(k, EntryKind::Link);
    assert_eq!(blob(&fx.root, id), b"../outside");
    let (k, id) = tree[BStr::new("kind.txt")];
    assert_eq!(k, EntryKind::Link);
    assert_eq!(blob(&fx.root, id), b"sub/b.txt");
    assert_eq!(tree[BStr::new("tool.sh")].0, EntryKind::BlobExecutable);
    assert_eq!(blob(&fx.root, tree[BStr::new("a.txt")].1), b"a changed\n");

    if git_available() {
        // git add -A would refuse (or embed) the nested repository, which
        // the snapshot skips on purpose.
        std::fs::remove_dir_all(fx.root.join("nested")).unwrap();
        let tmp_index = fx.base.join("tmp-index");
        std::fs::copy(&index_path, &tmp_index).unwrap();
        let env = [("GIT_INDEX_FILE", tmp_index.as_path())];
        git(&fx, &["add", "-A"], &env);
        let git_tree = git(&fx, &["write-tree"], &env);
        assert_eq!(git_tree.trim(), snap.tree.to_string());
        git(&fx, &["fsck", "--strict", "--no-progress"], &[]);
        // Git's own index was not touched by any of this either.
        assert_eq!(std::fs::read(&index_path).unwrap(), index_before);
    }
}

#[test]
fn snapshot_reuses_the_commit_when_nothing_changed() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    commit(&fx.root, &["a.txt"]);
    let lock = fx.base.join("daemon.lock");

    let r = op(&fx.root);
    let clean = r.snapshot(&room()).unwrap();
    assert!(clean.clean);
    assert_eq!(clean.tree, head_tree(&fx.root));

    write(&fx.root, "a.txt", "a changed\n");
    let first = r.snapshot(&room()).unwrap();
    assert!(!first.clean && !first.reused);
    r.set_wip(&room(), &lock, first.commit).unwrap();
    assert_eq!(r.wip(&room()).unwrap(), Some(first.commit));

    let again = r.snapshot(&room()).unwrap();
    assert!(again.reused);
    assert_eq!(again.commit, first.commit);

    // A changed tree is a new commit, and the ref moves compare-and-set.
    write(&fx.root, "a.txt", "changed again\n");
    let second = r.snapshot(&room()).unwrap();
    assert!(!second.reused);
    assert_ne!(second.commit, first.commit);
    r.set_wip(&room(), &lock, second.commit).unwrap();
    assert_eq!(r.wip(&room()).unwrap(), Some(second.commit));

    // A new HEAD with the same tree is a new commit too (its parent moved).
    commit(&fx.root, &["a.txt"]);
    write(&fx.root, "a.txt", "changed once more\n");
    let third = r.snapshot(&room()).unwrap();
    assert_eq!(third.head, r.head().unwrap().unwrap());
    assert!(!third.reused);

    // Each room has its own ref.
    let other = RoomId::parse("ffffffffffffffff").unwrap();
    assert_eq!(r.wip(&other).unwrap(), None);
    assert!(!r.snapshot(&other).unwrap().reused);

    // No HEAD, no snapshot.
    let empty = fx.fixture_repo("empty");
    write(&empty, "x", "x");
    assert!(matches!(op(&empty).snapshot(&room()), Err(Error::NoHead)));
}

#[test]
fn snapshot_leaves_out_large_new_files_and_reports_them() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    commit(&fx.root, &["a.txt"]);
    let mib = 1024 * 1024;
    // One new file over the per-file cap.
    write(&fx.root, "huge.bin", vec![b'h'; 8 * mib + 1]);
    // Nine new files of 7.5 MiB: only eight fit the 64 MiB total.
    for i in 0..9 {
        write(
            &fx.root,
            &format!("big/{i}.bin"),
            vec![b'0' + i as u8; 7 * mib + mib / 2],
        );
    }
    // An empty new file is carried.
    write(&fx.root, "edge.bin", "");

    let snap = op(&fx.root).snapshot(&room()).unwrap();
    let left: Vec<(String, LeftOutReason)> = snap
        .left_out
        .iter()
        .map(|l| (l.path.to_string(), l.reason))
        .collect();
    assert_eq!(
        left,
        [
            (
                "big/8.bin".to_owned(),
                LeftOutReason::OverWarningTotal {
                    size: (7 * mib + mib / 2) as u64,
                    threshold: 64 * mib as u64,
                }
            ),
            (
                "huge.bin".to_owned(),
                LeftOutReason::OverWarning {
                    size: 8 * mib as u64 + 1,
                    threshold: 8 * mib as u64,
                }
            ),
        ],
        "big/8.bin is the one over: the walk order is sorted"
    );
    let tree = flatten(&fx.root, snap.tree);
    assert!(!tree.contains_key(BStr::new("huge.bin")));
    assert!(!tree.contains_key(BStr::new("big/8.bin")));
    for i in 0..8 {
        assert!(tree.contains_key(format!("big/{i}.bin").as_bytes().as_bstr()));
    }
    assert!(tree.contains_key(BStr::new("edge.bin")));
}

/// The person sharing can take larger new files into a snapshot; the bound
/// on reading one file stays, and what is over it is listed.
#[test]
fn a_raised_warning_takes_larger_new_files_up_to_the_read_bound() {
    let fx = fixture();
    let mib = 1024 * 1024u64;
    let sparse = |name: &str, size: u64| {
        write(&fx.root, name, "");
        std::fs::File::options().write(true).open(fx.root.join(name)).unwrap().set_len(size).unwrap();
    };
    write(&fx.root, "tracked.bin", "small\n");
    commit(&fx.root, &["tracked.bin"]);
    sparse("nine.bin", 9 * mib);
    sparse("seventy.bin", 70 * mib);
    sparse("tracked.bin", 65 * mib);
    let r = op(&fx.root);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let left = |new_files| {
        let snap = r.snapshot_interruptible(&room(), new_files, &stop).unwrap();
        let has = flatten(&fx.root, snap.tree).contains_key(BStr::new("nine.bin"));
        (has, snap.left_out.iter().map(|l| (l.path.to_string(), l.reason)).collect::<Vec<_>>())
    };
    let hard = [
        ("seventy.bin".to_owned(), LeftOutReason::TooLarge { size: 70 * mib }),
        ("tracked.bin".to_owned(), LeftOutReason::TooLarge { size: 65 * mib }),
    ];
    let nine = ("nine.bin".to_owned(), LeftOutReason::OverWarning { size: 9 * mib, threshold: 8 * mib });
    let (has, got) = left(NewFiles::default());
    assert!(!has);
    assert_eq!(got, [&[nine][..], &hard].concat());
    assert_eq!(left(NewFiles { one: 16 * mib, total: Some(64 * mib) }), (true, hard.to_vec()));
    assert_eq!(left(NewFiles { one: u64::MAX, total: None }), (true, hard.to_vec()));
}

// ---- ledger and sweep ---------------------------------------------------

#[test]
fn sweep_deletes_only_ledgered_refs_of_dead_daemons() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    let head = commit(&fx.root, &["a.txt"]);
    let r = op(&fx.root);
    let repo = raw(&fx.root);
    let set = |name: &str| {
        repo.reference(name, head, PreviousValue::Any, "t").unwrap();
    };

    let dead_host = RoomId::parse("1111111111111111").unwrap();
    let live_host = RoomId::parse("2222222222222222").unwrap();
    let dead_guest = RoomId::parse("3333333333333333").unwrap();
    let unledgered = RoomId::parse("4444444444444444").unwrap();

    let missing_lock = fx.base.join("gone.lock");
    let stale_lock = fx.base.join("stale.lock");
    std::fs::write(&stale_lock, "123").unwrap();
    let live_lock = fx.base.join("live.lock");
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&live_lock)
        .unwrap();
    held.try_lock().unwrap();

    r.set_wip(&dead_host, &missing_lock, head).unwrap();
    r.set_wip(&live_host, &live_lock, head).unwrap();
    r.record_room(&dead_guest, Role::Guest, &stale_lock)
        .unwrap();
    set(refs::host_wip(&dead_guest).as_bstr().to_str().unwrap());
    // Refs the sweep must not touch.
    set(refs::wip(&unledgered).as_bstr().to_str().unwrap());
    set("refs/coroh/x/wip");
    set(refs::host(&dead_host).as_bstr().to_str().unwrap());
    set(refs::host(&dead_guest).as_bstr().to_str().unwrap());
    set(refs::wip(&dead_guest).as_bstr().to_str().unwrap());
    set("refs/heads/keep");
    // Ledger files that are not well-formed are left alone.
    let rooms = fx.root.join(".git/coroh/rooms");
    std::fs::write(rooms.join("not-a-room"), "role=host\nlock=/nonexistent\n").unwrap();
    let odd = RoomId::parse("5555555555555555").unwrap();
    std::fs::write(
        rooms.join(format!("{odd}.host")),
        "role=admin\nlock=/nonexistent\n",
    )
    .unwrap();
    set(refs::wip(&odd).as_bstr().to_str().unwrap());
    // A name with no role, and a role inside that is not the name's.
    std::fs::write(rooms.join(odd.as_str()), "role=host\nlock=/nonexistent\n").unwrap();
    std::fs::write(
        rooms.join(format!("{odd}.guest")),
        "role=host\nlock=/nonexistent\n",
    )
    .unwrap();
    set(refs::host_wip(&odd).as_bstr().to_str().unwrap());

    // Quarantine folders: one old, one fresh.
    let incoming = r.incoming_dir();
    std::fs::create_dir_all(incoming.join("old/objects")).unwrap();
    std::fs::write(incoming.join("old/objects/x"), "x").unwrap();
    std::fs::create_dir_all(incoming.join("fresh")).unwrap();
    let hours_ago = SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
    std::fs::File::open(incoming.join("old"))
        .unwrap()
        .set_modified(hours_ago)
        .unwrap();

    let before = all_refs(&fx.root);
    let sweep = r.sweep().unwrap();
    let mut deleted: Vec<String> = sweep.refs.iter().map(|n| n.as_bstr().to_string()).collect();
    deleted.sort();
    assert_eq!(
        deleted,
        [
            refs::wip(&dead_host).as_bstr().to_string(),
            refs::host_wip(&dead_guest).as_bstr().to_string(),
        ]
    );
    let mut swept_rooms = sweep.rooms.clone();
    swept_rooms.sort();
    assert_eq!(swept_rooms, [dead_host.clone(), dead_guest.clone()]);
    assert_eq!(sweep.incoming, 1);
    assert!(!incoming.join("old").exists());
    assert!(incoming.join("fresh").exists());

    let mut expected = before.clone();
    for d in &deleted {
        expected.remove(d);
    }
    assert_eq!(all_refs(&fx.root), expected);
    assert!(!r.ledger_entry(&dead_host, Role::Host).exists());
    assert!(!r.ledger_entry(&dead_guest, Role::Guest).exists());
    assert!(r.ledger_entry(&live_host, Role::Host).exists());
    assert!(rooms.join("not-a-room").exists());
    assert!(rooms.join(odd.as_str()).exists());
    assert!(r.ledger_entry(&odd, Role::Host).exists());
    assert!(r.ledger_entry(&odd, Role::Guest).exists());

    // Nothing more to do on a second pass while the lock is held.
    assert_eq!(r.sweep().unwrap(), Sweep::default());
    // Once the live daemon is gone, its ref goes too.
    drop(held);
    // Other tests in this process spawn git: a child forked before its exec
    // briefly holds a copy of every descriptor, and so the flock. Wait that
    // out rather than read it as a live daemon.
    let mut swept = Vec::new();
    for _ in 0..100 {
        swept = r.sweep().unwrap().refs;
        if !swept.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(swept, [refs::wip(&live_host)]);
}

#[test]
fn delete_wip_removes_the_ref_and_the_ledger_entry() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    let head = commit(&fx.root, &["a.txt"]);
    let r = op(&fx.root);
    let lock = fx.base.join("d.lock");
    r.set_wip(&room(), &lock, head).unwrap();
    let entry = r.ledger_entry(&room(), Role::Host);
    assert_eq!(
        entry,
        fx.root
            .join(".git/coroh/rooms")
            .join(format!("{}.host", room()))
    );
    let body = std::fs::read_to_string(&entry).unwrap();
    assert!(body.starts_with("role=host\nlock="));
    assert!(body.contains(&format!("lock={}\n", lock.display())));
    // Setting the same commit again is a no-op.
    r.set_wip(&room(), &lock, head).unwrap();

    r.delete_wip(&room()).unwrap();
    assert_eq!(r.wip(&room()).unwrap(), None);
    assert!(!entry.exists());
    // Deleting what is not there is fine.
    r.delete_wip(&room()).unwrap();
    assert_eq!(all_refs(&fx.root).len(), 1);
}

/// A lock file held as a live daemon holds its own.
fn held_lock(path: &Path) -> std::fs::File {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    f.try_lock().unwrap();
    f
}

/// Sweep until it deletes something: a child that other tests fork holds a
/// copy of a just-released flock until it execs.
fn sweep_until_some(r: &Repo) -> Vec<String> {
    for _ in 0..100 {
        let swept = r.sweep().unwrap().refs;
        if !swept.is_empty() {
            return swept.iter().map(|n| n.as_bstr().to_string()).collect();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Vec::new()
}

#[test]
fn host_and_guest_of_one_room_in_one_repository_keep_their_own_entries() {
    // One person hosting from one worktree and joining from another of the
    // same repository: both daemons share the git common dir and the room.
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    let head = commit(&fx.root, &["a.txt"]);
    let r = op(&fx.root);
    let repo = raw(&fx.root);
    let host_wip = refs::host_wip(&room()).as_bstr().to_string();
    let wip = refs::wip(&room()).as_bstr().to_string();

    // The host snapshots, then the guest fetches a snapshot too.
    let host = held_lock(&fx.base.join("host.lock"));
    let _guest = held_lock(&fx.base.join("guest.lock"));
    r.set_wip(&room(), &fx.base.join("host.lock"), head)
        .unwrap();
    r.record_room(&room(), Role::Guest, &fx.base.join("guest.lock"))
        .unwrap();
    repo.reference(host_wip.as_str(), head, PreviousValue::Any, "t")
        .unwrap();
    assert_eq!(r.sweep().unwrap(), Sweep::default());

    // The host is killed: its ref goes, the live guest's stays.
    drop(host);
    assert_eq!(sweep_until_some(&r), [wip.as_str()]);
    assert!(all_refs(&fx.root).contains_key(&host_wip));

    // The other way round: a guest fetch with no snapshot removes only its
    // own entry, so the host's ref is still swept when the host dies.
    let host = held_lock(&fx.base.join("host2.lock"));
    r.set_wip(&room(), &fx.base.join("host2.lock"), head)
        .unwrap();
    r.delete_host_wip(&room()).unwrap();
    assert!(!all_refs(&fx.root).contains_key(&host_wip));
    assert!(all_refs(&fx.root).contains_key(&wip));
    drop(host);
    assert_eq!(sweep_until_some(&r), [wip.as_str()]);

    // And a host's clean end leaves a guest's entry alone.
    let guest = held_lock(&fx.base.join("guest2.lock"));
    r.record_room(&room(), Role::Guest, &fx.base.join("guest2.lock"))
        .unwrap();
    repo.reference(host_wip.as_str(), head, PreviousValue::Any, "t")
        .unwrap();
    r.set_wip(&room(), &fx.base.join("host3.lock"), head)
        .unwrap();
    r.delete_wip(&room()).unwrap();
    drop(guest);
    assert_eq!(sweep_until_some(&r), [host_wip]);
}

// ---- info, totals, interrupts, configuration changes ----------------------

/// Write a commit object with `parents` and the empty tree; nothing moves.
fn bare_commit(root: &Path, parents: &[ObjectId], msg: &str) -> ObjectId {
    let repo = raw(root);
    let c = gix::objs::Commit {
        tree: ObjectId::empty_tree(gix::hash::Kind::Sha1),
        parents: parents.iter().copied().collect(),
        author: sig(),
        committer: sig(),
        encoding: None,
        message: msg.into(),
        extra_headers: vec![],
    };
    repo.write_object(&c).unwrap().detach()
}

fn move_branch(root: &Path, to: ObjectId) {
    let repo = raw(root);
    let branch = repo.head_name().unwrap().expect("on a branch");
    repo.reference(branch, to, PreviousValue::Any, "t").unwrap();
}

/// Ten commits in a row: `c[0]` is the root, `c[9]` HEAD.
fn linear(fx: &Fx) -> Vec<ObjectId> {
    (0..10)
        .map(|i| {
            write(&fx.root, "n.txt", format!("{i}\n"));
            commit(&fx.root, &["n.txt"])
        })
        .collect()
}

#[test]
fn info_lists_roots_and_sparse_first_parent_ancestors() {
    let fx = fixture();
    let c = linear(&fx);
    let stop = std::sync::atomic::AtomicBool::new(false);
    let r = op(&fx.root);
    let i = r.info(&stop).unwrap();
    assert_eq!(i.head, c[9]);
    assert_eq!(
        i.branch.as_ref().map(|b| b.to_string()),
        r.branch().unwrap().map(|b| b.to_string())
    );
    assert_eq!(i.roots, [c[0]]);
    assert!(i.roots_complete);
    assert_eq!(i.ancestors, [c[8], c[7], c[5], c[1]]);

    // A second root merged in (second parent): both roots, and the
    // ancestors follow first parents only.
    let other = bare_commit(&fx.root, &[], "another root\n");
    let merge = bare_commit(&fx.root, &[c[9], other], "merge\n");
    move_branch(&fx.root, merge);
    let i = r.info(&stop).unwrap();
    assert_eq!(i.head, merge);
    let mut roots = i.roots.clone();
    roots.sort();
    let mut want = vec![c[0], other];
    want.sort();
    assert_eq!(roots, want);
    assert_eq!(i.ancestors, [c[9], c[8], c[6], c[2]]);

    if git_available() {
        let out = git(&fx, &["rev-list", "--max-parents=0", "HEAD"], &[]);
        let mut git_roots: Vec<String> = out.lines().map(str::to_owned).collect();
        git_roots.sort();
        let mut ours: Vec<String> = i.roots.iter().map(|o| o.to_string()).collect();
        ours.sort();
        assert_eq!(ours, git_roots);
        for (k, id) in [(1, 0), (2, 1), (4, 2), (8, 3)] {
            let out = git(&fx, &["rev-parse", &format!("HEAD~{k}")], &[]);
            assert_eq!(out.trim(), i.ancestors[id].to_string(), "HEAD~{k}");
        }
    }
}

#[test]
fn info_walk_is_bounded_cached_and_interruptible() {
    let fx = fixture();
    let c = linear(&fx);
    let r = op(&fx.root);
    let stop = std::sync::atomic::AtomicBool::new(false);

    // Past the bound, the roots are not listed and the ancestors stop.
    let w = r.walk_info(c[9], &stop, 3).unwrap();
    assert!(!w.roots_complete);
    assert!(w.roots.is_empty());
    assert_eq!(w.ancestors, [c[8], c[7]]);

    // Cached per HEAD: an interrupt does not stop an answer already made.
    let first = r.info(&stop).unwrap();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(r.info(&stop).unwrap(), first);
    // A new HEAD walks again, and the set flag stops it.
    write(&fx.root, "n.txt", "more\n");
    commit(&fx.root, &["n.txt"]);
    assert!(matches!(r.info(&stop), Err(Error::Interrupted)));
    stop.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(r.info(&stop).unwrap().ancestors[0], c[9]);
}

/// Related: an ancestor, a descendant, a side branch. Not related: another
/// history, even with every object of it in this store.
#[test]
fn related_needs_history_in_common_with_head() {
    let fx = fixture();
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(!op(&fx.root).related(&[rand_id(1)], &stop).unwrap(), "no HEAD yet");
    let c = linear(&fx);
    let other_root = bare_commit(&fx.root, &[], "another root\n");
    let other = bare_commit(&fx.root, &[other_root], "another history\n");
    let side = bare_commit(&fx.root, &[c[3]], "side\n");
    let ahead = bare_commit(&fx.root, &[c[9]], "ahead\n");
    let ahead = bare_commit(&fx.root, &[ahead], "further ahead\n");
    let joins = bare_commit(&fx.root, &[other, c[0]], "merges both\n");
    let r = op(&fx.root);
    let related = |ids: &[ObjectId]| r.related(ids, &stop).unwrap();
    // c[6] is HEAD~3: on no list `info` gives.
    for id in [c[9], c[6], c[0], side, ahead, joins] {
        assert!(related(&[id]), "{id}");
        assert!(related(&[rand_id(2), other, id]), "{id} after ids that are not");
    }
    assert!(r.has_commit(other), "in the store all the same");
    assert!(!related(&[other, other_root, rand_id(3)]));
    assert!(!related(&[]));
    // Past the bound: not found, so not related.
    assert!(!r.related_within(&[ahead], &stop, 1).unwrap());
    assert!(r.related_within(&[ahead], &stop, 2).unwrap());
}

/// A cut history names what it has: HEAD, the spaced ancestors that are
/// here, and the first parent that is not.
#[test]
fn a_cut_history_names_what_is_here() {
    if !git_available() {
        return;
    }
    let fx = fixture();
    let c = linear(&fx);
    let url = format!("file://{}", fx.root.display());
    for (depth, want) in [("1", vec![c[9], c[8]]), ("4", vec![c[9], c[8], c[7], c[5]]), ("7", vec![c[9], c[8], c[7], c[5], c[2]])] {
        let to = fx.base.join(format!("cut{depth}"));
        git(&fx, &["clone", "-q", "--depth", depth, &url, to.to_str().unwrap()], &[]);
        assert_eq!(crate::open(&to, None).err(), Some(Unavailable::Shallow));
        let r = crate::open_cut(&to, None).unwrap();
        assert_eq!(r.cut_history().unwrap(), want, "depth {depth}");
        assert!(!r.has_commit(*want.last().unwrap()));
        let stop = std::sync::atomic::AtomicBool::new(false);
        assert!(matches!(r.info(&stop), Err(Error::Unavailable(Unavailable::Shallow))));
    }
}

#[test]
fn info_needs_a_commit_and_writes_nothing() {
    let fx = fixture();
    let stop = std::sync::atomic::AtomicBool::new(false);
    assert!(matches!(op(&fx.root).info(&stop), Err(Error::NoHead)));
    let c = linear(&fx);
    let git_dir = fx.root.join(".git");
    let before = files_state(&git_dir);
    let r = op(&fx.root);
    r.info(&stop).unwrap();
    assert!(r.has_commit(c[3]));
    let tree = raw(&fx.root)
        .find_commit(c[3])
        .unwrap()
        .tree_id()
        .unwrap()
        .detach();
    assert!(!r.has_commit(tree), "a tree is not a commit");
    assert!(!r.has_commit(ObjectId::from_bytes_or_panic(&[0x42; 20])));
    assert_eq!(files_state(&git_dir), before, "info changed .git");
}

#[test]
fn status_counts_every_change_and_the_new_files() {
    let fx = busy_fixture();
    let s = op(&fx.root).status().unwrap();
    assert_eq!(s.total, 8);
    // new.txt, newdir/deep/c.txt, newlink.
    assert_eq!(s.new_files, 3);

    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    commit(&fx.root, &["a.txt"]);
    for i in 0..(limits::STATUS_ENTRIES + 5) {
        write(&fx.root, &format!("many/{i:05}.txt"), "x");
    }
    write(&fx.root, "a.txt", "b\n");
    let s = op(&fx.root).status().unwrap();
    assert!(s.truncated);
    assert_eq!(s.total, limits::STATUS_ENTRIES + 6);
    assert_eq!(s.new_files, limits::STATUS_ENTRIES + 5);
}

#[test]
fn status_and_diff_stop_when_interrupted() {
    let fx = busy_fixture();
    let r = op(&fx.root);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    assert_eq!(r.status_interruptible(&stop).unwrap(), r.status().unwrap());
    assert_eq!(
        r.diff_interruptible(None, limits::DIFF_BYTES, &stop).unwrap(),
        r.diff(None).unwrap()
    );
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(matches!(
        r.status_interruptible(&stop),
        Err(Error::Interrupted)
    ));
    assert!(matches!(
        r.diff_interruptible(None, limits::DIFF_BYTES, &stop),
        Err(Error::Interrupted)
    ));
    assert!(matches!(
        r.diff_interruptible(Some(b"a.txt"), limits::DIFF_BYTES, &stop),
        Err(Error::Interrupted)
    ));
}

#[test]
fn snapshot_stops_when_interrupted_and_writes_no_commit_or_ref() {
    let fx = busy_fixture();
    let r = op(&fx.root);
    let refs_before = all_refs(&fx.root);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    assert!(matches!(
        r.snapshot_interruptible(&room(), NewFiles::default(), &stop),
        Err(Error::Interrupted)
    ));
    assert_eq!(all_refs(&fx.root), refs_before);
    assert_eq!(r.wip(&room()).unwrap(), None);
    // Not set: the same snapshot as the plain call.
    stop.store(false, std::sync::atomic::Ordering::SeqCst);
    let a = r.snapshot_interruptible(&room(), NewFiles::default(), &stop).unwrap();
    let b = r.snapshot(&room()).unwrap();
    assert_eq!((a.tree, a.head, a.clean), (b.tree, b.head, b.clean));
    // The commit count counts commits only, the tips among them.
    let head = r.head().unwrap().unwrap();
    let build = r
        .build_pack(&[a.commit], &[], &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    let in_history = raw(&fx.root).rev_walk([head]).all().unwrap().count() as u32;
    assert_eq!(build.commits(), in_history + 1);
    assert!(build.objects() > build.commits());
    let build = r
        .build_pack(&[head], &[head], &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    assert_eq!(build.commits(), 0);
}

/// A writer that fails part way (the guest went away) ends the write with
/// an error at once, and nothing is left running.
#[test]
fn a_failing_writer_ends_the_pack_write() {
    struct Failing(usize);
    impl std::io::Write for Failing {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "gone"));
            }
            let n = buf.len().min(self.0);
            self.0 -= n;
            Ok(n)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let fx = busy_fixture();
    let r = op(&fx.root);
    let head = r.head().unwrap().unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    for after in [0, 12, 100] {
        let build = r.build_pack(&[head], &[], &stop).unwrap();
        let t = std::time::Instant::now();
        let err = build.write_to(&mut Failing(after), &stop).unwrap_err();
        assert!(!matches!(err, Error::Interrupted), "{err:?}");
        assert!(
            t.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            t.elapsed()
        );
    }
}

#[test]
fn a_configuration_change_is_noticed_and_reopen_reads_it() {
    let fx = busy_fixture();
    let r = op(&fx.root);
    assert!(!r.config_changed());
    assert_eq!(r.uncommitted_refusal().unwrap(), None);
    let config = fx.root.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str("[core]\n\tautocrlf = true\n");
    std::fs::write(&config, text).unwrap();
    assert!(r.config_changed());
    // The open repository still has the configuration it read at open.
    assert_eq!(r.uncommitted_refusal().unwrap(), None);
    let again = r.reopen().unwrap();
    assert!(!again.config_changed());
    assert_eq!(again.uncommitted_refusal().unwrap(), Some(Refusal::Filters));
    assert_eq!(again.work_tree(), r.work_tree());
}

/// `core.worktree` pointing elsewhere: neither the folder holding `.git`
/// nor the folder it points at is the top of a working copy here.
/// A git dir inside the working tree under another name
/// (`--separate-git-dir=./gitdata`): status does not list it, a diff does
/// not read it, and a snapshot does not carry it.
#[test]
fn a_git_dir_in_the_working_tree_is_never_read() {
    if !git_available() {
        eprintln!("skipped: no git");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let root = base.join("repo");
    std::fs::create_dir(&root).unwrap();
    let gitdata = root.join("gitdata");
    git_at(
        &base,
        &root,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            gitdata.to_str().unwrap(),
            ".",
        ],
        &[],
    );
    write(&root, "a.txt", "one\n");
    write(
        &root,
        "gitdata2/kept.txt",
        "a look-alike is an ordinary folder\n",
    );
    let id = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    git_at(&base, &root, &["add", "a.txt"], &[]);
    git_at(
        &base,
        &root,
        &[&id[..], &["commit", "-q", "-m", "first"]].concat(),
        &[],
    );
    write(&root, "a.txt", "two\n");
    write(&root, "gitdata/SECRETMARK", "SECRET-IN-GITDIR\n");
    // git itself lists the git dir's files.
    let porcelain = git_at(&base, &root, &["status", "--porcelain", "-uall"], &[]);
    assert!(porcelain.contains("gitdata/SECRETMARK"), "{porcelain}");

    let r = open_scoped(&root, None, Scope::Isolated).unwrap();
    let s = r.status().unwrap();
    assert_eq!(
        states(&s),
        [
            (State::Modified, "a.txt".to_string()),
            (State::Untracked, "gitdata2/kept.txt".to_string()),
        ]
    );
    let d = r.diff(None).unwrap();
    for secret in ["SECRET-IN-GITDIR", "repositoryformatversion", "gitdata/"] {
        assert!(
            !d.text.contains(secret),
            "{secret} in the diff:\n{}",
            d.text
        );
    }
    for p in ["gitdata/SECRETMARK", "gitdata/config", "gitdata/HEAD"] {
        assert!(
            matches!(r.diff(Some(p.as_bytes())), Err(Error::NotChanged)),
            "{p}"
        );
    }
    let snap = r.snapshot(&room()).unwrap();
    let repo = raw(&root);
    let mut paths = Vec::new();
    let mut rec = gix::traverse::tree::Recorder::default();
    repo.find_tree(snap.tree)
        .unwrap()
        .traverse()
        .breadthfirst(&mut rec)
        .unwrap();
    for e in rec.records {
        if !e.mode.is_tree() {
            paths.push(e.filepath.to_string());
        }
    }
    paths.sort();
    assert_eq!(paths, ["a.txt", "gitdata2/kept.txt"]);
}

#[test]
fn a_worktree_setting_pointing_elsewhere_is_not_served() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    commit(&fx.root, &["a.txt"]);
    let elsewhere = fx.base.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    let config = fx.root.join(".git/config");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(&format!("[core]\n\tworktree = {}\n", elsewhere.display()));
    std::fs::write(&config, text).unwrap();
    for folder in [&fx.root, &elsewhere] {
        let e = open_scoped(folder, None, Scope::Isolated).unwrap_err();
        assert_eq!(e, Unavailable::NoRepo, "{}", folder.display());
    }
}

#[test]
fn a_branch_that_moved_on_says_how_many_commits_and_which_paths() {
    let fx = fixture();
    let no = std::sync::atomic::AtomicBool::new(false);
    let c = linear(&fx);
    let r = op(&fx.root);
    let on = |old, new| r.moved_on(old, new).unwrap();
    let work = |old, new, received: &[ObjectId], caps| {
        let w = r.own_work(old, new, received, caps, &no).unwrap();
        (w.commits, w.paths.iter().map(|p| p.to_string()).collect::<Vec<_>>(), w.complete)
    };
    let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    // Straight on, counted to the cap; back again, or nowhere, is no move.
    assert_eq!((on(c[0], c[9]), on(c[9], c[0]), on(c[3], c[3])), (true, false, false));
    assert_eq!(work(c[0], c[9], &[], (50, 5)), (9, names(&["n.txt"]), true));
    assert_eq!(work(c[0], c[9], &[], (4, 5)), (4, names(&["n.txt"]), false));
    assert_eq!(work(c[9], c[0], &[], (50, 5)), (0, vec![], true));

    write(&fx.root, "src/a.rs", "a");
    write(&fx.root, "src/deep/b.rs", "b");
    let two = commit(&fx.root, &["src/a.rs", "src/deep/b.rs"]);
    assert_eq!(work(c[9], two, &[], (50, 5)), (1, names(&["src/a.rs", "src/deep/b.rs"]), true));
    assert_eq!(work(c[9], two, &[], (50, 1)), (1, names(&["src/a.rs"]), false), "the cap");

    // A merge is a descendant of both sides; the sides of neither.
    let side = bare_commit(&fx.root, &[c[9]], "side");
    let merge = bare_commit(&fx.root, &[two, side], "merge");
    assert_eq!((on(two, merge), on(side, merge), on(two, side), on(side, two)), (true, true, false, false));
    // An unknown commit is no move, and hides nothing.
    let unknown = ObjectId::from([7u8; 20]);
    assert!(!on(unknown, two));
    assert_eq!(work(c[9], two, &[unknown], (50, 5)).0, 1);
}

/// What came from the other side of the room is not one's own, however it
/// got into the branch.
#[test]
fn work_received_from_the_room_is_not_ones_own() {
    let fx = fixture();
    let no = std::sync::atomic::AtomicBool::new(false);
    write(&fx.root, "both.txt", "start");
    let start = commit(&fx.root, &["both.txt"]);
    let raw = raw(&fx.root);
    let point = |name: gix::refs::FullName, at| {
        raw.reference(name.as_ref(), at, PreviousValue::Any, "t").unwrap();
    };
    // Theirs, on a line of its own.
    write(&fx.root, "theirs.txt", "t");
    let theirs = commit(&fx.root, &["theirs.txt"]);
    write(&fx.root, "both.txt", "theirs");
    let theirs2 = commit(&fx.root, &["both.txt"]);
    let r = op(&fx.root);
    let (room, guest) = (room(), PeerId::parse("fedcba9876543210").unwrap());
    let received = || {
        let mut t = r.received_tips(&room).unwrap();
        t.sort();
        t
    };
    assert!(received().is_empty());
    // The host's own snapshot, and another room's refs, are not received.
    point(refs::wip(&room), theirs2);
    point(refs::host(&RoomId::parse("ffffffffffffffff").unwrap()), theirs2);
    assert!(received().is_empty());
    point(refs::host(&room), start);
    point(refs::host_wip(&room), theirs);
    point(refs::offer(&room, &guest, 3), theirs2);
    let mut want = vec![start, theirs, theirs2];
    want.sort();
    assert_eq!(received(), want);

    let work = |new| {
        let w = r.own_work(start, new, &received(), (50, 50), &no).unwrap();
        (w.commits, w.paths.iter().map(|p| p.to_string()).collect::<Vec<_>>(), w.complete)
    };
    assert_eq!(work(theirs2), (0, vec![], true), "a fast-forward");
    let tree = |rows: &[(&str, &str)]| {
        let mut e: Vec<_> = rows
            .iter()
            .map(|(name, text)| gix::objs::tree::Entry {
                mode: gix::objs::tree::EntryKind::Blob.into(),
                filename: (*name).into(),
                oid: raw.write_blob(text).unwrap().detach(),
            })
            .collect();
        e.sort();
        raw.write_object(gix::objs::Tree { entries: e }).unwrap().detach()
    };
    let make = |tree, parents: &[ObjectId]| {
        let sig = gix::actor::SignatureRef { name: "t".into(), email: "t@example.invalid".into(), time: "1700000000 +0000" };
        raw.new_commit_as(sig, sig, "m", tree, parents.iter().copied()).unwrap().id
    };
    let own = make(tree(&[("both.txt", "start"), ("own.txt", "o")]), &[start]);
    assert_eq!(work(own), (1, vec!["own.txt".into()], true));
    let clean = make(tree(&[("both.txt", "theirs"), ("own.txt", "o"), ("theirs.txt", "t")]), &[own, theirs2]);
    assert_eq!(work(clean), (1, vec!["own.txt".into()], true), "a clean merge adds nothing");
    let solved = make(tree(&[("both.txt", "both"), ("own.txt", "o"), ("theirs.txt", "t")]), &[own, theirs2]);
    assert_eq!(work(solved), (2, vec!["both.txt".into(), "own.txt".into()], true), "one resolved by hand");
    // Undone again: as it was.
    let undone = make(tree(&[("both.txt", "start")]), &[own]);
    assert_eq!(work(undone), (2, vec![], true));
}

#[test]
fn branch_tips_are_the_local_branches_of_every_worktree() {
    let fx = fixture();
    let c = linear(&fx);
    let repo = raw(&fx.root);
    let head = repo.head_name().unwrap().unwrap();
    for (name, at) in [("refs/heads/feat/x", c[4]), ("refs/coroh/x", c[1]), ("refs/tags/t", c[2])] {
        repo.reference(name, at, PreviousValue::Any, "t").unwrap();
    }
    let mut tips = op(&fx.root).branch_tips().unwrap();
    tips.sort();
    let mut want = vec![(head.as_bstr().to_owned(), c[9]), (BString::from("refs/heads/feat/x"), c[4])];
    want.sort();
    assert_eq!(tips, want);
    for i in 0..crate::summary::BRANCH_TIPS {
        repo.reference(format!("refs/heads/b{i}"), c[0], PreviousValue::Any, "t").unwrap();
    }
    assert_eq!(op(&fx.root).branch_tips().unwrap().len(), crate::summary::BRANCH_TIPS);
}
