//! Packs written byte by byte, for tests: this crate's own, and (with the
//! `testing` feature) other crates' over-the-wire tests, which send every
//! hostile pack of [`hostile_packs`] to a real receiver. Not for
//! production use.

use std::io::Write;

pub use gix::object::Kind;

use crate::{ObjectId, Rejection, limits};

// ---- raw objects and packs ----------------------------------------------

pub fn oid(kind: Kind, data: &[u8]) -> ObjectId {
    gix::objs::compute_hash(gix::hash::Kind::Sha1, kind, data).unwrap()
}

pub fn rand_id(seed: u8) -> ObjectId {
    ObjectId::try_from(&[seed; 20][..]).unwrap()
}

/// Deterministic incompressible bytes.
pub fn noise(len: usize, mut seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        out.extend_from_slice(&seed.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// A zlib stream of stored (uncompressed) blocks: quick to make in bulk.
pub fn zstored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(c) = chunks.next() {
        out.push(u8::from(chunks.peek().is_none()));
        let len = c.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// A really compressed zlib stream.
pub fn zdeflate(data: &[u8]) -> Vec<u8> {
    let mut w = gix::zlib::stream::deflate::Write::new(Vec::new(), gix::zlib::Compression::BEST);
    w.write_all(data).unwrap();
    w.flush().unwrap();
    w.into_inner()
}

pub fn varint(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let b = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

pub enum Op {
    Copy(usize, usize),
    Insert(Vec<u8>),
}

pub fn delta(base_size: usize, result_size: usize, ops: &[Op]) -> Vec<u8> {
    let mut out = Vec::new();
    varint(base_size, &mut out);
    varint(result_size, &mut out);
    for op in ops {
        match op {
            Op::Copy(off, len) => {
                let mut code = 0x80u8;
                let mut args = Vec::new();
                for i in 0..4 {
                    let b = ((off >> (8 * i)) & 0xff) as u8;
                    if b != 0 {
                        code |= 1 << i;
                        args.push(b);
                    }
                }
                if *len != 0x10000 {
                    for i in 0..3 {
                        let b = ((len >> (8 * i)) & 0xff) as u8;
                        if b != 0 {
                            code |= 0x10 << i;
                            args.push(b);
                        }
                    }
                }
                out.push(code);
                out.extend(args);
            }
            Op::Insert(bytes) => {
                for c in bytes.chunks(127) {
                    out.push(c.len() as u8);
                    out.extend_from_slice(c);
                }
            }
        }
    }
    out
}

/// Copy `len` bytes from `off` of the base, in 64 KiB pieces.
pub fn copy(off: usize, len: usize) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut done = 0;
    while done < len {
        let n = (len - done).min(0x10000);
        ops.push(Op::Copy(off + done, n));
        done += n;
    }
    ops
}

pub const COMMIT: u8 = 1;
pub const TREE: u8 = 2;
pub const BLOB: u8 = 3;
pub const OFS_DELTA: u8 = 6;
pub const REF_DELTA: u8 = 7;

pub fn type_of(kind: Kind) -> u8 {
    match kind {
        Kind::Commit => COMMIT,
        Kind::Tree => TREE,
        Kind::Blob => BLOB,
        Kind::Tag => 4,
    }
}

/// A pack written by hand.
#[derive(Default)]
pub struct RawPack {
    pub body: Vec<u8>,
    pub offsets: Vec<usize>,
}

impl RawPack {
    pub fn entry(&mut self, ty: u8, size: usize, prefix: &[u8], zdata: &[u8]) -> usize {
        self.offsets.push(12 + self.body.len());
        let mut c = (ty << 4) | (size & 0x0f) as u8;
        let mut s = size >> 4;
        while s != 0 {
            self.body.push(c | 0x80);
            c = (s & 0x7f) as u8;
            s >>= 7;
        }
        self.body.push(c);
        self.body.extend_from_slice(prefix);
        self.body.extend_from_slice(zdata);
        self.offsets.len() - 1
    }

    pub fn obj(&mut self, kind: Kind, data: &[u8]) -> ObjectId {
        self.entry(type_of(kind), data.len(), &[], &zstored(data));
        oid(kind, data)
    }

    pub fn last(&self) -> usize {
        self.offsets.len() - 1
    }

    pub fn ofs_delta(&mut self, base: usize, delta: &[u8], z: fn(&[u8]) -> Vec<u8>) -> usize {
        let here = 12 + self.body.len();
        let mut n = here - self.offsets[base];
        let mut enc = vec![(n & 0x7f) as u8];
        n >>= 7;
        while n != 0 {
            n -= 1;
            enc.push(0x80 | (n & 0x7f) as u8);
            n >>= 7;
        }
        enc.reverse();
        self.entry(OFS_DELTA, delta.len(), &enc, &z(delta))
    }

    pub fn ref_delta(&mut self, base: ObjectId, delta: &[u8]) -> usize {
        self.entry(REF_DELTA, delta.len(), base.as_bytes(), &zstored(delta))
    }

    pub fn finish_claiming(&self, count: u32) -> Vec<u8> {
        let mut out = b"PACK".to_vec();
        out.extend_from_slice(&2u32.to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&self.body);
        let mut h = gix::hash::hasher(gix::hash::Kind::Sha1);
        h.update(&out);
        out.extend_from_slice(h.try_finalize().unwrap().as_bytes());
        out
    }

    pub fn finish(&self) -> Vec<u8> {
        self.finish_claiming(self.offsets.len() as u32)
    }
}

/// Raw tree bytes, entries as given (mode, name, id).
pub fn tree_bytes(entries: &[(&str, &[u8], ObjectId)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (mode, name, id) in entries {
        out.extend_from_slice(mode.as_bytes());
        out.push(b' ');
        out.extend_from_slice(name);
        out.push(0);
        out.extend_from_slice(id.as_bytes());
    }
    out
}

pub fn commit_bytes(tree: ObjectId, parents: &[ObjectId]) -> Vec<u8> {
    let mut s = format!("tree {tree}\n");
    for p in parents {
        s.push_str(&format!("parent {p}\n"));
    }
    s.push_str("author t <t@example.invalid> 1700000000 +0000\n");
    s.push_str("committer t <t@example.invalid> 1700000000 +0000\n\nm\n");
    s.into_bytes()
}

/// A pack holding one commit with one file under `name`, added in `mode`.
pub fn one_file(mode: &str, name: &[u8], content: &[u8]) -> (RawPack, ObjectId) {
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, content);
    let tree = p.obj(Kind::Tree, &tree_bytes(&[(mode, name, blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    (p, c)
}

/// A commit with the message `msg` (a subject line, say).
pub fn commit_with(tree: ObjectId, parents: &[ObjectId], msg: &str) -> Vec<u8> {
    let mut s = format!("tree {tree}\n");
    for p in parents {
        s.push_str(&format!("parent {p}\n"));
    }
    s.push_str("author t <t@example.invalid> 1700000000 +0000\n");
    s.push_str("committer t <t@example.invalid> 1700000000 +0000\n\n");
    s.push_str(msg);
    s.into_bytes()
}

// ---- a whole tree from rows ---------------------------------------------

#[derive(Default)]
struct Dir {
    files: std::collections::BTreeMap<Vec<u8>, (String, Vec<u8>)>,
    dirs: std::collections::BTreeMap<Vec<u8>, Dir>,
}

/// Each object once: a pack carrying one twice is refused.
fn put(p: &mut RawPack, seen: &mut std::collections::HashSet<ObjectId>, kind: Kind, data: &[u8]) -> ObjectId {
    let id = oid(kind, data);
    if seen.insert(id) {
        p.obj(kind, data);
    }
    id
}

fn write_dir(p: &mut RawPack, seen: &mut std::collections::HashSet<ObjectId>, d: &Dir) -> ObjectId {
    // Git's order: a folder sorts as its name followed by `/`.
    let mut rows: Vec<(Vec<u8>, String, Vec<u8>, ObjectId)> = Vec::new();
    for (name, (mode, content)) in &d.files {
        let id = if mode == "160000" {
            rand_id(0x42)
        } else {
            put(p, seen, Kind::Blob, content)
        };
        rows.push((name.clone(), mode.clone(), name.clone(), id));
    }
    for (name, sub) in &d.dirs {
        let id = write_dir(p, seen, sub);
        let mut key = name.clone();
        key.push(b'/');
        rows.push((key, "40000".into(), name.clone(), id));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let entries: Vec<(&str, &[u8], ObjectId)> = rows.iter().map(|(_, m, n, id)| (m.as_str(), n.as_slice(), *id)).collect();
    put(p, seen, Kind::Tree, &tree_bytes(&entries))
}

/// A pack of one root commit whose tree holds `rows` (mode, `/`-separated
/// path, content; a gitlink's (`160000`) content is ignored and it points
/// at a commit the pack does not carry), each object once, trees in git's
/// order. Names are taken as given: for packs a receiver must check.
pub fn tree_pack(rows: &[(&str, &[u8], &[u8])]) -> (Vec<u8>, ObjectId) {
    let mut root = Dir::default();
    for (mode, path, content) in rows {
        let parts: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
        let mut d = &mut root;
        for part in &parts[..parts.len() - 1] {
            d = d.dirs.entry(part.to_vec()).or_default();
        }
        d.files
            .insert(parts[parts.len() - 1].to_vec(), (mode.to_string(), content.to_vec()));
    }
    let mut p = RawPack::default();
    let tree = write_dir(&mut p, &mut Default::default(), &root);
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    (p.finish(), c)
}

/// A pack a receiver must refuse, the tip (and snapshot) it is sent with,
/// and the reason it must give.
pub struct HostilePack {
    pub name: &'static str,
    pub pack: Vec<u8>,
    pub tip: ObjectId,
    pub wip: Option<ObjectId>,
    pub want: Rejection,
}

/// A chain of `depth` trees, each holding the next as `d`, the last a file.
pub fn deep(depth: usize) -> (RawPack, ObjectId) {
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"bottom");
    let mut t = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"f", blob)]));
    for _ in 1..depth {
        t = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"d", t)]));
    }
    let c = p.obj(Kind::Commit, &commit_bytes(t, &[]));
    (p, c)
}

