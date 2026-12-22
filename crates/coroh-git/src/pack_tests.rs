//! Pack build and guarded ingest. Hostile packs are written byte by byte
//! here; after each refusal the receiver's whole `.git` folder (every file
//! and folder, with sizes, times and bytes) and its refs must be exactly as
//! before.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

use gix::object::Kind;
use gix::object::tree::EntryKind;
use gix::refs::transaction::PreviousValue;

use crate::tests::{Fx, all_refs, fixture, flatten, git, git_available, op, raw, room};
use crate::*;
use crate::testing::*;


// ---- receivers and checks -----------------------------------------------

fn plenty(_: &Path) -> std::io::Result<u64> {
    Ok(1 << 40)
}

fn lim() -> IngestLimits {
    IngestLimits {
        free_disk: plenty,
        ..IngestLimits::default()
    }
}

/// Every file and folder under `dir`: folders as `None`.
type TreeState = BTreeMap<PathBuf, Option<(u64, SystemTime, Vec<u8>)>>;

fn tree_state(dir: &Path) -> TreeState {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let md = std::fs::symlink_metadata(e.path()).unwrap();
            if md.is_dir() {
                out.insert(e.path(), None);
                stack.push(e.path());
            } else {
                let bytes = std::fs::read(e.path()).unwrap_or_default();
                out.insert(e.path(), Some((md.len(), md.modified().unwrap(), bytes)));
            }
        }
    }
    out
}

fn ingest(
    fx: &Fx,
    pack: &[u8],
    tip: ObjectId,
    wip: Option<ObjectId>,
    limits: &IngestLimits,
) -> Result<Quarantined, IngestError> {
    let repo = op(&fx.root);
    repo.ingest(&mut &pack[..], tip, wip, limits, &AtomicBool::new(false))
}

/// Ingest `pack` from `reader`, expect `want`, and check nothing changed.
fn refused_from(
    fx: &Fx,
    reader: &mut dyn Read,
    tip: ObjectId,
    wip: Option<ObjectId>,
    limits: &IngestLimits,
    interrupt: &AtomicBool,
    want: Rejection,
) {
    let git_dir = fx.root.join(".git");
    let before = tree_state(&git_dir);
    let refs = all_refs(&fx.root);
    let repo = op(&fx.root);
    match repo.ingest(reader, tip, wip, limits, interrupt) {
        Err(IngestError::Refused(r)) => assert_eq!(r, want, "refused for another reason"),
        Err(e) => panic!("expected refusal {want:?}, got error {e}"),
        Ok(q) => panic!("expected refusal {want:?}, got {} objects", q.objects()),
    }
    assert_nothing_changed(fx, &before, &refs);
}

fn refused(
    fx: &Fx,
    pack: &[u8],
    tip: ObjectId,
    wip: Option<ObjectId>,
    limits: &IngestLimits,
    want: Rejection,
) {
    let no = AtomicBool::new(false);
    refused_from(fx, &mut &pack[..], tip, wip, limits, &no, want);
    // What is not a size warning is refused without one too.
    if !matches!(want, Rejection::TooManyObjects { .. } | Rejection::TooBig { .. } | Rejection::TimedOut) {
        refused_from(fx, &mut &pack[..], tip, wip, &off(limits), &no, want);
    }
}

/// `limits` with no size warning.
fn off(limits: &IngestLimits) -> IngestLimits {
    IngestLimits { max_objects: None, max_bytes: None, wall_clock: None, ..limits.clone() }
}

#[track_caller]
fn assert_nothing_changed(fx: &Fx, before: &TreeState, refs: &BTreeMap<String, String>) {
    let after = tree_state(&fx.root.join(".git"));
    let added: Vec<_> = after.keys().filter(|k| !before.contains_key(*k)).collect();
    assert!(added.is_empty(), "left behind: {added:?}");
    assert!(after == *before, ".git changed");
    assert_eq!(all_refs(&fx.root), *refs, "refs changed");
}

/// An empty receiving repository.
fn receiver() -> Fx {
    fixture()
}

// ---- a sender with some history -----------------------------------------

