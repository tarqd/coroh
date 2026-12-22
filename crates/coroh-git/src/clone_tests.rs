//! The guest's copy: where it may go, what is refused, what is written and
//! that a refused or stopped copy leaves nothing.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gix::bstr::BString;

use crate::clone::*;
use crate::open::{Scope, open_scoped};
use crate::tests::{all_refs, git_at, git_available, room};
use crate::*;

fn plenty(_: &Path) -> io::Result<u64> {
    Ok(1 << 40)
}

fn ingest_limits() -> IngestLimits {
    IngestLimits {
        free_disk: plenty,
        ..IngestLimits::default()
    }
}

fn lim() -> CloneLimits {
    CloneLimits {
        free_disk: plenty,
        ..CloneLimits::default()
    }
}

/// [`look`] with the test limits.
fn look(l: &CloneLayout) -> Result<Look, CloneError> {
    crate::clone::look(l, &lim())
}

const FREE: Look = Look::Free { empty: false };

/// A canonical temp folder with a data folder path in it (not made), and
/// the target `<base>/work/copy` (its parent made, itself not).
pub(crate) struct Cx {
    _tmp: tempfile::TempDir,
    pub(crate) base: PathBuf,
    pub(crate) data: PathBuf,
    pub(crate) layout: CloneLayout,
}

pub(crate) fn cx() -> Cx {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let data = base.join("data");
    std::fs::create_dir(base.join("work")).unwrap();
    let layout = CloneLayout::to(&data, &room(), &base.join("work").join("copy")).unwrap();
    Cx {
        _tmp: tmp,
        base,
        data,
        layout,
    }
}

/// One entry of a hand-made commit: mode, path, content (a gitlink's
/// content is ignored).
type Row<'a> = (&'a str, &'a [u8], &'a [u8]);

