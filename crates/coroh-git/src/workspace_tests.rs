//! The guest workspace: add, status, release, and every way release must
//! refuse and delete nothing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gix::refs::transaction::PreviousValue;

use crate::open::Scope;
use crate::tests::*;
use crate::workspace::*;
use crate::*;

const NAME: &str = "coroh-0123abcd";
const BRANCH: &str = "refs/heads/coroh/0123abcd";

struct Ws {
    fx: Fx,
    data: PathBuf,
    base: ObjectId,
}

impl Ws {
    fn copy(&self) -> PathBuf {
        self.data.join("wt").join(NAME)
    }

    fn record(&self) -> PathBuf {
        self.data.join("wt").join(format!("{NAME}.json"))
    }

    fn add(&self) -> Result<Added, WsError> {
        add_scoped(&self.data, NAME, &self.fx.root, None, Scope::Isolated)
    }

    fn status(&self) -> WsStatus {
        status_scoped(&self.data, NAME, None, Scope::Isolated).unwrap()
    }

    fn release(&self, discard: bool) -> Result<Release, WsError> {
        release_scoped(&self.data, NAME, &self.copy(), discard, None, Scope::Isolated)
    }

    fn branch_tip(&self, name: &str) -> Option<ObjectId> {
        let repo = raw(&self.fx.root);
        repo.try_find_reference(name)
            .unwrap()
            .map(|mut r| r.peel_to_id().unwrap().detach())
    }

    fn registrations(&self) -> Vec<String> {
        match std::fs::read_dir(self.fx.root.join(".git/worktrees")) {
            Ok(d) => d
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => vec![],
        }
    }

    /// Everything release could touch: files under the data folder and the
    /// repository's `.git`, and every ref.
    fn everything(&self) -> (Tree, Tree, BTreeMap<String, String>) {
        (
            tree_of(&self.data),
            tree_of(&self.fx.root.join(".git")),
            all_refs(&self.fx.root),
        )
    }

    fn set_copy_head(&self, target: &str) {
        let git_dir = raw(&self.copy()).git_dir().to_owned();
        std::fs::write(git_dir.join("HEAD"), format!("ref: {target}\n")).unwrap();
    }
}

type Tree = BTreeMap<PathBuf, (u64, Vec<u8>)>;

/// Path -> (size, bytes or link target) of everything under `dir`, links
/// not followed.
fn tree_of(dir: &Path) -> Tree {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let md = std::fs::symlink_metadata(e.path()).unwrap();
            let bytes = if md.file_type().is_symlink() {
                std::fs::read_link(e.path())
                    .unwrap()
                    .into_os_string()
                    .into_encoded_bytes()
            } else if md.is_dir() {
                stack.push(e.path());
                b"<dir>".to_vec()
            } else {
                std::fs::read(e.path()).unwrap()
            };
            out.insert(e.path(), (md.len(), bytes));
        }
    }
    out
}

fn ws() -> Ws {
    let fx = fixture();
    write(&fx.root, ".gitignore", "*.log\n");
    write(&fx.root, "a.txt", "a\n");
    write(&fx.root, "sub/b.txt", "b\n");
    let base = commit(&fx.root, &[".gitignore", "a.txt", "sub/b.txt"]);
    let data = fx.base.join("data");
    Ws { fx, data, base }
}

fn added() -> Ws {
    let w = ws();
    let a = w.add().unwrap();
    assert!(!a.existing);
    w
}

fn released(r: Result<Release, WsError>) -> Option<String> {
    match r {
        Ok(Release::Released { branch_deleted, .. }) => branch_deleted,
        other => panic!("not released: {other:?}"),
    }
}

// ---- names and paths ------------------------------------------------------

#[test]
fn names_are_one_safe_component() {
    for good in ["a", "coroh-0123abcd", "x-y-z", &"a".repeat(40), "-", "0"] {
        assert!(Name::parse(good).is_some(), "{good:?} refused");
    }
    for bad in [
        "",
        &"a".repeat(41),
        "a/b",
        "../x",
        "..",
        ".",
        "a.b",
        "A",
        "a b",
        "a\\b",
        "a\0b",
        "wt/../x",
        "é",
        "a_b",
    ] {
        assert!(Name::parse(bad).is_none(), "{bad:?} accepted");
    }
    let n = Name::parse("coroh-0123abcd").unwrap();
    assert_eq!(refs::workspace_branch(&n, 1).as_bstr(), BRANCH);
    assert_eq!(
        refs::workspace_branch(&n, 2).as_bstr(),
        "refs/heads/coroh/0123abcd-2"
    );
    let plain = Name::parse("coroh-").unwrap();
    assert_eq!(
        refs::workspace_branch(&plain, 1).as_bstr(),
        "refs/heads/coroh/coroh-"
    );
}

#[test]
fn a_bad_name_or_data_dir_is_refused_and_nothing_is_made() {
    let w = ws();
    for bad in [
        "",
        "a/b",
        "../escape",
        "..",
        "a.b",
        "UPPER",
        &"x".repeat(41),
    ] {
        let e = add_scoped(&w.data, bad, &w.fx.root, None, Scope::Isolated).unwrap_err();
        assert_eq!(e.code(), "bad_name", "{bad:?}");
        let e = release_scoped(&w.data, bad, &w.copy(), false, None, Scope::Isolated).unwrap_err();
        assert_eq!(e.code(), "bad_name", "{bad:?}");
        let e = status_scoped(&w.data, bad, None, Scope::Isolated).unwrap_err();
        assert_eq!(e.code(), "bad_name", "{bad:?}");
    }
    let e = add_scoped(
        Path::new("relative/data"),
        NAME,
        &w.fx.root,
        None,
        Scope::Isolated,
    )
    .unwrap_err();
    assert_eq!(e.code(), "bad_data_dir");
    assert!(!w.data.exists());
    assert!(w.registrations().is_empty());
    assert!(w.branch_tip(BRANCH).is_none());
}

// ---- add ------------------------------------------------------------------

