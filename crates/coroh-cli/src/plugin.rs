//! The embedded Claude Code plugin (`plugin/coroh/`, see `build.rs`).
//!
//! [`materialize`] writes it to `<cache>/coroh/plugin/<hash>/` once per plugin
//! version and returns that dir for `claude --plugin-dir`. The dir is
//! content-addressed, so concurrent hosts share it and an upgrade gets a fresh
//! one. It is written to a temp sibling and renamed into place, so a dir that
//! exists is complete. The engine may write generated types into it; that's
//! fine, they aren't part of the hash.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/plugin_files.rs"));
}

/// Default cache base: `$XDG_CACHE_HOME`, else `~/.cache`.
pub fn default_cache_base() -> Result<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .context("can't find a cache dir: set HOME or XDG_CACHE_HOME")
}

/// Write the embedded plugin under `cache_base` (if not already there) and
/// return its root dir.
pub fn materialize(cache_base: &Path) -> Result<PathBuf> {
    materialize_files(cache_base, embedded::FILES)
}

fn materialize_files(cache_base: &Path, files: &[(&str, &[u8])]) -> Result<PathBuf> {
    let parent = cache_base.join("coroh").join("plugin");
    let dir = parent.join(content_hash(files));
    if dir.is_dir() {
        return Ok(dir);
    }
    std::fs::create_dir_all(&parent).with_context(|| format!("creating {}", parent.display()))?;
    let tmp = tempdir_in(&parent)?;
    let written = write_tree(&tmp, files);
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &dir) {
        let _ = std::fs::remove_dir_all(&tmp);
        // Another host won the race: theirs is identical.
        if !dir.is_dir() {
            return Err(e).with_context(|| format!("installing plugin into {}", dir.display()));
        }
    }
    Ok(dir)
}

fn write_tree(root: &Path, files: &[(&str, &[u8])]) -> Result<()> {
    for (rel, bytes) in files {
        let path = root.join(rel);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p).with_context(|| format!("creating {}", p.display()))?;
        }
        let mut f = std::fs::File::create(&path).with_context(|| format!("writing {}", path.display()))?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    Ok(())
}

fn tempdir_in(parent: &Path) -> Result<PathBuf> {
    let tmp = parent.join(format!(".tmp-{}-{:016x}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
    Ok(tmp)
}

/// First 16 hex chars of SHA-256 over (path, len, bytes) of every file.
fn content_hash(files: &[(&str, &[u8])]) -> String {
    let mut h = Sha256::new();
    for (rel, bytes) in files {
        h.update(rel.as_bytes());
        h.update([0]);
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    }
    hex::encode(&h.finalize()[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_the_plugin_manifest_and_no_tests() {
        let names: Vec<_> = embedded::FILES.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&".claude-plugin/plugin.json"), "{names:?}");
        assert!(names.contains(&"hooks/register.tsx"), "{names:?}");
        assert!(names.iter().all(|n| !n.starts_with("tests/") && !n.contains(".spec.")), "{names:?}");
    }

    #[test]
    fn materializes_once_and_reuses() {
        let base = tempfile::tempdir().unwrap();
        let dir = materialize(base.path()).unwrap();
        let manifest = std::fs::read(dir.join(".claude-plugin/plugin.json")).unwrap();
        let (_, want) = embedded::FILES.iter().find(|(n, _)| *n == ".claude-plugin/plugin.json").unwrap();
        assert_eq!(&manifest, want);

        // Engine-generated files in the dir survive a second run.
        std::fs::write(dir.join("tsconfig.json"), "{}").unwrap();
        assert_eq!(materialize(base.path()).unwrap(), dir);
        assert!(dir.join("tsconfig.json").exists());

        // No temp dirs left behind.
        let entries: Vec<_> = std::fs::read_dir(dir.parent().unwrap()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn new_content_gets_a_new_dir() {
        let base = tempfile::tempdir().unwrap();
        let a = materialize_files(base.path(), &[("a.txt", b"one")]).unwrap();
        let b = materialize_files(base.path(), &[("a.txt", b"two")]).unwrap();
        assert_ne!(a, b);
        assert_eq!(std::fs::read(b.join("a.txt")).unwrap(), b"two");
    }
}