/// A pack of one root commit holding `rows`, and the commit.
fn pack_of(rows: &[Row<'_>]) -> (Vec<u8>, ObjectId) {
    crate::testing::tree_pack(rows)
}

fn file<'a>(path: &'a str, content: &'a str) -> Row<'a> {
    ("100644", path.as_bytes(), content.as_bytes())
}

fn making(cx: &Cx, l: &CloneLimits) -> Box<Making> {
    match begin(&cx.layout, l).unwrap() {
        Begun::Making(m) => m,
        other => panic!("expected a copy to be made, got {other:?}"),
    }
}

fn clone_with(cx: &Cx, pack: &[u8], tip: ObjectId, l: &CloneLimits, interrupt: &AtomicBool) -> Result<Made, CloneError> {
    let m = making(cx, l);
    let q = m
        .repo()
        .ingest(&mut &pack[..], tip, None, &ingest_limits(), &AtomicBool::new(false))
        .unwrap();
    m.finish(q, interrupt)
}

fn clone_rows(cx: &Cx, rows: &[Row<'_>]) -> Result<Made, CloneError> {
    let (pack, tip) = pack_of(rows);
    clone_with(cx, &pack, tip, &lim(), &AtomicBool::new(false))
}

/// A finished copy of a small tree at the layout's target (for other
/// modules' tests).
pub(crate) fn make_clone(cx: &Cx) -> PathBuf {
    clone_rows(cx, &[file("a.txt", "a\n"), file("CLAUDE.md", "x\n")]).unwrap().path
}

/// Nothing at the target, no staging folder, no lock file.
#[track_caller]
fn nothing_left(cx: &Cx) {
    assert!(std::fs::symlink_metadata(&cx.layout.path).is_err(), "the copy's path exists");
    no_staging(cx);
}

/// No staging folder and no lock file.
#[track_caller]
fn no_staging(cx: &Cx) {
    let left: Vec<String> = match std::fs::read_dir(&cx.layout.clone_dir) {
        Ok(d) => d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => vec![],
    };
    assert!(left.is_empty(), "left behind in clone/: {left:?}");
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn marker_json(room: &str, tip: &str) -> String {
    format!("{{\"v\":1,\"room\":\"{room}\",\"tip\":\"{tip}\"}}\n")
}

// ---- 2. what is at the destination ------------------------------------------------

#[test]
fn refuses_a_target_that_is_not_empty() {
    type Make = fn(&Path);
    let cases: Vec<(&str, Make)> = vec![
        ("a file", |p| std::fs::write(p, "x").unwrap()),
        ("a symlink to a folder", |p| {
            let t = p.with_file_name("target");
            std::fs::create_dir(&t).unwrap();
            std::os::unix::fs::symlink(&t, p).unwrap();
        }),
        ("a dangling symlink", |p| std::os::unix::fs::symlink("/nowhere", p).unwrap()),
        ("a folder with one entry", |p| {
            std::fs::create_dir(p).unwrap();
            std::fs::write(p.join("x"), "x").unwrap();
        }),
        ("another room's marker", |p| {
            std::fs::create_dir_all(p.join(".git")).unwrap();
            std::fs::write(
                p.join(".git").join(MARKER),
                marker_json("fedcba9876543210", "0123456789012345678901234567890123456789"),
            )
            .unwrap();
        }),
        ("an oversized marker", |p| {
            std::fs::create_dir_all(p.join(".git")).unwrap();
            let mut body = marker_json("0123456789abcdef", "0123456789012345678901234567890123456789");
            body.push_str(&" ".repeat(5000));
            std::fs::write(p.join(".git").join(MARKER), body).unwrap();
        }),
        ("a malformed marker", |p| {
            std::fs::create_dir_all(p.join(".git")).unwrap();
            std::fs::write(p.join(".git").join(MARKER), "{\"v\":1,\"room\":\"0123456789abcdef\"}\n").unwrap();
        }),
        ("a marker with an unknown field", |p| {
            std::fs::create_dir_all(p.join(".git")).unwrap();
            std::fs::write(
                p.join(".git").join(MARKER),
                "{\"v\":1,\"room\":\"0123456789abcdef\",\"tip\":\"0123456789012345678901234567890123456789\",\"x\":1}\n",
            )
            .unwrap();
        }),
        ("a marker that is a symlink", |p| {
            std::fs::create_dir_all(p.join(".git")).unwrap();
            let real = p.with_file_name("real-marker");
            std::fs::write(&real, marker_json("0123456789abcdef", "0123456789012345678901234567890123456789")).unwrap();
            std::os::unix::fs::symlink(&real, p.join(".git").join(MARKER)).unwrap();
        }),
        ("a .git that is a symlink", |p| {
            std::fs::create_dir(p).unwrap();
            let real = p.with_file_name("real-git");
            std::fs::create_dir(&real).unwrap();
            std::fs::write(real.join(MARKER), marker_json("0123456789abcdef", "0123456789012345678901234567890123456789")).unwrap();
            std::os::unix::fs::symlink(&real, p.join(".git")).unwrap();
        }),
    ];
    for (what, make) in cases {
        let cx = cx();
        make(&cx.layout.path);
        let before = crate::tests::files_state(&cx.base);
        assert!(matches!(look(&cx.layout), Err(CloneError::NotEmpty)), "{what}");
        assert!(matches!(begin(&cx.layout, &lim()), Err(CloneError::NotEmpty)), "{what}");
        assert_eq!(crate::tests::files_state(&cx.base), before, "{what}: something changed");
        assert!(!cx.data.exists(), "{what}: the data folder was made");
    }
}

#[test]
fn an_existing_clone_is_reported_not_remade() {
    let cx = cx();
    let made = clone_rows(&cx, &[file("a.txt", "a\n"), file("CLAUDE.md", "x\n")]).unwrap();
    let want = Marker {
        room: room(),
        tip: made.tip,
    };
    let before = crate::tests::files_state(&cx.base);
    assert_eq!(look(&cx.layout).unwrap(), Look::Made(want.clone()));
    match begin(&cx.layout, &lim()).unwrap() {
        Begun::Existing(m) => assert_eq!(m, want),
        other => panic!("expected the existing copy, got {other:?}"),
    }
    assert_eq!(crate::tests::files_state(&cx.base), before, "nothing changes");
    no_staging(&cx);
}

/// Every field is known or the folder is not one of ours: a marker with the
/// `withheld` count an earlier build wrote is not read either.
#[test]
fn a_marker_with_an_unknown_field_is_not_read() {
    let tip = "0123456789012345678901234567890123456789";
    let ours = marker_json("0123456789abcdef", tip);
    let withheld = ours.replace('}', ",\"withheld\":0}");
    for (body, read) in [(ours, true), (withheld, false)] {
        let cx = cx();
        std::fs::create_dir_all(cx.layout.path.join(".git")).unwrap();
        std::fs::write(cx.layout.path.join(".git").join(MARKER), &body).unwrap();
        let got = look(&cx.layout);
        if read {
            let want = Marker { room: room(), tip: ObjectId::from_hex(tip.as_bytes()).unwrap() };
            assert_eq!(got.unwrap(), Look::Made(want));
        } else {
            assert!(matches!(got, Err(CloneError::NotEmpty)), "{body}");
        }
    }
}

#[test]
fn an_empty_folder_is_replaced_by_the_copy() {
    let cx = cx();
    std::fs::create_dir(&cx.layout.path).unwrap();
    assert_eq!(look(&cx.layout).unwrap(), Look::Free { empty: true });
    // Still there, and still empty, until the copy is whole.
    drop(making(&cx, &lim()));
    assert!(names_in(&cx.layout.path).is_empty());
    let made = clone_rows(&cx, &[file("a.txt", "a\n")]).unwrap();
    assert_eq!(names_in(&made.path), [".git", "a.txt"]);
    no_staging(&cx);
}

#[test]
fn a_target_is_an_absolute_path_with_a_real_parent() {
    let cx = cx();
    let to = |p: &Path| CloneLayout::to(&cx.data, &room(), p);
    for bad in ["", "copy", "./copy", "/", "/tmp/../copy", "/tmp/./copy", "/tmp/copy/..", "/tmp/copy/."] {
        assert!(matches!(to(Path::new(bad)), Err(CloneError::BadFolder)), "{bad:?}");
    }
    for name in [".git", ".GIT", ".Git"] {
        assert!(matches!(to(&cx.base.join("work").join(name)), Err(CloneError::BadFolder)), "{name}");
    }
    assert!(to(&cx.base.join("work/copy.git")).is_ok());
    std::fs::write(cx.base.join("file"), "x").unwrap();
    std::os::unix::fs::symlink("/nowhere", cx.base.join("dangling")).unwrap();
    for parent in ["missing", "file", "dangling"] {
        assert!(matches!(to(&cx.base.join(parent).join("copy")), Err(CloneError::NoParent)), "{parent}");
    }
    // A parent reached through a link is the folder it names.
    std::os::unix::fs::symlink(cx.base.join("work"), cx.base.join("link")).unwrap();
    assert_eq!(to(&cx.base.join("link").join("copy")).unwrap().path, cx.layout.path);
}

#[test]
fn refuses_a_target_inside_a_repository() {
    type Make = fn(&Path);
    let cases: Vec<(&str, Make)> = vec![
        ("a .git folder", |p| std::fs::create_dir(p).unwrap()),
        ("a linked worktree's .git file", |p| std::fs::write(p, "gitdir: /elsewhere\n").unwrap()),
        ("a .git link", |p| std::os::unix::fs::symlink("/nowhere", p).unwrap()),
    ];
    for (what, make) in cases {
        for target in ["copy", "deep/er/copy"] {
            let cx = cx();
            let work = cx.base.join("work");
            std::fs::create_dir_all(work.join("deep/er")).unwrap();
            make(&work.join(".git"));
            let layout = CloneLayout::to(&cx.data, &room(), &work.join(target)).unwrap();
            assert!(matches!(look(&layout), Err(CloneError::InRepo)), "{what}, {target}");
            assert!(matches!(begin(&layout, &lim()), Err(CloneError::InRepo)), "{what}, {target}");
            assert!(!cx.data.exists(), "{what}: the data folder was made");
            assert!(!layout.path.exists());
        }
    }
}

#[test]
fn refuses_a_target_inside_a_bare_repository() {
    let cx = cx();
    let bare = cx.base.join("work/bare.git");
    gix::init_bare(&bare).unwrap();
    std::fs::create_dir(bare.join("deep")).unwrap();
    for target in ["copy", "deep/copy", "refs/copy"] {
        let layout = CloneLayout::to(&cx.data, &room(), &bare.join(target)).unwrap();
        assert!(matches!(look(&layout), Err(CloneError::InRepo)), "{target}");
    }
    // Only all three make a git folder.
    std::fs::remove_file(bare.join("HEAD")).unwrap();
    let layout = CloneLayout::to(&cx.data, &room(), &bare.join("copy")).unwrap();
    assert_eq!(look(&layout).unwrap(), Look::Free { empty: false });
}

/// A device reader that puts everything under a folder named `work` on
/// another disk.
fn work_is_elsewhere(p: &Path) -> io::Result<u64> {
    Ok(u64::from(p.components().any(|c| c.as_os_str() == "work")))
}

#[test]
fn refuses_a_target_on_another_disk() {
    let cx = cx();
    let l = CloneLimits { device: work_is_elsewhere, ..lim() };
    assert!(matches!(crate::clone::look(&cx.layout, &l), Err(CloneError::OtherDisk)));
    assert!(matches!(begin(&cx.layout, &l), Err(CloneError::OtherDisk)));
    assert!(!cx.data.exists(), "the data folder was made");
    // A copy already there is found all the same.
    make_clone(&cx);
    assert!(matches!(crate::clone::look(&cx.layout, &l), Ok(Look::Made(_))));
}

// ---- 3. where the data folder is ------------------------------------------------

#[test]
fn refuses_symlinked_data_folders() {
    // The data folder itself a link.
    let cx1 = cx();
    let real = cx1.base.join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &cx1.data).unwrap();
    assert!(matches!(look(&cx1.layout), Err(CloneError::Place)));
    assert!(matches!(begin(&cx1.layout, &lim()), Err(CloneError::Place)));
    assert!(names_in(&real).is_empty(), "nothing made through the link");

    // `clone/` a link.
    let cx2 = cx();
    std::fs::create_dir(&cx2.data).unwrap();
    let real = cx2.base.join("real");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &cx2.layout.clone_dir).unwrap();
    assert!(matches!(look(&cx2.layout), Err(CloneError::Place)));
    assert!(matches!(begin(&cx2.layout, &lim()), Err(CloneError::Place)));
    assert!(names_in(&real).is_empty(), "nothing made through the link");

    // `clone` a file, the data folder a file.
    let cx3 = cx();
    std::fs::create_dir(&cx3.data).unwrap();
    std::fs::write(&cx3.layout.clone_dir, "x").unwrap();
    assert!(matches!(begin(&cx3.layout, &lim()), Err(CloneError::Place)));
    let cx4 = cx();
    std::fs::write(&cx4.data, "x").unwrap();
    assert!(matches!(begin(&cx4.layout, &lim()), Err(CloneError::Place)));

    // A data folder that is not an absolute path without dots.
    for bad in ["relative/data", "/tmp/../data", "/tmp/./data"] {
        let l = CloneLayout::to(Path::new(bad), &room(), &cx4.layout.path);
        assert!(matches!(l, Err(CloneError::Place)), "{bad}");
    }
    assert!(matches!(
        CloneLayout::to(&cx4.base.join("missing").join("data"), &room(), &cx4.layout.path),
        Err(CloneError::Place)
    ));
}

#[test]
fn refuses_a_data_folder_inside_a_repository() {
    type Make = fn(&Cx);
    let cases: Vec<(&str, Make)> = vec![
        ("a .git folder in the data folder", |c| std::fs::create_dir_all(c.data.join(".git")).unwrap()),
        ("a .git file in the data folder", |c| {
            std::fs::create_dir_all(&c.data).unwrap();
            std::fs::write(c.data.join(".git"), "gitdir: /elsewhere\n").unwrap();
        }),
        ("a .git link in the data folder", |c| {
            std::fs::create_dir_all(&c.data).unwrap();
            std::os::unix::fs::symlink("/nowhere", c.data.join(".git")).unwrap();
        }),
        ("a .git folder in clone/", |c| std::fs::create_dir_all(c.layout.clone_dir.join(".git")).unwrap()),
        ("a .git folder above the data folder", |c| std::fs::create_dir(c.base.join(".git")).unwrap()),
        ("a .git file above the data folder", |c| std::fs::write(c.base.join(".git"), "gitdir: x\n").unwrap()),
        ("a .git folder above, no data folder yet", |c| {
            std::fs::create_dir(c.base.join(".git")).unwrap();
            assert!(!c.data.exists());
        }),
    ];
    for (what, make) in cases {
        let cx = cx();
        make(&cx);
        let before = crate::tests::files_state(&cx.base);
        let existed = cx.data.exists();
        assert!(matches!(look(&cx.layout), Err(CloneError::Place)), "{what}");
        assert!(matches!(begin(&cx.layout, &lim()), Err(CloneError::Place)), "{what}");
        assert_eq!(crate::tests::files_state(&cx.base), before, "{what}");
        assert_eq!(cx.data.exists(), existed, "{what}: the data folder was made");
        assert!(!cx.layout.clone_dir.exists() || what.contains("clone/"), "{what}: clone/ was made");
    }
}

#[test]
fn look_creates_nothing() {
    let cx = cx();
    assert_eq!(look(&cx.layout).unwrap(), FREE);
    assert!(!cx.data.exists());
    std::fs::create_dir(&cx.data).unwrap();
    assert_eq!(look(&cx.layout).unwrap(), FREE);
    assert!(names_in(&cx.data).is_empty());
    assert!(!cx.layout.path.exists());
}

// ---- 4. the lock and stale staging folders ------------------------------------------

#[test]
fn lock_held_is_busy() {
    let cx = cx();
    let first = making(&cx, &lim());
    assert!(matches!(begin(&cx.layout, &lim()), Err(CloneError::Busy)));
    let staging = first.staging().to_path_buf();
    assert!(staging.is_dir());
    drop(first);
    assert!(!staging.exists(), "dropping a copy being made deletes its staging folder");
    nothing_left(&cx);
    // Free again.
    drop(making(&cx, &lim()));
    nothing_left(&cx);
    // Another process's lock (another open file of it) is busy too.
    std::fs::create_dir_all(&cx.layout.clone_dir).unwrap();
    let held = crate::dirs::lock_in(&cx.layout.clone_dir, ".coroh-01234567.lock").unwrap();
    assert!(matches!(begin(&cx.layout, &lim()), Err(CloneError::Busy)));
    drop(held);
}

#[test]
fn stale_staging_is_swept_for_every_room_and_nothing_else() {
    let cx = cx();
    let dir = &cx.layout.clone_dir;
    std::fs::create_dir_all(dir).unwrap();
    let stale = [
        ".making-coroh-01234567-0123456789abcdef",
        ".making-coroh-aaaaaaaa-00000000000000ff",
        ".making-coroh-bbbbbbbb-1111111111111111",
    ];
    for s in stale {
        std::fs::create_dir_all(dir.join(s).join(".git")).unwrap();
        std::fs::write(dir.join(s).join("f"), "x").unwrap();
    }
    // Held by a running copy of room cccccccc.
    let held_name = ".making-coroh-cccccccc-2222222222222222";
    std::fs::create_dir(dir.join(held_name)).unwrap();
    let held = crate::dirs::lock_in(dir, ".coroh-cccccccc.lock").unwrap();
    // Look-alikes, a file and links of the exact form.
    let target = cx.base.join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep"), "keep").unwrap();
    let kept = [
        ".making-coroh-dddddddd-333333333333333",
        ".making-coroh-DDDDDDDD-3333333333333333",
        ".making-coroh-dddddddd-3333333333333333x",
        "making-coroh-dddddddd-3333333333333333",
        ".making-coroh-ddddddd-33333333333333333",
        "coroh-dddddddd",
    ];
    for k in kept {
        std::fs::create_dir(dir.join(k)).unwrap();
    }
    std::fs::write(dir.join(".making-coroh-eeeeeeee-4444444444444444"), "a file").unwrap();
    std::os::unix::fs::symlink(&target, dir.join(".making-coroh-ffffffff-5555555555555555")).unwrap();

    assert_eq!(sweep_dir(dir, "01234567").unwrap(), 3);
    let mut want: Vec<String> = kept.iter().map(|s| s.to_string()).collect();
    want.push(held_name.into());
    want.push(".coroh-cccccccc.lock".into());
    want.push(".making-coroh-eeeeeeee-4444444444444444".into());
    want.push(".making-coroh-ffffffff-5555555555555555".into());
    want.sort();
    assert_eq!(names_in(dir), want);
    assert_eq!(std::fs::read_to_string(target.join("keep")).unwrap(), "keep");
    drop(held);

    // `begin` sweeps too, its own room included (it holds that lock).
    std::fs::create_dir(dir.join(stale[0])).unwrap();
    std::fs::create_dir(dir.join(stale[1])).unwrap();
    let m = making(&cx, &lim());
    let names = names_in(dir);
    assert!(!names.iter().any(|n| n == stale[0] || n == stale[1] || n == held_name), "{names:?}");
    drop(m);
}

#[test]
fn stale_lock_files_are_swept_and_held_ones_kept() {
    let cx = cx();
    let dir = &cx.layout.clone_dir;
    std::fs::create_dir_all(dir).unwrap();
    // Left by runs killed between taking the lock and making staging.
    for f in [".coroh-aaaaaaaa.lock", ".coroh-bbbbbbbb.lock"] {
        std::fs::write(dir.join(f), "").unwrap();
    }
    let held = crate::dirs::lock_in(dir, ".coroh-cccccccc.lock").unwrap();
    let kept = [".coroh-gggggggg.lock", ".coroh-aaaaaaa.lock", ".coroh-aaaaaaaa.lock.x", "coroh-aaaaaaaa.lock"];
    for k in kept {
        std::fs::write(dir.join(k), "").unwrap();
    }
    let target = cx.base.join("target");
    std::fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, dir.join(".coroh-dddddddd.lock")).unwrap();
    // Lock files are not counted.
    assert_eq!(sweep_dir(dir, "01234567").unwrap(), 0);
    let mut want: Vec<String> = kept.iter().map(|s| s.to_string()).collect();
    want.push(".coroh-cccccccc.lock".into());
    want.push(".coroh-dddddddd.lock".into());
    want.sort();
    assert_eq!(names_in(dir), want);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    drop(held);
    // `begin` sweeps them too.
    std::fs::write(dir.join(".coroh-eeeeeeee.lock"), "").unwrap();
    let m = making(&cx, &lim());
    assert!(!names_in(dir).iter().any(|n| n == ".coroh-eeeeeeee.lock"));
    drop(m);
}