#[test]
fn add_makes_the_branch_at_head_and_records_it() {
    let w = ws();
    let a = w.add().unwrap();
    assert_eq!(a.path, w.copy());
    assert_eq!(a.branch, "coroh/0123abcd");
    assert_eq!(a.revision, w.base);
    assert!(!a.existing);
    assert_eq!(w.branch_tip(BRANCH), Some(w.base));
    assert_eq!(std::fs::read(w.copy().join("a.txt")).unwrap(), b"a\n");
    assert_eq!(std::fs::read(w.copy().join("sub/b.txt")).unwrap(), b"b\n");
    // The main checkout's HEAD is where it was.
    assert_eq!(
        raw(&w.fx.root).head_name().unwrap().unwrap().as_bstr(),
        "refs/heads/main"
    );

    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(w.record()).unwrap()).unwrap();
    assert_eq!(record["path"], w.copy().to_str().unwrap());
    assert_eq!(record["branch"], BRANCH);
    assert_eq!(record["base"], w.base.to_string());
    assert_eq!(record["git_dir"], w.fx.root.join(".git").to_str().unwrap());
    // The record is beside the copy, not inside it.
    assert!(!w.copy().join(format!("{NAME}.json")).exists());

    let s = w.status();
    assert!(s.exists && !s.dirty && s.releasable);
    assert_eq!(s.branch.as_deref(), Some("coroh/0123abcd"));
    assert_eq!(s.unpublished, 0);

    // Asking again answers the same copy and makes nothing.
    let before = w.everything();
    let again = w.add().unwrap();
    assert!(again.existing);
    assert_eq!(again.path, w.copy());
    assert_eq!(again.branch, "coroh/0123abcd");
    assert_eq!(w.everything(), before);

    if git_available() {
        let list = git(&w.fx, &["worktree", "list", "--porcelain"], &[]);
        assert!(
            list.contains(&format!("worktree {}", w.copy().display())),
            "{list}"
        );
        assert!(list.contains(&format!("branch {BRANCH}")), "{list}");
        assert!(git_at(&w.fx.base, &w.copy(), &["status", "--porcelain"], &[]).is_empty());
    }
}

