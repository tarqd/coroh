//! `coroh workspace add|status|release` as the mod runs them: the real
//! binary on a repository made with git, JSON on stdout, fixed error codes
//! with exit 1. The rules themselves are tested in coroh-git
//! (`workspace_tests.rs`); this pins the command line and the JSON.
//!
//! Needs `git` to make the repositories; skips without it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

const COROH: &str = env!("CARGO_BIN_EXE_coroh");
const NAME: &str = "coroh-0123abcd";

fn have_git() -> bool {
    let ok = Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipped: no git on PATH");
    }
    ok
}

struct Fx {
    _tmp: TempDir,
    base: PathBuf,
    repo: PathBuf,
    data: PathBuf,
}

impl Fx {
    fn new() -> Fx {
        let tmp = TempDir::new().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let repo = base.join("repo");
        std::fs::create_dir(&repo).unwrap();
        let fx = Fx {
            data: base.join("data"),
            repo,
            base,
            _tmp: tmp,
        };
        fx.git(&fx.repo, &["init", "-q", "-b", "main"]);
        std::fs::write(fx.repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(fx.repo.join(".gitignore"), "*.log\n").unwrap();
        fx.git(&fx.repo, &["add", "-A"]);
        fx.git(&fx.repo, &["commit", "-q", "-m", "first"]);
        fx
    }

    fn home(&self) -> PathBuf {
        let h = self.base.join("home");
        std::fs::create_dir_all(&h).unwrap();
        h
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8(o.stdout).unwrap()
    }

    fn copy(&self) -> PathBuf {
        self.data.join("wt").join(NAME)
    }

    /// Run `coroh workspace ARGS`: (exit success, the JSON on stdout).
    fn coroh(&self, args: &[&str]) -> (bool, Value) {
        let o = Command::new(COROH)
            .arg("workspace")
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home())
            .env("XDG_CONFIG_HOME", self.home())
            .output()
            .unwrap();
        let out = String::from_utf8(o.stdout).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 1, "one JSON line expected: {out:?}");
        (o.status.success(), serde_json::from_str(lines[0]).unwrap())
    }

    fn d(&self) -> &str {
        self.data.to_str().unwrap()
    }

    fn add(&self) -> Value {
        let (ok, v) = self.coroh(&[
            "add",
            "--data-dir",
            self.d(),
            "--name",
            NAME,
            "--from",
            self.repo.to_str().unwrap(),
        ]);
        assert!(ok, "{v}");
        v
    }

    fn status(&self) -> Value {
        let (ok, v) = self.coroh(&["status", "--data-dir", self.d(), "--name", NAME]);
        assert!(ok, "{v}");
        v
    }

    fn release(&self, extra: &[&str]) -> (bool, Value) {
        let copy = self.copy();
        let mut args = vec![
            "release",
            "--data-dir",
            self.d(),
            "--name",
            NAME,
            "--path",
            copy.to_str().unwrap(),
        ];
        args.extend(extra);
        self.coroh(&args)
    }

    fn branches(&self) -> String {
        self.git(&self.repo, &["branch", "--list", "--format=%(refname)"])
    }

    fn head(&self) -> String {
        self.git(&self.repo, &["rev-parse", "HEAD"])
            .trim()
            .to_owned()
    }
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn add_status_release_round_trip() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    let head = fx.head();
    let a = fx.add();
    assert_eq!(a["path"], fx.copy().to_str().unwrap());
    assert_eq!(a["branch"], "coroh/0123abcd");
    assert_eq!(a["revision"], head);
    assert_eq!(a["existing"], false);
    assert!(fx.branches().contains("refs/heads/coroh/0123abcd"));
    let list = fx.git(&fx.repo, &["worktree", "list", "--porcelain"]);
    assert!(
        list.contains(&format!("worktree {}", fx.copy().display())),
        "{list}"
    );
    assert!(fx.git(&fx.copy(), &["status", "--porcelain"]).is_empty());

    let s = fx.status();
    assert_eq!(s["exists"], true);
    assert_eq!(s["dirty"], false);
    assert_eq!(s["releasable"], true);
    assert_eq!(s["unpublished"], 0);
    assert_eq!(s["head"], head);
    assert_eq!(s["base"], head);
    assert_eq!(s["branch"], "coroh/0123abcd");

    let (ok, r) = fx.release(&[]);
    assert!(ok, "{r}");
    assert_eq!(r["released"], true);
    assert_eq!(r["branch_deleted"], "coroh/0123abcd");
    assert!(!fx.copy().exists());
    assert!(!fx.branches().contains("coroh/"));
    assert!(!fx.git(&fx.repo, &["worktree", "list"]).contains(NAME));
    // The files are deleted by a detached sweep.
    let trash = fx.data.join("trash");
    wait_until("the trash sweep", || {
        std::fs::read_dir(&trash)
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
    });
    fx.git(&fx.repo, &["fsck", "--strict"]);
    assert_eq!(fx.head(), head);

    // Already gone: released.
    let (ok, r) = fx.release(&[]);
    assert!(ok, "{r}");
    assert_eq!(
        r,
        serde_json::json!({ "released": true, "branch_deleted": null })
    );
}