/// A path and what to put there (`None` removes it).
type Edit<'a> = (&'a str, Option<(EntryKind, &'a [u8])>);

fn tree_with(repo: &gix::Repository, base: ObjectId, edits: &[Edit<'_>]) -> ObjectId {
    let mut ed = repo.edit_tree(base).unwrap();
    for (path, edit) in edits {
        match edit {
            None => {
                ed.remove(*path).unwrap();
            }
            Some((kind, bytes)) => {
                let id = repo.write_blob(bytes).unwrap().detach();
                ed.upsert(*path, *kind, id).unwrap();
            }
        }
    }
    ed.write().unwrap().detach()
}

fn mkcommit(repo: &gix::Repository, tree: ObjectId, parents: &[ObjectId], msg: &str) -> ObjectId {
    let sig = crate::tests::sig();
    let c = gix::objs::Commit {
        tree,
        parents: parents.iter().copied().collect(),
        author: sig.clone(),
        committer: sig,
        encoding: None,
        message: msg.into(),
        extra_headers: vec![],
    };
    repo.write_object(&c).unwrap().detach()
}

struct Sender {
    fx: Fx,
    /// main's commits, oldest first (a merge and a revert among them).
    history: Vec<ObjectId>,
}

fn sender() -> Sender {
    let fx = fixture();
    let repo = raw(&fx.root);
    let empty = ObjectId::empty_tree(gix::hash::Kind::Sha1);
    let big = noise(300 * 1024, 7);
    let t1 = tree_with(
        &repo,
        empty,
        &[
            ("a.txt", Some((EntryKind::Blob, b"a\n"))),
            ("dir/b.txt", Some((EntryKind::Blob, b"b\n"))),
            ("run.sh", Some((EntryKind::BlobExecutable, b"#!/bin/sh\n"))),
            ("link", Some((EntryKind::Link, b"a.txt"))),
            (
                ".gitmodules",
                Some((EntryKind::Blob, b"[submodule \"sub\"]\n\tpath = sub\n")),
            ),
            (".gitignore", Some((EntryKind::Blob, b"*.o\n"))),
            ("docs/deep/x/y.txt", Some((EntryKind::Blob, b"y\n"))),
            ("big.bin", Some((EntryKind::Blob, &big))),
        ],
    );
    // A submodule: a gitlink whose commit is not in this repository.
    let t1 = {
        let mut ed = repo.edit_tree(t1).unwrap();
        ed.upsert("sub", EntryKind::Commit, rand_id(9)).unwrap();
        ed.write().unwrap().detach()
    };
    let c1 = mkcommit(&repo, t1, &[], "c1\n");
    let t2 = tree_with(
        &repo,
        t1,
        &[
            ("dir/b.txt", Some((EntryKind::Blob, b"b2\n"))),
            ("run.sh", None),
            ("new.txt", Some((EntryKind::Blob, b"new\n"))),
        ],
    );
    let c2 = mkcommit(&repo, t2, &[c1], "c2\n");
    let rename: &[Edit<'_>] = &[
        ("docs/deep/x/y.txt", None),
        ("docs/z.txt", Some((EntryKind::Blob, b"y\n"))),
    ];
    let t3 = tree_with(&repo, t1, rename);
    let c3 = mkcommit(&repo, t3, &[c1], "side\n");
    let t4 = tree_with(&repo, t2, rename);
    let m = mkcommit(&repo, t4, &[c2, c3], "merge\n");
    // Back to c1's tree exactly, then a mode change.
    let c5 = mkcommit(&repo, t1, &[m], "revert\n");
    let t6 = tree_with(
        &repo,
        t1,
        &[("a.txt", Some((EntryKind::BlobExecutable, b"a\n")))],
    );
    let c6 = mkcommit(&repo, t6, &[c5], "mode\n");
    let branch = repo.head_name().unwrap().unwrap();
    repo.reference(branch, c6, PreviousValue::Any, "t").unwrap();
    Sender {
        fx,
        history: vec![c1, c2, c3, m, c5, c6],
    }
}

fn build(fx: &Fx, wants: &[ObjectId], haves: &[ObjectId]) -> (u32, Vec<u8>) {
    let r = op(&fx.root);
    let stop = AtomicBool::new(false);
    let b = r.build_pack(wants, haves, &stop).unwrap();
    let n = b.objects();
    let mut out = Vec::new();
    let written = b.write_to(&mut out, &stop).unwrap();
    assert_eq!(written as usize, out.len());
    assert_eq!(u32::from_be_bytes(out[8..12].try_into().unwrap()), n);
    (n, out)
}

fn lock(fx: &Fx) -> PathBuf {
    fx.base.join("daemon.lock")
}

fn fsck(fx: &Fx) {
    if git_available() {
        git(fx, &["fsck", "--strict", "--no-dangling"], &[]);
    }
}

fn commit_tree(fx: &Fx, c: ObjectId) -> ObjectId {
    raw(&fx.root)
        .find_commit(c)
        .unwrap()
        .tree_id()
        .unwrap()
        .detach()
}

// ---- round trips ----------------------------------------------------------

#[test]
fn round_trip_then_only_new_objects_with_haves() {
    let s = sender();
    let tip = *s.history.last().unwrap();
    let (n, pack) = build(&s.fx, &[tip], &[]);
    assert!(n > 10);

    let rx = receiver();
    let r = op(&rx.root);
    let q = ingest(&rx, &pack, tip, None, &lim()).unwrap();
    assert_eq!((q.tip(), q.wip(), q.objects()), (tip, None, n));
    assert_eq!(q.bytes() as usize, pack.len());
    let quarantine = q.quarantine_dir().to_owned();
    // Still only in quarantine.
    assert!(!raw(&rx.root).has_object(tip));
    let got = r.set_fetched_refs(&room(), &lock(&rx), q).unwrap();
    assert_eq!(
        got,
        FetchedRefs {
            host: Some(tip),
            host_wip: None
        }
    );
    assert!(!quarantine.exists());
    assert!(
        !rx.root.join(".git/coroh").exists(),
        "no ledger without a snapshot"
    );
    let packs: Vec<PathBuf> = std::fs::read_dir(rx.root.join(".git/objects/pack"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(packs.len(), 2, "a pack and its index, no .keep: {packs:?}");
    for p in &packs {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o444);
    }
    // Every commit and file arrived.
    for c in &s.history {
        assert!(raw(&rx.root).find_commit(*c).is_ok());
        assert_eq!(
            flatten(&rx.root, commit_tree(&rx, *c)),
            flatten(&s.fx.root, commit_tree(&s.fx, *c))
        );
    }
    // HEAD and branches were not touched.
    assert_eq!(
        all_refs(&rx.root).keys().cloned().collect::<Vec<_>>(),
        [refs::host(&room()).as_bstr().to_string()]
    );
    fsck(&rx);

    // A new commit on the sender; the second fetch names the first tip.
    let srepo = raw(&s.fx.root);
    let t7 = tree_with(
        &srepo,
        commit_tree(&s.fx, tip),
        &[("docs/z.txt", Some((EntryKind::Blob, b"z changed\n")))],
    );
    let c7 = mkcommit(&srepo, t7, &[tip], "c7\n");
    let (n2, pack2) = build(&s.fx, &[c7], &[tip]);
    let q2 = ingest(&rx, &pack2, c7, None, &lim()).unwrap();
    let ids: BTreeSet<ObjectId> = q2.object_ids().into_iter().collect();
    assert_eq!(ids.len() as u32, n2);
    let new_blob = oid(Kind::Blob, b"z changed\n");
    let docs_tree = srepo
        .find_tree(t7)
        .unwrap()
        .peel_to_entry_by_path("docs")
        .unwrap()
        .unwrap()
        .object_id();
    // gix also sends the boundary commit and its root tree (which the
    // receiver has); nothing else that the have already reaches.
    let allowed: BTreeSet<ObjectId> = [c7, t7, docs_tree, new_blob, tip, commit_tree(&s.fx, tip)]
        .into_iter()
        .collect();
    assert!(ids.is_subset(&allowed), "{ids:?}");
    assert!(ids.contains(&c7) && ids.contains(&new_blob));
    assert!(!ids.contains(&oid(Kind::Blob, &noise(300 * 1024, 7))));
    let got = r.set_fetched_refs(&room(), &lock(&rx), q2).unwrap();
    assert_eq!(got.host, Some(c7));
    fsck(&rx);
}

#[test]
fn haves_that_are_unknown_or_not_commits_are_ignored() {
    let s = sender();
    let tip = *s.history.last().unwrap();
    let (n, _) = build(&s.fx, &[tip], &[]);
    let blob = oid(Kind::Blob, b"a\n");
    let tree = commit_tree(&s.fx, tip);
    let (n2, pack) = build(&s.fx, &[tip], &[rand_id(1), blob, tree]);
    assert_eq!(n2, n);
    // Only the first 256 haves are looked at.
    let mut many = vec![rand_id(2); limits::HAVES];
    many.push(s.history[0]);
    assert_eq!(build(&s.fx, &[tip], &many).0, n);
    // The pack is still whole.
    let rx = receiver();
    let _ = ingest(&rx, &pack, tip, None, &lim()).unwrap();
    // A want that is not a commit is a caller error.
    let r = op(&s.fx.root);
    let err = r
        .build_pack(&[tree], &[], &AtomicBool::new(false))
        .unwrap_err();
    assert!(matches!(err, Error::NotACommit(id) if id == tree));
}

#[test]
fn snapshot_with_the_tip_sets_and_later_clears_host_wip() {
    let s = sender();
    let tip = *s.history.last().unwrap();
    let srepo = raw(&s.fx.root);
    let wt = tree_with(
        &srepo,
        commit_tree(&s.fx, tip),
        &[("wip.txt", Some((EntryKind::Blob, b"uncommitted\n")))],
    );
    let wip = mkcommit(&srepo, wt, &[tip], "coroh snapshot\n");
    let (_, pack) = build(&s.fx, &[tip, wip], &[]);

    let rx = receiver();
    let r = op(&rx.root);
    let q = ingest(&rx, &pack, tip, Some(wip), &lim()).unwrap();
    let got = r.set_fetched_refs(&room(), &lock(&rx), q).unwrap();
    assert_eq!(
        got,
        FetchedRefs {
            host: Some(tip),
            host_wip: Some(wip)
        }
    );
    let entry = r.ledger_entry(&room(), Role::Guest);
    let body = std::fs::read_to_string(&entry).unwrap();
    assert!(body.starts_with("role=guest\n"), "{body}");
    fsck(&rx);

    // Nothing new and no snapshot: an empty pack, and host-wip goes.
    let (n, empty) = build(&s.fx, &[tip], &[tip]);
    assert_eq!((n, empty.len()), (0, 32));
    let q = ingest(&rx, &empty, tip, None, &lim()).unwrap();
    assert_eq!(q.objects(), 0);
    let got = r.set_fetched_refs(&room(), &lock(&rx), q).unwrap();
    assert_eq!(
        got,
        FetchedRefs {
            host: Some(tip),
            host_wip: None
        }
    );
    assert!(!entry.exists());
    assert!(!rx.root.join(".git/coroh/incoming").exists());
}

#[test]
fn a_checked_pack_dropped_without_refs_leaves_nothing() {
    let (p, c) = one_file("100644", b"a.txt", b"a\n");
    let rx = receiver();
    let before = tree_state(&rx.root.join(".git"));
    let refs = all_refs(&rx.root);
    let q = ingest(&rx, &p.finish(), c, None, &lim()).unwrap();
    assert!(
        q.quarantine_dir()
            .join("objects/pack")
            .read_dir()
            .unwrap()
            .count()
            >= 2
    );
    drop(q);
    assert_nothing_changed(&rx, &before, &refs);
}

#[test]
fn a_pack_may_rely_on_objects_the_repository_has() {
    let rx = receiver();
    let repo = raw(&rx.root);
    let t = tree_with(
        &repo,
        ObjectId::empty_tree(gix::hash::Kind::Sha1),
        &[("a.txt", Some((EntryKind::Blob, b"local\n")))],
    );
    let base = mkcommit(&repo, t, &[], "base\n");
    let local_blob = oid(Kind::Blob, b"local\n");

    let mut p = RawPack::default();
    let tree = p.obj(
        Kind::Tree,
        &tree_bytes(&[("100644", b"a.txt", local_blob), ("40000", b"old", t)]),
    );
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[base]));
    let q = ingest(&rx, &p.finish(), c, None, &lim()).unwrap();
    let got = op(&rx.root)
        .set_fetched_refs(&room(), &lock(&rx), q)
        .unwrap();
    assert_eq!(got.host, Some(c));
}

// ---- hostile streams ------------------------------------------------------

#[test]
fn truncated_flipped_and_bad_trailer_are_corrupt() {
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", &noise(4000, 3));
    let good = p.finish();
    refused(
        &rx,
        &good[..good.len() - 10],
        c,
        None,
        &lim(),
        Rejection::Corrupt,
    );
    refused(
        &rx,
        &good[..good.len() / 2],
        c,
        None,
        &lim(),
        Rejection::Corrupt,
    );
    let mut flipped = good.clone();
    flipped[good.len() / 2] ^= 0x40;
    refused(&rx, &flipped, c, None, &lim(), Rejection::Corrupt);
    let mut trailer = good.clone();
    *trailer.last_mut().unwrap() ^= 1;
    refused(&rx, &trailer, c, None, &lim(), Rejection::Corrupt);
    // Fewer entries than the header claims.
    refused(
        &rx,
        &p.finish_claiming(4),
        c,
        None,
        &lim(),
        Rejection::Corrupt,
    );
    // And the good one goes through.
    let _ = ingest(&rx, &good, c, None, &lim()).unwrap();
}

#[test]
fn the_header_is_checked_before_gix_reads_on() {
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", b"a\n");
    let good = p.finish();
    refused(
        &rx,
        &p.finish_claiming(4_000_000_000),
        c,
        None,
        &lim(),
        Rejection::TooManyObjects { objects: 4_000_000_000 },
    );
    let tight = IngestLimits {
        max_objects: Some(2),
        ..lim()
    };
    refused(&rx, &good, c, None, &tight, Rejection::TooManyObjects { objects: 3 });
    let _ = ingest(&rx, &good, c, None, &off(&tight)).unwrap();
    // Without a warning the hard bound is left, for a count gix would make
    // room for as for one it would not.
    for claimed in [limits::PACK_OBJECTS_HARD + 1, u32::MAX] {
        refused(&rx, &p.finish_claiming(claimed), c, None, &off(&lim()), Rejection::TooManyObjects { objects: claimed });
    }
    refused(&rx, &p.finish_claiming(limits::PACK_OBJECTS_HARD), c, None, &off(&lim()), Rejection::Corrupt);
    let mut magic = good.clone();
    magic[3] = b'X';
    refused(&rx, &magic, c, None, &lim(), Rejection::BadHeader);
    let mut v3 = good.clone();
    v3[7] = 3;
    refused(&rx, &v3, c, None, &lim(), Rejection::BadHeader);
    refused(&rx, b"", c, None, &lim(), Rejection::Corrupt);
}

#[test]
fn bytes_after_the_trailer_are_refused() {
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", b"a\n");
    let mut pack = p.finish();
    pack.extend_from_slice(b"junk");
    refused(&rx, &pack, c, None, &lim(), Rejection::TrailingData);
    // Also after an empty pack.
    let mut empty = RawPack::default().finish();
    empty.push(0);
    refused(&rx, &empty, c, None, &lim(), Rejection::TrailingData);
}

#[test]
fn a_pack_over_the_byte_cap_is_refused() {
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", &noise(10_000, 5));
    let pack = p.finish();
    let cap = IngestLimits {
        max_bytes: Some(5_000),
        ..lim()
    };
    refused(&rx, &pack, c, None, &cap, Rejection::TooBig { bytes: pack.len() as u64 });
    let _ = ingest(&rx, &pack, c, None, &off(&cap)).unwrap();
    let exact = IngestLimits {
        max_bytes: Some(pack.len() as u64),
        ..lim()
    };
    let _ = ingest(&rx, &pack, c, None, &exact).unwrap();
}

#[test]
fn an_inflate_bomb_meets_the_allocation_cap() {
    let rx = receiver();
    let small = IngestLimits {
        alloc_limit_bytes: 1024 * 1024,
        ..lim()
    };
    // 2 MiB of zeros in a couple of kilobytes.
    let zeros = vec![0u8; 2 * 1024 * 1024];
    let mut p = RawPack::default();
    p.entry(BLOB, zeros.len(), &[], &zdeflate(&zeros));
    let pack = p.finish();
    assert!(pack.len() < 16 * 1024);
    refused(
        &rx,
        &pack,
        rand_id(1),
        None,
        &small,
        Rejection::ObjectTooLarge,
    );
    // A header that understates the size: gix inflates no further than it
    // says, and the stream does not end there.
    let mut p = RawPack::default();
    p.entry(BLOB, 100, &[], &zdeflate(&zeros));
    refused(
        &rx,
        &p.finish(),
        rand_id(1),
        None,
        &small,
        Rejection::Corrupt,
    );
}

#[test]
fn a_delta_result_over_the_allocation_cap_is_refused() {
    let rx = receiver();
    let small = IngestLimits {
        alloc_limit_bytes: 4 * 1024 * 1024,
        ..lim()
    };
    let base = vec![b'x'; 1024 * 1024];
    let mut p = RawPack::default();
    p.obj(Kind::Blob, &base);
    let b = p.last();
    // 8 MiB out of a few hundred bytes of copy instructions.
    let mut ops = Vec::new();
    for _ in 0..8 {
        ops.extend(copy(0, base.len()));
    }
    p.ofs_delta(b, &delta(base.len(), 8 * base.len(), &ops), zdeflate);
    refused(
        &rx,
        &p.finish(),
        rand_id(1),
        None,
        &small,
        Rejection::ObjectTooLarge,
    );
}

#[test]
fn a_delta_chain_bomb_is_stopped_by_the_wall_clock() {
    let rx = receiver();
    // Every delta re-creates a 4 MiB object from the one before it: 2000
    // of them are 8 GiB to inflate and hash, from about a hundred
    // kilobytes of pack.
    let size = 4 * 1024 * 1024;
    let mut p = RawPack::default();
    p.entry(BLOB, size, &[], &zdeflate(&vec![0u8; size]));
    let mut prev = p.last();
    for i in 0..2000u64 {
        let mut ops = copy(0, size - 8);
        ops.push(Op::Insert(i.to_le_bytes().to_vec()));
        prev = p.ofs_delta(prev, &delta(size, size, &ops), zdeflate);
    }
    let pack = p.finish();
    assert!(pack.len() < 1024 * 1024, "{}", pack.len());
    let budget = IngestLimits {
        wall_clock: Some(Duration::from_millis(1500)),
        ..lim()
    };
    let started = Instant::now();
    refused(&rx, &pack, rand_id(1), None, &budget, Rejection::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "stopped only after {:?}",
        started.elapsed()
    );
}

#[test]
fn a_delta_chain_deeper_than_gix_counts_is_refused() {
    // gix-pack keeps a chain's depth in a u16. A chain of 70,000 tiny
    // deltas overflows it: a panic in a debug build (caught and refused
    // here), a wrap in a release build (then the walk refuses the objects
    // nothing refers to). Either way nothing is left.
    let rx = receiver();
    let mut p = RawPack::default();
    p.obj(Kind::Blob, b"seed1234");
    let mut prev = p.last();
    for i in 0..70_000u64 {
        let d = delta(8, 8, &[Op::Insert(i.to_le_bytes().to_vec())]);
        prev = p.ofs_delta(prev, &d, zstored);
    }
    let (pack, c) = {
        let blob = oid(Kind::Blob, b"seed1234");
        let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
        let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        (p.finish(), c)
    };
    let git_dir = rx.root.join(".git");
    let before = tree_state(&git_dir);
    let refs = all_refs(&rx.root);
    let got = ingest(&rx, &pack, c, None, &lim());
    assert!(
        matches!(
            got,
            Err(IngestError::Refused(
                Rejection::Corrupt | Rejection::Unreferenced
            ))
        ),
        "{got:?}"
    );
    assert_nothing_changed(&rx, &before, &refs);
}

#[test]
fn a_missing_delta_base_is_refused() {
    let rx = receiver();
    let mut p = RawPack::default();
    p.ref_delta(rand_id(3), &delta(4, 4, &[Op::Copy(0, 4)]));
    refused(
        &rx,
        &p.finish(),
        rand_id(1),
        None,
        &lim(),
        Rejection::Corrupt,
    );
    // A base offset pointing before the pack.
    let mut p = RawPack::default();
    p.obj(Kind::Blob, b"base");
    p.offsets[0] = 0;
    p.ofs_delta(0, &delta(4, 4, &[Op::Copy(0, 4)]), zstored);
    refused(
        &rx,
        &p.finish(),
        rand_id(1),
        None,
        &lim(),
        Rejection::Corrupt,
    );
}

#[test]
fn an_ingest_over_the_wall_clock_is_refused() {
    struct Slow<'a>(&'a [u8]);
    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(50));
            let n = buf.len().min(16).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", &noise(2000, 1));
    let pack = p.finish();
    let budget = IngestLimits {
        wall_clock: Some(Duration::from_millis(300)),
        ..lim()
    };
    refused_from(
        &rx,
        &mut Slow(&pack),
        c,
        None,
        &budget,
        &AtomicBool::new(false),
        Rejection::TimedOut,
    );
    let repo = op(&rx.root);
    let _ = repo.ingest(&mut Slow(&pack), c, None, &off(&budget), &AtomicBool::new(false)).unwrap();
}