#[test]
fn add_from_a_linked_worktree_branches_at_its_head() {
    let w = ws();
    write(&w.fx.root, "a.txt", "a2\n");
    let second = commit(&w.fx.root, &["a.txt"]);
    let repo = raw(&w.fx.root);
    repo.reference("refs/heads/side", w.base, PreviousValue::MustNotExist, "t")
        .unwrap();
    let linked = w.fx.base.join("linked");
    repo.add_worktree(
        &linked,
        gix::worktree::add::Head::Attached("refs/heads/side".try_into().unwrap()),
        gix::progress::Discard,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .map_err(|e| format!("{e:?}"))
    .unwrap();

    let a = add_scoped(&w.data, NAME, &linked, None, Scope::Isolated).unwrap();
    assert_eq!(a.revision, w.base);
    assert_ne!(a.revision, second);
    assert_eq!(w.branch_tip(BRANCH), Some(w.base));
    assert_eq!(std::fs::read(w.copy().join("a.txt")).unwrap(), b"a\n");
}

#[test]
fn add_from_a_subfolder_uses_the_working_copy_it_is_in() {
    // A session started in a subfolder: the search goes up to the first
    // working copy's top and no further.
    let w = ws();
    let a = add_scoped(&w.data, NAME, &w.fx.root.join("sub"), None, Scope::Isolated).unwrap();
    assert_eq!(a.revision, w.base);
    assert_eq!(w.branch_tip(BRANCH), Some(w.base));
    assert_eq!(std::fs::read(w.copy().join("a.txt")).unwrap(), b"a\n");

    // A subfolder of a linked worktree: that worktree's HEAD, not the main
    // checkout's.
    write(&w.fx.root, "a.txt", "a2\n");
    let second = commit(&w.fx.root, &["a.txt"]);
    let repo = raw(&w.fx.root);
    repo.reference("refs/heads/side", w.base, PreviousValue::MustNotExist, "t")
        .unwrap();
    let linked = w.fx.base.join("linked");
    repo.add_worktree(
        &linked,
        gix::worktree::add::Head::Attached("refs/heads/side".try_into().unwrap()),
        gix::progress::Discard,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .map_err(|e| format!("{e:?}"))
    .unwrap();
    let a = add_scoped(&w.data, "coroh-side", &linked.join("sub"), None, Scope::Isolated).unwrap();
    assert_eq!(a.revision, w.base);
    assert_ne!(a.revision, second);

    // A folder in no working copy, and one that does not exist.
    let plain = w.fx.base.join("plain/deeper");
    std::fs::create_dir_all(&plain).unwrap();
    for from in [plain, w.fx.root.join("nowhere")] {
        let e = add_scoped(&w.data, "coroh-other", &from, None, Scope::Isolated).unwrap_err();
        assert_eq!(e.code(), "no_repo", "{from:?}");
    }

    // The first top found is the one used, even when it is broken: the
    // search never goes past it to an outer repository.
    let inner = w.fx.root.join("sub/inner");
    std::fs::create_dir_all(inner.join("deep")).unwrap();
    std::fs::write(inner.join(".git"), "gitdir: /nonexistent\n").unwrap();
    let e = add_scoped(&w.data, "coroh-inner", &inner.join("deep"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "no_repo");
}

#[test]
fn add_never_overwrites_a_branch() {
    let w = ws();
    write(&w.fx.root, "a.txt", "a2\n");
    let second = commit(&w.fx.root, &["a.txt"]);
    let repo = raw(&w.fx.root);
    repo.reference(BRANCH, w.base, PreviousValue::MustNotExist, "t")
        .unwrap();
    let a = w.add().unwrap();
    assert_eq!(a.branch, "coroh/0123abcd-2");
    assert_eq!(a.revision, second);
    assert_eq!(w.branch_tip(BRANCH), Some(w.base), "the taken branch moved");
    assert_eq!(w.branch_tip("refs/heads/coroh/0123abcd-2"), Some(second));
    // Released, it deletes its own branch only.
    assert_eq!(
        released(w.release(false)).as_deref(),
        Some("coroh/0123abcd-2")
    );
    assert_eq!(w.branch_tip(BRANCH), Some(w.base));
}

#[test]
fn add_refuses_a_folder_it_did_not_make() {
    let w = ws();
    std::fs::create_dir_all(w.copy()).unwrap();
    write(&w.copy(), "mine.txt", "someone's\n");
    let before = w.everything();
    assert_eq!(w.add().unwrap_err().code(), "exists_foreign");
    assert_eq!(w.everything(), before);
    assert!(w.branch_tip(BRANCH).is_none());

    // An empty one too: coroh writes only into folders it made.
    std::fs::remove_file(w.copy().join("mine.txt")).unwrap();
    assert_eq!(w.add().unwrap_err().code(), "exists_foreign");
    assert!(w.branch_tip(BRANCH).is_none());
    assert!(w.registrations().is_empty());

    // Release refuses it as well and leaves it.
    std::fs::write(w.copy().join("mine.txt"), "someone's\n").unwrap();
    assert_eq!(w.release(true).unwrap_err().code(), "no_record");
    assert!(w.copy().join("mine.txt").exists());
}

#[test]
fn workspace_add_refuses_a_clone_base() {
    let w = ws();
    let cx = crate::clone_tests::cx();
    let clone = crate::clone_tests::make_clone(&cx.data);
    let before = (tree_of(&clone.join(".git")), all_refs(&clone));
    let e = add_scoped(&w.data, NAME, &clone, None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "clone_base");
    std::fs::create_dir(clone.join("folder")).unwrap();
    let e = add_scoped(&w.data, NAME, &clone.join("folder"), None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "clone_base");
    std::fs::remove_dir(clone.join("folder")).unwrap();
    assert_eq!((tree_of(&clone.join(".git")), all_refs(&clone)), before, "the copy changed");
    assert!(!w.copy().exists());
    assert!(!w.record().exists());

    // From a linked worktree of the copy: its common dir holds the marker.
    let repo = raw(&clone);
    let tip = repo.head_id().unwrap().detach();
    repo.reference("refs/heads/side", tip, PreviousValue::MustNotExist, "t").unwrap();
    let linked = cx.base.join("linked");
    repo.add_worktree(
        &linked,
        gix::worktree::add::Head::Attached("refs/heads/side".try_into().unwrap()),
        gix::progress::Discard,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    let e = add_scoped(&w.data, NAME, &linked, None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "clone_base");
    assert!(!w.copy().exists());
    assert!(raw(&clone).try_find_reference(BRANCH).unwrap().is_none());

    // An ordinary repository is still served.
    assert!(!w.add().unwrap().existing);
}

// ---- status ---------------------------------------------------------------

#[test]
fn status_clean_dirty_and_with_commits() {
    let w = added();
    let s = w.status();
    assert!(!s.dirty && s.releasable && s.exists);

    // Ignored files do not count (as with git worktree remove).
    write(&w.copy(), "build.log", "noise\n");
    assert!(!w.status().dirty);

    write(&w.copy(), "untracked.txt", "new work\n");
    let s = w.status();
    assert!(s.dirty && !s.releasable);
    std::fs::remove_file(w.copy().join("untracked.txt")).unwrap();

    write(&w.copy(), "a.txt", "edited\n");
    assert!(w.status().dirty);
    write(&w.copy(), "a.txt", "a\n");
    assert!(!w.status().dirty);

    write(&w.copy(), "a.txt", "committed\n");
    let c = commit(&w.copy(), &["a.txt"]);
    let s = w.status();
    assert!(!s.dirty);
    assert_eq!(s.head, Some(c));
    assert_eq!(s.unpublished, 1);
    assert!(!s.releasable);
    assert_eq!(s.branch.as_deref(), Some("coroh/0123abcd"));
    assert_eq!(w.branch_tip(BRANCH), Some(c));
}

#[test]
fn status_lists_the_changed_paths_bounded() {
    let w = added();
    assert_eq!(w.status().changes, vec![]);
    write(&w.copy(), "build.log", "noise\n");
    write(&w.copy(), "a.txt", "edited\n");
    write(&w.copy(), "fresh/new.txt", "new\n");
    std::fs::remove_file(w.copy().join("sub/b.txt")).unwrap();
    let s = w.status();
    let mut got: Vec<(String, &str)> = s.changes.iter().map(|c| (c.path.clone(), c.state)).collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("a.txt".to_owned(), "modified"),
            ("fresh".to_owned(), "untracked"),
            ("sub/b.txt".to_owned(), "deleted"),
        ]
    );
    assert!(s.dirty && !s.changes_more && !s.releasable);

    // At most CHANGES_MAX listed; the rest is `changes_more`.
    for i in 0..CHANGES_MAX + 5 {
        write(&w.copy(), &format!("n{i:03}.txt"), "x\n");
    }
    let s = w.status();
    assert_eq!(s.changes.len(), CHANGES_MAX);
    assert!(s.changes_more && s.dirty);
}

#[test]
fn add_existing_answers_only_a_recorded_copy_and_makes_nothing() {
    let w = ws();
    // Nothing there: nothing is made, not even the data folder.
    let e = add_existing_scoped(&w.data, NAME, &w.fx.root, None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "no_record");
    assert!(!w.data.exists());
    assert_eq!(w.branch_tip(BRANCH), None);

    let a = w.add().unwrap();
    let before = w.everything();
    let again = add_existing_scoped(&w.data, NAME, &w.fx.root, None, Scope::Isolated).unwrap();
    assert!(again.existing);
    assert_eq!((again.path.clone(), again.branch.clone(), again.revision), (a.path, a.branch, a.revision));
    // Asked from inside the copy itself (a resume may run there).
    let inside = add_existing_scoped(&w.data, NAME, &w.copy().join("sub"), None, Scope::Isolated).unwrap();
    assert!(inside.existing);
    assert_eq!(w.everything(), before);

    // From another repository: refused, here and for a plain add.
    let other = fixture();
    write(&other.root, "x.txt", "x\n");
    commit(&other.root, &["x.txt"]);
    for e in [
        add_existing_scoped(&w.data, NAME, &other.root, None, Scope::Isolated).unwrap_err(),
        add_scoped(&w.data, NAME, &other.root, None, Scope::Isolated).unwrap_err(),
    ] {
        assert_eq!(e.code(), "other_repo");
    }
    assert_eq!(w.everything(), before);

    // The copy's folder gone, its record still there: `gone`, nothing made.
    std::fs::rename(w.copy(), w.fx.base.join("moved-away")).unwrap();
    let e = add_existing_scoped(&w.data, NAME, &w.fx.root, None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "gone");
    assert!(!w.copy().exists());
}

// ---- release --------------------------------------------------------------

#[test]
fn release_a_clean_copy_removes_folder_registration_branch_and_record() {
    let w = added();
    assert_eq!(w.registrations().len(), 1);
    let r = w.release(false).unwrap();
    let Release::Released {
        branch_deleted,
        trashed,
    } = r
    else {
        panic!("{r:?}")
    };
    assert_eq!(branch_deleted.as_deref(), Some("coroh/0123abcd"));
    let trashed = trashed.unwrap();
    assert!(trashed.starts_with(w.data.join("trash")));
    assert!(trashed.join("a.txt").exists(), "the files wait in trash");
    assert!(!w.copy().exists());
    assert!(!w.record().exists());
    assert!(w.registrations().is_empty());
    assert!(w.branch_tip(BRANCH).is_none());
    assert_eq!(raw(&w.fx.root).head_id().unwrap(), w.base);

    assert!(trash_pending(&w.data));
    assert_eq!(sweep_trash(&w.data).unwrap(), 1);
    assert!(!trash_pending(&w.data));
    assert!(!trashed.exists());

    // Released again: already gone.
    assert_eq!(released(w.release(false)), None);
    if git_available() {
        let list = git(&w.fx, &["worktree", "list", "--porcelain"], &[]);
        assert!(!list.contains(NAME), "{list}");
        git(&w.fx, &["fsck", "--strict"], &[]);
    }
}

#[test]
fn release_keeps_a_dirty_copy_or_one_with_commits() {
    let w = added();
    write(&w.copy(), "work.txt", "unsaved work\n");
    let before = w.everything();
    assert_eq!(
        w.release(false).unwrap(),
        Release::Kept {
            branch: "coroh/0123abcd".into()
        }
    );
    assert_eq!(
        Release::kept_text("coroh/0123abcd"),
        "it has changes on branch coroh/0123abcd"
    );
    assert_eq!(w.everything(), before, "a kept copy was changed");
    std::fs::remove_file(w.copy().join("work.txt")).unwrap();

    write(&w.copy(), "a.txt", "committed\n");
    let c = commit(&w.copy(), &["a.txt"]);
    let before = w.everything();
    assert!(matches!(w.release(false).unwrap(), Release::Kept { .. }));
    assert_eq!(w.everything(), before);
    assert_eq!(w.branch_tip(BRANCH), Some(c));
}

#[test]
fn discard_removes_the_copy_and_its_branch_whatever_is_in_it() {
    let w = added();
    write(&w.copy(), "a.txt", "committed\n");
    commit(&w.copy(), &["a.txt"]);
    write(&w.copy(), "work.txt", "unsaved\n");
    assert_eq!(released(w.release(true)).as_deref(), Some("coroh/0123abcd"));
    assert!(!w.copy().exists());
    assert!(w.branch_tip(BRANCH).is_none());
    assert!(w.registrations().is_empty());
    // The main checkout is untouched.
    assert_eq!(std::fs::read(w.fx.root.join("a.txt")).unwrap(), b"a\n");
    assert_eq!(raw(&w.fx.root).head_id().unwrap(), w.base);
}

#[test]
fn release_of_a_copy_already_gone() {
    // No folder, no record: released, nothing to do.
    let w = ws();
    assert_eq!(released(w.release(false)), None);
    assert!(!w.data.exists());

    // The folder deleted by hand, the record left: the registration and a
    // branch still at its base go, and the record.
    let w = added();
    std::fs::remove_dir_all(w.copy()).unwrap();
    assert_eq!(
        released(w.release(false)).as_deref(),
        Some("coroh/0123abcd")
    );
    assert!(w.registrations().is_empty());
    assert!(w.branch_tip(BRANCH).is_none());
    assert!(!w.record().exists());

    // Gone, but its branch has commits: the branch stays.
    let w = added();
    write(&w.copy(), "a.txt", "committed\n");
    let c = commit(&w.copy(), &["a.txt"]);
    std::fs::remove_dir_all(w.copy()).unwrap();
    assert_eq!(released(w.release(false)), None);
    assert_eq!(w.branch_tip(BRANCH), Some(c));
    assert!(w.registrations().is_empty());
}

#[test]
fn a_record_that_disagrees_refuses_and_deletes_nothing() {
    let w = added();
    let good = std::fs::read_to_string(w.record()).unwrap();
    let other = w.fx.base.join("other");
    std::fs::create_dir(&other).unwrap();
    gix::init(&other).unwrap();
    let elsewhere = w.fx.base.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    write(&elsewhere, "precious.txt", "do not delete\n");

    let copy = w.copy().to_str().unwrap().to_owned();
    let git_dir = w.fx.root.join(".git").to_str().unwrap().to_owned();
    let tampered = [
        good.replace(&copy, elsewhere.to_str().unwrap()),
        good.replace(BRANCH, "refs/heads/main"),
        good.replace(BRANCH, "refs/heads/coroh/someone-else"),
        good.replace(BRANCH, "refs/coroh/0123456789abcdef/wip"),
        good.replace(&git_dir, other.join(".git").to_str().unwrap()),
        good.replace(&git_dir, "relative/.git"),
        good.replace(&w.base.to_string(), "not-hex"),
        good.replace("\"version\": 1", "\"version\": 2"),
        good.replace(
            &format!("\"name\": \"{NAME}\""),
            "\"name\": \"coroh-other\"",
        ),
        good.replace('}', ", \"extra\": 1}"),
        "not json".to_owned(),
    ];
    for (i, t) in tampered.iter().enumerate() {
        assert_ne!(*t, good, "case {i} changed nothing");
        std::fs::write(w.record(), t).unwrap();
        let before = w.everything();
        for discard in [false, true] {
            let e = w.release(discard).unwrap_err();
            assert_eq!(e.code(), "record_mismatch", "case {i}: {t}");
        }
        assert_eq!(
            status_scoped(&w.data, NAME, None, Scope::Isolated)
                .unwrap_err()
                .code(),
            "record_mismatch"
        );
        assert_eq!(w.everything(), before, "case {i} changed something");
        assert!(elsewhere.join("precious.txt").exists());
        assert_eq!(all_refs(&w.fx.root)["refs/heads/main"], w.base.to_string());
    }

    // A base that was changed to another commit disagrees with what add
    // wrote in the registration: refused, with or without discard.
    write(&w.fx.root, "a.txt", "a2\n");
    let second = commit(&w.fx.root, &["a.txt"]);
    std::fs::write(
        w.record(),
        good.replace(&w.base.to_string(), &second.to_string()),
    )
    .unwrap();
    let before = w.everything();
    for discard in [false, true] {
        assert_eq!(w.release(discard).unwrap_err().code(), "record_mismatch");
    }
    assert_eq!(w.everything(), before);

    // So is a marker that is missing or was changed.
    std::fs::write(w.record(), &good).unwrap();
    let reg = w.fx.root.join(".git/worktrees").join(NAME);
    let marker = std::fs::read(reg.join("coroh-workspace")).unwrap();
    for bad in [None, Some(b"coroh workspace 1\n".to_vec())] {
        match &bad {
            None => std::fs::remove_file(reg.join("coroh-workspace")).unwrap(),
            Some(b) => std::fs::write(reg.join("coroh-workspace"), b).unwrap(),
        }
        let before = w.everything();
        assert_eq!(w.release(true).unwrap_err().code(), "record_mismatch");
        assert_eq!(w.everything(), before);
    }
    std::fs::write(reg.join("coroh-workspace"), &marker).unwrap();

    // Restored, it releases.
    std::fs::write(w.record(), &good).unwrap();
    assert_eq!(
        released(w.release(false)).as_deref(),
        Some("coroh/0123abcd")
    );
}

#[test]
fn a_base_rewritten_to_the_copys_head_releases_nothing() {
    // The record says what release may destroy, so its base is checked
    // against what add wrote inside the repository's own git dir.
    let w = added();
    let good = std::fs::read_to_string(w.record()).unwrap();
    write(&w.copy(), "a.txt", "unpublished\n");
    let work = commit(&w.copy(), &["a.txt"]);
    assert_eq!(w.status().unpublished, 1);
    std::fs::write(
        w.record(),
        good.replace(&w.base.to_string(), &work.to_string()),
    )
    .unwrap();
    let before = w.everything();
    for discard in [false, true] {
        assert_eq!(w.release(discard).unwrap_err().code(), "record_mismatch");
    }
    assert_eq!(
        status_scoped(&w.data, NAME, None, Scope::Isolated)
            .unwrap_err()
            .code(),
        "record_mismatch"
    );
    assert_eq!(w.everything(), before);
    assert_eq!(w.branch_tip(BRANCH), Some(work));

    // The same with the copy gone: the registration still knows the base.
    let moved = w.fx.base.join("moved-copy");
    std::fs::rename(w.copy(), &moved).unwrap();
    let before = w.everything();
    for discard in [false, true] {
        assert_eq!(w.release(discard).unwrap_err().code(), "record_mismatch");
    }
    assert_eq!(w.everything(), before);
    std::fs::rename(&moved, w.copy()).unwrap();

    // Restored, the copy is kept for its commit.
    std::fs::write(w.record(), &good).unwrap();
    assert!(matches!(w.release(false).unwrap(), Release::Kept { .. }));
    assert_eq!(w.branch_tip(BRANCH), Some(work));
}

#[test]
fn a_gone_copy_whose_record_names_another_repository_deletes_nothing_there() {
    let w = added();
    let good = std::fs::read_to_string(w.record()).unwrap();
    // Another repository with a branch of the same name that coroh never
    // made.
    let other = w.fx.base.join("other");
    std::fs::create_dir(&other).unwrap();
    gix::init(&other).unwrap();
    write(&other, "o.txt", "o\n");
    let theirs = commit(&other, &["o.txt"]);
    raw(&other)
        .reference(BRANCH, theirs, PreviousValue::MustNotExist, "by hand")
        .unwrap();
    std::fs::remove_dir_all(w.copy()).unwrap();

    let git_dir = w.fx.root.join(".git").to_str().unwrap().to_owned();
    let tampered = good
        .replace(&git_dir, other.join(".git").to_str().unwrap())
        .replace(&w.base.to_string(), &theirs.to_string());
    for discard in [false, true] {
        std::fs::write(w.record(), &tampered).unwrap();
        let other_before = (tree_of(&other.join(".git")), all_refs(&other));
        let mine_before = (w.registrations(), all_refs(&w.fx.root));
        assert_eq!(released(w.release(discard)), None, "discard={discard}");
        assert_eq!(
            (tree_of(&other.join(".git")), all_refs(&other)),
            other_before,
            "discard={discard}"
        );
        assert_eq!((w.registrations(), all_refs(&w.fx.root)), mine_before);
        assert!(!w.record().exists());
    }
    assert_eq!(all_refs(&other)[BRANCH], theirs.to_string());
}

#[test]
fn the_callers_path_must_name_the_derived_copy() {
    let w = added();
    let before = w.everything();
    for p in [
        w.fx.root.clone(),
        w.data.join("wt"),
        w.data.join("wt").join("coroh-other"),
        PathBuf::from("wt/coroh-0123abcd"),
        w.data.join("wt").join(NAME).join(".."),
    ] {
        let e = release_scoped(&w.data, NAME, &p, true, None, Scope::Isolated).unwrap_err();
        assert_eq!(e.code(), "path_mismatch", "{}", p.display());
    }
    assert_eq!(w.everything(), before);
    // The same path spelled through `..` still names it.
    let spelled = w.data.join("wt").join("..").join("wt").join(NAME);
    assert_eq!(
        released(release_scoped(
            &w.data,
            NAME,
            &spelled,
            false,
            None,
            Scope::Isolated
        ))
        .as_deref(),
        Some("coroh/0123abcd")
    );
}

#[test]
fn a_symlink_anywhere_from_the_data_folder_down_refuses() {
    // The copy's own folder is a link to a real checkout.
    let w = added();
    let real = w.fx.base.join("real-copy");
    std::fs::rename(w.copy(), &real).unwrap();
    std::os::unix::fs::symlink(&real, w.copy()).unwrap();
    let before = w.everything();
    for discard in [false, true] {
        assert_eq!(w.release(discard).unwrap_err().code(), "symlink");
    }
    assert_eq!(
        status_scoped(&w.data, NAME, None, Scope::Isolated)
            .unwrap_err()
            .code(),
        "symlink"
    );
    assert_eq!(w.add().unwrap_err().code(), "symlink");
    assert_eq!(w.everything(), before);
    assert!(real.join("a.txt").exists());
    assert_eq!(w.branch_tip(BRANCH), Some(w.base));

    // `wt` is a link to another folder that holds a copy-shaped folder.
    let w = added();
    let moved = w.fx.base.join("moved-wt");
    std::fs::rename(w.data.join("wt"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, w.data.join("wt")).unwrap();
    let before = w.everything();
    for discard in [false, true] {
        assert_eq!(w.release(discard).unwrap_err().code(), "symlink");
    }
    assert_eq!(w.everything(), before);
    assert!(moved.join(NAME).join("a.txt").exists());

    // The data folder itself is a link.
    let w = added();
    let real_data = w.fx.base.join("real-data");
    std::fs::rename(&w.data, &real_data).unwrap();
    std::os::unix::fs::symlink(&real_data, &w.data).unwrap();
    let before = w.everything();
    assert_eq!(w.release(true).unwrap_err().code(), "symlink");
    assert_eq!(w.everything(), before);
    assert!(real_data.join("wt").join(NAME).join("a.txt").exists());

    // `trash` is a link: refused before anything moves.
    let w = added();
    let outside = w.fx.base.join("outside-trash");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, w.data.join("trash")).unwrap();
    let before = w.everything();
    assert_eq!(w.release(true).unwrap_err().code(), "symlink");
    assert_eq!(w.everything(), before);
    assert_eq!(sweep_trash(&w.data).unwrap_err().code(), "symlink");

    // The record is a link.
    let w = added();
    let rec = w.fx.base.join("rec.json");
    std::fs::rename(w.record(), &rec).unwrap();
    std::os::unix::fs::symlink(&rec, w.record()).unwrap();
    let before = w.everything();
    assert_eq!(w.release(true).unwrap_err().code(), "symlink");
    assert_eq!(w.everything(), before);
}

#[test]
fn a_folder_that_is_not_the_recorded_worktree_is_not_released() {
    // The copy replaced by an ordinary repository of its own.
    let w = added();
    let keep = w.fx.base.join("kept-copy");
    std::fs::rename(w.copy(), &keep).unwrap();
    std::fs::create_dir(w.copy()).unwrap();
    gix::init(w.copy()).unwrap();
    write(&w.copy(), "own.txt", "mine\n");
    let before = w.everything();
    for discard in [false, true] {
        let e = w.release(discard).unwrap_err();
        assert!(
            matches!(e.code(), "record_mismatch" | "not_a_workspace"),
            "{e:?}"
        );
    }
    assert_eq!(w.everything(), before);

    // A plain folder with no .git.
    std::fs::remove_dir_all(w.copy()).unwrap();
    std::fs::create_dir(w.copy()).unwrap();
    write(&w.copy(), "own.txt", "mine\n");
    let before = w.everything();
    assert_eq!(w.release(true).unwrap_err().code(), "not_a_workspace");
    assert_eq!(w.everything(), before);
}

#[test]
fn clean_is_judged_from_the_copys_actual_head() {
    // Switched to another branch at the base, clean: released; the
    // recorded branch (still at the base) goes, the other branch stays.
    let w = added();
    let repo = raw(&w.fx.root);
    repo.reference(
        "refs/heads/feature",
        w.base,
        PreviousValue::MustNotExist,
        "t",
    )
    .unwrap();
    w.set_copy_head("refs/heads/feature");
    assert_eq!(w.status().branch.as_deref(), Some("feature"));
    assert!(w.status().releasable);
    assert_eq!(
        released(w.release(false)).as_deref(),
        Some("coroh/0123abcd")
    );
    assert_eq!(w.branch_tip("refs/heads/feature"), Some(w.base));

    // Switched to another branch with a commit on it: kept, naming that
    // branch, though the recorded branch is untouched at its base.
    let w = added();
    let repo = raw(&w.fx.root);
    repo.reference(
        "refs/heads/feature",
        w.base,
        PreviousValue::MustNotExist,
        "t",
    )
    .unwrap();
    w.set_copy_head("refs/heads/feature");
    write(&w.copy(), "a.txt", "on feature\n");
    let c = commit(&w.copy(), &["a.txt"]);
    let before = w.everything();
    assert_eq!(
        w.release(false).unwrap(),
        Release::Kept {
            branch: "feature".into()
        }
    );
    assert_eq!(w.everything(), before);
    // Discarded: the copy and the recorded branch go; `feature` (not
    // coroh's) stays with its commit.
    assert_eq!(released(w.release(true)).as_deref(), Some("coroh/0123abcd"));
    assert_eq!(w.branch_tip("refs/heads/feature"), Some(c));

    // The recorded branch moved on while HEAD went back to a branch at the
    // base: the commit on the recorded branch is the copy's work. Status
    // counts it, and a release keeps the copy, naming the recorded branch.
    let w = added();
    write(&w.copy(), "a.txt", "on coroh branch\n");
    let c = commit(&w.copy(), &["a.txt"]);
    let repo = raw(&w.fx.root);
    repo.reference("refs/heads/back", w.base, PreviousValue::MustNotExist, "t")
        .unwrap();
    w.set_copy_head("refs/heads/back");
    // The index and files still hold the commit's content: put them back.
    write(&w.copy(), "a.txt", "a\n");
    write_index(&w.copy(), head_tree(&w.fx.root));
    let s = w.status();
    assert!(!s.dirty && s.head == Some(w.base), "{s:?}");
    assert_eq!((s.unpublished, s.releasable, s.recorded_tip), (1, false, Some(c)));
    let before = w.everything();
    assert_eq!(
        w.release(false).unwrap(),
        Release::Kept {
            branch: "coroh/0123abcd".into()
        }
    );
    assert_eq!(w.everything(), before);
    assert_eq!(w.branch_tip(BRANCH), Some(c));
}

/// HEAD detached at the base, as `git checkout --detach main` leaves it.
fn detach_at_base(w: &Ws) {
    let git_dir = raw(&w.copy()).git_dir().to_owned();
    std::fs::write(git_dir.join("HEAD"), format!("{}\n", w.base)).unwrap();
    write(&w.copy(), "a.txt", "a\n");
    write_index(&w.copy(), head_tree(&w.fx.root));
}

#[test]
fn work_on_the_recorded_branch_counts_after_head_left_it() {
    // The review's case: "my work" committed on coroh/…, then HEAD detached
    // at the base. Before, status said 0 commits and releasable, so the
    // discard question said "no commits of its own" and the discard then
    // deleted the branch with the commit on it.
    let w = added();
    write(&w.copy(), "a.txt", "my work\n");
    let work = commit(&w.copy(), &["a.txt"]);
    detach_at_base(&w);
    let s = w.status();
    assert_eq!(s.branch, None);
    assert_eq!(s.head, Some(w.base));
    assert!(!s.dirty);
    assert_eq!(s.unpublished, 1, "the commit on the recorded branch is counted: {s:?}");
    assert!(!s.releasable);
    assert_eq!(s.recorded_tip, Some(work));

    // A release without discard keeps it all, naming the recorded branch.
    let before = w.everything();
    assert_eq!(
        w.release(false).unwrap(),
        Release::Kept {
            branch: "coroh/0123abcd".into()
        }
    );
    assert_eq!(w.everything(), before);

    // The discard (whose question now counted the commit) removes the copy
    // and its branch.
    assert_eq!(released(w.release(true)).as_deref(), Some("coroh/0123abcd"));
}

#[test]
fn commits_on_the_copys_private_refs_count_as_its_work() {
    // A commit only `refs/worktree/keep` holds (a ref that lives in the
    // copy's registration and goes with it), HEAD and the branch back at
    // the base.
    let w = added();
    write(&w.copy(), "a.txt", "kept privately\n");
    let c = commit(&w.copy(), &["a.txt"]);
    let copy = raw(&w.copy());
    copy.reference("refs/worktree/keep", c, PreviousValue::MustNotExist, "t")
        .unwrap();
    copy.reference(BRANCH, w.base, PreviousValue::Any, "t").unwrap();
    write(&w.copy(), "a.txt", "a\n");
    write_index(&w.copy(), head_tree(&w.fx.root));
    // It is the copy's own ref: in its registration, not the shared refs.
    let reg = std::fs::canonicalize(copy.git_dir()).unwrap();
    assert!(reg.join("refs/worktree/keep").is_file());
    assert!(!w.fx.root.join(".git/refs/worktree/keep").exists());
    let s = w.status();
    assert_eq!((s.unpublished, s.releasable, s.head), (1, false, Some(w.base)), "{s:?}");
    assert!(matches!(w.release(false).unwrap(), Release::Kept { .. }));
    assert!(w.copy().exists());
}

#[test]
fn a_branch_checked_out_elsewhere_is_never_deleted() {
    let w = added();
    let repo = raw(&w.fx.root);
    repo.reference(
        "refs/heads/feature",
        w.base,
        PreviousValue::MustNotExist,
        "t",
    )
    .unwrap();
    w.set_copy_head("refs/heads/feature");
    // The main checkout now has the coroh branch checked out.
    std::fs::write(w.fx.root.join(".git/HEAD"), format!("ref: {BRANCH}\n")).unwrap();
    assert_eq!(released(w.release(true)), None);
    assert_eq!(w.branch_tip(BRANCH), Some(w.base));
}

#[test]
fn sweep_removes_links_without_following_them() {
    let w = added();
    let outside = w.fx.base.join("outside");
    std::fs::create_dir(&outside).unwrap();
    write(&outside, "keep.txt", "keep\n");
    let trash = w.data.join("trash");
    let one = format!("{NAME}-1-2-3");
    let two = format!("{NAME}-4-5-6");
    std::fs::create_dir_all(trash.join(&one).join("y")).unwrap();
    std::os::unix::fs::symlink(&outside, trash.join(&two)).unwrap();
    std::os::unix::fs::symlink(&outside, trash.join(&one).join("y/link")).unwrap();
    assert_eq!(sweep_trash(&w.data).unwrap(), 2);
    assert!(outside.join("keep.txt").exists());
    assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 0);
}

#[test]
fn sweep_removes_only_what_release_put_in_trash() {
    // A folder with a `trash` of its own and no coroh state: untouched.
    let w = ws();
    let trash = w.data.join("trash");
    std::fs::create_dir_all(trash.join("sub")).unwrap();
    std::fs::write(trash.join("precious.txt"), "keep\n").unwrap();
    std::fs::write(trash.join("sub/p2.txt"), "keep\n").unwrap();
    std::fs::create_dir_all(trash.join(format!("{NAME}-1-2-3"))).unwrap();
    assert!(!trash_pending(&w.data));
    assert_eq!(sweep_trash(&w.data).unwrap(), 0);
    assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 3);

    // With coroh's `wt` beside it, only names release makes go.
    std::fs::create_dir(w.data.join("wt")).unwrap();
    assert!(trash_pending(&w.data));
    for odd in [
        "x-1-2",
        "BAD-1-2-3",
        "a-1-2-x",
        "a--1-2",
        "-1-2-3",
        "a.b-1-2-3",
    ] {
        std::fs::create_dir(trash.join(odd)).unwrap();
    }
    assert_eq!(sweep_trash(&w.data).unwrap(), 1);
    assert!(!trash.join(format!("{NAME}-1-2-3")).exists());
    assert!(trash.join("precious.txt").exists());
    assert!(trash.join("sub/p2.txt").exists());
    assert_eq!(std::fs::read_dir(&trash).unwrap().count(), 8);
    assert!(!trash_pending(&w.data));
}