#[test]
fn a_lock_held_for_a_moment_is_waited_for() {
    // Another room's sweep holds this room's lock only briefly: not busy.
    let cx = cx();
    std::fs::create_dir_all(&cx.layout.clone_dir).unwrap();
    let held = crate::dirs::lock_in(&cx.layout.clone_dir, ".coroh-01234567.lock").unwrap();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(40));
        drop(held);
    });
    let m = making(&cx, &lim());
    t.join().unwrap();
    drop(m);
    nothing_left(&cx);
}

// ---- 5. everything tracked is written -----------------------------------------------------

fn index_paths(path: &Path) -> Vec<BString> {
    let repo = gix::open_opts(path, gix::open::Options::isolated()).unwrap();
    let index = repo.index().unwrap();
    assert!(
        index.entries().iter().all(|e| !e.flags.contains(gix::index::entry::Flags::SKIP_WORKTREE)),
        "an entry is left out of the working tree"
    );
    index.entries().iter().map(|e| e.path(&index).to_owned()).collect()
}

const TRACKED: [&str; 15] = [
    ".CLAUDE./x",
    ".claude-plugin/plugin.json",
    ".claude/settings.json",
    ".env",
    ".envrc",
    ".gitattributes",
    ".gitmodules",
    ".mcp.json",
    "AGENTS.md",
    "CLAUDE.local.md",
    "CLAUDE.md",
    "README.md",
    "sub/.claude/x",
    "sub/AGENTS.md",
    "sub/code.rs",
];