#[test]
fn free_disk_below_the_floor_or_the_bytes_received_is_refused() {
    fn none(_: &Path) -> std::io::Result<u64> {
        Ok(0)
    }
    thread_local!(static CALLS: Cell<u32> = const { Cell::new(0) });
    fn shrinking(_: &Path) -> std::io::Result<u64> {
        let n = CALLS.with(|c| {
            c.set(c.get() + 1);
            c.get()
        });
        Ok(if n == 1 { 1 << 30 } else { 1000 })
    }
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", &noise(4000, 2));
    let pack = p.finish();
    let empty = IngestLimits {
        free_disk: none,
        ..lim()
    };
    refused(&rx, &pack, c, None, &empty, Rejection::LowDisk);
    let shrinks = IngestLimits {
        free_disk: shrinking,
        disk_floor: 1,
        disk_check_every: 1024,
        ..lim()
    };
    refused(&rx, &pack, c, None, &shrinks, Rejection::LowDisk);
    // The real measure answers something for a real folder.
    assert!(crate::ingest::free_disk(&rx.root).unwrap() > 0);
}

#[test]
fn an_interrupt_mid_ingest_ends_it_and_leaves_nothing() {
    struct SetAfter<'a> {
        data: &'a [u8],
        given: usize,
        flag: &'a AtomicBool,
    }
    impl Read for SetAfter<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.given >= 100 {
                self.flag.store(true, Ordering::Relaxed);
            }
            let n = buf.len().min(50).min(self.data.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            self.given += n;
            Ok(n)
        }
    }
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", &noise(4000, 4));
    let pack = p.finish();
    let flag = AtomicBool::new(false);
    let mut reader = SetAfter {
        data: &pack,
        given: 0,
        flag: &flag,
    };
    refused_from(
        &rx,
        &mut reader,
        c,
        None,
        &lim(),
        &flag,
        Rejection::Interrupted,
    );
    // Set before it starts.
    refused_from(
        &rx,
        &mut &pack[..],
        c,
        None,
        &lim(),
        &flag,
        Rejection::Interrupted,
    );
}