// ---- an add stopped part way --------------------------------------------------

impl Ws {
    /// Mark the record as `add` leaves it until the copy is whole.
    fn mark_making(&self) {
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(self.record()).unwrap()).unwrap();
        v["making"] = serde_json::Value::Bool(true);
        std::fs::write(self.record(), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    }

    fn registration(&self) -> PathBuf {
        std::fs::canonicalize(raw(&self.copy()).git_dir()).unwrap()
    }

    fn add_held(&self, pid: i32) -> Result<Added, WsError> {
        add_scoped(&self.data, NAME, &self.fx.root, Some(pid), Scope::Isolated)
    }

    fn release_as(&self, discard: bool, pid: i32) -> Result<Release, WsError> {
        release_scoped(&self.data, NAME, &self.copy(), discard, Some(pid), Scope::Isolated)
    }

    fn status_as(&self, pid: i32) -> WsStatus {
        status_scoped(&self.data, NAME, Some(pid), Scope::Isolated).unwrap()
    }
}

#[test]
fn add_writes_the_record_before_the_branch() {
    // A branch name taken by something else at the moment add writes it
    // leaves no record behind; a successful add leaves one, finished.
    let w = added();
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(w.record()).unwrap()).unwrap();
    assert!(v.get("making").is_none(), "a finished record carries no mark: {v}");
    // The branch add made has the one reflog line the clean-up checks for.
    let repo = raw(&w.fx.root);
    let r = repo.find_reference(BRANCH).unwrap();
    let mut log = r.log_iter();
    let lines: Vec<_> = log.all().unwrap().unwrap().map(|l| l.unwrap().message.to_string()).collect();
    assert_eq!(lines, vec!["coroh: workspace".to_owned()]);
}

