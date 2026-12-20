//! The release workflow's scripts (.github/scripts), run against a stand-in
//! `gh` (tests/fixtures/fake-gh/gh) that keeps a repository and its releases
//! as files. What it checks is that a release job, and the pinning job,
//! can be re-run after a partial failure and finish the work, and that a
//! re-run never replaces a published binary:
//!
//! - publish-release.sh: a create that failed after one upload (a draft with
//!   one asset) is finished by a re-run (all assets, published); a third run
//!   changes nothing; a run with a different binary refuses and leaves the
//!   release as it was.
//! - pin-release.sh (with release.ts from write-release.sh): a run whose
//!   `gh pr create` failed (the branch and its commits made) is finished by
//!   a re-run (branch reset to the default branch, two commits, one pull
//!   request); another run keeps the one pull request; once merged, a run
//!   does nothing.
//!
//! Needs `bash`, `jq` and `base64` (as the release runner has); skips
//! without `jq`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

const TARGETS: [&str; 4] = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
];
const REPO: &str = "example/coroh";
const VERSION: &str = "1.2.3";
const TAG: &str = "v1.2.3";

fn root() -> PathBuf {
    std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap()
}

fn have_jq() -> bool {
    let ok = Command::new("jq")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        eprintln!("skipped: no jq on PATH");
    }
    ok
}

/// A fake GitHub: its state dir and the stand-in `gh` first on PATH.
struct Gh {
    state: TempDir,
    work: TempDir,
}

impl Gh {
    fn new() -> Self {
        let state = TempDir::new().unwrap();
        let main = state.path().join("branches/main");
        std::fs::create_dir_all(main.join("tree/plugin/coroh/hooks")).unwrap();
        std::fs::create_dir_all(main.join("tree/plugin/coroh/.claude-plugin")).unwrap();
        let plugin = root().join("plugin/coroh");
        for f in ["hooks/release.ts", ".claude-plugin/plugin.json"] {
            std::fs::copy(plugin.join(f), main.join("tree/plugin/coroh").join(f)).unwrap();
        }
        std::fs::write(main.join("sha"), "base000000000000000000000000000000000000").unwrap();
        Gh {
            state,
            work: TempDir::new().unwrap(),
        }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.state.path().join(rel)
    }

    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.path(rel)).unwrap_or_default()
    }

    /// Runs `.github/scripts/<script>` with `args`; `fail_on` makes the
    /// first matching `gh` call fail.
    fn run(&self, script: &str, args: &[&str], fail_on: Option<&str>) -> Output {
        let fake = root().join("crates/coroh-cli/tests/fixtures/fake-gh");
        let path = format!(
            "{}:{}",
            fake.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut c = Command::new("bash");
        c.arg(root().join(".github/scripts").join(script))
            .args(args)
            .current_dir(self.work.path())
            .env("PATH", path)
            .env("GH_REPO", REPO)
            .env("FAKE_GH_STATE", self.state.path())
            .env_remove("FAKE_GH_FAIL_ON")
            .env_remove("GH_TOKEN");
        if let Some(f) = fail_on {
            c.env("FAKE_GH_FAIL_ON", f);
        }
        c.output().unwrap()
    }

    /// The `gh` calls made so far that start with `prefix`.
    fn calls(&self, prefix: &str) -> usize {
        self.read("log")
            .lines()
            .filter(|l| l.starts_with(prefix))
            .count()
    }
}

#[track_caller]
fn ok(o: &Output) -> String {
    let (out, err) = (
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr),
    );
    assert!(
        o.status.success(),
        "failed: {}\nstdout: {out}\nstderr: {err}",
        o.status
    );
    out.into_owned()
}

#[track_caller]
fn failed(o: &Output) -> String {
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(!o.status.success(), "succeeded; stderr: {err}");
    err
}

/// The four binaries and SHA256SUMS, as the `release` job has them.
fn dist(at: &Path) -> PathBuf {
    let d = at.join("dist");
    std::fs::create_dir_all(&d).unwrap();
    for t in TARGETS {
        std::fs::write(d.join(format!("coroh-{t}")), format!("binary for {t}\n")).unwrap();
    }
    std::fs::write(d.join("SHA256SUMS"), "sums\n").unwrap();
    d
}

fn asset_names() -> Vec<String> {
    let mut v: Vec<String> = TARGETS.iter().map(|t| format!("coroh-{t}")).collect();
    v.push("SHA256SUMS".into());
    v
}