#[test]
fn a_stream_that_breaks_is_not_called_corrupt() {
    struct Breaks<'a>(&'a [u8]);
    impl Read for Breaks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "idle"));
            }
            let n = buf.len().min(64).min(self.0.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }
    let rx = receiver();
    let (p, c) = one_file("100644", b"a.txt", &noise(4000, 6));
    let pack = p.finish();
    refused_from(
        &rx,
        &mut Breaks(&pack[..pack.len() / 2]),
        c,
        None,
        &lim(),
        &AtomicBool::new(false),
        Rejection::StreamFailed,
    );
    // A whole pack whose stream then fails instead of ending.
    refused_from(
        &rx,
        &mut Breaks(&pack),
        c,
        None,
        &lim(),
        &AtomicBool::new(false),
        Rejection::StreamFailed,
    );
    // Unmeasurable free disk mid-stream counts as full.
    fn fails(_: &Path) -> std::io::Result<u64> {
        thread_local!(static FIRST: Cell<bool> = const { Cell::new(true) });
        if FIRST.with(|f| f.replace(false)) {
            Ok(1 << 40)
        } else {
            Err(std::io::Error::other("statvfs"))
        }
    }
    let unmeasurable = IngestLimits {
        free_disk: fails,
        disk_check_every: 1024,
        ..lim()
    };
    refused_from(&rx, &mut &pack[..], c, None, &unmeasurable, &AtomicBool::new(false), Rejection::LowDisk);
}