#[test]
fn an_add_stopped_after_the_branch_is_cleared_and_made_again() {
    // Stopped after the branch was made, before the worktree: a record
    // marked as being made and a branch at the base; no folder, no
    // registration.
    let w = added();
    let reg = w.registration();
    std::fs::remove_dir_all(&reg).unwrap();
    std::fs::remove_dir_all(w.copy()).unwrap();
    w.mark_making();
    let s = w.status();
    assert!(s.unfinished && !s.exists && !s.releasable, "{s:?}");
    // Not an answer for a launch-time ask.
    let e = add_existing_scoped(&w.data, NAME, &w.fx.root, None, Scope::Isolated).unwrap_err();
    assert_eq!(e.code(), "no_record");

    // The next add clears it and makes the copy afresh, on the same name.
    let a = w.add().unwrap();
    assert!(!a.existing);
    assert_eq!(a.branch, "coroh/0123abcd");
    assert!(!w.status().unfinished);
    assert_eq!(w.registrations().len(), 1);
    assert!(w.status().releasable);
}

#[test]
fn an_add_stopped_during_the_checkout_is_removed_by_release() {
    // Stopped while the files were being checked out: the registration is
    // there with no marker yet, the folder holds part of the files.
    let w = added();
    let reg = w.registration();
    std::fs::remove_file(reg.join("coroh-workspace")).unwrap();
    std::fs::remove_dir_all(w.copy().join("sub")).unwrap();
    w.mark_making();
    assert!(w.status().unfinished);

    let r = w.release(false).unwrap();
    let Release::Released { branch_deleted, trashed } = r else { panic!("{r:?}") };
    assert_eq!(branch_deleted, None);
    assert!(trashed.unwrap().starts_with(w.data.join("trash")));
    assert!(!w.copy().exists());
    assert!(!w.record().exists());
    assert!(w.registrations().is_empty());
    assert!(w.branch_tip(BRANCH).is_none(), "the branch add made, still fresh, goes");
    assert_eq!(raw(&w.fx.root).head_id().unwrap(), w.base);
    if git_available() {
        let list = git(&w.fx, &["worktree", "list", "--porcelain"], &[]);
        assert!(!list.contains(NAME), "{list}");
    }
    // And the name is free for the next add.
    assert!(!w.add().unwrap().existing);
}