#[test]
fn every_tracked_file_is_written_with_its_committed_bytes() {
    let cx = cx();
    let bodies: Vec<String> = TRACKED.iter().map(|p| format!("the host's {p}\n")).collect();
    let rows: Vec<Row<'_>> = TRACKED.iter().zip(&bodies).map(|(p, b)| file(p, b)).collect();
    let made = clone_rows(&cx, &rows).unwrap();
    assert_eq!(made.path, cx.layout.path);
    assert_eq!(made.files, TRACKED.len() as u64);
    let want: BTreeMap<String, Vec<u8>> =
        TRACKED.iter().zip(&bodies).map(|(p, b)| (p.to_string(), b.clone().into_bytes())).collect();
    assert_eq!(files_under(&made.path), want);
    assert_eq!(index_paths(&made.path), TRACKED);
    assert!(!made.path.join(".git/info/sparse-checkout").exists());
}

/// From a repository with an ignored and an untracked file: neither is in
/// the pack, so neither is in the copy.
#[test]
fn ignored_and_untracked_files_never_come() {
    let cx = cx();
    let host = crate::tests::fixture();
    let committed = [
        (".gitignore", "secret.txt\n"),
        (".claude/settings.json", "{\"hooks\":{}}\n"),
        ("CLAUDE.md", "read me\n"),
        (".mcp.json", "{}\n"),
        (".env", "A=1\n"),
        ("a.txt", "a\n"),
    ];
    for (p, b) in committed {
        crate::tests::write(&host.root, p, b);
    }
    let paths: Vec<&str> = committed.iter().map(|(p, _)| *p).collect();
    let tip = crate::tests::commit(&host.root, &paths);
    crate::tests::write(&host.root, "secret.txt", "ignored\n");
    crate::tests::write(&host.root, "notes.txt", "untracked\n");
    let mut pack = Vec::new();
    let stop = AtomicBool::new(false);
    crate::tests::op(&host.root).build_pack(&[tip], &[], &stop).unwrap().write_to(&mut pack, &stop).unwrap();
    let made = clone_with(&cx, &pack, tip, &lim(), &stop).unwrap();
    for (p, b) in committed {
        assert_eq!(std::fs::read_to_string(made.path.join(p)).unwrap(), b, "{p}");
    }
    for p in ["secret.txt", "notes.txt"] {
        assert!(std::fs::symlink_metadata(made.path.join(p)).is_err(), "{p} came");
    }
}

// ---- 7. links and gitlinks ---------------------------------------------------------------

#[test]
fn symlinks_are_plain_files() {
    let cx = cx();
    let made = clone_rows(
        &cx,
        &[
            ("120000", b"home", b"../../../../.."),
            ("120000", b"etc/passwd-link", b"/etc/passwd"),
            ("120000", b"to-claude", b"CLAUDE.md"),
            ("120000", b"to-dir", b"dir"),
            file("dir/inner.txt", "inner\n"),
            file("CLAUDE.md", "host\n"),
        ],
    )
    .unwrap();
    for (p, target) in [
        ("home", "../../../../.."),
        ("etc/passwd-link", "/etc/passwd"),
        ("to-claude", "CLAUDE.md"),
        ("to-dir", "dir"),
    ] {
        let md = std::fs::symlink_metadata(made.path.join(p)).unwrap();
        assert!(md.is_file(), "{p} is not a plain file");
        assert_eq!(std::fs::read_to_string(made.path.join(p)).unwrap(), target, "{p}");
    }
    assert_eq!(std::fs::read_to_string(made.path.join("CLAUDE.md")).unwrap(), "host\n");
}

#[test]
fn gitlinks_are_empty_folders() {
    let cx = cx();
    let made = clone_rows(
        &cx,
        &[
            ("160000", b"sub", b""),
            ("160000", b"libs/inner", b""),
            file("a.txt", "a\n"),
        ],
    )
    .unwrap();
    for g in ["sub", "libs/inner"] {
        let p = made.path.join(g);
        assert!(p.is_dir(), "{g}");
        assert!(names_in(&p).is_empty(), "{g} is not empty");
    }
}

// ---- 8. collisions ------------------------------------------------------------------------

#[test]
fn colliding_names_fail() {
    let cx = cx();
    std::fs::create_dir_all(&cx.base).unwrap();
    if !gix::fs::Capabilities::probe_dir(&cx.base).ignore_case {
        eprintln!("skipped: this file system tells names apart by case");
        return;
    }
    for rows in [
        vec![file("A.txt", "1\n"), file("a.txt", "2\n")],
        vec![file("Dir/x", "1\n"), file("dir/x", "2\n")],
        vec![file("Dir", "1\n"), file("dir/y", "2\n")],
        vec![file("caf\u{e9}", "1\n"), file("cafe\u{301}", "2\n")],
    ] {
        let cx = self::cx();
        let r = clone_rows(&cx, &rows);
        assert!(matches!(r, Err(CloneError::Collision)), "{r:?}");
        nothing_left(&cx);
    }
}

// ---- 9. size and disk ----------------------------------------------------------------------

/// Copy `rows` with `l`, failing with `want` before any file is written.
#[track_caller]
fn refused_before_checkout(rows: &[Row<'_>], l: &CloneLimits, want: &str) -> CloneError {
    let cx = cx();
    HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(|stage, _, _| {
            assert_ne!(stage, Stage::BeforeCheckout, "the checkout was reached");
        }))
    });
    let (pack, tip) = pack_of(rows);
    let r = clone_with(&cx, &pack, tip, l, &AtomicBool::new(false));
    HOOK.with(|h| *h.borrow_mut() = None);
    assert_eq!(r.as_ref().map_err(|e| e.code()).err(), Some(want), "{r:?}");
    nothing_left(&cx);
    r.unwrap_err()
}