#[test]
fn an_interrupt_mid_build_ends_it_and_writes_nothing() {
    struct SetOnWrite<'a> {
        out: Vec<u8>,
        flag: &'a AtomicBool,
    }
    impl Write for SetOnWrite<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.flag.store(true, Ordering::Relaxed);
            self.out.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let s = sender();
    let tip = *s.history.last().unwrap();
    let before = tree_state(&s.fx.root.join(".git"));
    let r = op(&s.fx.root);
    let flag = AtomicBool::new(false);
    let b = r.build_pack(&[tip], &[], &flag).unwrap();
    let mut w = SetOnWrite {
        out: Vec::new(),
        flag: &flag,
    };
    assert!(matches!(b.write_to(&mut w, &flag), Err(Error::Interrupted)));
    // Set before counting.
    assert!(matches!(
        r.build_pack(&[tip], &[], &flag),
        Err(Error::Interrupted)
    ));
    assert!(tree_state(&s.fx.root.join(".git")) == before);
}

// ---- hostile objects --------------------------------------------------------

#[test]
fn missing_objects_are_refused() {
    let rx = receiver();
    // A tree naming a blob nobody has.
    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", rand_id(4))]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::Missing);
    // A commit naming a tree nobody has.
    let mut p = RawPack::default();
    let c = p.obj(Kind::Commit, &commit_bytes(rand_id(5), &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::Missing);
    // A parent nobody has.
    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &[]);
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[rand_id(6)]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::Missing);
    // A subtree nobody has.
    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"d", rand_id(7))]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::Missing);
}

#[test]
fn the_tip_must_be_a_commit_in_reach() {
    let rx = receiver();
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"not a commit");
    refused(
        &rx,
        &p.finish(),
        blob,
        None,
        &lim(),
        Rejection::TipNotCommit,
    );
    let (p, _) = one_file("100644", b"a", b"a");
    refused(
        &rx,
        &p.finish(),
        rand_id(8),
        None,
        &lim(),
        Rejection::TipMissing,
    );
    // A "commit" that does not decode.
    let mut p = RawPack::default();
    let c = p.obj(Kind::Commit, b"this is not a commit\n");
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::BadCommit);
}

