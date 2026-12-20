//! The diff text: formatting of each kind of change, cut marks, non-UTF-8
//! paths, and that a diff writes nothing. Where git is on PATH, the text is
//! compared with `git diff HEAD` and applied with `git apply`.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use gix::bstr::ByteSlice;
use gix::object::tree::EntryKind;
use gix::refs::transaction::PreviousValue;

use crate::tests::*;
use crate::*;

fn kinds_fixture() -> Fx {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\nb\nc\n");
    write(&fx.root, "gone.txt", "gone\n");
    write(&fx.root, "tool.sh", "#!/bin/sh\n");
    write(&fx.root, "kind.txt", "a file\n");
    write(&fx.root, "bin.dat", b"\x00\x01\x02 old");
    write(&fx.root, "tail.txt", "x\ny");
    write(
        &fx.root,
        "sub/deep.txt",
        "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n",
    );
    symlink(&fx.root, "link", "a.txt");
    commit(
        &fx.root,
        &[
            "a.txt",
            "gone.txt",
            "tool.sh",
            "kind.txt",
            "bin.dat",
            "tail.txt",
            "sub/deep.txt",
            "link",
        ],
    );
    write(&fx.root, "a.txt", "a\nB\nc\n");
    std::fs::remove_file(fx.root.join("gone.txt")).unwrap();
    chmod(&fx.root, "tool.sh", 0o755);
    std::fs::remove_file(fx.root.join("kind.txt")).unwrap();
    symlink(&fx.root, "kind.txt", "a.txt");
    write(&fx.root, "bin.dat", b"\x00\x01\x02 new");
    write(&fx.root, "tail.txt", "x\ny\n");
    write(
        &fx.root,
        "sub/deep.txt",
        "1\nTWO\n3\n4\n5\n6\n7\n8\n9\n10\nELEVEN\n12\n",
    );
    std::fs::remove_file(fx.root.join("link")).unwrap();
    symlink(&fx.root, "link", "sub/deep.txt");
    write(&fx.root, "new.txt", "new\n");
    write(&fx.root, "empty.txt", "");
    symlink(&fx.root, "newlink", "a.txt");
    fx
}

fn one(fx: &Fx, path: &str) -> String {
    op(&fx.root).diff(Some(path.as_bytes())).unwrap().text
}

