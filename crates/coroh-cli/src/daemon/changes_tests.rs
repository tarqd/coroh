use std::path::Path;
use std::process::Command;

use coroh_proto::{Doing, SessionStatus};
use tokio::sync::mpsc;

use super::*;
use crate::daemon::forward_guest::tests::NO_CHILDREN;

const GUS: EndpointId = EndpointId([2; 32]);
const KIM: EndpointId = EndpointId([3; 32]);

struct Fx {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    changes: Arc<Changes>,
}

impl Fx {
    /// `src/a.rs` and `b.txt` in one commit on `main` (`None` without git).
    fn new() -> Option<Fx> {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let fx = Fx { _tmp: tmp, root, changes: Default::default() };
        if !fx.try_git(&["init", "-q", "-b", "main"]) {
            eprintln!("skipped: no git");
            return None;
        }
        fx.commit(&["src/a.rs", "b.txt"], "one");
        Some(fx)
    }

    fn try_git(&self, args: &[&str]) -> bool {
        let _child = loop {
            match NO_CHILDREN.try_read() {
                Ok(g) => break g,
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        };
        Command::new("git")
            .current_dir(&self.root)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[track_caller]
    fn git(&self, args: &[&str]) {
        assert!(self.try_git(args), "git {args:?}");
    }

    fn write(&self, path: &str, text: &str) {
        let p = self.root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    fn commit(&self, paths: &[&str], text: &str) {
        for p in paths {
            self.write(p, text);
            self.git(&["add", p]);
        }
        self.git(&["commit", "-q", "-m", text]);
    }

    fn repo(&self) -> Option<Arc<Repo>> {
        coroh_git::open(Path::new(&self.root), None).ok().map(Arc::new)
    }

    async fn poll(&self, which: Tips, asked: &[(EndpointId, &str)]) -> Vec<Commits> {
        let repo = self.repo();
        let asked = asked.iter().map(|(p, g)| (*p, vec![g.to_string()])).collect();
        self.changes.poll(move || repo, which, asked).await
    }

    /// What is sent when gus's Claude does `verb` on `path`.
    async fn overlap(&self, verb: Verb, path: &str) -> Option<String> {
        self.overlap_if(verb, path, || May::ALL).await
    }

    /// The same, while the switches say `may`.
    async fn overlap_if(&self, verb: Verb, path: &str, may: impl Fn() -> May + Send + Sync + 'static) -> Option<String> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let a = Activity { status: SessionStatus::Busy, doing: Some(Doing { verb, path: path.into() }) };
        let repo = self.repo();
        self.changes.on_activity(GUS, &a, move || repo, may, move |p| async move {
            tx.send(p).unwrap();
        });
        rx.recv().await
    }
}

fn told(to: EndpointId, count: u32, paths: &[&str], more: bool) -> Commits {
    Commits { to, count, paths: paths.iter().map(|p| p.to_string()).collect(), more }
}

#[tokio::test]
async fn commits_are_matched_here_and_only_for_who_asked() {
    let Some(fx) = Fx::new() else { return };
    let asked = [(GUS, "src/**"), (KIM, "docs/**")];
    assert_eq!(fx.poll(Tips::Head, &asked).await, [], "where it starts is no news");
    fx.commit(&["src/a.rs", "b.txt"], "two");
    fx.commit(&["src/b.rs"], "three");
    assert_eq!(fx.poll(Tips::Head, &asked).await, [told(GUS, 2, &["src/a.rs", "src/b.rs"], false)]);
    assert_eq!(fx.poll(Tips::Head, &asked).await, []);
    // Five paths at most, and the rest said to be there.
    fx.commit(&["src/1", "src/2", "src/3", "src/4", "src/5", "src/6"], "four");
    let got = fx.poll(Tips::Head, &asked).await;
    assert_eq!((got.len(), got[0].paths.len(), got[0].more), (1, UPDATE_PATHS_MAX, true), "{got:?}");

    // Back, onto another branch, and rewritten: each a new start.
    fx.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!(fx.poll(Tips::Head, &asked).await, []);
    fx.git(&["checkout", "-q", "-b", "side"]);
    fx.commit(&["src/a.rs"], "on side");
    assert_eq!(fx.poll(Tips::Head, &asked).await, [], "a switch, even to a descendant");
    fx.write("src/a.rs", "amended");
    fx.git(&["commit", "-q", "-a", "--amend", "-m", "amended"]);
    assert_eq!(fx.poll(Tips::Head, &asked).await, []);
    fx.commit(&["src/a.rs"], "on");
    assert_eq!(fx.poll(Tips::Head, &asked).await, [told(GUS, 1, &["src/a.rs"], false)]);

    // While there is no repository to look at, nothing is remembered.
    assert_eq!(fx.changes.poll(|| None, Tips::Head, vec![]).await, []);
    fx.commit(&["src/a.rs"], "meanwhile");
    assert_eq!(fx.poll(Tips::Head, &asked).await, []);
    fx.changes.end();
    fx.commit(&["src/a.rs"], "after the end");
    assert_eq!(fx.poll(Tips::Head, &asked).await, []);
}

#[tokio::test]
async fn every_local_branch_is_looked_at_and_a_new_one_is_a_start() {
    let Some(fx) = Fx::new() else { return };
    let asked = [(GUS, "**")];
    fx.git(&["branch", "side"]);
    fx.poll(Tips::Branches, &[]).await;
    fx.git(&["checkout", "-q", "side"]);
    fx.commit(&["c.txt"], "on side");
    fx.git(&["checkout", "-q", "main"]);
    assert_eq!(fx.poll(Tips::Branches, &asked).await, [told(GUS, 1, &["c.txt"], false)]);
    fx.git(&["checkout", "-q", "-b", "new"]);
    fx.commit(&["d.txt"], "on new");
    assert_eq!(fx.poll(Tips::Branches, &asked).await, []);
    fx.git(&["branch", "-D", "side"]);
    assert_eq!(fx.poll(Tips::Branches, &asked).await, []);
}

#[tokio::test]
async fn an_edit_of_what_was_changed_here_is_sent_once() {
    let Some(fx) = Fx::new() else { return };
    fx.poll(Tips::Head, &[]).await;
    assert_eq!(fx.overlap(Verb::Edit, "src/a.rs").await, None, "nothing changed yet");
    fx.changes.touch("src/a.rs");
    assert_eq!(fx.overlap(Verb::Read, "src/a.rs").await, None, "only read");
    assert_eq!(fx.overlap(Verb::Edit, "src/a.rs").await.as_deref(), Some("src/a.rs"));
    assert_eq!(fx.overlap(Verb::Write, "src/a.rs").await, None, "sent already");

    // From git: an uncommitted change, a new file, a commit since the start.
    let Some(fx) = Fx::new() else { return };
    fx.poll(Tips::Head, &[]).await;
    fx.write("b.txt", "changed");
    fx.write("new.txt", "new");
    fx.commit(&["src/c.rs"], "since");
    for p in ["b.txt", "new.txt", "src/c.rs"] {
        assert_eq!(fx.overlap(Verb::Write, p).await.as_deref(), Some(p));
    }
    assert_eq!(fx.overlap(Verb::Edit, "src/a.rs").await, None, "committed before the start");
    fx.changes.touch("src/a.rs");
    fx.changes.end();
    assert_eq!(fx.overlap(Verb::Edit, "src/a.rs").await, None, "the room is over");
}

#[tokio::test]
async fn git_answers_only_as_far_as_it_may() {
    let Some(fx) = Fx::new() else { return };
    fx.poll(Tips::Head, &[]).await;
    fx.commit(&["src/c.rs"], "since");
    fx.write("new.txt", "new");
    fx.changes.touch("mine.rs");
    let committed = || May { committed: true, uncommitted: false };
    let uncommitted = || May { committed: false, uncommitted: true };
    assert_eq!(fx.overlap_if(Verb::Edit, "new.txt", committed).await, None);
    assert_eq!(fx.overlap_if(Verb::Edit, "src/c.rs", uncommitted).await, None);
    // Switched off while it looked.
    let asked = AtomicBool::new(false);
    let off = move || if asked.swap(true, Ordering::SeqCst) { May::default() } else { May::ALL };
    assert_eq!(fx.overlap_if(Verb::Edit, "new.txt", off).await, None);
    assert_eq!(fx.overlap_if(Verb::Edit, "mine.rs", May::default).await.as_deref(), Some("mine.rs"), "its Claude's own");
    // What was not answered is asked again.
    assert_eq!(fx.overlap_if(Verb::Edit, "new.txt", uncommitted).await.as_deref(), Some("new.txt"));
    assert_eq!(fx.overlap_if(Verb::Edit, "src/c.rs", committed).await.as_deref(), Some("src/c.rs"));
}

/// The host's side of it: an offer it took and merged is the guest's work.
#[tokio::test]
async fn a_taken_offer_is_not_the_hosts_own() {
    let Some(mut fx) = Fx::new() else { return };
    let host = EndpointId([7; 32]);
    fx.changes = Arc::new(Changes::of(host));
    let asked = [(KIM, "**")];
    fx.poll(Tips::Head, &[]).await;
    fx.git(&["checkout", "-q", "-b", "offered"]);
    fx.commit(&["src/theirs.rs"], "the guest's");
    fx.git(&["checkout", "-q", "main"]);
    fx.commit(&["src/own.rs"], "own");
    assert_eq!(fx.poll(Tips::Head, &asked).await, [told(KIM, 1, &["src/own.rs"], false)]);
    fx.git(&["update-ref", "refs/coroh/0707070707070707/from/0202020202020202/1", "offered"]);
    fx.git(&["merge", "-q", "--no-edit", "offered"]);
    fx.commit(&["src/more.rs"], "more");
    assert_eq!(fx.poll(Tips::Head, &asked).await, [told(KIM, 1, &["src/more.rs"], false)]);
    assert_eq!(fx.overlap(Verb::Edit, "src/theirs.rs").await, None);
    assert_eq!(fx.overlap(Verb::Edit, "src/own.rs").await.as_deref(), Some("src/own.rs"));
}

#[test]
fn the_oldest_edited_path_goes_first() {
    let c = Changes::default();
    for i in 0..=TOUCHED_MAX {
        c.touch(&format!("f{i}"));
        c.touch("f1");
    }
    let h = c.held.lock().unwrap();
    assert_eq!((h.order.len(), h.touched.len()), (TOUCHED_MAX, TOUCHED_MAX));
    assert!(!h.touched.contains("f0") && h.touched.contains("f1") && h.touched.contains(&format!("f{TOUCHED_MAX}")));
}
