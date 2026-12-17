//! Embed the Claude Code plugin (`plugin/coroh/`) into the binary.
//!
//! Generates `$OUT_DIR/plugin_files.rs`: a sorted list of
//! `(relative path, include_bytes!(…))`. `coroh host` writes these out to a
//! cache dir at runtime and passes `--plugin-dir` to `claude`.
//!
//! Skipped: tests, specs, and files the Claude Code engine generates into the
//! plugin dir (`tsconfig.json`, `.claude-plugin/types/`).

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("../../plugin/coroh").canonicalize().expect("plugin/coroh not found");
    println!("cargo:rerun-if-changed={}", root.display());

    let mut files = Vec::new();
    walk(&root, &root, &mut files);
    files.sort();
    assert!(
        files.iter().any(|(rel, _)| rel == ".claude-plugin/plugin.json"),
        "plugin/coroh has no .claude-plugin/plugin.json"
    );

    let mut out = String::from("pub static FILES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        writeln!(out, "    ({rel:?}, include_bytes!({:?})),", abs.display().to_string()).unwrap();
    }
    out.push_str("];\n");
    let dest = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("plugin_files.rs");
    std::fs::write(dest, out).unwrap();
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) {
    // Directory mtimes don't change when a nested file is edited.
    println!("cargo:rerun-if-changed={}", dir.display());
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
        if skip(&rel) {
            continue;
        }
        if path.is_dir() {
            walk(root, &path, files);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
            files.push((rel, path));
        }
    }
}

fn skip(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    matches!(rel, "tests" | "tsconfig.json" | ".claude-plugin/types" | "node_modules")
        || name.contains(".spec.")
        || name.contains(".test.")
        || name == ".DS_Store"
}
