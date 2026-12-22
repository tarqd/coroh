//! Receiving a pack (plan section 4.4): guarded reading, a quarantine
//! folder, the walk, and only then the move into the repository and the
//! refs.
//!
//! [`Repo::ingest`] reads the pack through a wrapper that checks the 12-byte
//! header itself (`PACK`, version 2, object count) and counts bytes against
//! the byte cap, the wall clock, the interrupt flag and free disk. gix
//! indexes it into `<common dir>/coroh/incoming/<random>/objects/pack`,
//! verifying the trailer and resolving deltas with an allocation cap. The
//! walk in [`crate::walk`] then checks every object reachable from the tips.
//! A refusal at any step removes the quarantine folder, so nothing is left:
//! no object, no ref, no file. Only [`Repo::set_fetched_refs`] (a fetch)
//! and [`Repo::set_offer_ref`] (a guest's taken offer, on the host) move a
//! checked pack into `objects/pack`, then set the refs.

use std::cell::Cell;
use std::io::{self, BufRead, Read};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::open::Repo;
use crate::pack::threads;
use crate::walk::{Walked, Walker};
use crate::{Error, ObjectId, PeerId, Result, Role, RoomId, limits, refs};

/// Why a received pack was refused. Each has a fixed code; none carries
/// peer bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    /// Not `PACK`, or not version 2.
    BadHeader,
    /// The header claims more objects than [`IngestLimits::max_objects`], or
    /// than [`limits::PACK_OBJECTS_HARD`].
    TooManyObjects { objects: u32 },
    /// More bytes than [`IngestLimits::max_bytes`]; `bytes` had arrived.
    TooBig { bytes: u64 },
    /// An object or delta result larger than `alloc_limit_bytes`.
    ObjectTooLarge,
    /// Bad compression, a bad delta, a missing delta base, a short pack or a
    /// trailer that does not match.
    Corrupt,
    /// Bytes after the pack's trailer.
    TrailingData,
    /// An object the walk reached is neither in the pack nor in the
    /// repository.
    Missing,
    /// An object is not the kind that refers to it says (a tree entry for a
    /// blob that is a tree, a parent that is a blob).
    WrongKind,
    /// A commit that does not decode.
    BadCommit,
    /// A tree that does not decode, or whose entries are out of order.
    BadTree,
    /// A tree entry mode other than blob, executable, link, tree, gitlink.
    BadMode,
    /// A tree entry name checkout would refuse (`.git` and look-alikes,
    /// `.`, `..`, `/`, NUL, empty, longer than
    /// [`limits::NAME_BYTES`](crate::limits::NAME_BYTES)).
    BadName,
    /// Two entries of one tree with the same name.
    Duplicate,
    /// `.gitmodules`, `.gitattributes`, `.gitignore` or `.mailmap` (or a
    /// look-alike) that is not a regular blob.
    SpecialFile,
    /// A `.gitmodules` blob over its bound.
    GitmodulesTooLarge,
    /// Trees nested deeper than the bound.
    TooDeep,
    /// One tree with more entries than the bound.
    TreeTooLarge,
    /// More tree entries and commit parent links in total than the walk's
    /// budget.
    WalkTooLarge,
    /// The pack carries objects nothing reached from the tips refers to.
    Unreferenced,
    /// The claimed tip is neither in the pack nor in the repository.
    TipMissing,
    /// The claimed tip is not a commit.
    TipNotCommit,
    /// The claimed snapshot is not a commit whose only parent is the tip.
    BadWip,
    /// Past the wall-clock budget.
    TimedOut,
    /// Reading the stream failed (it broke, or the caller's idle bound
    /// ended it) before the pack was whole.
    StreamFailed,
    /// Less free disk than the floor, or than twice the bytes received.
    LowDisk,
    /// The interrupt flag was set.
    Interrupted,
}

