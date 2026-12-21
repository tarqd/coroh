//! A guest's offered commits on the host: the plan the guest counts before
//! offering, the checked pack, and the one ref a take sets. A take must
//! change nothing in the host's repository but that ref and the new pack
//! files; a refused pack must leave nothing at all.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use gix::object::Kind;
use gix::refs::transaction::PreviousValue;

use crate::testing::*;
use crate::tests::{Fx, all_refs, commit, files_state, fixture, git, git_available, op, raw, room, write};
use crate::*;

fn plenty(_: &Path) -> std::io::Result<u64> {
    Ok(1 << 40)
}

/// What the host's take uses (plan section 5.1).
fn offer_limits() -> IngestLimits {
    IngestLimits {
        max_bytes: limits::OFFER_PACK_BYTES,
        max_objects: limits::OFFER_PACK_OBJECTS,
        free_disk: plenty,
        ..IngestLimits::default()
    }
}

fn guest() -> PeerId {
    PeerId::parse("fedcba9876543210").unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let md = std::fs::symlink_metadata(e.path()).unwrap();
        let dest = to.join(e.file_name());
        if md.is_dir() {
            copy_dir(&e.path(), &dest);
        } else if md.file_type().is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(e.path()).unwrap(), dest).unwrap();
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// A host with two commits, and a guest made as a full copy of it.
struct Pair {
    host: Fx,
    guest: Fx,
    base: ObjectId,
}

fn pair() -> Pair {
    let host = fixture();
    write(&host.root, "a.txt", "a\n");
    commit(&host.root, &["a.txt"]);
    write(&host.root, "b.txt", "b\n");
    let base = commit(&host.root, &["b.txt"]);
    let guest = fixture();
    std::fs::remove_dir_all(&guest.root).unwrap();
    copy_dir(&host.root, &guest.root);
    Pair { host, guest, base }
}

/// `n` new commits on the guest's branch, each changing `paths` (the last
/// path gets the commit number), returning the tip.
fn guest_commits(fx: &Fx, n: usize, paths: &[&str]) -> ObjectId {
    let mut tip = None;
    for i in 0..n {
        for p in paths {
            write(&fx.root, p, format!("{p} {i}\n"));
        }
        tip = Some(commit(&fx.root, paths));
    }
    tip.unwrap()
}

/// Point the local branch `name` at `tip` (so it may be offered).
fn branch(fx: &Fx, name: &str, tip: ObjectId) {
    raw(&fx.root)
        .reference(format!("refs/heads/{name}"), tip, PreviousValue::Any, "t")
        .unwrap();
}

fn plan(fx: &Fx, tip: ObjectId, base: ObjectId) -> Result<OfferPlan, OfferRefusal> {
    op(&fx.root).offer_plan(tip, base, &AtomicBool::new(false))
}

fn offer_pack(fx: &Fx, tip: ObjectId, base: ObjectId) -> (u32, Vec<u8>) {
    let r = op(&fx.root);
    let stop = AtomicBool::new(false);
    let b = r.build_pack(&[tip], &[base], &stop).unwrap();
    let n = b.objects();
    let mut out = Vec::new();
    b.write_to(&mut out, &stop).unwrap();
    (n, out)
}

fn take(fx: &Fx, pack: &[u8], tip: ObjectId) -> Result<Quarantined, IngestError> {
    op(&fx.root).ingest(&mut &pack[..], tip, None, &offer_limits(), &AtomicBool::new(false))
}

type Snapshot = BTreeMap<PathBuf, (u64, SystemTime, Vec<u8>)>;

/// The paths that differ between two snapshots (added, removed or changed).
fn differences(before: &Snapshot, after: &Snapshot) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = after
        .iter()
        .filter(|(k, v)| before.get(*k) != Some(*v))
        .map(|(k, _)| k.clone())
        .collect();
    out.extend(before.keys().filter(|k| !after.contains_key(*k)).cloned());
    out.sort();
    out
}

// ---- names ------------------------------------------------------------------