/// `l` with no size warning.
fn off(l: &CloneLimits) -> CloneLimits {
    CloneLimits { tree_files: None, tree_folders: None, tree_bytes: None, checkout_wall_clock: None, ..l.clone() }
}

/// The measured tree of a refusal, and which bound it passed.
fn measured(e: CloneError) -> (TreeOver, TreeSize) {
    match e {
        CloneError::TreeTooBig { over, size, .. } => (over, size),
        e => panic!("{e:?}"),
    }
}

#[test]
fn tree_bytes_cap() {
    let rows = [file("a.txt", "0123456789"), file("CLAUDE.md", "0123456789")];
    let l = CloneLimits {
        tree_bytes: Some(20),
        ..lim()
    };
    assert_eq!(clone_rows_with(&rows, &l).unwrap().bytes, 20);
    let l = CloneLimits {
        tree_bytes: Some(19),
        ..lim()
    };
    let e = refused_before_checkout(&rows, &l, "tree_too_big");
    assert_eq!(measured(e), (TreeOver::Bytes, TreeSize { files: 2, folders: 0, bytes: 20 }));
    assert!(clone_rows_with(&rows, &off(&l)).is_ok());
}

#[test]
fn tree_files_cap() {
    let rows = [file("a", "a"), file("b", "b"), file("c/d", "d"), file(".claude/x", "x")];
    let l = CloneLimits {
        tree_files: Some(4),
        ..lim()
    };
    assert!(clone_rows_with(&rows, &l).is_ok());
    let l = CloneLimits {
        tree_files: Some(3),
        ..lim()
    };
    let e = refused_before_checkout(&rows, &l, "tree_too_big");
    assert_eq!(measured(e), (TreeOver::Files, TreeSize { files: 4, folders: 2, bytes: 4 }));
    assert!(clone_rows_with(&rows, &off(&l)).is_ok());
}

fn clone_rows_with(rows: &[Row<'_>], l: &CloneLimits) -> Result<Made, CloneError> {
    let cx = cx();
    let (pack, tip) = pack_of(rows);
    clone_with(&cx, &pack, tip, l, &AtomicBool::new(false))
}

fn free_1000(_: &Path) -> io::Result<u64> {
    Ok(1000)
}

fn no_measure(_: &Path) -> io::Result<u64> {
    Err(io::Error::other("no"))
}

#[test]
fn low_disk() {
    // 1000 free, a floor of 500: 249 bytes in a file named by one fit
    // (500 + 2 * 250), 250 do not.
    let l = CloneLimits {
        disk_floor: 500,
        free_disk: free_1000,
        ..lim()
    };
    let fits = "x".repeat(249);
    assert!(clone_rows_with(&[file("a", &fits)], &l).is_ok());
    let over = "x".repeat(250);
    refused_before_checkout(&[file("a", &over)], &l, "low_disk");
    refused_before_checkout(&[file("a", &over)], &off(&l), "low_disk");
    // The paths count too: a folder of 125 bytes and an empty file in it.
    let long = format!("{}/f", "d".repeat(125));
    refused_before_checkout(&[file(&long, "")], &off(&l), "low_disk");
    // Below the floor at the start: refused by `begin`, nothing made.
    let cx = cx();
    let l = CloneLimits {
        disk_floor: 1001,
        free_disk: free_1000,
        ..lim()
    };
    assert!(matches!(begin(&cx.layout, &l), Err(CloneError::LowDisk)));
    nothing_left(&cx);
    // Unmeasurable counts as full.
    let l = CloneLimits {
        free_disk: no_measure,
        ..lim()
    };
    assert!(matches!(begin(&cx.layout, &l), Err(CloneError::LowDisk)));
    nothing_left(&cx);
}

/// A pack whose tree names `fan` folders, each the same tree, `levels`
/// deep, with one file at the bottom: `fan ^ levels` paths from a few
/// objects.
fn fan_bomb(fan: usize, levels: usize) -> (Vec<u8>, ObjectId) {
    use crate::testing::{RawPack, commit_bytes, tree_bytes};
    use gix::object::Kind;
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x\n");
    let mut t = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"f", blob)]));
    let names: Vec<String> = (0..fan).map(|i| format!("d{i:05}")).collect();
    for _ in 0..levels {
        let rows: Vec<(&str, &[u8], ObjectId)> = names.iter().map(|n| ("40000", n.as_bytes(), t)).collect();
        t = p.obj(Kind::Tree, &tree_bytes(&rows));
    }
    let c = p.obj(Kind::Commit, &commit_bytes(t, &[]));
    (p.finish(), c)
}

/// `fan` top folders, each the same chain of `depth` folders holding one
/// file: `fan` files in `fan * (depth + 1)` folders.
fn deep_fan(fan: usize, depth: usize) -> (Vec<u8>, ObjectId) {
    use crate::testing::{RawPack, commit_bytes, tree_bytes};
    use gix::object::Kind;
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x\n");
    let mut t = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"f", blob)]));
    for _ in 0..depth {
        t = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"a", t)]));
    }
    let names: Vec<String> = (0..fan).map(|i| format!("d{i:06}")).collect();
    let rows: Vec<(&str, &[u8], ObjectId)> = names.iter().map(|n| ("40000", n.as_bytes(), t)).collect();
    let top = p.obj(Kind::Tree, &tree_bytes(&rows));
    let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
    (p.finish(), c)
}

#[test]
fn a_tree_bomb_is_refused_before_anything_is_built() {
    // 10 ^ 7 paths from a 3 KB pack: the ingest walk reads each tree once
    // and accepts it; the copy counts it the same way, before the index.
    // No size warning lets it through.
    let (pack, tip) = fan_bomb(10, 7);
    assert!(pack.len() < 4096, "{}", pack.len());
    let cx = cx();
    HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(|stage, _, _| {
            assert_ne!(stage, Stage::BeforeCheckout, "the checkout was reached");
        }))
    });
    for l in [lim(), off(&lim())] {
        let t = std::time::Instant::now();
        let r = clone_with(&cx, &pack, tip, &l, &AtomicBool::new(false));
        let took = t.elapsed();
        assert_eq!(r.as_ref().map_err(|e| e.code()).err(), Some("tree_without_end"), "{r:?}");
        assert!(took < std::time::Duration::from_secs(2), "took {took:?}");
        nothing_left(&cx);
    }
    HOOK.with(|h| *h.borrow_mut() = None);
}

/// `depth` folders in one another, each with a name `name` bytes long, over
/// `files` empty files named by 8.
fn long_paths(depth: usize, name: usize, files: usize) -> (Vec<u8>, ObjectId) {
    use crate::testing::{RawPack, commit_bytes, tree_bytes};
    use gix::object::Kind;
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"");
    let names: Vec<String> = (0..files).map(|i| format!("f{i:07}")).collect();
    let rows: Vec<(&str, &[u8], ObjectId)> = names.iter().map(|n| ("100644", n.as_bytes(), blob)).collect();
    let mut t = p.obj(Kind::Tree, &tree_bytes(&rows));
    let folder = "d".repeat(name);
    for _ in 0..depth {
        t = p.obj(Kind::Tree, &tree_bytes(&[("40000", folder.as_bytes(), t)]));
    }
    let c = p.obj(Kind::Commit, &commit_bytes(t, &[]));
    (p.finish(), c)
}