#[test]
fn diff_formats_each_kind_of_change() {
    let fx = kinds_fixture();
    assert_eq!(
        one(&fx, "a.txt"),
        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n"
    );
    assert_eq!(
        one(&fx, "gone.txt"),
        "diff --git a/gone.txt b/gone.txt\ndeleted file mode 100644\n--- a/gone.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n"
    );
    assert_eq!(
        one(&fx, "new.txt"),
        "diff --git a/new.txt b/new.txt\nnew file mode 100644\n--- /dev/null\n+++ b/new.txt\n@@ -0,0 +1 @@\n+new\n"
    );
    assert_eq!(
        one(&fx, "empty.txt"),
        "diff --git a/empty.txt b/empty.txt\nnew file mode 100644\n"
    );
    assert_eq!(
        one(&fx, "tool.sh"),
        "diff --git a/tool.sh b/tool.sh\nold mode 100644\nnew mode 100755\n"
    );
    assert_eq!(
        one(&fx, "link"),
        "diff --git a/link b/link\n--- a/link\n+++ b/link\n@@ -1 +1 @@\n-a.txt\n\\ No newline at end of file\n+sub/deep.txt\n\\ No newline at end of file\n"
    );
    assert_eq!(
        one(&fx, "newlink"),
        "diff --git a/newlink b/newlink\nnew file mode 120000\n--- /dev/null\n+++ b/newlink\n@@ -0,0 +1 @@\n+a.txt\n\\ No newline at end of file\n"
    );
    assert_eq!(
        one(&fx, "kind.txt"),
        "diff --git a/kind.txt b/kind.txt\ndeleted file mode 100644\n--- a/kind.txt\n+++ /dev/null\n@@ -1 +0,0 @@\n-a file\n\
         diff --git a/kind.txt b/kind.txt\nnew file mode 120000\n--- /dev/null\n+++ b/kind.txt\n@@ -0,0 +1 @@\n+a.txt\n\\ No newline at end of file\n"
    );
    assert_eq!(
        one(&fx, "tail.txt"),
        "diff --git a/tail.txt b/tail.txt\n--- a/tail.txt\n+++ b/tail.txt\n@@ -1,2 +1,2 @@\n x\n-y\n\\ No newline at end of file\n+y\n"
    );
    // Two changes nine lines apart: two hunks.
    assert_eq!(
        one(&fx, "sub/deep.txt"),
        "diff --git a/sub/deep.txt b/sub/deep.txt\n--- a/sub/deep.txt\n+++ b/sub/deep.txt\n\
         @@ -1,5 +1,5 @@\n 1\n-2\n+TWO\n 3\n 4\n 5\n\
         @@ -8,5 +8,5 @@\n 8\n 9\n 10\n-11\n+ELEVEN\n 12\n"
    );
    let d = op(&fx.root).diff(Some(b"bin.dat")).unwrap();
    assert_eq!(
        d.text,
        "diff --git a/bin.dat b/bin.dat\nBinary files a/bin.dat and b/bin.dat differ\n"
    );
    assert_eq!(d.binary, ["bin.dat"]);
    assert!(!d.truncated);

    // The whole diff is every file's, in path order, and lists the binary.
    let all = op(&fx.root).diff(None).unwrap();
    assert!(!all.truncated);
    assert!(all.left_out.is_empty());
    assert_eq!(all.binary, ["bin.dat"]);
    let headers: Vec<&str> = all
        .text
        .lines()
        .filter_map(|l| l.strip_prefix("diff --git a/"))
        .map(|l| l.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        headers,
        [
            "a.txt",
            "bin.dat",
            "empty.txt",
            "gone.txt",
            "kind.txt",
            "kind.txt",
            "link",
            "new.txt",
            "newlink",
            "sub/deep.txt",
            "tail.txt",
            "tool.sh"
        ]
    );

    // A path that has no changes, or is not a path at all, is refused.
    for p in [
        &b"sub"[..],
        b"missing.txt",
        b"../a.txt",
        b"/a.txt",
        b"",
        b"a.txt\0",
    ] {
        assert!(
            matches!(op(&fx.root).diff(Some(p)), Err(Error::NotChanged)),
            "{:?}",
            p.as_bstr()
        );
    }

    if git_available() {
        // Tracked files only (git diff HEAD does not list untracked files);
        // git's `index` lines are the one difference.
        let tracked = [
            "a.txt",
            "bin.dat",
            "gone.txt",
            "kind.txt",
            "link",
            "sub/deep.txt",
            "tail.txt",
            "tool.sh",
        ];
        let mut args = vec!["diff", "HEAD", "--no-color", "--no-ext-diff", "--"];
        args.extend(tracked);
        let theirs: String = git(&fx, &args, &[])
            .lines()
            .filter(|l| !l.starts_with("index "))
            .map(|l| format!("{l}\n"))
            .collect();
        let ours: String = tracked.iter().map(|p| one(&fx, p)).collect();
        assert_eq!(ours, theirs, "git diff HEAD disagrees");
    }
}