#[test]
fn an_add_stopped_after_the_marker_is_finished_not_removed() {
    // Stopped after the copy was whole (marker written), before the record
    // was finished: the next add answers the copy; a release treats it as
    // any other copy.
    let w = added();
    w.mark_making();
    let a = w.add().unwrap();
    assert!(a.existing);
    let s = w.status();
    assert!(!s.unfinished && s.releasable, "{s:?}");

    let w = added();
    write(&w.copy(), "work.txt", "work\n");
    w.mark_making();
    assert!(matches!(w.release(false).unwrap(), Release::Kept { .. }));
    assert!(w.copy().join("work.txt").exists());
    assert!(!w.status().unfinished);
}

#[test]
fn clearing_an_unfinished_add_keeps_a_branch_that_is_no_longer_the_one_it_made() {
    // The record names a branch that has moved on (a commit someone made,
    // or a record rewritten to name another branch at its tip): the folder
    // and registration go, the branch stays.
    let w = added();
    let reg = w.registration();
    std::fs::remove_file(reg.join("coroh-workspace")).unwrap();
    write(&w.copy(), "a.txt", "committed\n");
    let c = commit(&w.copy(), &["a.txt"]);
    w.mark_making();
    // Even with the record's base rewritten to the branch's tip.
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(w.record()).unwrap()).unwrap();
    v["base"] = serde_json::Value::String(c.to_string());
    std::fs::write(w.record(), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
    assert_eq!(released(w.release(true)), None);
    assert_eq!(w.branch_tip(BRANCH), Some(c));
    assert!(!w.copy().exists());
}