/// A small pack of long folder names over many files: the index would hold
/// every path whole. Refused before it is built, whatever the warning.
#[test]
fn paths_without_end_are_refused_before_anything_is_built() {
    HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(|stage, _, _| {
            assert_ne!(stage, Stage::BeforeCheckout, "the checkout was reached");
        }))
    });
    // One path over the bound (100 KB each, 1 GB in all); and none over it
    // (4004 bytes at most), but 400 MB in all.
    for (depth, name, files) in [(100, 1000, 10_000), (4, 998, 100_000)] {
        let (pack, tip) = long_paths(depth, name, files);
        for l in [lim(), off(&lim())] {
            let cx = cx();
            let r = clone_with(&cx, &pack, tip, &l, &AtomicBool::new(false));
            assert_eq!(r.as_ref().map_err(|e| e.code()).err(), Some("tree_without_end"), "{depth} x {name}: {r:?}");
            nothing_left(&cx);
        }
    }
    HOOK.with(|h| *h.borrow_mut() = None);
}

#[test]
fn the_paths_are_counted_whole() {
    let link = "1".repeat(40);
    let rows: &[Row<'_>] = &[file("a", "x"), file("bb/c", "x"), file("bb/dd/eee", "x"), ("160000", b"sub", link.as_bytes())];
    let (pack, tip) = pack_of(rows);
    let cx = cx();
    let m = making(&cx, &lim());
    let q = m.repo().ingest(&mut &pack[..], tip, None, &ingest_limits(), &AtomicBool::new(false)).unwrap();
    m.repo().set_fetched_refs(&room(), &cx.layout.clone_dir, q).unwrap();
    let local = m.repo().local();
    let tree = local.find_commit(tip).unwrap().tree_id().unwrap().detach();
    let c = count_tree(&local, tree, &AtomicBool::new(false)).unwrap();
    assert_eq!(c.size, TreeSize { files: 4, folders: 3, bytes: 3 });
    // a, bb, bb/c, bb/dd, bb/dd/eee, and sub as a file and as a folder.
    assert_eq!((c.paths, c.longest), (1 + 2 + 4 + 5 + 9 + 3 + 3, 9));
}

#[test]
fn the_tree_count_is_exact_and_can_be_interrupted() {
    // 10 ^ 3 files: refused at 999, made at 1000.
    let (pack, tip) = fan_bomb(10, 3);
    for (cap, ok) in [(999, false), (1000, true)] {
        let cx = cx();
        let l = CloneLimits {
            tree_files: Some(cap),
            ..lim()
        };
        let r = clone_with(&cx, &pack, tip, &l, &AtomicBool::new(false));
        assert_eq!(r.is_ok(), ok, "{cap}: {r:?}");
        if !ok {
            assert_eq!(r.unwrap_err().code(), "tree_too_big");
            nothing_left(&cx);
        }
    }
    // An interrupt set before the count stops it.
    let cx = cx();
    let r = clone_with(&cx, &pack, tip, &lim(), &AtomicBool::new(true));
    assert!(matches!(r, Err(CloneError::Cancelled)), "{r:?}");
    nothing_left(&cx);
}

#[test]
fn folders_are_counted_before_the_checkout() {
    // 20 top folders over one 49-deep chain: 20 files, 1000 folders.
    let (pack, tip) = deep_fan(20, 49);
    let cx1 = cx();
    let l = CloneLimits {
        tree_folders: Some(999),
        ..lim()
    };
    HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(|stage, _, _| {
            assert_ne!(stage, Stage::BeforeCheckout, "the checkout was reached");
        }))
    });
    let r = clone_with(&cx1, &pack, tip, &l, &AtomicBool::new(false));
    HOOK.with(|h| *h.borrow_mut() = None);
    assert_eq!(r.as_ref().map_err(|e| e.code()).err(), Some("tree_too_big"), "{r:?}");
    nothing_left(&cx1);
    let cx2 = cx();
    let l = CloneLimits {
        tree_folders: Some(1000),
        ..lim()
    };
    let made = clone_with(&cx2, &pack, tip, &l, &AtomicBool::new(false)).unwrap();
    assert!(made.path.join("d000019").join("a").is_dir());
    // At the default cap, a pack naming 400,000 folders is refused at once.
    let (pack, tip) = deep_fan(2000, 199);
    let cx3 = cx();
    let t = std::time::Instant::now();
    let r = clone_with(&cx3, &pack, tip, &lim(), &AtomicBool::new(false));
    assert_eq!(r.as_ref().map_err(|e| e.code()).err(), Some("tree_too_big"), "{r:?}");
    assert!(t.elapsed() < std::time::Duration::from_secs(5), "took {:?}", t.elapsed());
    nothing_left(&cx3);
}

