//! The code grant a share makes by itself, in process: what a daemon can't
//! reach from outside (rooms where not every guest is admitted), and what
//! the repository's own state changes.

use std::collections::HashSet;
use std::path::Path;
use std::process::Command;

use super::*;
use crate::daemon::feed;
use crate::daemon::forward_host::tests::role_with;
use crate::daemon::limit::SizeWarning;
use crate::daemon::sync_host;

fn git(root: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "init.defaultBranch=main"])
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// A repository with one commit (`None` without git).
fn repo() -> Option<(tempfile::TempDir, std::path::PathBuf)> {
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    if !git(&root, &["init", "-q"]) {
        eprintln!("skipped: no git");
        return None;
    }
    std::fs::write(root.join("a.txt"), "one\n").unwrap();
    assert!(git(&root, &["add", "a.txt"]) && git(&root, &["commit", "-q", "-m", "first"]));
    Some((tmp, root))
}

async fn room(root: &Path, join_code: bool, allow: HashSet<IdentityId>) -> HostRole {
    let feed = Arc::new(Feed::new(feed::Limits::default()));
    let limit = SizeWarning::new(feed.clone());
    let code = sync_host::open(root.to_str(), None, feed.clone(), root.join(".git/lock"), Default::default(), limit);
    role_with(feed, code, join_code, allow, RoomKind::CoClaude).await
}

const COMMITS: CodeGrant = CodeGrant { commits: true, uncommitted: false };

fn shared(ctl: &HostCtl) -> Option<Exposure> {
    ctl.mirror.lock().unwrap().exposure.iter().map(|(x, _)| x.clone()).find(|x| matches!(x, Exposure::Shared(_)))
}

/// Everything the repository can share is, with nobody asking; the two
/// switches narrow it and put it back, and the standing notice follows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_share_grants_what_can_be_shared() {
    let Some((_tmp, root)) = repo() else { return };
    let mut r = room(&root, false, HashSet::new()).await;
    let g = share_code(&r.ctl).await;
    assert_eq!(g, CodeGrant::ALL);
    r.ctl.expose(Exposure::Shared(g));
    // Offers with it, exactly while commits are shared.
    assert!(r.ctl.offers.accepting());

    assert_eq!(set_grant(&r.ctl, None, Some(false)).await.unwrap(), Ok(COMMITS));
    assert!(r.ctl.offers.accepting());
    assert_eq!(shared(&r.ctl), Some(Exposure::Shared(COMMITS)));
    assert_eq!(set_grant(&r.ctl, Some(false), None).await.unwrap(), Ok(CodeGrant::NONE));
    assert_eq!(shared(&r.ctl), Some(Exposure::Shared(CodeGrant::NONE)));
    assert!(!r.ctl.offers.accepting());
    // The other switch stays as it was put.
    assert_eq!(set_grant(&r.ctl, Some(true), None).await.unwrap(), Ok(COMMITS));
    assert!(r.ctl.offers.accepting());
    assert_eq!(set_grant(&r.ctl, None, Some(true)).await.unwrap(), Ok(CodeGrant::ALL));
    assert_eq!(shared(&r.ctl), Some(Exposure::Shared(CodeGrant::ALL)));
    r.end().await;
}

/// The mirror can be behind the room (its pump works through old frames).
/// Turning off is told to the room whatever the mirror says, and what went
/// astray is put right at the next look.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turning_off_does_not_go_by_a_stale_mirror() {
    let Some((_tmp, root)) = repo() else { return };
    let mut r = room(&root, false, HashSet::new()).await;
    assert_eq!(share_code(&r.ctl).await, CodeGrant::ALL);
    // The frames of that are through the pump.
    settled(&r.ctl).await;
    let stale = |r: &HostRole| {
        r.ctl.mirror.lock().unwrap().grant = CodeGrant::NONE;
        r.ctl.offers.on_open(false);
    };
    stale(&r);
    assert_eq!(set_grant(&r.ctl, Some(false), None).await.unwrap(), Ok(CodeGrant::NONE));
    assert_eq!(room_has(&r.ctl).await, (CodeGrant::NONE, false));

    // Off, with the room still sharing: the poll sees to it.
    assert_eq!(set_grant(&r.ctl, Some(true), None).await.unwrap(), Ok(CodeGrant::ALL));
    settled(&r.ctl).await;
    r.ctl.mirror.lock().unwrap().want.code = false;
    stale(&r);
    let until = tokio::time::Instant::now() + HEAD_POLL * 3;
    while room_has(&r.ctl).await != (CodeGrant::NONE, false) {
        assert!(tokio::time::Instant::now() < until, "the room still shares");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    r.end().await;
}

/// The grant the room has, and whether it takes offers.
async fn room_has(ctl: &HostCtl) -> (CodeGrant, bool) {
    let s = snapshot(&ctl.loop_tx).await.unwrap();
    (s.code_grant, s.accepts_offers)
}

/// Long enough for the room's frames to be through the pump.
async fn settled(ctl: &HostCtl) {
    room_has(ctl).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
}