#[test]
fn one_mutating_run_at_a_time() {
    let w = added();
    let l = Layout::derive(&w.data, &Name::parse(NAME).unwrap()).unwrap();
    let held = lock(&l).unwrap();
    let lock_file = w.data.join("wt").join(format!(".{NAME}.lock"));
    assert!(lock_file.exists());
    let before = w.everything();
    assert_eq!(w.add().unwrap_err().code(), "busy");
    assert_eq!(w.release(true).unwrap_err().code(), "busy");
    assert_eq!(hold(&w.data, NAME, 1, false).unwrap_err().code(), "busy");
    assert_eq!(lock(&l).err().map(|e| e.code()), Some("busy"));
    // Status only reads.
    assert!(w.status().releasable);
    assert_eq!(w.everything(), before);
    drop(held);
    assert!(!lock_file.exists(), "the lock file goes with the lock");
    assert!(w.add().unwrap().existing);
}

// ---- a copy a session works in ------------------------------------------------

/// A live process that is not this one: a child left sleeping.
struct Other(std::process::Child);

impl Other {
    fn start() -> Other {
        Other(std::process::Command::new("sleep").arg("60").spawn().unwrap())
    }
    fn pid(&self) -> i32 {
        self.0.id() as i32
    }
}

impl Drop for Other {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_copy_held_by_another_live_session_is_neither_entered_nor_released() {
    let me = std::process::id() as i32;
    let other = Other::start();
    let w = ws();
    // Session A (the other process) makes and works in the copy.
    w.add_held(other.pid()).unwrap();
    let hold_file = w.data.join("wt").join(format!("{NAME}.hold"));
    assert_eq!(std::fs::read_to_string(&hold_file).unwrap(), format!("pid {}\n", other.pid()));
    // A asks about its own copy: not in use, releasable.
    assert!(!w.status_as(other.pid()).in_use);