#[test]
fn the_snapshot_must_sit_on_the_tip_alone() {
    let rx = receiver();
    let build = |parents: &dyn Fn(ObjectId, ObjectId) -> Vec<ObjectId>| {
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"a");
        let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
        let tip = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        let other = p.obj(Kind::Commit, &commit_bytes(tree, &[tip]));
        let wip = p.obj(Kind::Commit, &commit_bytes(tree, &parents(tip, other)));
        (p.finish(), tip, other, wip)
    };
    let (pack, tip, _, wip) = build(&|tip, other| vec![tip, other]);
    refused(&rx, &pack, tip, Some(wip), &lim(), Rejection::BadWip);
    let (pack, tip, _, wip) = build(&|_, other| vec![other]);
    refused(&rx, &pack, tip, Some(wip), &lim(), Rejection::BadWip);
    let (pack, tip, _, _) = build(&|tip, _| vec![tip]);
    refused(&rx, &pack, tip, Some(rand_id(1)), &lim(), Rejection::BadWip);
    let blob = oid(Kind::Blob, b"a");
    refused(&rx, &pack, tip, Some(blob), &lim(), Rejection::BadWip);
}

#[test]
fn objects_of_the_wrong_kind_are_refused() {
    let rx = receiver();
    // A blob entry that names a tree.
    let mut p = RawPack::default();
    let inner = p.obj(Kind::Tree, &[]);
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", inner)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::WrongKind);
    // A parent that is a blob.
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[blob]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::WrongKind);
    // A commit whose tree is a blob.
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let c = p.obj(Kind::Commit, &commit_bytes(blob, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::WrongKind);
}

#[test]
fn objects_nothing_refers_to_are_refused() {
    let rx = receiver();
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"a");
    p.obj(Kind::Blob, b"stowaway");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::Unreferenced);
}

#[test]
fn dot_git_and_look_alikes_and_bad_names_are_refused() {
    let rx = receiver();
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
        ".gi\u{200d}t",
        "..",
        ".",
        "",
        "a/b",
        "/",
    ] {
        for mode in ["100644", "40000"] {
            let mut p = RawPack::default();
            let blob = p.obj(Kind::Blob, b"x");
            let empty = p.obj(Kind::Tree, &[]);
            let child = if mode == "40000" { empty } else { blob };
            let tree = p.obj(Kind::Tree, &tree_bytes(&[(mode, name.as_bytes(), child)]));
            let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
            // The unused one would be unreferenced; the name is refused first.
            refused(&rx, &p.finish(), c, None, &lim(), Rejection::BadName);
        }
    }
    // Deeper down too.
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"[core]\n");
    let inner = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"config", blob)]));
    let mid = p.obj(Kind::Tree, &tree_bytes(&[("40000", b".git", inner)]));
    let top = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"sub", mid)]));
    let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::BadName);
}

#[test]
fn a_name_longer_than_any_file_system_takes_is_refused() {
    let rx = receiver();
    for mode in ["100644", "40000"] {
        // At the bound: accepted.
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"x");
        let empty = p.obj(Kind::Tree, &[]);
        let child = if mode == "40000" { empty } else { blob };
        let name = vec![b'n'; limits::NAME_BYTES];
        let tree = p.obj(Kind::Tree, &tree_bytes(&[(mode, &name, child)]));
        let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        // The unused one is unreferenced; the name is what this checks.
        match ingest(&rx, &p.finish(), c, None, &lim()) {
            Err(IngestError::Refused(Rejection::Unreferenced)) => {}
            other => panic!("a name at the bound: {:?}", other.map(|q| q.objects())),
        }
        // One byte past it, deeper down: refused as a bad name.
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"x");
        let empty = p.obj(Kind::Tree, &[]);
        let child = if mode == "40000" { empty } else { blob };
        let name = vec![b'n'; limits::NAME_BYTES + 1];
        let inner = p.obj(Kind::Tree, &tree_bytes(&[(mode, &name, child)]));
        let top = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"sub", inner)]));
        let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
        refused(&rx, &p.finish(), c, None, &lim(), Rejection::BadName);
    }
}

#[test]
fn duplicate_unsorted_and_bad_mode_entries_are_refused() {
    let rx = receiver();
    let one = |entries: &[(&str, &[u8])], want: Rejection| {
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"x");
        let empty = p.obj(Kind::Tree, &[]);
        let rows: Vec<(&str, &[u8], ObjectId)> = entries
            .iter()
            .map(|(m, n)| (*m, *n, if *m == "40000" { empty } else { blob }))
            .collect();
        let tree = p.obj(Kind::Tree, &tree_bytes(&rows));
        // Keep both helper objects referenced.
        let top = p.obj(
            Kind::Tree,
            &tree_bytes(&[
                ("100644", b"b", blob),
                ("40000", b"e", empty),
                ("40000", b"t", tree),
            ]),
        );
        let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
        refused(&rx, &p.finish(), c, None, &lim(), want);
    };
    one(&[("100644", b"a"), ("100644", b"a")], Rejection::Duplicate);
    one(
        &[("100644", b"a"), ("100644", b"a.b"), ("40000", b"a")],
        Rejection::Duplicate,
    );
    one(&[("100644", b"b"), ("100644", b"a")], Rejection::BadTree);
    one(&[("40000", b"a"), ("100644", b"a.b")], Rejection::BadTree);
    one(&[("100664", b"a")], Rejection::BadMode);
    one(&[("040000", b"a")], Rejection::BadMode);
    // A tree whose last entry is cut short.
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let mut bytes = tree_bytes(&[("100644", b"a", blob)]);
    bytes.truncate(bytes.len() - 3);
    let tree = p.obj(Kind::Tree, &bytes);
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::BadTree);
}

#[test]
fn special_dot_files_must_be_regular_blobs() {
    let rx = receiver();
    for name in [
        ".gitmodules",
        ".gitattributes",
        ".gitignore",
        ".mailmap",
        ".GITMODULES",
        ".gitmodules ",
        "gitmod~1",
        "GITATT~1",
        "\u{200c}.gitignore",
        ".mailmap.",
    ] {
        for mode in ["120000", "40000", "160000"] {
            let mut p = RawPack::default();
            let blob = p.obj(Kind::Blob, b"target");
            let empty = p.obj(Kind::Tree, &[]);
            let mut rows = vec![("100644", &b"0"[..], blob), ("40000", &b"1"[..], empty)];
            let child = match mode {
                "40000" => empty,
                "120000" => blob,
                _ => rand_id(1),
            };
            rows.push((mode, name.as_bytes(), child));
            // In git's order, so only the rule under test can refuse it.
            rows.sort_by_key(|(m, n, _)| {
                let mut k = n.to_vec();
                if *m == "40000" {
                    k.push(b'/');
                }
                k
            });
            let tree = p.obj(Kind::Tree, &tree_bytes(&rows));
            let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
            refused(&rx, &p.finish(), c, None, &lim(), Rejection::SpecialFile);
        }
    }
    // As regular files they are fine (and executable is still regular).
    for mode in ["100644", "100755"] {
        let (p, c) = one_file(mode, b".gitattributes", b"* -text\n");
        let _ = ingest(&rx, &p.finish(), c, None, &lim()).unwrap();
    }
}