#[test]
fn an_offer_ref_is_named_only_from_checked_parts() {
    let r = room();
    let g = guest();
    for id in [1, 2, 4096, u32::MAX] {
        let name = refs::offer(&r, &g, id);
        assert_eq!(
            name.as_bstr(),
            format!("refs/coroh/0123456789abcdef/from/fedcba9876543210/{id}").as_str()
        );
        assert!(name.as_bstr().starts_with(refs::PREFIX.as_bytes()));
    }
    // The guest part is only ever a checked 16-hex id: the first 16 of an
    // identity id parses, anything else is refused before a name is built.
    let identity = "a".repeat(64);
    assert!(PeerId::parse(&identity[..16]).is_some());
    for bad in [
        "", "../../heads/main", "HEAD", "fedcba987654321", "fedcba98765432100", "FEDCBA9876543210",
        "fedcba987654321/", "fedcba98765432\0f",
    ] {
        assert!(PeerId::parse(bad).is_none(), "{bad:?}");
    }
}

// ---- the plan (guest side) ----------------------------------------------------

#[test]
fn offer_plan_counts_commits_objects_and_settings() {
    let p = pair();
    let tip = guest_commits(&p.guest, 3, &["src/x.txt"]);
    let got = plan(&p.guest, tip, p.base).unwrap();
    assert_eq!(got.commits, 3);
    let (objects, _) = offer_pack(&p.guest, tip, p.base);
    assert_eq!(got.objects, objects);
    assert_eq!(got.settings, 0);

    write(&p.guest.root, "CLAUDE.md", "do things\n");
    write(&p.guest.root, ".claude/settings.json", "{}\n");
    let tip2 = commit(&p.guest.root, &["CLAUDE.md", ".claude/settings.json"]);
    let got = plan(&p.guest, tip2, p.base).unwrap();
    assert_eq!(got.commits, 4);
    assert_eq!(got.settings, 2);
}

#[test]
fn offer_plan_nothing_new_for_the_base_or_behind_it() {
    let p = pair();
    assert!(matches!(plan(&p.guest, p.base, p.base), Err(OfferRefusal::NothingNew)));
    let first = raw(&p.guest.root)
        .find_commit(p.base)
        .unwrap()
        .parent_ids()
        .next()
        .unwrap()
        .detach();
    assert!(matches!(plan(&p.guest, first, p.base), Err(OfferRefusal::NothingNew)));
}

#[test]
fn offer_plan_too_many_past_the_bound() {
    let p = pair();
    let repo = raw(&p.guest.root);
    let tree = repo.find_commit(p.base).unwrap().tree_id().unwrap().detach();
    let mk = |parent: ObjectId, i: u32| {
        let c = gix::objs::Commit {
            tree,
            parents: [parent].into_iter().collect(),
            author: crate::tests::sig(),
            committer: crate::tests::sig(),
            encoding: None,
            message: format!("c{i}\n").into(),
            extra_headers: vec![],
        };
        repo.write_object(&c).unwrap().detach()
    };
    let mut tip = p.base;
    for i in 0..limits::OFFER_COMMITS {
        tip = mk(tip, i);
    }
    branch(&p.guest, "many", tip);
    let got = plan(&p.guest, tip, p.base).unwrap();
    assert_eq!(got.commits, limits::OFFER_COMMITS);
    let over = mk(tip, limits::OFFER_COMMITS);
    branch(&p.guest, "over", over);
    assert!(matches!(plan(&p.guest, over, p.base), Err(OfferRefusal::TooMany)));
}

#[test]
fn offer_plan_unrelated_for_an_orphan_tip_and_a_merged_in_orphan() {
    let p = pair();
    let repo = raw(&p.guest.root);
    let tree = repo.find_commit(p.base).unwrap().tree_id().unwrap().detach();
    let mk = |parents: &[ObjectId], msg: &str| {
        let c = gix::objs::Commit {
            tree,
            parents: parents.iter().copied().collect(),
            author: crate::tests::sig(),
            committer: crate::tests::sig(),
            encoding: None,
            message: msg.into(),
            extra_headers: vec![],
        };
        repo.write_object(&c).unwrap().detach()
    };
    let orphan = mk(&[], "orphan\n");
    branch(&p.guest, "orphan", orphan);
    assert!(matches!(plan(&p.guest, orphan, p.base), Err(OfferRefusal::Unrelated)));
    let merge = mk(&[p.base, orphan], "merge\n");
    branch(&p.guest, "merge", merge);
    assert!(matches!(plan(&p.guest, merge, p.base), Err(OfferRefusal::Unrelated)));
}