/// The hostile packs of this crate's tests that the default
/// [`IngestLimits`](crate::IngestLimits) refuse (those needing a smaller
/// bound to be quick are left out), each refused in an empty repository
/// or any other.
pub fn hostile_packs() -> Vec<HostilePack> {
    let mut out = Vec::new();
    let mut add = |name, pack, tip, wip, want| out.push(HostilePack { name, pack, tip, wip, want });

    let (p, c) = one_file("100644", b"a.txt", &noise(4000, 3));
    let good = p.finish();
    add("truncated", good[..good.len() - 10].to_vec(), c, None, Rejection::Corrupt);
    add("half", good[..good.len() / 2].to_vec(), c, None, Rejection::Corrupt);
    let mut flipped = good.clone();
    flipped[good.len() / 2] ^= 0x40;
    add("a flipped byte", flipped, c, None, Rejection::Corrupt);
    let mut trailer = good.clone();
    *trailer.last_mut().unwrap() ^= 1;
    add("a bad trailer", trailer, c, None, Rejection::Corrupt);
    add("fewer entries than claimed", p.finish_claiming(4), c, None, Rejection::Corrupt);
    add("too many objects claimed", p.finish_claiming(4_000_000_000), c, None, Rejection::TooManyObjects { objects: 4_000_000_000 });
    let mut magic = good.clone();
    magic[3] = b'X';
    add("bad magic", magic, c, None, Rejection::BadHeader);
    let mut v3 = good.clone();
    v3[7] = 3;
    add("version 3", v3, c, None, Rejection::BadHeader);
    add("empty", Vec::new(), c, None, Rejection::Corrupt);
    let mut junk = good.clone();
    junk.extend_from_slice(b"junk");
    add("bytes after the trailer", junk, c, None, Rejection::TrailingData);

    // A blob header that understates its size: gix inflates no further than
    // it says, and the stream does not end there.
    let zeros = vec![0u8; 256 * 1024];
    let mut p = RawPack::default();
    p.entry(BLOB, 100, &[], &zdeflate(&zeros));
    add("an understated size", p.finish(), rand_id(1), None, Rejection::Corrupt);

    let mut p = RawPack::default();
    p.ref_delta(rand_id(3), &delta(4, 4, &[Op::Copy(0, 4)]));
    add("a missing delta base", p.finish(), rand_id(1), None, Rejection::Corrupt);
    let mut p = RawPack::default();
    p.obj(Kind::Blob, b"base");
    p.offsets[0] = 0;
    p.ofs_delta(0, &delta(4, 4, &[Op::Copy(0, 4)]), zstored);
    add("a delta base before the pack", p.finish(), rand_id(1), None, Rejection::Corrupt);

    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", rand_id(4))]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("a missing blob", p.finish(), c, None, Rejection::Missing);
    let mut p = RawPack::default();
    let c = p.obj(Kind::Commit, &commit_bytes(rand_id(5), &[]));
    add("a missing tree", p.finish(), c, None, Rejection::Missing);
    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &[]);
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[rand_id(6)]));
    add("a missing parent", p.finish(), c, None, Rejection::Missing);
    let mut p = RawPack::default();
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"d", rand_id(7))]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("a missing subtree", p.finish(), c, None, Rejection::Missing);

    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"not a commit");
    add("a blob for a tip", p.finish(), blob, None, Rejection::TipNotCommit);
    let (p, _) = one_file("100644", b"a", b"a");
    add("a tip not in the pack", p.finish(), rand_id(8), None, Rejection::TipMissing);
    let mut p = RawPack::default();
    let c = p.obj(Kind::Commit, b"this is not a commit\n");
    add("a commit that does not decode", p.finish(), c, None, Rejection::BadCommit);

    let wip_pack = |two: bool| {
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"a");
        let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
        let tip = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        let other = p.obj(Kind::Commit, &commit_bytes(tree, &[tip]));
        let parents = if two { vec![tip, other] } else { vec![other] };
        let wip = p.obj(Kind::Commit, &commit_bytes(tree, &parents));
        (p.finish(), tip, wip)
    };
    let (pack, tip, wip) = wip_pack(true);
    add("a snapshot with two parents", pack, tip, Some(wip), Rejection::BadWip);
    let (pack, tip, wip) = wip_pack(false);
    add("a snapshot not on the tip", pack, tip, Some(wip), Rejection::BadWip);
    let (p, c) = one_file("100644", b"a", b"a");
    add("a snapshot not in the pack", p.finish(), c, Some(rand_id(9)), Rejection::BadWip);

    let mut p = RawPack::default();
    let inner = p.obj(Kind::Tree, &[]);
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", inner)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("a blob entry naming a tree", p.finish(), c, None, Rejection::WrongKind);
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[blob]));
    add("a blob for a parent", p.finish(), c, None, Rejection::WrongKind);

    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"a");
    p.obj(Kind::Blob, b"stowaway");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"a", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("an object nothing refers to", p.finish(), c, None, Rejection::Unreferenced);

    for (name, entry) in [
        ("a .git folder", ".git"),
        ("a .GIT look-alike", ".GIT"),
        ("an NTFS short name", "git~1"),
        ("an HFS look-alike", "\u{200c}.git"),
        ("a dot-dot", ".."),
        ("a slash", "a/b"),
    ] {
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"x");
        let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", entry.as_bytes(), blob)]));
        let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        add(name, p.finish(), c, None, Rejection::BadName);
    }
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let long = vec![b'n'; limits::NAME_BYTES + 1];
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("100644", &long, blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("a name past the length bound", p.finish(), c, None, Rejection::BadName);
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"[core]\n");
    let inner = p.obj(Kind::Tree, &tree_bytes(&[("100644", b"config", blob)]));
    let mid = p.obj(Kind::Tree, &tree_bytes(&[("40000", b".git", inner)]));
    let top = p.obj(Kind::Tree, &tree_bytes(&[("40000", b"sub", mid)]));
    let c = p.obj(Kind::Commit, &commit_bytes(top, &[]));
    add("a .git folder deeper down", p.finish(), c, None, Rejection::BadName);

    let one = |rows: &[(&str, &[u8])]| {
        let mut p = RawPack::default();
        let blob = p.obj(Kind::Blob, b"x");
        let rows: Vec<(&str, &[u8], ObjectId)> = rows.iter().map(|(m, n)| (*m, *n, blob)).collect();
        let tree = p.obj(Kind::Tree, &tree_bytes(&rows));
        let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
        (p.finish(), c)
    };
    let (pack, c) = one(&[("100644", b"a"), ("100644", b"a")]);
    add("a duplicate name", pack, c, None, Rejection::Duplicate);
    let (pack, c) = one(&[("100644", b"b"), ("100644", b"a")]);
    add("entries out of order", pack, c, None, Rejection::BadTree);
    let (pack, c) = one(&[("100664", b"a")]);
    add("a bad mode", pack, c, None, Rejection::BadMode);

    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"target");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("120000", b".gitmodules", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("a .gitmodules link", p.finish(), c, None, Rejection::SpecialFile);
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"target");
    let tree = p.obj(Kind::Tree, &tree_bytes(&[("120000", b".gitattributes", blob)]));
    let c = p.obj(Kind::Commit, &commit_bytes(tree, &[]));
    add("a .gitattributes link", p.finish(), c, None, Rejection::SpecialFile);
    let big = vec![b'#'; limits::GITMODULES_BYTES as usize + 1];
    let (p, c) = one_file("100644", b".gitmodules", &big);
    add("an oversize .gitmodules", p.finish(), c, None, Rejection::GitmodulesTooLarge);

    let (p, c) = deep(limits::TREE_DEPTH + 1);
    add("trees too deep", p.finish(), c, None, Rejection::TooDeep);

    // Each commit names a parent nobody has before the real one.
    let mut p = RawPack::default();
    let blob = p.obj(Kind::Blob, b"x");
    let bad = p.obj(Kind::Tree, &tree_bytes(&[("100644", b".git", blob)]));
    let mut c = p.obj(Kind::Commit, &commit_bytes(bad, &[]));
    let good_tree = p.obj(Kind::Tree, &[]);
    for i in 0..3u8 {
        c = p.obj(Kind::Commit, &commit_bytes(good_tree, &[rand_id(0x70 + i), c]));
    }
    add("a bogus parent first", p.finish(), c, None, Rejection::Missing);
    out
}