impl Rejection {
    /// The fixed reason code.
    pub fn code(self) -> &'static str {
        match self {
            Rejection::BadHeader => "bad_header",
            Rejection::TooManyObjects { .. } => "too_many_objects",
            Rejection::TooBig { .. } => "too_big",
            Rejection::ObjectTooLarge => "object_too_large",
            Rejection::Corrupt => "corrupt",
            Rejection::TrailingData => "trailing_data",
            Rejection::Missing => "missing",
            Rejection::WrongKind => "wrong_kind",
            Rejection::BadCommit => "bad_commit",
            Rejection::BadTree => "bad_tree",
            Rejection::BadMode => "bad_mode",
            Rejection::BadName => "bad_name",
            Rejection::Duplicate => "duplicate",
            Rejection::SpecialFile => "special_file",
            Rejection::GitmodulesTooLarge => "gitmodules_too_large",
            Rejection::TooDeep => "too_deep",
            Rejection::TreeTooLarge => "tree_too_large",
            Rejection::WalkTooLarge => "walk_too_large",
            Rejection::Unreferenced => "unreferenced",
            Rejection::TipMissing => "tip_missing",
            Rejection::TipNotCommit => "tip_not_commit",
            Rejection::BadWip => "bad_wip",
            Rejection::TimedOut => "timed_out",
            Rejection::StreamFailed => "stream_failed",
            Rejection::LowDisk => "low_disk",
            Rejection::Interrupted => "interrupted",
        }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// An ingest that did not produce a checked pack.
#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    /// The pack (or the peer sending it) broke a rule or a bound.
    #[error("pack refused ({0})")]
    Refused(Rejection),
    /// Something failed on this side (the repository, the disk).
    #[error(transparent)]
    Local(#[from] Error),
}

impl From<io::Error> for IngestError {
    fn from(e: io::Error) -> Self {
        IngestError::Local(Error::Io(e))
    }
}

/// The bounds an ingest enforces. [`Default`] is plan section 4.2.
#[derive(Clone, Debug)]
pub struct IngestLimits {
    /// Most objects the pack header may claim (`None`:
    /// [`limits::PACK_OBJECTS_HARD`], which holds whatever this is).
    pub max_objects: Option<u32>,
    /// Most bytes read, the whole pack, header and trailer included
    /// (`None`: any).
    pub max_bytes: Option<u64>,
    /// Largest single allocation while indexing (an object or a delta
    /// result).
    pub alloc_limit_bytes: usize,
    /// Ingest plus walk (`None`: as long as it takes).
    pub wall_clock: Option<Duration>,
    /// Tree entries and commit parent links the walk may visit in total.
    pub tree_entries: u64,
    /// Deepest nesting of trees the pack carries (the root tree counts 1).
    pub tree_depth: usize,
    /// Most entries in one tree.
    pub entries_per_tree: usize,
    /// Largest `.gitmodules` blob.
    pub gitmodules_bytes: u64,
    /// Free disk needed before starting.
    pub disk_floor: u64,
    /// Free disk is checked again each time this many more bytes arrived;
    /// it must exceed twice the bytes received so far (and the floor).
    pub disk_check_every: u64,
    /// How free disk is measured (bytes available to this user on the
    /// file system holding the path). Replaceable for tests.
    pub free_disk: fn(&Path) -> io::Result<u64>,
}

impl Default for IngestLimits {
    fn default() -> Self {
        IngestLimits {
            max_objects: Some(limits::PACK_OBJECTS),
            max_bytes: Some(limits::PACK_BYTES),
            alloc_limit_bytes: limits::ALLOC_BYTES,
            wall_clock: Some(limits::INGEST_WALL_CLOCK),
            tree_entries: limits::TREE_ENTRIES,
            tree_depth: limits::TREE_DEPTH,
            entries_per_tree: limits::ENTRIES_PER_TREE,
            gitmodules_bytes: limits::GITMODULES_BYTES,
            disk_floor: limits::DISK_FLOOR,
            disk_check_every: limits::DISK_CHECK_EVERY,
            free_disk,
        }
    }
}

/// Bytes available to an unprivileged user on the file system of `path`.
pub fn free_disk(path: &Path) -> io::Result<u64> {
    let st = rustix::fs::statvfs(path)?;
    Ok(st.f_bavail.saturating_mul(st.f_frsize))
}

/// The quarantine folder; removed (with everything in it) when dropped,
/// unless its pack was moved into the repository first.
#[derive(Debug)]
struct Quarantine {
    root: PathBuf,
}

impl Quarantine {
    fn create(incoming: &Path) -> io::Result<Quarantine> {
        use std::hash::{BuildHasher, RandomState};
        let mut last = None;
        for attempt in 0u32..16 {
            // Another ingest's cleanup may remove `incoming` between these
            // two steps; then try again.
            std::fs::create_dir_all(incoming)?;
            let since_epoch = std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .unwrap_or_default();
            let n = RandomState::new().hash_one((std::process::id(), since_epoch, attempt));
            let root = incoming.join(format!("{n:016x}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {
                    let q = Quarantine { root };
                    std::fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(q.pack_dir())?;
                    return Ok(q);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound
                    ) =>
                {
                    last = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or_else(|| io::Error::other("no quarantine folder")))
    }

    fn objects_dir(&self) -> PathBuf {
        self.root.join("objects")
    }

    fn pack_dir(&self) -> PathBuf {
        self.objects_dir().join("pack")
    }
}

impl Drop for Quarantine {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        // Leave no empty `incoming/` or `coroh/` behind either; both fail
        // harmlessly when something else is in them.
        if let Some(incoming) = self.root.parent() {
            let _ = std::fs::remove_dir(incoming);
            if let Some(coroh) = incoming.parent() {
                let _ = std::fs::remove_dir(coroh);
            }
        }
    }
}

/// The files gix wrote for a non-empty pack.
#[derive(Debug)]
struct PackFiles {
    pack: PathBuf,
    index: PathBuf,
    keep: Option<PathBuf>,
}

/// A pack that passed every check, still in quarantine. Dropping it removes
/// it; [`Repo::set_fetched_refs`] moves it in and sets the refs.
#[derive(Debug)]
#[must_use = "a checked pack is removed unless its refs are set"]
pub struct Quarantined {
    tip: ObjectId,
    wip: Option<ObjectId>,
    objects: u32,
    bytes: u64,
    walked: Walked,
    files: Option<PackFiles>,
    // Last: dropped after everything else.
    quarantine: Quarantine,
}

impl Quarantined {
    /// The commit the host's history ends at.
    pub fn tip(&self) -> ObjectId {
        self.tip
    }