/// A repository whose files git would convert: commits only, and why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_uncommitted_level_refused_there_leaves_commits() {
    let Some((_tmp, root)) = repo() else { return };
    std::fs::write(root.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    let mut r = room(&root, false, HashSet::new()).await;
    assert_eq!(share_code(&r.ctl).await, COMMITS);
    let v = code_json(&r.ctl.code, &r.ctl.mirror.lock().unwrap());
    assert_eq!(v["uncommitted_reason"], "filters");
    assert_eq!(v["want"], json!({ "code": true, "uncommitted": true }));
    // Asking for it again is no error: it says why, and stays wanted.
    assert_eq!(set_grant(&r.ctl, None, Some(true)).await.unwrap(), Ok(COMMITS));
    r.end().await;
}

/// Unmerged files leave commits only; once the merge is over the
/// uncommitted level comes back by itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncommitted_comes_back_when_a_merge_is_over() {
    let Some((_tmp, root)) = repo() else { return };
    assert!(git(&root, &["checkout", "-q", "-b", "other"]));
    std::fs::write(root.join("a.txt"), "theirs\n").unwrap();
    assert!(git(&root, &["commit", "-q", "-am", "theirs"]) && git(&root, &["checkout", "-q", "main"]));
    std::fs::write(root.join("a.txt"), "ours\n").unwrap();
    assert!(git(&root, &["commit", "-q", "-am", "ours"]));
    assert!(!git(&root, &["merge", "-q", "other"]), "a conflict");
    let mut r = room(&root, false, HashSet::new()).await;
    let g = share_code(&r.ctl).await;
    assert_eq!(g, COMMITS);
    r.ctl.expose(Exposure::Shared(g));
    assert_eq!(r.ctl.code.host().unwrap().uncommitted_reason().map(|r| r.code()), Some("unmerged"));

    assert!(git(&root, &["merge", "--abort"]));
    let until = tokio::time::Instant::now() + HEAD_POLL * 4;
    while r.ctl.mirror.lock().unwrap().grant != CodeGrant::ALL {
        assert!(tokio::time::Instant::now() < until, "the uncommitted level never came back");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(r.ctl.code.host().unwrap().uncommitted_reason(), None);
    r.end().await;
}

/// Where not every guest is admitted by the host, nothing of the code is
/// shared, by itself or on any attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_open_room_shares_no_code() {
    let Some((_tmp, root)) = repo() else { return };
    let someone = IdentityId([7; 32]);
    for (what, join_code, allow) in [("a join code", true, HashSet::new()), ("an allow list", false, [someone].into())] {
        let mut r = room(&root, join_code, allow).await;
        assert_eq!(share_code(&r.ctl).await, CodeGrant::NONE, "{what}");
        assert_eq!(set_grant(&r.ctl, Some(true), None).await.unwrap(), Err("open_room"), "{what}");
        assert!(!r.ctl.offers.accepting(), "{what}: no offers either");
        assert_eq!(set_clones(&r.ctl, true).await.unwrap(), Err("open_room"), "{what}");
        assert_eq!(set_clones(&r.ctl, false).await.unwrap(), Ok(()), "{what}: narrowing");
        assert_eq!(set_grant(&r.ctl, Some(false), None).await.unwrap(), Ok(CodeGrant::NONE), "{what}");
        r.end().await;
    }
}

/// With no repository a share has no code, and says why when asked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_repository_shares_no_code() {
    let feed = Arc::new(Feed::new(feed::Limits::default()));
    let code = Code::Unavailable(coroh_git::Unavailable::NoRepo);
    let mut r = role_with(feed, code, false, HashSet::new(), RoomKind::CoClaude).await;
    assert_eq!(share_code(&r.ctl).await, CodeGrant::NONE);
    assert_eq!(set_grant(&r.ctl, Some(true), None).await.unwrap(), Err("no_repo"));
    assert!(!r.ctl.offers.accepting());
    assert_eq!(set_clones(&r.ctl, true).await.unwrap(), Err("no_repo"));
    r.end().await;
}

/// The box needs shared commits, its notice stands exactly while it is
/// ticked, and turning commits off unticks it for good.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_clones_box_follows_the_commits() {
    let Some((_tmp, root)) = repo() else { return };
    let mut r = room(&root, false, HashSet::new()).await;
    let stands = |r: &HostRole| r.ctl.mirror.lock().unwrap().exposure.iter().any(|(x, _)| *x == Exposure::Copy);
    let clones = |r: &HostRole| r.ctl.code.host().unwrap().clones();
    assert_eq!(set_clones(&r.ctl, true).await.unwrap(), Err("commits_off"));
    assert!(!clones(&r) && !stands(&r));
    share_code(&r.ctl).await;
    assert_eq!(set_clones(&r.ctl, true).await.unwrap(), Ok(()));
    assert!(clones(&r) && stands(&r));
    assert_eq!(set_clones(&r.ctl, false).await.unwrap(), Ok(()));
    assert!(!clones(&r) && !stands(&r));
    set_clones(&r.ctl, true).await.unwrap().unwrap();
    // The uncommitted level is another matter.
    set_grant(&r.ctl, None, Some(false)).await.unwrap().unwrap();
    assert!(clones(&r) && stands(&r));
    set_grant(&r.ctl, Some(false), None).await.unwrap().unwrap();
    assert!(!clones(&r) && !stands(&r));
    set_grant(&r.ctl, Some(true), None).await.unwrap().unwrap();
    assert!(!clones(&r) && !stands(&r), "not back by itself");
    r.end().await;
}