/// Every file under `dir` but `.git`, with its bytes.
fn files_under(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if dir == root && e.file_name() == ".git" {
                continue;
            }
            let md = std::fs::symlink_metadata(&p).unwrap();
            if md.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

#[test]
fn the_checkout_writes_the_blobs_as_they_are() {
    // `ident`, `eol=crlf` and `working-tree-encoding` would each write more
    // than the counted bytes (`$Id$` becomes 47 bytes): none applies.
    let ids = "$Id$".repeat(1000);
    let lines = "\n".repeat(1000);
    let text = "$Id$ caf\u{e9}\n".repeat(100);
    for attrs in [
        "* ident\n",
        "* text eol=crlf\n",
        "* working-tree-encoding=UTF-16 eol=crlf ident\n",
        "* filter=lfs diff=lfs merge=lfs -text\n",
    ] {
        let rows = [
            file(".gitattributes", attrs),
            file("ids", &ids),
            file("lines", &lines),
            file("sub/.gitattributes", "*.txt ident text eol=crlf\n"),
            file("sub/t.txt", &text),
            file("only/.gitattributes", "* ident\n"),
            file(".claude/.gitattributes", "* ident\n"),
        ];
        let blobs: u64 = rows.iter().map(|r| r.2.len() as u64).sum();
        let cx = cx();
        let l = CloneLimits {
            tree_bytes: Some(blobs),
            ..lim()
        };
        let (pack, tip) = pack_of(&rows);
        let made = clone_with(&cx, &pack, tip, &l, &AtomicBool::new(false))
            .unwrap_or_else(|e| panic!("{attrs:?}: {e:?}"));
        let on_disk = files_under(&made.path);
        let want: BTreeMap<String, Vec<u8>> = rows
            .iter()
            .map(|(_, p, c)| (String::from_utf8(p.to_vec()).unwrap(), c.to_vec()))
            .collect();
        assert_eq!(on_disk, want, "{attrs:?}");
        let total: u64 = on_disk.values().map(|v| v.len() as u64).sum();
        assert!(total <= blobs, "{attrs:?}: {total} > {blobs}");
        assert_eq!(index_paths(&made.path).len(), rows.len(), "{attrs:?}");
    }
}

#[test]
fn a_gitattributes_that_collides_fails() {
    let cx = cx();
    std::fs::create_dir_all(&cx.base).unwrap();
    if !gix::fs::Capabilities::probe_dir(&cx.base).ignore_case {
        eprintln!("skipped: this file system tells names apart by case");
        return;
    }
    let r = clone_rows(&cx, &[file(".GITATTRIBUTES", "x\n"), file(".gitattributes", "* ident\n")]);
    assert!(matches!(r, Err(CloneError::Collision)), "{r:?}");
    nothing_left(&cx);
}

// ---- 11. the copy's .git --------------------------------------------------------------------

#[test]
fn clone_git_dir_is_corohs() {
    let cx = cx();
    let made = clone_rows(&cx, &[file("a.txt", "a\n"), file(".mcp.json", "{}\n")]).unwrap();
    let dot_git = made.path.join(".git");
    let names = names_in(&dot_git);
    assert!(!names.iter().any(|n| n == "hooks"), "{names:?}");
    assert!(!names.iter().any(|n| n == "coroh"), "no ledger or quarantine left: {names:?}");
    let caps = gix::fs::Capabilities::probe_dir(&cx.base);
    let config = std::fs::read_to_string(dot_git.join("config")).unwrap();
    assert_eq!(config, config_template(&caps));
    for word in ["sparse", "remote", "user", "include", "filter", "hooksPath", "fsmonitor"] {
        assert!(!config.contains(word), "{word} in the config");
    }
    assert!(config.contains("\tsymlinks = false\n"));
    assert_eq!(
        std::fs::read_to_string(dot_git.join("HEAD")).unwrap(),
        "ref: refs/heads/coroh/01234567\n"
    );
    let refs = all_refs(&made.path);
    let tip = made.tip.to_string();
    let want: BTreeMap<String, String> = [
        ("refs/coroh/0123456789abcdef/host".to_string(), tip.clone()),
        ("refs/heads/coroh/01234567".to_string(), tip.clone()),
    ]
    .into_iter()
    .collect();
    assert_eq!(refs, want);
    assert_eq!(
        std::fs::read_to_string(dot_git.join(MARKER)).unwrap(),
        marker_json("0123456789abcdef", &tip)
    );
    let repo = open_scoped(&made.path, None, Scope::Isolated).unwrap();
    assert_eq!(repo.head().unwrap(), Some(made.tip));
    assert_eq!(repo.branch().unwrap().unwrap(), "coroh/01234567");
    assert!(!repo.ledger_entry(&room(), Role::Guest).exists());
    assert!(!repo.ledger_entry(&room(), Role::Host).exists());
    assert!(made.objects >= 3);
}

// ---- 12. stopping, atomicity ------------------------------------------------------------------

#[test]
fn interrupt_timeout_and_drop_leave_nothing() {
    let rows = [file("a.txt", "a\n"), file("b/c.txt", "c\n")];
    let (pack, tip) = pack_of(&rows);

    // Set before: no file is written.
    let cx1 = cx();
    HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(|stage, _, _| {
            assert_ne!(stage, Stage::BeforeCheckout, "the checkout was reached");
        }))
    });
    let r = clone_with(&cx1, &pack, tip, &lim(), &AtomicBool::new(true));
    HOOK.with(|h| *h.borrow_mut() = None);
    assert!(matches!(r, Err(CloneError::Cancelled)), "{r:?}");
    nothing_left(&cx1);

    // Set during the copy (at the checkout, or just before the rename):
    // cancelled.
    for at in [Stage::BeforeCheckout, Stage::BeforeRename] {
        let cx2 = cx();
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let f = flag.clone();
        HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |stage, _, _| {
                if stage == at {
                    f.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }))
        });
        let r = clone_with(&cx2, &pack, tip, &lim(), &flag);
        HOOK.with(|h| *h.borrow_mut() = None);
        assert!(matches!(r, Err(CloneError::Cancelled)), "{at:?}: {r:?}");
        nothing_left(&cx2);
    }

    let cx3 = cx();
    let l = CloneLimits {
        checkout_wall_clock: Some(std::time::Duration::ZERO),
        ..lim()
    };
    let r = clone_with(&cx3, &pack, tip, &l, &AtomicBool::new(false));
    assert!(matches!(r, Err(CloneError::Timeout)), "{r:?}");
    nothing_left(&cx3);

    // Dropped after the pack came in, before finishing.
    let cx4 = cx();
    let m = making(&cx4, &lim());
    let q = m
        .repo()
        .ingest(&mut &pack[..], tip, None, &ingest_limits(), &AtomicBool::new(false))
        .unwrap();
    drop(q);
    drop(m);
    nothing_left(&cx4);

    // A refused pack: the copy is dropped with it.
    let cx5 = cx();
    let m = making(&cx5, &lim());
    let r = m
        .repo()
        .ingest(&mut &pack[..pack.len() - 5], tip, None, &ingest_limits(), &AtomicBool::new(false));
    assert!(r.is_err());
    drop(m);
    nothing_left(&cx5);
}

/// Files under `dir` but `.git`.
fn count_files(dir: &Path) -> usize {
    files_under(dir).len()
}

#[test]
fn the_watchdog_stops_a_running_checkout() {
    // Many files, one blob: a checkout long enough to stop part way.
    const N: usize = 20_000;
    let names: Vec<String> = (0..N).map(|i| format!("f{i:06}")).collect();
    let rows: Vec<Row<'_>> = names.iter().map(|n| file(n, "x\n")).collect();
    let (pack, tip) = pack_of(&rows);

    for case in ["interrupt", "timeout"] {
        let cx = cx();
        let flag = std::sync::Arc::new(AtomicBool::new(false));
        let written = std::rc::Rc::new(std::cell::Cell::new(usize::MAX));
        let (f, w) = (flag.clone(), written.clone());
        let interrupting = case == "interrupt";
        HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |stage, _, staging| match stage {
                // Set the flag once the checkout has written its first file.
                Stage::BeforeCheckout if interrupting => {
                    let (f, staging) = (f.clone(), staging.to_path_buf());
                    std::thread::spawn(move || {
                        while std::fs::read_dir(&staging).unwrap().flatten().all(|e| e.file_name() == ".git") {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        f.store(true, std::sync::atomic::Ordering::Relaxed);
                    });
                }
                Stage::AfterCheckout => w.set(count_files(staging)),
                _ => {}
            }))
        });
        let l = CloneLimits {
            checkout_wall_clock: (!interrupting).then_some(std::time::Duration::from_millis(30)),
            ..lim()
        };
        let t = std::time::Instant::now();
        let r = clone_with(&cx, &pack, tip, &l, &flag);
        let took = t.elapsed();
        HOOK.with(|h| *h.borrow_mut() = None);
        let want = if interrupting { "cancelled" } else { "timeout" };
        assert_eq!(r.as_ref().map_err(|e| e.code()).err(), Some(want), "{case}: {r:?}");
        let n = written.get();
        assert!(n < N, "{case}: the checkout wrote all {n} files: it was not stopped");
        assert!(took < std::time::Duration::from_secs(30), "{case}: took {took:?}");
        nothing_left(&cx);
    }
}