#[test]
fn dirty_and_committed_copies_are_kept_until_discarded() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    fx.add();
    std::fs::write(fx.copy().join("noise.log"), "ignored\n").unwrap();
    assert_eq!(fx.status()["dirty"], false);
    std::fs::write(fx.copy().join("work.txt"), "work\n").unwrap();
    let s = fx.status();
    assert_eq!(s["dirty"], true);
    assert_eq!(s["releasable"], false);
    let (ok, r) = fx.release(&[]);
    assert!(ok, "{r}");
    assert_eq!(
        r,
        serde_json::json!({
            "released": false,
            "kept": "it has changes on branch coroh/0123abcd",
            "branch": "coroh/0123abcd",
        })
    );
    assert!(fx.copy().join("work.txt").exists());

    fx.git(&fx.copy(), &["add", "work.txt"]);
    fx.git(&fx.copy(), &["commit", "-q", "-m", "work"]);
    let s = fx.status();
    assert_eq!(s["dirty"], false);
    assert_eq!(s["unpublished"], 1);
    assert_eq!(s["releasable"], false);
    let (ok, r) = fx.release(&[]);
    assert!(ok && r["released"] == false, "{r}");
    assert!(fx.branches().contains("refs/heads/coroh/0123abcd"));

    let (ok, r) = fx.release(&["--discard"]);
    assert!(ok, "{r}");
    assert_eq!(r["released"], true);
    assert_eq!(r["branch_deleted"], "coroh/0123abcd");
    assert!(!fx.copy().exists());
    assert!(!fx.branches().contains("coroh/"));
}

#[test]
fn refusals_print_a_code_and_delete_nothing() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();

    // Names with separators or dots.
    for bad in ["a/b", "../x", "x.y", ".."] {
        let (ok, v) = fx.coroh(&[
            "add",
            "--data-dir",
            fx.d(),
            "--name",
            bad,
            "--from",
            fx.repo.to_str().unwrap(),
        ]);
        assert!(!ok);
        assert_eq!(v["error"], "bad_name", "{bad}");
    }
    assert!(!fx.data.exists());

    fx.add();
    let record = fx.data.join("wt").join(format!("{NAME}.json"));
    let good = std::fs::read_to_string(&record).unwrap();

    // A path that is not the derived one.
    let (ok, v) = fx.coroh(&[
        "release",
        "--data-dir",
        fx.d(),
        "--name",
        NAME,
        "--path",
        fx.repo.to_str().unwrap(),
        "--discard",
    ]);
    assert!(!ok);
    assert_eq!(v["error"], "path_mismatch");

    // A record that names another branch.
    std::fs::write(
        &record,
        good.replace("refs/heads/coroh/0123abcd", "refs/heads/main"),
    )
    .unwrap();
    let (ok, v) = fx.release(&["--discard"]);
    assert!(!ok);
    assert_eq!(v["error"], "record_mismatch");
    assert!(fx.branches().contains("refs/heads/main"));
    assert!(fx.copy().join("a.txt").exists());
    std::fs::write(&record, &good).unwrap();

    // A symlinked component: `wt` moved elsewhere and linked back.
    let moved = fx.base.join("moved");
    std::fs::rename(fx.data.join("wt"), &moved).unwrap();
    std::os::unix::fs::symlink(&moved, fx.data.join("wt")).unwrap();
    let (ok, v) = fx.release(&["--discard"]);
    assert!(!ok);
    assert_eq!(v["error"], "symlink");
    assert!(moved.join(NAME).join("a.txt").exists());
    assert!(fx.branches().contains("refs/heads/coroh/0123abcd"));
    std::fs::remove_file(fx.data.join("wt")).unwrap();
    std::fs::rename(&moved, fx.data.join("wt")).unwrap();

    // A folder coroh did not make.
    let (ok, v) = fx.coroh(&[
        "add",
        "--data-dir",
        fx.d(),
        "--name",
        "coroh-other",
        "--from",
        fx.repo.join("nowhere").to_str().unwrap(),
    ]);
    assert!(!ok);
    assert_eq!(v["error"], "no_repo");
    std::fs::create_dir_all(fx.data.join("wt/coroh-foreign")).unwrap();
    let (ok, v) = fx.coroh(&[
        "add",
        "--data-dir",
        fx.d(),
        "--name",
        "coroh-foreign",
        "--from",
        fx.repo.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert_eq!(v["error"], "exists_foreign");

    // All in order again: it releases.
    let (ok, r) = fx.release(&[]);
    assert!(ok && r["released"] == true, "{r}");
}

#[test]
fn a_refused_run_or_a_folder_coroh_did_not_make_sweeps_nothing() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    // A data folder that is not coroh's, with a `trash` of its own.
    let trash = fx.data.join("trash");
    std::fs::create_dir_all(trash.join("sub")).unwrap();
    std::fs::write(trash.join("precious.txt"), "keep\n").unwrap();
    std::fs::write(trash.join("sub/p2.txt"), "keep\n").unwrap();
    std::fs::create_dir(trash.join(format!("{NAME}-1-2-3"))).unwrap();

    let (ok, v) = fx.coroh(&["status", "--data-dir", fx.d(), "--name", "x"]);
    assert!(!ok);
    assert_eq!(v["error"], "no_record");
    let (ok, v) = fx.coroh(&[
        "add",
        "--data-dir",
        fx.d(),
        "--name",
        "BAD!",
        "--from",
        "/nonexistent",
    ]);
    assert!(!ok);
    assert_eq!(v["error"], "bad_name");
    // A sweep, had one started, finishes well within this.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(trash.join("precious.txt").exists());
    assert!(trash.join("sub/p2.txt").exists());
    assert!(trash.join(format!("{NAME}-1-2-3")).exists());

    // Once coroh works here, a run sweeps what release left, and only that.
    fx.add();
    let (ok, _) = fx.coroh(&["status", "--data-dir", fx.d(), "--name", NAME]);
    assert!(ok);
    wait_until("the trash sweep", || {
        !trash.join(format!("{NAME}-1-2-3")).exists()
    });
    assert!(trash.join("precious.txt").exists());
    assert!(trash.join("sub/p2.txt").exists());
}