#[test]
fn an_oversize_gitmodules_is_refused() {
    let rx = receiver();
    let big = vec![b'#'; limits::GITMODULES_BYTES as usize + 1];
    let (p, c) = one_file("100644", b".gitmodules", &big);
    refused(
        &rx,
        &p.finish(),
        c,
        None,
        &lim(),
        Rejection::GitmodulesTooLarge,
    );
    // A look-alike name counts too.
    let (p, c) = one_file("100644", b".GITMODULES", &big);
    refused(
        &rx,
        &p.finish(),
        c,
        None,
        &lim(),
        Rejection::GitmodulesTooLarge,
    );
    let ok = vec![b'#'; limits::GITMODULES_BYTES as usize];
    let (p, c) = one_file("100644", b".gitmodules", &ok);
    let _ = ingest(&rx, &p.finish(), c, None, &lim()).unwrap();
}

/// A chain of `depth` trees, each holding the next as `d`, the last a file.
fn deep(depth: usize) -> (RawPack, ObjectId) {
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"bottom");
    let mut t = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"f", blob)]));
    for _ in 1..depth {
        t = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"d", t)]));
    }
    let c = p.obj(Kind::Commit, &commit_bytes(t, &[]));
    (p, c)
}

#[test]
fn trees_too_deep_are_refused() {
    let rx = receiver();
    let (p, c) = deep(3000);
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::TooDeep);
    let (p, c) = deep(limits::TREE_DEPTH);
    let _ = ingest(&rx, &p.finish(), c, None, &lim()).unwrap();
    let (p, c) = deep(limits::TREE_DEPTH + 1);
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::TooDeep);

    // A deep tree reached first through a short path still counts in full
    // where it hangs deeper.
    let small = IngestLimits {
        tree_depth: 10,
        ..lim()
    };
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"bottom");
    let mut shared = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"f", blob)]));
    for _ in 1..5 {
        shared = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"d", shared)]));
    }
    // `shared` is 5 high. Hang it under a 6-deep chain and at the top.
    let mut chain = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"s", shared)]));
    for _ in 1..6 {
        chain = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"c", chain)]));
    }
    let top = p.obj(
        Kind::Tree,
        &tree_bytes(&[("40000", b"a", shared), ("40000", b"b", chain)]),
    );
    let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
    refused(&rx, &p.finish(), c, None, &small, Rejection::TooDeep);
}

#[test]
fn trees_over_the_entry_bounds_are_refused() {
    let rx = receiver();
    let names: Vec<String> = (0..11).map(|i| format!("f{i:02}")).collect();
    let wide = |n: usize| {
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"x");
        let rows: Vec<(&str, &[u8], ObjectId)> = names[..n]
            .iter()
            .map(|s| ("100644", s.as_bytes(), blob))
            .collect();
        let tree = p.obj(Kind::Tree, &tree_bytes(&rows));
        let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        (p.finish(), c)
    };
    let ten = IngestLimits {
        entries_per_tree: 10,
        ..lim()
    };
    let (pack, c) = wide(11);
    refused(&rx, &pack, c, None, &ten, Rejection::TreeTooLarge);
    let (pack, c) = wide(10);
    let _ = ingest(&rx, &pack, c, None, &ten).unwrap();

    // Three trees of ten under one of three: thirty-three entries in all.
    let budget = IngestLimits {
        tree_entries: 25,
        ..lim()
    };
    let mut p = RawPack::default();
    let mut subs = Vec::new();
    for t in 0..3u8 {
        let blob = p.obj(Kind::Blob, &[t]);
        let rows: Vec<(&str, &[u8], ObjectId)> = names[..10]
            .iter()
            .map(|s| ("100644", s.as_bytes(), blob))
            .collect();
        subs.push(p.obj(Kind::Tree, &tree_bytes(&rows)));
    }
    let top = p.obj(
        Kind::Tree,
        &tree_bytes(&[
            ("40000", b"a", subs[0]),
            ("40000", b"b", subs[1]),
            ("40000", b"c", subs[2]),
        ]),
    );
    let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
    refused(&rx, &p.finish(), c, None, &budget, Rejection::WalkTooLarge);
}

#[test]
fn parent_links_count_against_the_walk_budget() {
    let rx = receiver();
    // One root commit named thirty times as a parent: harmless to git, but
    // every parent line is work the walk must bound.
    let fan = |n: usize| {
        let mut p = RawPack::default();
        let tree = p.obj(Kind::Tree, &[]);
        let root = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        let c = p.obj(Kind::Commit, &commit_bytes(tree, &vec![root; n]));
        (p.finish(), c)
    };
    let budget = IngestLimits {
        tree_entries: 25,
        ..lim()
    };
    let (pack, c) = fan(30);
    refused(&rx, &pack, c, None, &budget, Rejection::WalkTooLarge);
    let (pack, c) = fan(20);
    let _ = ingest(&rx, &pack, c, None, &budget).unwrap();

    // A snapshot with a flood of parent lines is refused before they are
    // decoded.
    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &[]);
    let tip = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    let wip = p.obj(Kind::Commit, &commit_bytes(tree, &vec![tip; 1000]));
    refused(&rx, &p.finish(), tip, Some(wip), &budget, Rejection::BadWip);
}

#[test]
fn a_parent_nobody_has_is_refused_before_the_walk_goes_on() {
    // The hostile shape: each commit names a parent nobody has before the
    // real one, so a walk that only checks a parent when it pops it goes
    // down the whole chain first, holding every bogus parent. Here the
    // bottom of the chain has a bad name, so the reason shows which came
    // first: the bogus parent must.
    let rx = receiver();
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let bad = p.obj(Kind::Tree, &tree_bytes(&[("100644", b".git", blob)]));
    let mut c = p.obj(Kind::Commit, &commit_bytes(bad, &[]));
    let good = p.obj(Kind::Tree, &[]);
    for i in 0..3u8 {
        c = p.obj(Kind::Commit, &commit_bytes(good, &[rand_id(0x70 + i), c]));
    }
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::Missing);
}