#[track_caller]
fn assert_release_is(gh: &Gh, tag: &str, dist: &Path) {
    let rel = gh.path(&format!("releases/{tag}"));
    assert!(
        !rel.join("draft").exists(),
        "release {tag} is still a draft"
    );
    let mut have: Vec<String> = std::fs::read_dir(rel.join("assets"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    have.sort();
    let mut want = asset_names();
    want.sort();
    assert_eq!(have, want);
    for n in want {
        assert_eq!(
            std::fs::read(rel.join("assets").join(&n)).unwrap(),
            std::fs::read(dist.join(&n)).unwrap(),
            "{n} on the release"
        );
    }
}

#[test]
fn publish_release_finishes_a_partial_release_and_never_replaces_an_asset() {
    if !have_jq() {
        return;
    }
    let gh = Gh::new();
    let d = dist(gh.work.path());
    let d_s = d.to_str().unwrap();

    // A fresh tag: one create, published, every asset.
    ok(&gh.run("publish-release.sh", &["v9.9.9", "9.9.9", d_s], None));
    assert_release_is(&gh, "v9.9.9", &d);

    // The create fails after its first upload: a draft with one asset.
    failed(&gh.run(
        "publish-release.sh",
        &[TAG, VERSION, d_s],
        Some("release create"),
    ));
    let rel = gh.path(&format!("releases/{TAG}"));
    assert!(rel.join("draft").exists(), "no draft left");
    assert_eq!(std::fs::read_dir(rel.join("assets")).unwrap().count(), 1);

    // The re-run finishes it: no second create, the four missing uploaded,
    // published.
    let creates = gh.calls("release create");
    let out = ok(&gh.run("publish-release.sh", &[TAG, VERSION, d_s], None));
    assert!(out.contains("4 assets uploaded"), "{out}");
    assert_eq!(gh.calls("release create"), creates, "created again");
    assert_release_is(&gh, TAG, &d);

    // Again: nothing to do.
    let (uploads, edits) = (gh.calls("release upload"), gh.calls("release edit"));
    let out = ok(&gh.run("publish-release.sh", &[TAG, VERSION, d_s], None));
    assert!(out.contains("0 assets uploaded"), "{out}");
    assert_eq!(
        (gh.calls("release upload"), gh.calls("release edit")),
        (uploads, edits)
    );

    // A rebuilt binary (another run): refused, the release untouched.
    let published = std::fs::read(rel.join("assets/coroh-x86_64-apple-darwin")).unwrap();
    std::fs::write(d.join("coroh-x86_64-apple-darwin"), "another build\n").unwrap();
    let err = failed(&gh.run("publish-release.sh", &[TAG, VERSION, d_s], None));
    assert!(
        err.contains("coroh-x86_64-apple-darwin on release v1.2.3 is not this run's file"),
        "{err}"
    );
    assert_eq!(
        std::fs::read(rel.join("assets/coroh-x86_64-apple-darwin")).unwrap(),
        published
    );
}

#[test]
fn pin_release_can_be_run_again_after_the_pull_request_step_failed() {
    if !have_jq() {
        return;
    }
    let gh = Gh::new();
    let d = dist(gh.work.path());
    let ts = gh.work.path().join("release.ts");
    ok(&Command::new("bash")
        .arg(root().join(".github/scripts/write-release.sh"))
        .args([VERSION, "https://example.com/releases/download/v1.2.3"])
        .arg(&d)
        .arg(&ts)
        .output()
        .unwrap());
    let ts_s = ts.to_str().unwrap();
    let pinned = std::fs::read_to_string(&ts).unwrap();
    assert!(pinned.contains("version: '1.2.3'"), "{pinned}");
    let branch = "branches/release__v1.2.3/tree/plugin/coroh";
    let main_before = gh.read("branches/main/tree/plugin/coroh/hooks/release.ts");

    // `gh pr create` refused (the repository setting is off): the branch
    // and both commits exist, no pull request.
    let err = failed(&gh.run("pin-release.sh", &[VERSION, TAG, ts_s], Some("pr create")));
    assert!(err.contains("not permitted to create"), "{err}");
    assert_eq!(gh.read(&format!("{branch}/hooks/release.ts")), pinned);
    assert!(!gh.path("prs").exists(), "a pull request");

    // The re-run: the branch is reset (not made again) and the two commits
    // made again; one pull request.
    let posts = gh.calls("api -X POST");
    let out = ok(&gh.run("pin-release.sh", &[VERSION, TAG, ts_s], None));
    assert!(out.contains("https://example.invalid/pull/1"), "{out}");
    assert_eq!(gh.calls("api -X POST"), posts, "the branch was made twice");
    assert_eq!(gh.calls("api -X PATCH"), 1);
    assert_eq!(gh.read(&format!("{branch}/hooks/release.ts")), pinned);
    let manifest: serde_json::Value =
        serde_json::from_str(&gh.read(&format!("{branch}/.claude-plugin/plugin.json"))).unwrap();
    assert_eq!(manifest["version"], VERSION);
    assert_eq!(manifest["name"], "coroh", "other keys kept");
    let commits = gh.read("commits");
    assert_eq!(commits.lines().count(), 4, "{commits}");
    assert!(
        commits.lines().all(|l| l.starts_with("release/v1.2.3\t")),
        "{commits}"
    );
    assert_eq!(
        gh.read("branches/main/tree/plugin/coroh/hooks/release.ts"),
        main_before
    );

    // Again: the open pull request is kept, no second one.
    let creates = gh.calls("pr create");
    let out = ok(&gh.run("pin-release.sh", &[VERSION, TAG, ts_s], None));
    assert!(
        out.contains("updated https://example.invalid/pull/1"),
        "{out}"
    );
    assert_eq!(gh.calls("pr create"), creates);
    assert_eq!(std::fs::read_dir(gh.path("prs")).unwrap().count(), 1);

    // Merged: the default branch pins it; a run does nothing.
    let main = gh.path("branches/main/tree/plugin/coroh");
    for f in ["hooks/release.ts", ".claude-plugin/plugin.json"] {
        std::fs::copy(gh.path(&format!("{branch}/{f}")), main.join(f)).unwrap();
    }
    let (patches, puts) = (gh.calls("api -X PATCH"), gh.calls("api -X PUT"));
    let out = ok(&gh.run("pin-release.sh", &[VERSION, TAG, ts_s], None));
    assert!(out.contains("main already pins v1.2.3"), "{out}");
    assert_eq!(
        (gh.calls("api -X PATCH"), gh.calls("api -X PUT")),
        (patches, puts)
    );
}