#[test]
fn add_from_a_subfolder_of_the_session() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    std::fs::create_dir_all(fx.repo.join("crates/foo")).unwrap();
    let (ok, v) = fx.coroh(&[
        "add",
        "--data-dir",
        fx.d(),
        "--name",
        NAME,
        "--from",
        fx.repo.join("crates/foo").to_str().unwrap(),
    ]);
    assert!(ok, "{v}");
    assert_eq!(v["revision"], fx.head());
    assert_eq!(v["branch"], "coroh/0123abcd");
}

#[test]
fn existing_answers_a_kept_copy_and_makes_nothing() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    let existing = |from: &Path| {
        fx.coroh(&[
            "add",
            "--existing",
            "--data-dir",
            fx.d(),
            "--name",
            NAME,
            "--from",
            from.to_str().unwrap(),
        ])
    };
    let (ok, v) = existing(&fx.repo);
    assert!(!ok);
    assert_eq!(v["error"], "no_record");
    assert!(!fx.data.exists(), "a refused --existing made the data folder");
    assert!(!fx.branches().contains("coroh/"));

    let a = fx.add();
    let (ok, v) = existing(&fx.repo);
    assert!(ok, "{v}");
    assert_eq!(v["existing"], true);
    assert_eq!((&v["path"], &v["branch"], &v["revision"]), (&a["path"], &a["branch"], &a["revision"]));
    // From inside the copy (a resumed session may start there).
    let (ok, v) = existing(&fx.copy());
    assert!(ok && v["existing"] == true, "{v}");

    // From another repository.
    let other = fx.base.join("other");
    std::fs::create_dir(&other).unwrap();
    fx.git(&other, &["init", "-q", "-b", "main"]);
    std::fs::write(other.join("o.txt"), "o\n").unwrap();
    fx.git(&other, &["add", "-A"]);
    fx.git(&other, &["commit", "-q", "-m", "o"]);
    let (ok, v) = existing(&other);
    assert!(!ok);
    assert_eq!(v["error"], "other_repo");

    // Gone: released, then asked for again.
    let (ok, r) = fx.release(&[]);
    assert!(ok && r["released"] == true, "{r}");
    let (ok, v) = existing(&fx.repo);
    assert!(!ok);
    assert_eq!(v["error"], "no_record");
    assert!(!fx.copy().exists());
    assert!(!fx.branches().contains("coroh/"));
}