#[test]
fn offer_plan_refuses_unknown_commits() {
    let p = pair();
    let tip = guest_commits(&p.guest, 1, &["x.txt"]);
    assert!(matches!(plan(&p.guest, rand_id(1), p.base), Err(OfferRefusal::BadCommit)));
    assert!(matches!(plan(&p.guest, tip, rand_id(2)), Err(OfferRefusal::NoBase)));
    let blob = raw(&p.guest.root).write_blob(b"blob").unwrap().detach();
    assert!(matches!(plan(&p.guest, blob, p.base), Err(OfferRefusal::BadCommit)));
}

#[test]
fn offer_plan_too_big_past_the_object_bound() {
    // Past PACK_OBJECTS (which is above OFFER_PACK_OBJECTS) the pack build
    // itself refuses; between the two the plan does. Building 200,001 real
    // objects is slow, so the code mapping is what is checked here.
    const { assert!(limits::OFFER_PACK_OBJECTS < limits::PACK_OBJECTS) };
    assert!(matches!(OfferRefusal::from(Error::TooBig), OfferRefusal::TooBig));
    assert_eq!(OfferRefusal::TooBig.code(), "too_big");
    assert_eq!(OfferRefusal::from(Error::Interrupted).code(), "interrupted");
}

#[test]
fn offer_plan_only_offers_commits_on_a_branch() {
    let p = pair();
    let repo = raw(&p.guest.root);
    let tree = repo.find_commit(p.base).unwrap().tree_id().unwrap().detach();
    let mk = |parents: &[ObjectId], msg: &str| {
        let c = gix::objs::Commit {
            tree,
            parents: parents.iter().copied().collect(),
            author: crate::tests::sig(),
            committer: crate::tests::sig(),
            encoding: None,
            message: msg.into(),
            extra_headers: vec![],
        };
        repo.write_object(&c).unwrap().detach()
    };
    // A stash's shape: HEAD and an index commit as parents, under
    // refs/stash only; and a commit no ref holds.
    let index = mk(&[p.base], "index on main\n");
    let stash = mk(&[p.base, index], "WIP on main\n");
    repo.reference("refs/stash", stash, PreviousValue::Any, "t").unwrap();
    let dangling = mk(&[p.base], "amended away\n");
    for c in [stash, index, dangling] {
        assert!(matches!(plan(&p.guest, c, p.base), Err(OfferRefusal::NotOnBranch)), "{c}");
    }
    assert_eq!(OfferRefusal::NotOnBranch.code(), "not_on_branch");
    // On a branch, or under one's tip, it is offered.
    branch(&p.guest, "kept", dangling);
    assert_eq!(plan(&p.guest, dangling, p.base).unwrap().commits, 1);
    let tip = guest_commits(&p.guest, 2, &["x.txt"]);
    let below = raw(&p.guest.root).find_commit(tip).unwrap().parent_ids().next().unwrap().detach();
    assert_eq!(plan(&p.guest, below, p.base).unwrap().commits, 1);
}

// ---- the take (host side) -----------------------------------------------------

/// The host counts a quarantined offer as the guest did: an honest pack
/// gives the plan's count; an unrelated history (a root commit among the
/// new ones) and a base the host lacks are refused.
#[test]
fn offer_count_in_quarantine_is_the_plans() {
    let p = pair();
    let tip = guest_commits(&p.guest, 3, &["src/x.txt"]);
    let planned = plan(&p.guest, tip, p.base).unwrap();
    let (_, pack) = offer_pack(&p.guest, tip, p.base);
    let q = take(&p.host, &pack, tip).unwrap();
    let never = AtomicBool::new(false);
    assert_eq!(op(&p.host.root).offer_count(&q, p.base, &never).unwrap(), planned.commits);
    assert!(matches!(op(&p.host.root).offer_count(&q, rand_id(3), &never), Err(OfferRefusal::NoBase)));
    // Nothing of the quarantine reached the repository.
    assert!(raw(&p.host.root).find_commit(tip).is_err());
    let set = op(&p.host.root).set_offer_ref(&room(), &guest(), 1, q);
    assert!(set.is_ok());

    // An unrelated history, packed whole.
    let other = fixture();
    write(&other.root, "o.txt", "o\n");
    commit(&other.root, &["o.txt"]);
    write(&other.root, "o.txt", "o2\n");
    let otip = commit(&other.root, &["o.txt"]);
    let r = op(&other.root);
    let b = r.build_pack(&[otip], &[], &never).unwrap();
    let mut opack = Vec::new();
    b.write_to(&mut opack, &never).unwrap();
    let q = take(&p.host, &opack, otip).unwrap();
    assert_eq!((q.commits(), q.carries_tip()), (2, true), "the ingest alone lets it through");
    assert!(matches!(op(&p.host.root).offer_count(&q, p.base, &never), Err(OfferRefusal::Unrelated)));
}

