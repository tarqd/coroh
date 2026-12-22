//! Where a session's daemon keeps its files.
//!
//! The directory is `$COROH_RUNTIME_DIR` (tests), else
//! `$XDG_RUNTIME_DIR/coroh`, else `/tmp/coroh-<uid>`. It is created 0700 and
//! must then be a real directory (not a symlink), owned by us, with mode
//! exactly 0700; anything else is refused. In it, for a session id whose
//! SHA-256 starts with the hex `<sid>` (16 characters):
//! - `<sid>.sock`: the HTTP socket (0600),
//! - `<sid>.json`: pid, version, socket, token, start time (0600),
//! - `<sid>.log`: the daemon's stderr,
//! - `<sid>.lock`: flocked by the daemon for its whole life,
//! - `<sid>.spill/`: answers too long to show whole ([`super::spill`]).

use std::fs::File;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// Longest socket path we accept (`sun_path` is 104 bytes on macOS, 108 on
/// Linux; this leaves room).
pub(crate) const SOCKET_PATH_MAX: usize = 96;

/// One session's files.
#[derive(Clone, Debug)]
pub(crate) struct Paths {
    pub sock: PathBuf,
    pub json: PathBuf,
    pub log: PathBuf,
    pub lock: PathBuf,
    pub spill: PathBuf,
}

impl Paths {
    /// The session's files, creating and checking the directory.
    pub fn for_session(session: &str) -> Result<Paths> {
        Self::in_dir(&runtime_dir()?, session)
    }

    fn in_dir(dir: &Path, session: &str) -> Result<Paths> {
        let sid = sid(session);
        let sock = dir.join(format!("{sid}.sock"));
        let len = sock.as_os_str().len();
        if len > SOCKET_PATH_MAX {
            bail!(
                "the daemon socket path {} is {len} bytes, over the {SOCKET_PATH_MAX}-byte limit\n\nhint: Set COROH_RUNTIME_DIR to a shorter directory",
                sock.display()
            );
        }
        Ok(Paths {
            sock,
            json: dir.join(format!("{sid}.json")),
            log: dir.join(format!("{sid}.log")),
            lock: dir.join(format!("{sid}.lock")),
            spill: dir.join(format!("{sid}.spill")),
        })
    }
}

/// The first 16 hex characters of SHA-256(session id).
pub(crate) fn sid(session: &str) -> String {
    let digest = Sha256::digest(session.as_bytes());
    hex::encode(&digest[..8])
}

pub(crate) fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// The runtime directory, created 0700 and checked.
pub(crate) fn runtime_dir() -> Result<PathBuf> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
    let dir = if let Some(d) = var("COROH_RUNTIME_DIR") {
        PathBuf::from(d)
    } else if let Some(x) = var("XDG_RUNTIME_DIR") {
        PathBuf::from(x).join("coroh")
    } else {
        PathBuf::from(format!("/tmp/coroh-{}", uid()))
    };
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e).with_context(|| format!("creating {}", dir.display())),
    }
    check_dir(&dir)?;
    Ok(dir)
}

/// A real directory, ours, mode exactly 0700 (`lstat`, so a symlink fails).
pub(super) fn check_dir(dir: &Path) -> Result<()> {
    let md =
        std::fs::symlink_metadata(dir).with_context(|| format!("checking {}", dir.display()))?;
    let what = "coroh's runtime directory";
    if md.file_type().is_symlink() {
        bail!(
            "{} is a symbolic link; refusing to use it as {what}",
            dir.display()
        );
    }
    if !md.is_dir() {
        bail!(
            "{} is not a directory; refusing to use it as {what}",
            dir.display()
        );
    }
    if md.uid() != uid() {
        bail!(
            "{} is owned by uid {}, not by you (uid {}); refusing to use it as {what}",
            dir.display(),
            md.uid(),
            uid()
        );
    }
    let mode = md.mode() & 0o7777;
    if mode != 0o700 {
        bail!(
            "{} has mode {mode:04o}; {what} must be 0700\n\nhint: chmod 700 {} (or remove it)",
            dir.display(),
            dir.display()
        );
    }
    Ok(())
}

/// Take the session's lock for the daemon's life, writing our pid in it.
pub(crate) fn lock(paths: &Paths) -> Result<File> {
    use std::io::Write;
    let mut f = open_lock(paths)?;
    // Others take the lock for an instant to see whether it is held
    // ([`lock_held`], and coroh-git's stale-ref sweep of another daemon's
    // ledger entry): try a few times before calling it taken.
    let mut taken = false;
    for i in 0..LOCK_TRIES {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if f.try_lock().is_ok() {
            taken = true;
            break;
        }
    }
    if !taken {
        let pid = std::fs::read_to_string(&paths.lock).unwrap_or_default();
        let pid = pid.trim();
        let by = if pid.is_empty() {
            String::new()
        } else {
            format!(" (pid {pid})")
        };
        bail!("a coroh daemon is already running for this session{by}");
    }
    f.set_len(0)?;
    write!(f, "{}", std::process::id())?;
    Ok(f)
}

/// How many times [`lock`] tries, 10 ms apart.
const LOCK_TRIES: u32 = 20;

/// Whether a daemon holds the session's lock now.
pub(crate) fn lock_held(paths: &Paths) -> Result<bool> {
    let f = open_lock(paths)?;
    Ok(f.try_lock().is_err())
}

/// The lock file `lock`, locked, if it is there and no daemon holds it. Not
/// made when missing: that says nothing about a daemon.
pub(super) fn free_lock(lock: &Path) -> Option<File> {
    let f = std::fs::OpenOptions::new().read(true).write(true).open(lock).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

fn open_lock(paths: &Paths) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&paths.lock)
        .with_context(|| format!("opening {}", paths.lock.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sid_is_sha256_prefix() {
        // sha256("demo") = 2a97516c354b68848cdbd8f54a226a0a55b21ed138e207ad6c5cbb9c00aa5aea
        assert_eq!(sid("demo"), "2a97516c354b6884");
        assert_eq!(sid("demo").len(), 16);
        assert_ne!(sid("demo"), sid("demo2"));
    }

    #[test]
    fn long_socket_path_is_an_error_naming_it() {
        let short = Path::new("/tmp/x");
        assert!(Paths::in_dir(short, "s").is_ok());
        // "/" + the directory name + "/" + 16 hex + ".sock" = name + 23 bytes.
        let dir = PathBuf::from(format!("/{}", "d".repeat(SOCKET_PATH_MAX - 23)));
        assert_eq!(
            Paths::in_dir(&dir, "s").unwrap().sock.as_os_str().len(),
            SOCKET_PATH_MAX
        );
        let dir = PathBuf::from(format!("/{}", "d".repeat(SOCKET_PATH_MAX - 22)));
        let err = format!("{:#}", Paths::in_dir(&dir, "s").unwrap_err());
        assert!(
            err.contains(&dir.display().to_string()) && err.contains("97 bytes"),
            "{err}"
        );
    }

    #[test]
    fn dir_checks() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let good = t.path().join("good");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&good)
            .unwrap();
        check_dir(&good).unwrap();
        let open = t.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(format!("{:#}", check_dir(&open).unwrap_err()).contains("0755"));
        let link = t.path().join("link");
        std::os::unix::fs::symlink(&good, &link).unwrap();
        assert!(format!("{:#}", check_dir(&link).unwrap_err()).contains("symbolic link"));
    }
}