#[test]
fn status_lists_changes_for_the_exit_dialog() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    fx.add();
    assert_eq!(fx.status()["changes"], serde_json::json!([]));
    std::fs::write(fx.copy().join("a.txt"), "edited\n").unwrap();
    std::fs::write(fx.copy().join("new.txt"), "new\n").unwrap();
    std::fs::write(fx.copy().join("noise.log"), "ignored\n").unwrap();
    let s = fx.status();
    let mut got: Vec<String> = s["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| format!("{} {}", c["state"].as_str().unwrap(), c["path"].as_str().unwrap()))
        .collect();
    got.sort();
    assert_eq!(got, ["modified a.txt", "untracked new.txt"]);
    assert_eq!(s["changes_more"], false);
    assert_eq!(s["dirty"], true);
}

/// The engine gives an exit 1.5 s for the hooks it asks (plan §6.4): at a
/// quit inside a clean copy the mod runs `status` then `release`. Both, as
/// the processes the mod starts, fit well inside it on a large copy.
#[test]
fn status_and_release_of_a_large_copy_fit_the_exit_budget() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    let blob = "x".repeat(2048);
    for d in 0..100 {
        let dir = fx.repo.join(format!("d{d:03}"));
        std::fs::create_dir(&dir).unwrap();
        for f in 0..100 {
            std::fs::write(dir.join(format!("f{f:03}.txt")), format!("{d} {f} {blob}\n")).unwrap();
        }
    }
    fx.git(&fx.repo, &["add", "-A"]);
    fx.git(&fx.repo, &["commit", "-q", "-m", "ten thousand files"]);
    fx.add();
    assert_eq!(
        std::fs::read_dir(fx.copy().join("d099")).unwrap().count(),
        100
    );

    let t0 = Instant::now();
    let s = fx.status();
    let status_took = t0.elapsed();
    assert_eq!(s["releasable"], true, "{s}");
    let t1 = Instant::now();
    let (ok, r) = fx.release(&[]);
    let release_took = t1.elapsed();
    assert!(ok && r["released"] == true, "{r}");
    assert!(!fx.copy().exists());
    let both = status_took + release_took;
    eprintln!("10,000-file copy: status {status_took:?}, release {release_took:?}");
    assert!(
        both < Duration::from_millis(1500),
        "status {status_took:?} + release {release_took:?} is over the 1.5 s exit budget"
    );
    let trash = fx.data.join("trash");
    wait_until("the trash sweep", || {
        std::fs::read_dir(&trash)
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
    });
}

#[test]
fn a_commit_left_on_coroh_branch_by_a_detached_head_is_counted() {
    // The review's case, with git itself: commit on coroh/…, then
    // `git checkout --detach main`. Status counts the commit and names
    // where the recorded branch points, so the discard question names it.
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    let head = fx.head();
    fx.add();
    std::fs::write(fx.copy().join("work.txt"), "my work\n").unwrap();
    fx.git(&fx.copy(), &["add", "work.txt"]);
    fx.git(&fx.copy(), &["commit", "-q", "-m", "my work"]);
    let work = fx.git(&fx.copy(), &["rev-parse", "HEAD"]).trim().to_owned();
    fx.git(&fx.copy(), &["checkout", "-q", "--detach", "main"]);
    let s = fx.status();
    assert_eq!(s["head"], head);
    assert_eq!(s["branch"], Value::Null);
    assert_eq!(s["dirty"], false);
    assert_eq!(s["unpublished"], 1, "{s}");
    assert_eq!(s["recorded_tip"], work);
    assert_eq!(s["releasable"], false);
    assert_eq!(s["in_use"], false);
    assert_eq!(s["unfinished"], false);
    let (ok, r) = fx.release(&[]);
    assert!(ok, "{r}");
    assert_eq!(
        r,
        serde_json::json!({
            "released": false,
            "kept": "it has changes on branch coroh/0123abcd",
            "branch": "coroh/0123abcd",
        })
    );
    assert!(fx.branches().contains("refs/heads/coroh/0123abcd"));
}