    /// The host's snapshot commit, if one came.
    pub fn wip(&self) -> Option<ObjectId> {
        self.wip
    }

    /// Objects in the pack.
    pub fn objects(&self) -> u32 {
        self.objects
    }

    /// Bytes read.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Commits the pack carries that the repository did not have (the
    /// snapshot, when one came, included; a base commit the pack also
    /// carries is not counted).
    pub fn commits(&self) -> u32 {
        self.walked.commits
    }

    /// Whether the pack carries the tip and the repository did not have it.
    pub fn carries_tip(&self) -> bool {
        self.walked.carries_tip
    }

    /// An object database of the pack's objects and, behind them, those of
    /// the repository whose common dir is `common_dir` (read through the
    /// quarantine's own `info/alternates`): for walks over the pack in place.
    pub(crate) fn objects_with(&self, common_dir: &Path) -> io::Result<gix::OdbHandle> {
        let info = self.quarantine.objects_dir().join("info");
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&info)?;
        let real = common_dir.join("objects");
        std::fs::write(info.join("alternates"), format!("{}\n", real.display()))?;
        Ok(gix::odb::at(self.quarantine.objects_dir(), gix::hash::Kind::Sha1)?.into_arc()?.into())
    }

    /// Every object id the pack carries (tests).
    #[cfg(test)]
    pub(crate) fn object_ids(&self) -> Vec<ObjectId> {
        let Some(files) = &self.files else {
            return Vec::new();
        };
        let index = gix_pack::index::File::at(&files.index, gix::hash::Kind::Sha1).unwrap();
        index.iter().map(|e| e.oid).collect()
    }

