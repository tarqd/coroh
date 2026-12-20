//! Reading one working-tree file without following symbolic links.
//!
//! The walk said what kind of file is at a path. Between the walk and the
//! read, something else may swap it (or any folder above it) for a link or
//! another kind of file. So the read goes one component at a time with
//! `openat(O_NOFOLLOW)` from the working-tree root, then checks the open
//! handle with `fstat`. Anything unexpected answers [`Read::Changed`] and
//! nothing behind a link is ever read.

use std::ffi::OsStr;
use std::io::Read as _;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use gix::bstr::BStr;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use rustix::io::Errno;

/// What the walk said is at the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expect {
    File,
    Link,
}

/// What was read.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Read {
    /// A regular file's bytes, and whether its owner-execute bit is set.
    File { bytes: Vec<u8>, executable: bool },
    /// A symbolic link's target bytes (the link itself, never followed).
    Link(Vec<u8>),
    /// Over the cap; nothing was kept.
    TooLarge { size: u64 },
    /// Gone, or not the kind of file the walk reported, at the path or at
    /// any folder above it.
    Changed,
}

fn changed(e: Errno) -> std::io::Result<Read> {
    match e {
        Errno::NOENT | Errno::LOOP | Errno::NOTDIR | Errno::INVAL | Errno::MLINK => {
            Ok(Read::Changed)
        }
        e => Err(e.into()),
    }
}

/// Read `rela` (git's `/`-separated, repository-relative path) under the
/// working-tree `root`, expecting `expect`, keeping at most `cap` bytes.
pub(crate) fn read(root: &Path, rela: &BStr, expect: Expect, cap: u64) -> std::io::Result<Read> {
    let parts: Vec<&[u8]> = rela.split(|b| *b == b'/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == b"." || *p == b".." || p.contains(&0))
    {
        return Ok(Read::Changed);
    }
    let (last, dirs) = parts.split_last().expect("split yields at least one part");
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir: OwnedFd = rustix::fs::open(root, dir_flags, Mode::empty())?;
    for part in dirs {
        dir = match rustix::fs::openat(
            &dir,
            OsStr::from_bytes(part),
            dir_flags | OFlags::NOFOLLOW,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(e) => return changed(e),
        };
    }
    let name = OsStr::from_bytes(last);
    match expect {
        Expect::File => {
            // NONBLOCK: a FIFO swapped in must not hang the open; fstat
            // turns it away below.
            let flags = OFlags::RDONLY
                | OFlags::NOFOLLOW
                | OFlags::CLOEXEC
                | OFlags::NONBLOCK
                | OFlags::NOCTTY;
            let fd = match rustix::fs::openat(&dir, name, flags, Mode::empty()) {
                Ok(fd) => fd,
                Err(e) => return changed(e),
            };
            let st = rustix::fs::fstat(&fd)?;
            if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
                return Ok(Read::Changed);
            }
            let size = st.st_size as u64;
            if size > cap {
                return Ok(Read::TooLarge { size });
            }
            let mut bytes = Vec::with_capacity(size as usize);
            std::fs::File::from(fd)
                .take(cap + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > cap {
                return Ok(Read::TooLarge {
                    size: bytes.len() as u64,
                });
            }
            let executable = st.st_mode & 0o100 != 0;
            Ok(Read::File { bytes, executable })
        }
        Expect::Link => {
            let st = match rustix::fs::statat(&dir, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) => st,
                Err(e) => return changed(e),
            };
            if FileType::from_raw_mode(st.st_mode) != FileType::Symlink {
                return Ok(Read::Changed);
            }
            // readlinkat never follows; a swap since the stat gives EINVAL.
            let target = match rustix::fs::readlinkat(&dir, name, Vec::new()) {
                Ok(t) => t.into_bytes(),
                Err(e) => return changed(e),
            };
            if target.len() as u64 > cap {
                return Ok(Read::TooLarge {
                    size: target.len() as u64,
                });
            }
            Ok(Read::Link(target))
        }
    }
}