/// The checkout of a folder: the main one, a linked worktree (the deepest
/// when one is inside the other, a folder inside it too), or none.
#[test]
fn checkout_of_finds_the_worktree_a_folder_is_in() {
    if !git_available() {
        return;
    }
    let p = pair();
    let g = &p.guest;
    let wt = g.base.join("wt");
    git(g, &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()], &[]);
    let inner = g.root.join("nested");
    git(g, &["worktree", "add", "-q", "-b", "inner", inner.to_str().unwrap()], &[]);
    std::fs::create_dir_all(wt.join("deep/er")).unwrap();
    let repo = crate::open(&g.root, None).unwrap();
    for (folder, want) in [(wt.clone(), Some(wt.clone())), (wt.join("deep/er"), Some(wt.clone())), (inner.clone(), Some(inner.clone()))] {
        match repo.checkout_of(&folder).unwrap() {
            Checkout::Other(r) => assert_eq!(Some(r.work_tree().to_path_buf()), want, "{folder:?}"),
            other => panic!("{folder:?}: {other:?}"),
        }
    }
    std::fs::create_dir_all(g.root.join("src")).unwrap();
    for folder in [g.root.clone(), g.root.join("src")] {
        assert!(matches!(repo.checkout_of(&folder).unwrap(), Checkout::This), "{folder:?}");
    }
    for folder in [g.base.clone(), p.host.root.clone(), g.base.join("missing")] {
        assert!(matches!(repo.checkout_of(&folder).unwrap(), Checkout::Elsewhere), "{folder:?}");
    }
}

#[test]
fn quarantined_counts_the_commits_the_pack_carries() {
    let p = pair();
    let tip = guest_commits(&p.guest, 3, &["src/x.txt", "y.txt"]);
    let planned = plan(&p.guest, tip, p.base).unwrap();
    let (objects, pack) = offer_pack(&p.guest, tip, p.base);
    let q = take(&p.host, &pack, tip).unwrap();
    assert_eq!(q.objects(), objects);
    assert!(q.carries_tip());
    assert_eq!(q.commits(), planned.commits, "the pack carries exactly the new commits");

    // An empty pack naming a commit the host has: checked, carries nothing.
    let q = take(&p.host, &RawPack::default().finish(), p.base).unwrap();
    assert_eq!((q.objects(), q.commits(), q.carries_tip()), (0, 0, false));
}