#[test]
fn the_whole_diff_applies_with_git_apply() {
    if !git_available() {
        eprintln!("skipped: no git on PATH");
        return;
    }
    let fx = kinds_fixture();
    // Binary patches need the full blobs; leave the binary file as it was.
    write(&fx.root, "bin.dat", b"\x00\x01\x02 old");
    let d = op(&fx.root).diff(None).unwrap();
    assert!(d.binary.is_empty());

    let head = raw(&fx.root).head_id().unwrap().detach();
    let other = fx.base.join("applied");
    raw(&fx.root)
        .add_worktree(
            &other,
            gix::worktree::add::Head::Detached(head),
            gix::progress::Discard,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .map_err(|e| format!("{e:?}"))
        .unwrap();
    let patch = fx.base.join("patch.diff");
    std::fs::write(&patch, &d.text).unwrap();
    git_at(&fx.base, &other, &["apply", patch.to_str().unwrap()], &[]);

    for p in [
        "a.txt",
        "gone.txt",
        "tool.sh",
        "kind.txt",
        "tail.txt",
        "sub/deep.txt",
        "link",
        "new.txt",
        "empty.txt",
        "newlink",
    ] {
        assert_eq!(
            file_shape(&other.join(p)),
            file_shape(&fx.root.join(p)),
            "{p} differs after git apply"
        );
    }
}

/// (kind, executable, bytes or link target) of a path, or `None` if absent.
fn file_shape(p: &Path) -> Option<(&'static str, bool, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt;
    let md = std::fs::symlink_metadata(p).ok()?;
    Some(if md.file_type().is_symlink() {
        (
            "link",
            false,
            std::fs::read_link(p)
                .unwrap()
                .as_os_str()
                .as_bytes()
                .to_vec(),
        )
    } else {
        (
            "file",
            md.permissions().mode() & 0o100 != 0,
            std::fs::read(p).unwrap(),
        )
    })
}

#[test]
fn staged_files_and_gitlinks_are_diffed_against_head() {
    let fx = fixture();
    write(&fx.root, "keep.txt", "k\n");
    commit(&fx.root, &["keep.txt"]);
    // Stage a new file and a gitlink by editing the index.
    write(&fx.root, "staged.txt", "s\n");
    std::fs::create_dir(fx.root.join("module")).unwrap();
    let repo = raw(&fx.root);
    let id = repo.write_blob("s\n").unwrap().detach();
    let sub = ObjectId::from_hex(b"0123456789012345678901234567890123456789").unwrap();
    let mut index = repo.open_index().unwrap();
    let md = gix::index::fs::Metadata::from_path_no_follow(&fx.root.join("staged.txt")).unwrap();
    index.dangerously_push_entry(
        gix::index::entry::Stat::from_fs(&md).unwrap(),
        id,
        gix::index::entry::Flags::empty(),
        gix::index::entry::Mode::FILE,
        "staged.txt".into(),
    );
    index.dangerously_push_entry(
        Default::default(),
        sub,
        gix::index::entry::Flags::empty(),
        gix::index::entry::Mode::COMMIT,
        "module".into(),
    );
    index.sort_entries();
    index.write(Default::default()).unwrap();

    let d = op(&fx.root).diff(None).unwrap();
    assert_eq!(
        d.text,
        "diff --git a/module b/module\nnew file mode 160000\n--- /dev/null\n+++ b/module\n@@ -0,0 +1 @@\n+Subproject commit 0123456789012345678901234567890123456789\n\
         diff --git a/staged.txt b/staged.txt\nnew file mode 100644\n--- /dev/null\n+++ b/staged.txt\n@@ -0,0 +1 @@\n+s\n"
    );
}

#[test]
fn diff_cuts_are_marked_and_bounded() {
    let fx = fixture();
    let old: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
    let new: String = (0..20_000).map(|i| format!("LINE {i}\n")).collect();
    write(&fx.root, "big.txt", &old);
    write(&fx.root, "small.txt", "s\n");
    commit(&fx.root, &["big.txt", "small.txt"]);
    write(&fx.root, "big.txt", &new);
    write(&fx.root, "small.txt", "S\n");

    // Every file: the big one stops at its share, marked, and the next file
    // still shows.
    let all = op(&fx.root).diff(None).unwrap();
    assert!(all.truncated);
    assert!(all.text.len() <= limits::DIFF_FILE_BYTES + 1024);
    let mark = all
        .text
        .lines()
        .find(|l| l.starts_with("[coroh: cut"))
        .expect("a cut mark");
    assert!(
        mark.contains("more lines of this file's diff not shown; ask for this path alone"),
        "{mark}"
    );
    assert!(all.text.contains("diff --git a/small.txt b/small.txt"));
    assert!(all.text.ends_with("+S\n"));

    // Alone, it may use the whole response bound.
    let alone = op(&fx.root).diff(Some(b"big.txt")).unwrap();
    assert!(alone.truncated);
    assert!(alone.text.len() > limits::DIFF_FILE_BYTES);
    assert!(alone.text.len() <= limits::DIFF_BYTES);
    let last = alone.text.lines().last().unwrap();
    assert!(
        last.starts_with("[coroh: cut, ")
            && last.ends_with("more lines of this file's diff not shown]"),
        "{last}"
    );
    // The cut is at a line: everything before the mark is whole lines.
    let body = alone.text.strip_suffix(&format!("{last}\n")).unwrap();
    assert!(body.ends_with('\n'));

    // Many files: the response stops, and says how many files are left.
    let fx = fixture();
    write(&fx.root, "k", "k\n");
    commit(&fx.root, &["k"]);
    let chunk: String = (0..1500).map(|i| format!("n{i}\n")).collect();
    for i in 0..40 {
        write(&fx.root, &format!("f{i:02}.txt"), &chunk);
    }
    let d = op(&fx.root).diff(None).unwrap();
    assert!(d.truncated);
    assert!(d.text.len() <= limits::DIFF_BYTES, "{}", d.text.len());
    let last = d.text.lines().last().unwrap();
    assert!(
        last.starts_with("[coroh: cut, ") && last.ends_with("more changed files not shown]"),
        "{last}"
    );
}

#[test]
fn non_utf8_paths_are_quoted_and_diffable() {
    // A path that is not UTF-8, committed and then gone from the working
    // tree (macOS file systems refuse to create such a name, so it lives in
    // HEAD and the index only): listed by its bytes, found by its bytes,
    // and quoted in the text as git quotes it.
    let fx = fixture();
    write(&fx.root, "k", "k\n");
    commit(&fx.root, &["k"]);
    let path = b"caf\xe9 \"q\".txt";
    let repo = raw(&fx.root);
    let head = repo.head_id().unwrap().detach();
    let blob = repo.write_blob("old\n").unwrap().detach();
    let mut ed = repo.edit_tree(head_tree(&fx.root)).unwrap();
    ed.upsert(path.as_bstr(), EntryKind::Blob, blob).unwrap();
    let tree = ed.write().unwrap().detach();
    let c = gix::objs::Commit {
        tree,
        parents: vec![head].into(),
        author: sig(),
        committer: sig(),
        encoding: None,
        message: "odd name\n".into(),
        extra_headers: vec![],
    };
    let id = repo.write_object(&c).unwrap().detach();
    repo.reference("refs/heads/main", id, PreviousValue::Any, "t")
        .unwrap();
    repo.reference("HEAD", id, PreviousValue::Any, "t").ok();
    let mut index = repo.index_from_tree(&tree).unwrap();
    for (e, p) in index.entries_mut_with_paths() {
        if p == "k" {
            let md = gix::index::fs::Metadata::from_path_no_follow(&fx.root.join("k")).unwrap();
            e.stat = gix::index::entry::Stat::from_fs(&md).unwrap();
        }
    }
    index.write(Default::default()).unwrap();
    // Content that is not UTF-8 is shown lossily.
    write(&fx.root, "k", b"k \xff\n");

    let s = op(&fx.root).status().unwrap();
    let listed: Vec<&[u8]> = s.entries.iter().map(|e| e.path.as_slice()).collect();
    assert_eq!(listed, [&path[..], b"k"]);
    let d = op(&fx.root).diff(Some(path)).unwrap();
    assert_eq!(
        d.text,
        "diff --git \"a/caf\\351 \\\"q\\\".txt\" \"b/caf\\351 \\\"q\\\".txt\"\ndeleted file mode 100644\n\
         --- \"a/caf\\351 \\\"q\\\".txt\"\t\n+++ /dev/null\n@@ -1 +0,0 @@\n-old\n"
    );
    assert_eq!(
        op(&fx.root).diff(Some(b"k")).unwrap().text,
        "diff --git a/k b/k\n--- a/k\n+++ b/k\n@@ -1 +1 @@\n-k\n+k \u{fffd}\n"
    );
    if git_available() {
        let theirs: String = git(&fx, &["diff", "HEAD", "--no-color", "--", ".", ":!k"], &[])
            .lines()
            .filter(|l| !l.starts_with("index "))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(theirs, d.text, "git quotes paths otherwise");
    }
}

#[test]
fn diff_leaves_out_large_new_files() {
    let fx = fixture();
    write(&fx.root, "k", "k\n");
    commit(&fx.root, &["k"]);
    write(
        &fx.root,
        "huge.bin",
        vec![b'x'; limits::NEW_FILE_BYTES as usize + 1],
    );
    write(&fx.root, "ok.txt", "ok\n");
    let d = op(&fx.root).diff(None).unwrap();
    assert_eq!(
        d.left_out,
        [LeftOut {
            path: "huge.bin".into(),
            reason: LeftOutReason::TooLarge {
                size: limits::NEW_FILE_BYTES + 1
            },
        }]
    );
    assert!(!d.text.contains("huge.bin"));
    assert!(d.text.contains("+ok\n"));
}

/// A tracked file larger than [`limits::DIFF_FILE_READ_BYTES`] is left
/// out of a diff as too large (a snapshot still carries it), and a diff
/// stops reading files once it has read [`limits::DIFF_READ_BYTES`] in all.
#[test]
fn diff_reads_are_bounded_per_file_and_in_all() {
    let fx = fixture();
    let big = limits::DIFF_FILE_READ_BYTES as usize + 2;
    write(&fx.root, "big.txt", "x\n".repeat(big / 2));
    // Binary, so nothing is compared line by line: 14 MiB read for each.
    let each = 7 * 1024 * 1024;
    let n = (limits::DIFF_READ_BYTES / (2 * each as u64)) as usize + 2;
    let bins: Vec<String> = (0..n).map(|i| format!("bin/{i}.dat")).collect();
    for b in &bins {
        write(&fx.root, b, vec![0u8; each]);
    }
    let mut paths: Vec<&str> = bins.iter().map(String::as_str).collect();
    paths.push("big.txt");
    commit(&fx.root, &paths);
    write(&fx.root, "big.txt", "y\n".repeat(big / 2));
    for b in &bins {
        let mut bytes = vec![0u8; each];
        bytes[each - 1] = 1;
        write(&fx.root, b, bytes);
    }
    let r = op(&fx.root);
    let d = r.diff(None).unwrap();
    let mut want = vec![LeftOut {
        path: "big.txt".into(),
        reason: LeftOutReason::TooLarge { size: big as u64 },
    }];
    want.push(LeftOut {
        path: bins[n - 1].as_str().into(),
        reason: LeftOutReason::TotalTooLarge,
    });
    assert_eq!(d.left_out, want);
    assert_eq!(d.binary.len(), n - 1, "{:?}", d.binary);
    assert!(!d.text.contains("big.txt"));
    // Alone, the large file is left out the same way.
    let alone = r.diff(Some(b"big.txt")).unwrap();
    assert_eq!(alone.left_out, want[..1]);
    // A snapshot carries it.
    let snap = r.snapshot(&room()).unwrap();
    assert!(
        !snap.left_out.iter().any(|l| l.path == "big.txt"),
        "{:?}",
        snap.left_out
    );
}

#[test]
fn diff_is_refused_with_the_uncommitted_level() {
    let fx = fixture();
    write(&fx.root, "a.txt", "a\n");
    commit(&fx.root, &["a.txt"]);
    write(&fx.root, ".gitattributes", "*.txt text\n");
    commit(&fx.root, &[".gitattributes"]);
    write(&fx.root, "a.txt", "b\n");
    assert!(matches!(
        op(&fx.root).diff(None),
        Err(Error::Refused(Refusal::Filters))
    ));
}

#[test]
fn status_and_diff_write_nothing() {
    let fx = kinds_fixture();
    // Zeroed stat data: a status or diff that refreshed the index would
    // write it now.
    let repo = raw(&fx.root);
    let mut index = repo.open_index().unwrap();
    for e in index.entries_mut() {
        e.stat = Default::default();
    }
    index.write(Default::default()).unwrap();
    repo.reference(
        "refs/heads/other",
        repo.head_id().unwrap().detach(),
        PreviousValue::MustNotExist,
        "t",
    )
    .unwrap();

    let git_dir = fx.root.join(".git");
    let before = files_state(&git_dir);
    let refs_before = all_refs(&fx.root);
    let loose = loose_objects(&git_dir);
    let r = op(&fx.root);
    for _ in 0..2 {
        r.status().unwrap();
        r.diff(None).unwrap();
        r.diff(Some(b"a.txt")).unwrap();
        r.diff(Some(b"new.txt")).unwrap();
    }
    assert_eq!(loose_objects(&git_dir), loose, "objects were written");
    assert_eq!(all_refs(&fx.root), refs_before);
    // Every file under .git, the index's bytes and mtime and HEAD included.
    assert_eq!(files_state(&git_dir), before, "status or diff changed .git");
}

fn loose_objects(git_dir: &Path) -> usize {
    let mut n = 0;
    for d in std::fs::read_dir(git_dir.join("objects"))
        .unwrap()
        .flatten()
    {
        let name = d.file_name();
        if name.len() == 2 && d.path().is_dir() {
            n += std::fs::read_dir(d.path()).unwrap().count();
        }
    }
    n
}