#[test]
fn a_rejected_pack_in_a_repository_with_history_moves_nothing() {
    // The checks above run against an empty repository; here the receiver
    // has history, refs, a ledger and an index, and a hostile pack builds
    // on its real commit.
    let rx = receiver();
    crate::tests::write(&rx.root, "a.txt", "a\n");
    let base = crate::tests::commit(&rx.root, &["a.txt"]);
    let r = op(&rx.root);
    r.set_wip(&room(), &lock(&rx), base).unwrap();
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b".git", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[base]));
    refused(&rx, &p.finish(), c, None, &lim(), Rejection::BadName);
    assert!(r.ledger_entry(&room(), Role::Host).exists());
}

#[test]
fn replace_refs_do_not_change_what_is_sent() {
    let s = sender();
    let tip = *s.history.last().unwrap();
    let c1 = s.history[0];
    let srepo = raw(&s.fx.root);
    let other = tree_with(
        &srepo,
        ObjectId::empty_tree(gix::hash::Kind::Sha1),
        &[("planted.txt", Some((EntryKind::Blob, b"planted\n")))],
    );
    let replacement = mkcommit(&srepo, other, &[], "replacement\n");
    srepo
        .reference(
            format!("refs/replace/{c1}").as_str(),
            replacement,
            PreviousValue::MustNotExist,
            "t",
        )
        .unwrap();
    let (_, pack) = build(&s.fx, &[tip], &[]);
    let rx = receiver();
    let q = ingest(&rx, &pack, tip, None, &lim()).unwrap();
    let ids = q.object_ids();
    assert!(ids.contains(&c1));
    assert!(!ids.contains(&replacement) && !ids.contains(&other));
    assert!(!ids.contains(&oid(Kind::Blob, b"planted\n")));
    let got = op(&rx.root)
        .set_fetched_refs(&room(), &lock(&rx), q)
        .unwrap();
    assert_eq!(got.host, Some(tip));
    fsck(&rx);
}

#[test]
fn history_made_shallow_or_partial_after_open_is_refused() {
    let s = sender();
    let tip = *s.history.last().unwrap();
    let r = op(&s.fx.root);
    let flag = AtomicBool::new(false);
    let (p, c) = one_file("100644", b"a.txt", b"a\n");
    let pack = p.finish();

    let shallow = s.fx.root.join(".git/shallow");
    std::fs::write(&shallow, format!("{}\n", s.history[0])).unwrap();
    let promisor_dir = s.fx.root.join(".git/objects/pack");
    let promisor = promisor_dir.join("pack-0000.promisor");
    for (setup, want) in [
        (None, Unavailable::Shallow),
        (Some(&promisor), Unavailable::Partial),
    ] {
        if let Some(file) = setup {
            std::fs::remove_file(&shallow).unwrap();
            std::fs::create_dir_all(&promisor_dir).unwrap();
            std::fs::write(file, "").unwrap();
        }
        assert!(
            matches!(r.build_pack(&[tip], &[], &flag), Err(Error::Unavailable(u)) if u == want),
            "{want:?}"
        );
        let before = tree_state(&s.fx.root.join(".git"));
        let refs = all_refs(&s.fx.root);
        let got = r.ingest(&mut &pack[..], c, None, &lim(), &flag);
        assert!(
            matches!(got, Err(IngestError::Local(Error::Unavailable(u))) if u == want),
            "{got:?}"
        );
        assert_nothing_changed(&s.fx, &before, &refs);
    }
    std::fs::remove_file(&promisor).unwrap();
    assert!(r.build_pack(&[tip], &[], &flag).is_ok());
}

/// `git pack-objects --revs --stdout` in `fx`, fed `revs`.
fn git_pack(fx: &Fx, revs: &str) -> Vec<u8> {
    use std::process::{Command, Stdio};
    let home = fx.base.join("git-home");
    std::fs::create_dir_all(&home).unwrap();
    let mut child = Command::new("git")
        .current_dir(&fx.root)
        .args(["pack-objects", "--revs", "--stdout", "-q"])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(revs.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    out.stdout
}

#[test]
fn packs_made_by_git_are_accepted_and_ours_pass_git_index_pack() {
    if !git_available() {
        return;
    }
    let s = sender();
    let tip = *s.history.last().unwrap();
    let rx = receiver();
    let r = op(&rx.root);

    // Ours, checked by git on its own.
    let (_, ours) = build(&s.fx, &[tip], &[]);
    let file = rx.base.join("ours.pack");
    std::fs::write(&file, &ours).unwrap();
    git(
        &rx,
        &["index-pack", "--strict", file.to_str().unwrap()],
        &[],
    );

    // git's, whole and then on top of what the receiver has.
    let full = git_pack(&s.fx, &format!("{tip}\n"));
    let q = ingest(&rx, &full, tip, None, &lim()).unwrap();
    r.set_fetched_refs(&room(), &lock(&rx), q).unwrap();
    let srepo = raw(&s.fx.root);
    let t7 = tree_with(
        &srepo,
        commit_tree(&s.fx, tip),
        &[("dir/b.txt", Some((EntryKind::Blob, b"b7\n")))],
    );
    let c7 = mkcommit(&srepo, t7, &[tip], "c7\n");
    let thin_free = git_pack(&s.fx, &format!("{c7}\n^{tip}\n"));
    let q = ingest(&rx, &thin_free, c7, None, &lim()).unwrap();
    assert!(q.objects() <= 4, "{}", q.objects());
    assert_eq!(
        r.set_fetched_refs(&room(), &lock(&rx), q).unwrap().host,
        Some(c7)
    );
    fsck(&rx);
}

/// The list other crates send over the wire: each refused for its reason
/// with the default bounds, leaving nothing.
#[test]
fn the_shared_hostile_packs_are_each_refused() {
    let rx = receiver();
    let packs = crate::testing::hostile_packs();
    assert!(packs.len() > 40, "{}", packs.len());
    for h in packs {
        let before = tree_state(&rx.root.join(".git"));
        let refs = all_refs(&rx.root);
        let repo = op(&rx.root);
        match repo.ingest(&mut &h.pack[..], h.tip, h.wip, &lim(), &AtomicBool::new(false)) {
            Err(IngestError::Refused(r)) => assert_eq!(r, h.want, "{}", h.name),
            Err(e) => panic!("{}: {e}", h.name),
            Ok(_) => panic!("{}: accepted", h.name),
        }
        assert_nothing_changed(&rx, &before, &refs);
    }
}