    /// The quarantine folder (tests).
    #[cfg(test)]
    pub(crate) fn quarantine_dir(&self) -> &Path {
        &self.quarantine.root
    }
}

/// What a fetch left in the repository's refs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchedRefs {
    /// `refs/coroh/<room>/host`.
    pub host: Option<ObjectId>,
    /// `refs/coroh/<room>/host-wip`.
    pub host_wip: Option<ObjectId>,
}

/// Reads the pack for gix while enforcing the bounds that can be enforced
/// on bytes. The first failure is recorded in `why` (gix only sees an I/O
/// error) and stops gix through `stop`.
struct Guarded<'a> {
    inner: &'a mut dyn Read,
    header: [u8; 12],
    total: u64,
    next_disk_check: u64,
    limits: &'a IngestLimits,
    deadline: Option<Instant>,
    interrupt: &'a AtomicBool,
    stop: &'a AtomicBool,
    why: &'a Cell<Option<Rejection>>,
    disk_path: &'a Path,
}

impl Guarded<'_> {
    fn fail(&self, r: Rejection) -> io::Error {
        if self.why.get().is_none() {
            self.why.set(Some(r));
        }
        self.stop.store(true, Ordering::Relaxed);
        io::Error::other(format!("pack refused ({r})"))
    }
}

impl Read for Guarded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(r) = self.why.get() {
            return Err(self.fail(r));
        }
        if self.interrupt.load(Ordering::Relaxed) {
            return Err(self.fail(Rejection::Interrupted));
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(self.fail(Rejection::TimedOut));
        }
        let n = match self.inner.read(buf) {
            Ok(n) => n,
            // Retried by whoever reads from us, as `Read` allows.
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            // The peer's stream broke or went idle: not a bad pack, and not
            // something to report as one.
            Err(_) => return Err(self.fail(Rejection::StreamFailed)),
        };
        let before = self.total;
        self.total += n as u64;

        if before < 12 {
            let take = (12 - before as usize).min(n);
            self.header[before as usize..before as usize + take].copy_from_slice(&buf[..take]);
            if self.total >= 12 {
                if &self.header[..4] != b"PACK" || self.header[4..8] != [0, 0, 0, 2] {
                    return Err(self.fail(Rejection::BadHeader));
                }
                let count = u32::from_be_bytes(self.header[8..12].try_into().expect("4 bytes"));
                if count > self.limits.max_objects.unwrap_or(u32::MAX).min(limits::PACK_OBJECTS_HARD) {
                    return Err(self.fail(Rejection::TooManyObjects { objects: count }));
                }
            }
        }
        if self.limits.max_bytes.is_some_and(|m| self.total > m) {
            return Err(self.fail(Rejection::TooBig { bytes: self.total }));
        }
        if self.total >= self.next_disk_check {
            self.next_disk_check = self
                .total
                .saturating_add(self.limits.disk_check_every.max(1));
            // Unmeasurable counts as full.
            let free = (self.limits.free_disk)(self.disk_path).unwrap_or(0);
            if free < self.limits.disk_floor || free <= self.total.saturating_mul(2) {
                return Err(self.fail(Rejection::LowDisk));
            }
        }
        Ok(n)
    }
}