    // Session B (this process) sees it in use, can't enter it, and its quit
    // or discard keeps it.
    let s = w.status_as(me);
    assert!(s.in_use && !s.releasable && !s.dirty, "{s:?}");
    let before = w.everything();
    assert_eq!(w.add_held(me).unwrap_err().code(), "in_use");
    assert_eq!(
        add_existing_scoped(&w.data, NAME, &w.fx.root, Some(me), Scope::Isolated)
            .unwrap_err()
            .code(),
        "in_use"
    );
    assert_eq!(hold(&w.data, NAME, me, false).unwrap_err().code(), "in_use");
    assert_eq!(w.release_as(false, me).unwrap(), Release::InUse);
    assert_eq!(w.release_as(true, me).unwrap(), Release::InUse);
    // A run that names no process counts any live holder as another.
    assert_eq!(w.release(false).unwrap(), Release::InUse);
    // B's drop does not take A's hold away.
    assert!(!hold(&w.data, NAME, me, true).unwrap());
    assert_eq!(w.everything(), before);

    // A leaves (drops its hold): B may enter, and then holds it.
    assert!(!hold(&w.data, NAME, other.pid(), true).unwrap());
    assert!(!hold_file.exists());
    assert!(w.add_held(me).unwrap().existing);
    assert_eq!(std::fs::read_to_string(&hold_file).unwrap(), format!("pid {me}\n"));
    // B's own release removes it, hold and all.
    assert_eq!(released(w.release_as(false, me)).as_deref(), Some("coroh/0123abcd"));
    assert!(!hold_file.exists());
}

#[test]
fn a_holder_that_is_gone_holds_nothing() {
    let me = std::process::id() as i32;
    let w = ws();
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let gone = child.id() as i32;
    child.wait().unwrap();
    w.add_held(gone).unwrap();
    assert!(!w.status_as(me).in_use);
    assert!(w.status_as(me).releasable);
    // A resume into the copy takes it over.
    assert!(hold(&w.data, NAME, me, false).unwrap());
    assert!(!w.status_as(me).in_use);
    assert_eq!(released(w.release_as(false, me)).as_deref(), Some("coroh/0123abcd"));
}
