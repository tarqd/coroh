//! Folders and the lock [`crate::clone`] works in: opened and made without
//! following a symbolic link.

use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags};

/// Why a folder, or a lock in it, could not be had.
#[derive(Debug)]
pub(crate) enum DirFault {
    /// A symbolic link.
    Symlink,
    /// Something that is not a folder.
    NotADir,
    /// Its canonical path is not the path itself (a link above it).
    Escape,
    /// Another open file holds the lock.
    Busy,
    Io(std::io::Error),
}

type Result<T> = std::result::Result<T, DirFault>;

/// Absent (`false`), or a real folder, not a symbolic link, whose
/// canonical path is the path itself (`true`).
pub(crate) fn real_dir_or_absent(dir: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(DirFault::Io(e)),
        Ok(md) if md.file_type().is_symlink() => return Err(DirFault::Symlink),
        Ok(md) if !md.is_dir() => return Err(DirFault::NotADir),
        Ok(_) => {}
    }
    match std::fs::canonicalize(dir) {
        Ok(c) if c == dir => Ok(true),
        Ok(_) => Err(DirFault::Escape),
        Err(e) => Err(DirFault::Io(e)),
    }
}

/// Open a folder with no link followed at its last component.
pub(crate) fn open_dir(path: &Path) -> Result<OwnedFd> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, Mode::empty()).map_err(|e| match e {
        rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR => DirFault::Symlink,
        e => DirFault::Io(e.into()),
    })
}

/// `mkdir` mode 0700 at `path` if missing, then require a real folder.
pub(crate) fn ensure_dir(path: &Path) -> Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(DirFault::Io(e)),
    }
    let md = std::fs::symlink_metadata(path).map_err(DirFault::Io)?;
    if md.file_type().is_symlink() {
        return Err(DirFault::Symlink);
    }
    if !md.is_dir() {
        return Err(DirFault::NotADir);
    }
    Ok(())
}

/// An exclusive `flock` on one file, taken without waiting ([`lock_in`]).
/// It goes with the process that holds it, however that ends; the file is
/// removed when released.
pub(crate) struct Lock {
    dir: OwnedFd,
    file: String,
    _fd: OwnedFd,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Removed while still held: a run that opened the old file finds,
        // once it has the lock, that the name no longer leads to it.
        let _ = rustix::fs::unlinkat(&self.dir, self.file.as_str(), AtFlags::empty());
    }
}

/// Take an exclusive lock on the file `file` in the folder `dir` (which
/// must exist and is opened without following a link), without waiting:
/// [`DirFault::Busy`] when another open file holds it, in this process or
/// another.
pub(crate) fn lock_in(dir: &Path, file: &str) -> Result<Lock> {
    let dir = open_dir(dir)?;
    let file = file.to_owned();
    for _ in 0..3 {
        let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = rustix::fs::openat(&dir, file.as_str(), flags, Mode::from_raw_mode(0o600))
            .map_err(|e| match e {
                rustix::io::Errno::LOOP => DirFault::Symlink,
                e => DirFault::Io(e.into()),
            })?;
        match rustix::fs::flock(&fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(rustix::io::Errno::WOULDBLOCK) => return Err(DirFault::Busy),
            Err(e) => return Err(DirFault::Io(e.into())),
        }
        let held = rustix::fs::fstat(&fd).map_err(|e| DirFault::Io(e.into()))?;
        match rustix::fs::statat(&dir, file.as_str(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(now) if now.st_ino == held.st_ino && now.st_dev == held.st_dev => {
                return Ok(Lock { dir, file, _fd: fd });
            }
            // The run that held it removed it as it let go: take the new one.
            _ => continue,
        }
    }
    Err(DirFault::Busy)
}