impl Repo {
    /// Receive one pack from `pack` and check it in full (plan section 4.4)
    /// without changing the repository: `tip` must end up a commit, `wip`
    /// (when given) a commit whose only parent is `tip`, and everything the
    /// pack carries must be complete, well formed and reachable from them.
    ///
    /// `pack` must end where the pack ends (the stream finishes): bytes
    /// after the trailer are refused, so this reads until end of stream.
    ///
    /// Blocking. `interrupt` is checked throughout; it cannot wake a read
    /// that is blocked, so the caller's reader must have its own idle bound.
    /// On any refusal the quarantine folder is removed before this returns.
    ///
    /// The walk trusts what the repository already holds: an object the
    /// pack does not carry must be there, and the walk stops at it. So no
    /// `haves` are needed here, and a repository that became shallow or
    /// partial since it was opened is refused ([`Error::Unavailable`]).
    pub fn ingest(
        &self,
        pack: &mut dyn Read,
        tip: ObjectId,
        wip: Option<ObjectId>,
        limits: &IngestLimits,
        interrupt: &AtomicBool,
    ) -> Result<Quarantined, IngestError> {
        if let Some(why) = self.history_unavailable() {
            return Err(Error::Unavailable(why).into());
        }
        let deadline = limits.wall_clock.and_then(|w| Instant::now().checked_add(w));
        let free = (limits.free_disk)(self.common_dir())?;
        if free < limits.disk_floor {
            return Err(IngestError::Refused(Rejection::LowDisk));
        }
        if interrupt.load(Ordering::Relaxed) {
            return Err(IngestError::Refused(Rejection::Interrupted));
        }
        let quarantine = Quarantine::create(&self.incoming_dir())?;

        let stop = AtomicBool::new(false);
        let done = AtomicBool::new(false);
        let why = Cell::new(None);
        let outcome = std::thread::scope(|s| {
            // Turns the caller's flag and the deadline into gix's interrupt
            // flag, which gix checks while it resolves deltas.
            let watchdog = s.spawn(|| {
                while !done.load(Ordering::Acquire) {
                    if interrupt.load(Ordering::Relaxed) || deadline.is_some_and(|d| Instant::now() >= d) {
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::park_timeout(Duration::from_millis(20));
                }
            });
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut guarded = Guarded {
                    inner: pack,
                    header: [0; 12],
                    total: 0,
                    next_disk_check: limits.disk_check_every.max(1),
                    limits,
                    deadline,
                    interrupt,
                    stop: &stop,
                    why: &why,
                    disk_path: self.common_dir(),
                };
                self.ingest_in(&mut guarded, &quarantine, tip, wip, limits, &stop)
            }));
            done.store(true, Ordering::Release);
            watchdog.thread().unpark();
            run
        });

        // The first recorded reason wins over what gix made of it.
        let settle = |e: IngestError| {
            if let Some(r) = why.get() {
                return IngestError::Refused(r);
            }
            if stop.load(Ordering::Relaxed) {
                return IngestError::Refused(if interrupt.load(Ordering::Relaxed) {
                    Rejection::Interrupted
                } else {
                    Rejection::TimedOut
                });
            }
            e
        };
        match outcome {
            Ok(Ok((files, objects, bytes, walked))) => Ok(Quarantined {
                tip,
                wip,
                objects,
                bytes,
                walked,
                files,
                quarantine,
            }),
            Ok(Err(e)) => Err(settle(e)),
            // A panic inside gix on hostile input is a refusal too; the
            // quarantine is dropped here like on any other.
            Err(_) => Err(settle(IngestError::Refused(Rejection::Corrupt))),
        }
    }

    fn ingest_in(
        &self,
        guarded: &mut Guarded<'_>,
        quarantine: &Quarantine,
        tip: ObjectId,
        wip: Option<ObjectId>,
        limits: &IngestLimits,
        stop: &AtomicBool,
    ) -> Result<(Option<PackFiles>, u32, u64, Walked), IngestError> {
        let mut buffered = io::BufReader::with_capacity(64 * 1024, guarded);
        let options = gix_pack::bundle::write::Options {
            thread_limit: Some(threads()),
            iteration_mode: gix_pack::data::input::Mode::Verify,
            alloc_limit_bytes: Some(limits.alloc_limit_bytes),
            ..Default::default()
        };
        let pack_dir = quarantine.pack_dir();
        let outcome = gix_pack::Bundle::write_to_directory(
            &mut buffered,
            Some(&pack_dir),
            &mut gix::progress::Discard,
            stop,
            // Never thin: a delta base outside the pack is refused.
            None::<gix::objs::find::Never>,
            gix::hash::Kind::Sha1,
            options,
        )
        .map_err(|e| {
            IngestError::Refused(if e.is_resource_exhausted() {
                Rejection::ObjectTooLarge
            } else {
                Rejection::Corrupt
            })
        })?;

        // The pack ends at its trailer: nothing more in the stream, and
        // nothing more swallowed into the pack file.
        if !buffered.fill_buf()?.is_empty() {
            return Err(IngestError::Refused(Rejection::TrailingData));
        }
        let total = buffered.get_ref().total;
        let objects = outcome.index.num_objects;
        let files = match (outcome.data_path, outcome.index_path) {
            (Some(pack), Some(index)) => {
                let len = std::fs::metadata(&pack)?.len();
                if len != total || !ends_with(&pack, outcome.index.data_hash.as_slice())? {
                    return Err(IngestError::Refused(Rejection::TrailingData));
                }
                Some(PackFiles {
                    pack,
                    index,
                    keep: outcome.keep_path,
                })
            }
            _ => {
                // An empty pack is a header and a trailer.
                if total != 32 {
                    return Err(IngestError::Refused(Rejection::TrailingData));
                }
                None
            }
        };

        let index = match &files {
            Some(f) => Some(
                gix_pack::index::File::at(&f.index, gix::hash::Kind::Sha1)
                    .map_err(|_| IngestError::Refused(Rejection::Corrupt))?,
            ),
            None => None,
        };
        let real = self.local();
        let mut quarantine_repo = real.clone();
        quarantine_repo.objects = gix::odb::at(quarantine.objects_dir(), gix::hash::Kind::Sha1)?
            .into_arc()?
            .into();
        let walked = Walker {
            real: &real,
            quarantine: &quarantine_repo,
            index: index.as_ref(),
            limits,
            stop,
        }
        .run(tip, wip)?;
        Ok((files, objects, total, walked))
    }

    /// Move a checked pack's files into `objects/pack`: the `.keep` first,
    /// the index last (git and gix only use a pack whose index exists). On a
    /// failure part way, what was moved is removed again. Answers the moved
    /// files and the `.keep` to remove once the refs are set.
    fn move_pack_in(&self, fetched: &mut Quarantined) -> Result<(Vec<PathBuf>, Option<PathBuf>)> {
        let mut moved = Vec::new();
        let mut keep_in_place = None;
        if let Some(files) = fetched.files.take() {
            debug_assert!(files.pack.starts_with(&fetched.quarantine.root));
            let dest_dir = self.common_dir().join("objects").join("pack");
            std::fs::create_dir_all(&dest_dir)?;
            let dest = |p: &Path| dest_dir.join(p.file_name().expect("gix names its pack files"));
            let already = dest(&files.pack).exists() && dest(&files.index).exists();
            if !already {
                for src in [&files.pack, &files.index] {
                    std::fs::set_permissions(src, std::fs::Permissions::from_mode(0o444))?;
                }
                let order = files.keep.iter().chain([&files.pack, &files.index]);
                for src in order {
                    let to = dest(src);
                    if let Err(e) = std::fs::rename(src, &to) {
                        for m in moved.iter().rev() {
                            let _ = std::fs::remove_file(m);
                        }
                        return Err(e.into());
                    }
                    moved.push(to);
                }
                keep_in_place = files.keep.as_deref().map(dest);
            }
        }
        Ok((moved, keep_in_place))
    }

    /// Host: move a guest's checked offer pack into `objects/pack` and name
    /// its tip `refs/coroh/<room>/from/<guest>/<id>` (which must not exist
    /// yet, or already name the same tip). Nothing else changes: no other ref, not HEAD, the index, a
    /// file, the config or a hook. On a ref failure the moved pack stays
    /// (unreachable, left to `git gc`) and the error is returned.
    pub fn set_offer_ref(
        &self,
        room: &RoomId,
        guest: &PeerId,
        id: u32,
        mut taken: Quarantined,
    ) -> Result<gix::refs::FullName> {
        let (moved, keep_in_place) = self.move_pack_in(&mut taken)?;
        let repo = self.local();
        if !repo.has_object(taken.tip) {
            for m in moved.iter().rev() {
                let _ = std::fs::remove_file(m);
            }
            return Err(Error::Io(io::Error::other("the offered tip is not readable after the move")));
        }
        let name = refs::offer(room, guest, id);
        let result = repo.reference(
            name.clone(),
            taken.tip,
            gix::refs::transaction::PreviousValue::MustNotExist,
            "coroh: take offer",
        );
        if let Some(keep) = keep_in_place {
            let _ = std::fs::remove_file(keep);
        }
        drop(taken);
        result?;
        Ok(name)
    }

    /// Host: the commit a taken offer's ref names, if it exists.
    pub fn offer_ref(&self, room: &RoomId, guest: &PeerId, id: u32) -> Result<Option<ObjectId>> {
        self.read_ref(refs::offer(room, guest, id))
    }

    /// Host: delete a taken offer's ref (only that ref); whether it was
    /// there. Its objects stay until `git gc`.
    pub fn delete_offer_ref(&self, room: &RoomId, guest: &PeerId, id: u32) -> Result<bool> {
        crate::ledger::delete_ref(&self.local(), refs::offer(room, guest, id))
    }

    /// Move a checked pack into `objects/pack` and set
    /// `refs/coroh/<room>/host` to its tip. A snapshot that came with it is
    /// recorded in the ledger (as the guest holding `lock`) and set as
    /// `refs/coroh/<room>/host-wip`; a fetch without one deletes that ref
    /// and its ledger entry. The pack's `.keep` file is removed last.
    pub fn set_fetched_refs(
        &self,
        room: &RoomId,
        lock: &Path,
        mut fetched: Quarantined,
    ) -> Result<FetchedRefs> {
        let (moved, keep_in_place) = self.move_pack_in(&mut fetched)?;
        let repo = self.local();
        if !repo.has_object(fetched.tip) {
            for m in moved.iter().rev() {
                let _ = std::fs::remove_file(m);
            }
            return Err(Error::Io(io::Error::other(
                "the fetched tip is not readable after the move",
            )));
        }
        let set = || -> Result<()> {
            let msg = "coroh: fetch";
            let any = gix::refs::transaction::PreviousValue::Any;
            repo.reference(refs::host(room), fetched.tip, any.clone(), msg)?;
            match fetched.wip {
                Some(wip) => {
                    self.record_room(room, Role::Guest, lock)?;
                    repo.reference(refs::host_wip(room), wip, any, msg)?;
                }
                None => self.delete_host_wip(room)?,
            }
            Ok(())
        };
        let result = set();
        // Removed either way: with the refs set it is not needed, and a pack
        // no ref reaches should be left to `git gc`.
        if let Some(keep) = keep_in_place {
            let _ = std::fs::remove_file(keep);
        }
        drop(fetched);
        result?;
        self.fetched_refs(room)
    }

    /// The room's fetched refs as they are now.
    pub fn fetched_refs(&self, room: &RoomId) -> Result<FetchedRefs> {
        Ok(FetchedRefs {
            host: self.read_ref(refs::host(room))?,
            host_wip: self.read_ref(refs::host_wip(room))?,
        })
    }
}

fn ends_with(path: &Path, tail: &[u8]) -> io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len < tail.len() as u64 {
        return Ok(false);
    }
    f.seek(SeekFrom::Start(len - tail.len() as u64))?;
    let mut got = vec![0; tail.len()];
    f.read_exact(&mut got)?;
    Ok(got == tail)
}