#[test]
fn a_taken_offer_changes_only_its_ref_and_its_pack() {
    let p = pair();
    let tip = guest_commits(&p.guest, 2, &["src/x.txt", "b.txt"]);
    let (_, pack) = offer_pack(&p.guest, tip, p.base);

    // The host: a dirty tree, a staged file, two branches, an alias and a
    // hook that would leave a marker if anything ran it.
    let h = &p.host;
    let hrepo = raw(&h.root);
    hrepo
        .reference("refs/heads/second", p.base, PreviousValue::MustNotExist, "t")
        .unwrap();
    let marker = h.base.join("hook-ran");
    let hooks = h.root.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in ["pre-commit", "post-commit", "reference-transaction", "post-checkout", "post-merge"] {
        let path = hooks.join(hook);
        std::fs::write(&path, format!("#!/bin/sh\necho {hook} >> '{}'\n", marker.display())).unwrap();
        crate::tests::chmod(&h.root, &format!(".git/hooks/{hook}"), 0o755);
    }
    let config = h.root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&config).unwrap();
    cfg.push_str("[alias]\n\tst = status\n");
    std::fs::write(&config, cfg).unwrap();
    write(&h.root, "a.txt", "dirty\n");
    write(&h.root, "staged.txt", "staged\n");
    if git_available() {
        git(h, &["add", "staged.txt"], &[]);
    }

    let before = files_state(&h.root);
    let refs_before = all_refs(&h.root);
    let q = take(h, &pack, tip).unwrap();
    let quarantine = q.quarantine_dir().to_owned();
    let name = op(&h.root).set_offer_ref(&room(), &guest(), 3, q).unwrap();
    assert_eq!(name, refs::offer(&room(), &guest(), 3));
    assert!(!quarantine.exists());
    assert!(!marker.exists(), "a hook ran");

    let after = files_state(&h.root);
    let ref_file = h.root.join(".git").join(name.as_bstr().to_string());
    let log_file = h.root.join(".git/logs").join(name.as_bstr().to_string());
    let pack_dir = h.root.join(".git/objects/pack");
    for d in differences(&before, &after) {
        let allowed = d == ref_file
            || d == log_file
            || (d.parent() == Some(pack_dir.as_path()) && !before.contains_key(&d));
        assert!(allowed, "changed: {}", d.display());
    }
    assert!(after.contains_key(&ref_file));
    let new_packs: Vec<_> = after
        .keys()
        .filter(|k| k.parent() == Some(pack_dir.as_path()) && !before.contains_key(*k))
        .collect();
    assert_eq!(new_packs.len(), 2, "a pack and its index, no .keep: {new_packs:?}");

    let mut want = refs_before.clone();
    want.insert(name.as_bstr().to_string(), tip.to_string());
    assert_eq!(all_refs(&h.root), want);
    assert_eq!(op(&h.root).offer_ref(&room(), &guest(), 3).unwrap(), Some(tip));
    assert!(raw(&h.root).find_commit(tip).is_ok());
    if git_available() {
        git(h, &["fsck", "--strict", "--no-dangling"], &[]);
    }

    // The same number for another tip is refused: the ref is never moved.
    let other = guest_commits(&p.guest, 1, &["c.txt"]);
    let (_, pack2) = offer_pack(&p.guest, other, tip);
    let q = take(h, &pack2, other).unwrap();
    assert!(op(&h.root).set_offer_ref(&room(), &guest(), 3, q).is_err());
    assert_eq!(op(&h.root).offer_ref(&room(), &guest(), 3).unwrap(), Some(tip));
}

#[test]
fn delete_offer_ref_removes_only_that_ref() {
    let p = pair();
    let tip = guest_commits(&p.guest, 1, &["x.txt"]);
    let (_, pack) = offer_pack(&p.guest, tip, p.base);
    let h = &p.host;
    for id in [1, 2] {
        let q = take(h, &pack, tip).unwrap();
        op(&h.root).set_offer_ref(&room(), &guest(), id, q).unwrap();
    }
    let before = all_refs(&h.root);
    assert!(op(&h.root).delete_offer_ref(&room(), &guest(), 1).unwrap());
    assert!(!op(&h.root).delete_offer_ref(&room(), &guest(), 1).unwrap());
    assert!(!op(&h.root).delete_offer_ref(&room(), &guest(), 9).unwrap());
    let mut want = before;
    want.remove(&refs::offer(&room(), &guest(), 1).as_bstr().to_string());
    assert_eq!(all_refs(&h.root), want);
    assert_eq!(op(&h.root).offer_ref(&room(), &guest(), 2).unwrap(), Some(tip));
    assert_eq!(op(&h.root).offer_ref(&room(), &guest(), 1).unwrap(), None);
    // The objects stay until `git gc`.
    assert!(raw(&h.root).find_commit(tip).is_ok());
}

/// Ingest with the offer limits (or `limits`), expect `want`, and check the
/// host's whole folder is as before.
fn refused_with(h: &Fx, pack: &[u8], tip: ObjectId, limits: &IngestLimits, want: Rejection) {
    let before = files_state(&h.root);
    let refs = all_refs(&h.root);
    let got = op(&h.root).ingest(&mut &pack[..], tip, None, limits, &AtomicBool::new(false));
    match got {
        Err(IngestError::Refused(r)) => assert_eq!(r, want),
        Err(e) => panic!("expected {want:?}, got {e}"),
        Ok(q) => panic!("expected {want:?}, got {} objects", q.objects()),
    }
    let after = files_state(&h.root);
    assert_eq!(differences(&before, &after), Vec::<PathBuf>::new());
    assert_eq!(all_refs(&h.root), refs);
}