#[test]
fn a_copy_another_live_session_holds_is_kept_and_not_entered() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    let mut a = Command::new("sleep").arg("60").spawn().unwrap();
    let a_pid = a.id().to_string();
    let me = std::process::id().to_string();
    let repo = fx.repo.to_str().unwrap().to_owned();
    let add = |pid: &str| fx.coroh(&["add", "--data-dir", fx.d(), "--name", NAME, "--from", &repo, "--pid", pid]);
    let (ok, v) = add(&a_pid);
    assert!(ok, "{v}");
    // Another session: not entered, not released, even with --discard.
    let (ok, v) = add(&me);
    assert!(!ok);
    assert_eq!(v["error"], "in_use");
    let (ok, s) = fx.coroh(&["status", "--data-dir", fx.d(), "--name", NAME, "--pid", &me]);
    assert!(ok);
    assert_eq!((s["in_use"].clone(), s["releasable"].clone()), (Value::Bool(true), Value::Bool(false)));
    for extra in [&[][..], &["--discard"][..]] {
        let mut args = vec!["--pid", me.as_str()];
        args.extend(extra);
        let (ok, r) = fx.release(&args);
        assert!(ok, "{r}");
        assert_eq!(
            r,
            serde_json::json!({
                "released": false,
                "in_use": true,
                "kept": "another Claude Code session is working in it",
            })
        );
    }
    assert!(fx.copy().exists());
    let (ok, h) = fx.coroh(&["hold", "--data-dir", fx.d(), "--name", NAME, "--pid", &me]);
    assert!(!ok);
    assert_eq!(h["error"], "in_use");
    // The holder lets go (a leave): the other session may take it.
    let (ok, h) = fx.coroh(&["hold", "--data-dir", fx.d(), "--name", NAME, "--pid", &a_pid, "--drop"]);
    assert!(ok, "{h}");
    assert_eq!(h, serde_json::json!({ "held": false }));
    let (ok, h) = fx.coroh(&["hold", "--data-dir", fx.d(), "--name", NAME, "--pid", &me]);
    assert!(ok, "{h}");
    assert_eq!(h, serde_json::json!({ "held": true }));
    let (ok, r) = fx.release(&["--pid", &me]);
    assert!(ok && r["released"] == true, "{r}");
    let _ = a.kill();
    let _ = a.wait();
}

#[test]
fn workspace_add_refuses_a_clone_base() {
    if !have_git() {
        return;
    }
    let fx = Fx::new();
    // What coroh's copy of a host's code writes in its `.git`.
    let head = fx.head();
    std::fs::write(
        fx.repo.join(".git").join("coroh-clone"),
        format!("{{\"v\":1,\"room\":\"0123456789abcdef\",\"tip\":\"{head}\",\"withheld\":0}}\n"),
    )
    .unwrap();
    let linked = fx.base.join("linked");
    fx.git(&fx.repo, &["worktree", "add", "-q", "-b", "side", linked.to_str().unwrap()]);
    for from in [fx.repo.clone(), linked.clone()] {
        let (ok, v) = fx.coroh(&[
            "add",
            "--data-dir",
            fx.d(),
            "--name",
            NAME,
            "--from",
            from.to_str().unwrap(),
        ]);
        assert!(!ok, "{v}");
        assert_eq!(v["error"], "clone_base", "{from:?}: {v}");
    }
    assert!(!fx.copy().exists());
    assert!(!fx.branches().contains("refs/heads/coroh/"));
}

/// `coroh workspace sweep` also deletes the staging folders a killed copy
/// of a host's code left in `<data>/clone`, for every room, and nothing
/// else there: not a finished copy, not a look-alike name, not a file.
#[test]
fn sweep_deletes_stale_clone_staging_only() {
    let tmp = TempDir::new().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let data = base.join("data");
    let clone = data.join("clone");
    for room in ["0123abcd", "89abcdef"] {
        let staging = clone.join(format!(".making-coroh-{room}-0123456789abcdef"));
        std::fs::create_dir_all(staging.join(".git/objects")).unwrap();
        std::fs::write(staging.join("a.txt"), "half\n").unwrap();
    }
    std::fs::create_dir_all(clone.join("coroh-0123abcd/.git")).unwrap();
    std::fs::write(clone.join("coroh-0123abcd/a.txt"), "made\n").unwrap();
    std::fs::create_dir_all(clone.join(".making-coroh-0123abcd-xyz")).unwrap();
    std::fs::write(clone.join(".making-coroh-89abcdef-fedcba9876543210"), "a file\n").unwrap();
    let o = Command::new(COROH)
        .args(["workspace", "sweep", "--data-dir", data.to_str().unwrap()])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &base)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["staging_removed"], 2, "{v}");
    assert_eq!(v["removed"], 0, "{v}");
    let mut left: Vec<String> = std::fs::read_dir(&clone)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        [".making-coroh-0123abcd-xyz", ".making-coroh-89abcdef-fedcba9876543210", "coroh-0123abcd"]
    );
    assert!(clone.join("coroh-0123abcd/a.txt").is_file());
}