#[test]
fn a_failed_try_finish_hands_the_staging_folder_back() {
    let cx = cx();
    let (pack, tip) = pack_of(&[file("a", "a"), file("b", "b")]);
    let l = CloneLimits {
        tree_files: Some(1),
        ..lim()
    };
    let m = making(&cx, &l);
    let q = m
        .repo()
        .ingest(&mut &pack[..], tip, None, &ingest_limits(), &AtomicBool::new(false))
        .unwrap();
    let (e, m) = m.try_finish(q, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(e.code(), "tree_too_big");
    // Still there, and still locked, until the caller drops it.
    assert!(m.staging().is_dir());
    assert!(matches!(begin(&cx.layout, &lim()), Err(CloneError::Busy)));
    drop(m);
    nothing_left(&cx);
}

#[test]
fn finish_is_atomic() {
    let cx = cx();
    let seen = std::rc::Rc::new(std::cell::Cell::new(0));
    let s = seen.clone();
    HOOK.with(|h| {
        *h.borrow_mut() = Some(Box::new(move |stage, l, staging| {
            // Until the rename there is nothing at the path, and the
            // staging folder holds the whole copy.
            assert!(std::fs::symlink_metadata(&l.path).is_err(), "{stage:?}: the path exists");
            if stage == Stage::BeforeRename {
                assert!(staging.join("a.txt").is_file());
                assert!(staging.join(".git").join(MARKER).is_file());
            }
            s.set(s.get() + 1);
        }))
    });
    let made = clone_rows(&cx, &[file("a.txt", "a\n")]);
    HOOK.with(|h| *h.borrow_mut() = None);
    let made = made.unwrap();
    assert_eq!(seen.get(), 3);
    assert!(made.path.join("a.txt").is_file());
    no_staging(&cx);
}

#[test]
fn a_folder_made_meanwhile_is_not_replaced() {
    for what in ["an empty folder", "a file", "a symlink"] {
        let cx = cx();
        let what2 = what.to_string();
        HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |stage, l, _| {
                if stage == Stage::BeforeRename {
                    match what2.as_str() {
                        "an empty folder" => std::fs::create_dir(&l.path).unwrap(),
                        "a file" => std::fs::write(&l.path, "x").unwrap(),
                        _ => std::os::unix::fs::symlink("/nowhere", &l.path).unwrap(),
                    }
                }
            }))
        });
        let r = clone_rows(&cx, &[file("a.txt", "a\n")]);
        HOOK.with(|h| *h.borrow_mut() = None);
        assert!(matches!(r, Err(CloneError::NotEmpty)), "{what}: {r:?}");
        let md = std::fs::symlink_metadata(&cx.layout.path).unwrap();
        match what {
            "an empty folder" => assert!(md.is_dir() && names_in(&cx.layout.path).is_empty(), "{what} changed"),
            "a file" => assert_eq!(std::fs::read_to_string(&cx.layout.path).unwrap(), "x"),
            _ => assert!(md.file_type().is_symlink()),
        }
        no_staging(&cx);
    }
}

#[test]
fn an_empty_folder_filled_or_swapped_meanwhile_is_not_replaced() {
    for what in ["filled", "a file", "a symlink"] {
        let cx = cx();
        std::fs::create_dir(&cx.layout.path).unwrap();
        HOOK.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |stage, l, _| {
                if stage != Stage::BeforeRename {
                    return;
                }
                if what == "filled" {
                    return std::fs::write(l.path.join("mine"), "x").unwrap();
                }
                std::fs::remove_dir(&l.path).unwrap();
                match what {
                    "a file" => std::fs::write(&l.path, "x").unwrap(),
                    _ => std::os::unix::fs::symlink("/nowhere", &l.path).unwrap(),
                }
            }))
        });
        let r = clone_rows(&cx, &[file("a.txt", "a\n")]);
        HOOK.with(|h| *h.borrow_mut() = None);
        assert!(matches!(r, Err(CloneError::NotEmpty)), "{what}: {r:?}");
        match what {
            "filled" => assert_eq!(names_in(&cx.layout.path), ["mine"]),
            "a file" => assert_eq!(std::fs::read_to_string(&cx.layout.path).unwrap(), "x"),
            _ => assert!(std::fs::symlink_metadata(&cx.layout.path).unwrap().file_type().is_symlink()),
        }
        no_staging(&cx);
    }
}

// ---- 13. status ------------------------------------------------------------------------------

const SETTINGS: [&str; 5] = [".claude/settings.json", ".env", ".mcp.json", "CLAUDE.md", "sub/AGENTS.md"];

#[test]
fn status_of_a_clone_is_clean() {
    let cx = cx();
    let mut rows: Vec<Row<'_>> = SETTINGS.iter().map(|p| file(p, "host\n")).collect();
    rows.push(file("README.md", "hello\n"));
    rows.push(("120000", b"link", b"README.md"));
    rows.push(("100755", b"run.sh", b"#!/bin/sh\n"));
    rows.push(("160000", b"module", b""));
    let made = clone_rows(&cx, &rows).unwrap();
    let repo = open_scoped(&made.path, None, Scope::Isolated).unwrap();
    let s = repo.status().unwrap();
    assert!(s.entries.is_empty(), "{:?}", s.entries);
    assert_eq!(s.total, 0);
}

// ---- 14. real git ------------------------------------------------------------------------------

#[test]
fn real_git_sees_a_clean_copy_and_makes_worktrees_of_it() {
    if !git_available() {
        eprintln!("skipped: no git on PATH");
        return;
    }
    let cx = cx();
    let mut rows: Vec<Row<'_>> = SETTINGS.iter().map(|p| file(p, "host\n")).collect();
    rows.push(file("README.md", "hello\n"));
    rows.push(("120000", b"link", b"README.md"));
    rows.push(("100755", b"run.sh", b"#!/bin/sh\n"));
    let made = clone_rows(&cx, &rows).unwrap();
    let p = &made.path;
    let git = |dir: &Path, args: &[&str]| git_at(&cx.base, dir, args, &[]);
    assert_eq!(git(p, &["status", "--porcelain"]), "");
    git(p, &["fsck", "--strict", "--no-progress"]);
    assert_eq!(git(p, &["rev-parse", "HEAD"]).trim(), made.tip.to_string());

    let wt = cx.base.join("wt2");
    git(p, &["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()]);
    for s in SETTINGS.iter().chain(&["README.md"]) {
        assert!(p.join(s).is_file() && wt.join(s).is_file(), "{s}");
    }
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
    // The copy knows its worktree wherever git put it.
    let repo = open_copy(p, &room()).unwrap().unwrap();
    assert!(matches!(repo.checkout_of(&wt).unwrap(), Checkout::Other(r) if r.work_tree() == wt));
}

// ---- 15. offering from the copy ------------------------------------------------------------------

/// `open_copy` opens only this room's finished copy: nothing for a free
/// place or one holding something else; and an offer of a commit made in
/// the copy is counted on the copy's tip and packs.
#[test]
fn open_copy_opens_only_this_rooms_copy() {
    let cx = cx();
    let path = &cx.layout.path;
    assert!(open_copy(path, &room()).unwrap().is_none(), "free");
    let made = clone_rows(&cx, &[file("a.txt", "a\n")]).unwrap();
    let repo = open_copy(path, &room()).unwrap().expect("made");
    assert_eq!(repo.work_tree(), made.path.as_path());
    assert_eq!(repo.fetched_refs(&room()).unwrap().host, Some(made.tip));
    // A commit made in the copy.
    crate::tests::write(&made.path, "b.txt", "b\n");
    let tip = crate::tests::commit(&made.path, &["b.txt"]);
    let plan = repo.offer_plan(tip, made.tip, &AtomicBool::new(false)).unwrap();
    assert_eq!(plan.commits, 1);
    let pack = repo.build_pack(&[tip], &[made.tip], &AtomicBool::new(false)).unwrap();
    assert_eq!(pack.objects(), plan.objects);

    // Another room's copy, or a folder with no marker: not this room's.
    assert!(open_copy(path, &RoomId::parse("fedcba9876543210").unwrap()).unwrap().is_none());
    let other = self::cx();
    std::fs::create_dir_all(&other.layout.path).unwrap();
    std::fs::write(other.layout.path.join("x.txt"), "x\n").unwrap();
    assert!(open_copy(&other.layout.path, &room()).unwrap().is_none(), "foreign");
}