#[test]
fn a_refused_offer_pack_leaves_nothing() {
    let p = pair();
    let h = &p.host;
    for hp in hostile_packs() {
        if hp.wip.is_some() {
            continue;
        }
        refused_with(h, &hp.pack, hp.tip, &offer_limits(), hp.want);
    }

    // A pack that builds on a commit the host does not have.
    let tip = guest_commits(&p.guest, 1, &["x.txt"]);
    let (_, pack) = offer_pack(&p.guest, tip, p.base);
    let other = fixture();
    write(&other.root, "o.txt", "o\n");
    commit(&other.root, &["o.txt"]);
    refused_with(&other, &pack, tip, &offer_limits(), Rejection::Missing);

    // Bytes over the cap; an object count over the cap.
    let small = IngestLimits {
        max_bytes: (pack.len() - 1) as u64,
        ..offer_limits()
    };
    refused_with(h, &pack, tip, &small, Rejection::TooBig);
    let (rp, c) = one_file("100644", b"a", b"a");
    refused_with(
        h,
        &rp.finish_claiming(limits::OFFER_PACK_OBJECTS + 1),
        c,
        &offer_limits(),
        Rejection::TooManyObjects,
    );
}

#[test]
fn links_gitlinks_and_a_shared_tree_are_stored_as_git_stores_them() {
    let p = pair();
    let h = &p.host;
    // A symlink pointing out of the tree and a gitlink: accepted, stored as
    // objects, nothing followed or fetched.
    let mut rp = RawPack::default();
    let target = rp.obj(Kind::Blob, b"../../../etc/passwd");
    let tree = rp.obj(
        Kind::Tree,
        &tree_bytes(&[("120000", b"link", target), ("160000", b"sub", rand_id(3))]),
    );
    let c = rp.obj(Kind::Commit, &commit_bytes(tree, &[p.base]));
    let q = take(h, &rp.finish(), c).unwrap();
    assert_eq!(q.commits(), 1);
    op(&h.root).set_offer_ref(&room(), &guest(), 1, q).unwrap();
    assert!(!h.root.join("link").exists());

    // One tree named from many paths: decoded once, the summary bounded.
    let mut rp = RawPack::default();
    let blob = rp.obj(Kind::Blob, b"x");
    let mut t = rp.obj(Kind::Tree, &tree_bytes(&[("100644", b"f", blob)]));
    for _ in 0..12 {
        t = rp.obj(Kind::Tree, &tree_bytes(&[("40000", b"a", t), ("40000", b"b", t)]));
    }
    let c = rp.obj(Kind::Commit, &commit_bytes(t, &[p.base]));
    let q = take(h, &rp.finish(), c).unwrap();
    op(&h.root).set_offer_ref(&room(), &guest(), 2, q).unwrap();
    let s = op(&h.root)
        .fetch_summary(&[c], &[p.base], &AtomicBool::new(false))
        .unwrap();
    assert_eq!(s.commits, 1);
    assert!(s.paths.len() <= crate::summary::SUMMARY_PATHS);
}

#[test]
fn a_take_with_the_tip_already_present_carries_no_tip() {
    // The host already has the guest's tip (fetched another way): the pack
    // checks, but does not carry the tip, which the daemon treats as a
    // mismatch before any ref is set.
    let p = pair();
    let tip = guest_commits(&p.guest, 1, &["x.txt"]);
    let (_, pack) = offer_pack(&p.guest, tip, p.base);
    let q = take(&p.host, &pack, tip).unwrap();
    op(&p.host.root).set_offer_ref(&room(), &guest(), 1, q).unwrap();
    let q = take(&p.host, &RawPack::default().finish(), tip).unwrap();
    assert!(!q.carries_tip());
    assert_eq!(q.commits(), 0);
}

#[test]
fn a_dropped_quarantine_after_a_check_leaves_nothing() {
    let p = pair();
    let tip = guest_commits(&p.guest, 1, &["x.txt"]);
    let (_, pack) = offer_pack(&p.guest, tip, p.base);
    let before = files_state(&p.host.root);
    let q = take(&p.host, &pack, tip).unwrap();
    drop(q);
    assert_eq!(differences(&before, &files_state(&p.host.root)), Vec::<PathBuf>::new());
}
