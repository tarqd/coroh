//! The diff of uncommitted work, relative to HEAD, as unified-diff text.
//!
//! Computed per changed file straight from the status items: the HEAD blob
//! against the working-tree bytes, read without following links (as the
//! snapshot reads them). No tree is built and no object is written; this is
//! a read of the repository, like [`Repo::status`].
//!
//! The text is git's own format (`diff --git`, mode lines, `---`/`+++`,
//! hunks with three lines of context, `\ No newline at end of file`, paths
//! quoted as git quotes them), so `git apply` takes it. Binary files get
//! git's one line. A file whose diff is longer than its share is cut at a
//! line, and the cut is marked in the text with a line starting `[coroh:`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gix::bstr::{BStr, BString, ByteSlice};
use gix::diff::blob::{Algorithm, Diff as LineDiff, InternedInput};
use gix::index::entry::Mode;
use gix::object::tree::EntryKind;

use crate::open::Repo;
use crate::read::{self, Expect, Read};
use crate::snapshot::{LeftOut, LeftOutReason};
use crate::status::{self, Found, State};
use crate::{Error, Result, limits};

/// Lines of context around each change.
const CONTEXT: u32 = 3;
/// git's rule: a NUL in the first 8000 bytes makes a file binary.
const BINARY_PROBE: usize = 8000;
/// Room kept for cut marks, so a mark always fits.
const MARK_ROOM: usize = 160;
/// Below this much room, no further file is started.
const MIN_FILE_ROOM: usize = 1024;

/// What [`Repo::diff`] made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diff {
    /// Unified-diff text, at most [`limits::DIFF_BYTES`]. File contents that
    /// are not UTF-8 are shown lossily; paths are quoted as git quotes them.
    pub text: String,
    /// Something was cut: a file's diff (marked in the text), or whole files
    /// after the response bound (counted in a last marked line).
    pub truncated: bool,
    /// Paths shown as "Binary files ... differ".
    pub binary: Vec<BString>,
    /// Paths whose current content was not read, and why.
    pub left_out: Vec<LeftOut>,
    /// Changed paths that can't be named here (longer than
    /// [`limits::PATH_BYTES`], or holding a NUL).
    pub omitted: usize,
}

/// One side of a file: its git mode and bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Side {
    mode: u32,
    bytes: Vec<u8>,
}

const MODE_FILE: u32 = 0o100644;
const MODE_EXEC: u32 = 0o100755;
const MODE_LINK: u32 = 0o120000;
const MODE_GITLINK: u32 = 0o160000;

fn kind_of(mode: u32) -> u32 {
    match mode {
        MODE_EXEC => MODE_FILE,
        m => m,
    }
}

fn mode_of_kind(kind: EntryKind) -> u32 {
    match kind {
        EntryKind::Blob => MODE_FILE,
        EntryKind::BlobExecutable => MODE_EXEC,
        EntryKind::Link => MODE_LINK,
        EntryKind::Commit => MODE_GITLINK,
        EntryKind::Tree => 0o040000,
    }
}

fn gitlink_text(id: &gix::oid) -> Vec<u8> {
    format!("Subproject commit {id}\n").into_bytes()
}

impl Repo {
    /// The uncommitted changes relative to HEAD as unified-diff text: every
    /// changed path, or only `path` (matched byte for byte against the list
    /// of changed paths; any other path is [`Error::NotChanged`]). Writes
    /// nothing to the repository. Refused (with the reason) when the
    /// uncommitted level is.
    pub fn diff(&self, path: Option<&[u8]>) -> Result<Diff> {
        self.diff_with(path, None)
    }

    /// [`Repo::diff`], stopping with [`Error::Interrupted`] once `interrupt`
    /// is set (looked at during the status walk and before each file).
    pub fn diff_interruptible(
        &self,
        path: Option<&[u8]>,
        interrupt: &Arc<AtomicBool>,
    ) -> Result<Diff> {
        self.diff_with(path, Some(interrupt))
    }

    fn diff_with(&self, path: Option<&[u8]>, interrupt: Option<&Arc<AtomicBool>>) -> Result<Diff> {
        let stopped = || interrupt.is_some_and(|f| f.load(Ordering::Relaxed));
        let walk = status::walk(self, interrupt)?;
        let mut changes = walk.changes();
        changes.sort_by(|a, b| a.path.cmp(&b.path));
        let mut out = Diff::default();
        changes.retain(|e| {
            let ok = e.path.len() <= limits::PATH_BYTES && !e.path.contains(&0);
            if !ok {
                out.omitted += 1;
            }
            ok
        });
        if let Some(p) = path {
            changes.retain(|e| e.path.as_slice() == p);
            if changes.is_empty() {
                return Err(Error::NotChanged);
            }
            out.omitted = 0;
        }
        let single = path.is_some();

        let repo = self.local();
        let head_tree = match self.head()? {
            Some(h) => Some(repo.find_commit(h)?.tree()?),
            None => None,
        };
        let index = repo.index_or_empty()?;
        let filemode = repo
            .config_snapshot()
            .boolean("core.filemode")
            .unwrap_or(true);
        let found: HashMap<&BString, (&Found, Option<Mode>)> =
            walk.found.iter().map(|(p, f, m)| (p, (f, *m))).collect();

        let mut new_total = 0u64;
        // Both sides of every file read so far.
        let mut read_total = 0u64;
        let total = changes.len();
        for (i, entry) in changes.iter().enumerate() {
            if stopped() {
                return Err(Error::Interrupted);
            }
            if read_total >= limits::DIFF_READ_BYTES {
                out.left_out.push(LeftOut {
                    path: entry.path.clone(),
                    reason: LeftOutReason::TotalTooLarge,
                });
                continue;
            }
            let room = limits::DIFF_BYTES.saturating_sub(out.text.len() + MARK_ROOM);
            if room < MIN_FILE_ROOM {
                out.truncated = true;
                push_mark(
                    &mut out.text,
                    &format!("[coroh: cut, {} more changed files not shown]", total - i),
                );
                break;
            }
            let cap = if single {
                room
            } else {
                room.min(limits::DIFF_FILE_BYTES)
            };
            let p = entry.path.as_bstr();

            // HEAD's side.
            let old = match head_tree
                .as_ref()
                .map(|t| t.lookup_entry(p.split_str("/")))
                .transpose()?
                .flatten()
            {
                None => None,
                Some(e) => {
                    let kind = e.mode().kind();
                    match kind {
                        EntryKind::Tree => None,
                        EntryKind::Commit => Some(Side {
                            mode: MODE_GITLINK,
                            bytes: gitlink_text(e.oid()),
                        }),
                        _ => {
                            let size = repo.find_header(e.oid())?.size();
                            if size > limits::DIFF_FILE_READ_BYTES {
                                out.left_out.push(LeftOut {
                                    path: entry.path.clone(),
                                    reason: LeftOutReason::TooLarge { size },
                                });
                                continue;
                            }
                            Some(Side {
                                mode: mode_of_kind(kind),
                                bytes: repo.find_object(e.oid())?.detach().data,
                            })
                        }
                    }
                }
            };

            // The working tree's side.
            let new = if entry.state == State::Deleted {
                None
            } else {
                let (expect, index_mode, is_new) = match found.get(&entry.path) {
                    Some((Found::Changed { expect, .. }, m)) => (Some(*expect), *m, false),
                    Some((Found::IntentToAdd { expect } | Found::Untracked { expect }, m)) => {
                        (Some(*expect), *m, true)
                    }
                    Some((Found::Removed, _)) => (None, None, false),
                    None => {
                        // Staged only: the working tree equals the index.
                        let ie = index.entry_by_path(p);
                        let mode = ie.map(|e| e.mode);
                        if let Some(e) = ie
                            && e.mode == Mode::COMMIT
                        {
                            // A gitlink: its side is the index's commit id.
                            let side = Side {
                                mode: MODE_GITLINK,
                                bytes: gitlink_text(&e.id),
                            };
                            self.render_into(&mut out, p, old, Some(side), cap, single);
                            continue;
                        }
                        let expect = match mode {
                            Some(Mode::SYMLINK) => Some(Expect::Link),
                            Some(Mode::FILE | Mode::FILE_EXECUTABLE) => Some(Expect::File),
                            _ => None,
                        };
                        (expect, mode, old.is_none())
                    }
                };
                match expect {
                    None => None,
                    Some(expect) => {
                        let cap = match (expect, is_new) {
                            (Expect::Link, _) => limits::LINK_TARGET_BYTES,
                            (Expect::File, false) => limits::DIFF_FILE_READ_BYTES,
                            (Expect::File, true) => limits::NEW_FILE_BYTES,
                        };
                        let reason = match read::read(self.work_tree(), p, expect, cap) {
                            Err(_) => Err(LeftOutReason::Unreadable),
                            Ok(Read::TooLarge { size }) => Err(LeftOutReason::TooLarge { size }),
                            Ok(Read::Changed) => Err(LeftOutReason::ChangedWhileReading),
                            Ok(Read::Link(target)) => Ok(Side {
                                mode: MODE_LINK,
                                bytes: target,
                            }),
                            Ok(Read::File { bytes, executable }) => {
                                let exec = if filemode {
                                    executable
                                } else {
                                    index_mode == Some(Mode::FILE_EXECUTABLE)
                                };
                                Ok(Side {
                                    mode: if exec { MODE_EXEC } else { MODE_FILE },
                                    bytes,
                                })
                            }
                        };
                        let side = match reason {
                            Ok(s) => s,
                            Err(reason) => {
                                out.left_out.push(LeftOut {
                                    path: entry.path.clone(),
                                    reason,
                                });
                                continue;
                            }
                        };
                        if is_new && side.mode != MODE_LINK {
                            let size = side.bytes.len() as u64;
                            if new_total + size > limits::NEW_FILES_TOTAL_BYTES {
                                out.left_out.push(LeftOut {
                                    path: entry.path.clone(),
                                    reason: LeftOutReason::TotalTooLarge,
                                });
                                continue;
                            }
                            new_total += size;
                        }
                        Some(side)
                    }
                }
            };
            read_total += [&old, &new]
                .into_iter()
                .flatten()
                .map(|s| s.bytes.len() as u64)
                .sum::<u64>();
            self.render_into(&mut out, p, old, new, cap, single);
        }
        Ok(out)
    }

    fn render_into(
        &self,
        out: &mut Diff,
        path: &BStr,
        old: Option<Side>,
        new: Option<Side>,
        cap: usize,
        single: bool,
    ) {
        let mut text = Bounded::new(cap);
        let binary = render(&mut text, path, old.as_ref(), new.as_ref());
        if text.buf.is_empty() && text.dropped == 0 {
            return;
        }
        if binary {
            out.binary.push(path.to_owned());
        }
        out.text.push_str(&text.buf);
        if text.dropped > 0 {
            out.truncated = true;
            let hint = if single {
                ""
            } else {
                "; ask for this path alone to see more"
            };
            push_mark(
                &mut out.text,
                &format!(
                    "[coroh: cut, {} more lines of this file's diff not shown{hint}]",
                    text.dropped
                ),
            );
        }
    }
}

fn push_mark(text: &mut String, mark: &str) {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(mark);
    text.push('\n');
}

/// Text that stops growing at `cap` bytes, at a line, and counts the lines
/// it dropped.
struct Bounded {
    buf: String,
    cap: usize,
    dropped: usize,
}

impl Bounded {
    fn new(cap: usize) -> Self {
        Bounded {
            buf: String::new(),
            cap,
            dropped: 0,
        }
    }

    /// Push one whole line (it must end with `\n`).
    fn line(&mut self, line: &str) {
        if self.dropped > 0 || self.buf.len() + line.len() > self.cap {
            self.dropped += 1;
        } else {
            self.buf.push_str(line);
        }
    }
}

/// Quote `prefix` + `path` the way git does with `core.quotePath` on: in
/// double quotes with C escapes when any byte is a control character, `"`,
/// `\`, or not ASCII.
fn quote(prefix: &str, path: &BStr) -> String {
    let needs = path
        .iter()
        .any(|&b| b < 0x20 || b == b'"' || b == b'\\' || b >= 0x7f);
    if !needs {
        return format!("{prefix}{}", path.to_str_lossy());
    }
    let mut s = String::with_capacity(path.len() + prefix.len() + 2);
    s.push('"');
    s.push_str(prefix);
    for &b in path.iter() {
        match b {
            0x07 => s.push_str("\\a"),
            0x08 => s.push_str("\\b"),
            b'\t' => s.push_str("\\t"),
            b'\n' => s.push_str("\\n"),
            0x0b => s.push_str("\\v"),
            0x0c => s.push_str("\\f"),
            b'\r' => s.push_str("\\r"),
            b'"' => s.push_str("\\\""),
            b'\\' => s.push_str("\\\\"),
            b if !(0x20..0x7f).contains(&b) => s.push_str(&format!("\\{b:03o}")),
            b => s.push(b as char),
        }
    }
    s.push('"');
    s
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(BINARY_PROBE)].contains(&0)
}

/// Render one path. Returns whether it was shown as binary.
fn render(out: &mut Bounded, path: &BStr, old: Option<&Side>, new: Option<&Side>) -> bool {
    match (old, new) {
        (None, None) => false,
        (Some(o), Some(n)) if o == n => false,
        // Another kind of file: git shows a deletion and an addition.
        (Some(o), Some(n)) if kind_of(o.mode) != kind_of(n.mode) => {
            let a = render_one(out, path, Some(o), None);
            let b = render_one(out, path, None, Some(n));
            a || b
        }
        (o, n) => render_one(out, path, o, n),
    }
}

fn render_one(out: &mut Bounded, path: &BStr, old: Option<&Side>, new: Option<&Side>) -> bool {
    let a = quote("a/", path);
    let b = quote("b/", path);
    out.line(&format!("diff --git {a} {b}\n"));
    match (old, new) {
        (None, Some(n)) => out.line(&format!("new file mode {:o}\n", n.mode)),
        (Some(o), None) => out.line(&format!("deleted file mode {:o}\n", o.mode)),
        (Some(o), Some(n)) if o.mode != n.mode => {
            out.line(&format!("old mode {:o}\n", o.mode));
            out.line(&format!("new mode {:o}\n", n.mode));
        }
        _ => {}
    }
    let empty: &[u8] = &[];
    let ob = old.map_or(empty, |s| s.bytes.as_slice());
    let nb = new.map_or(empty, |s| s.bytes.as_slice());
    if ob == nb {
        return false;
    }
    let from = if old.is_some() { a } else { "/dev/null".into() };
    let to = if new.is_some() { b } else { "/dev/null".into() };
    if is_binary(ob) || is_binary(nb) {
        out.line(&format!("Binary files {from} and {to} differ\n"));
        return true;
    }
    // git's (and GNU diff's) rule: a name with a space gets a tab after it.
    let tab = |n: &str| if n.contains(' ') { "\t" } else { "" };
    out.line(&format!("--- {from}{}\n", tab(&from)));
    out.line(&format!("+++ {to}{}\n", tab(&to)));
    hunks(out, ob, nb);
    false
}

fn range(start: u32, len: u32) -> String {
    match len {
        0 => format!("{start},0"),
        1 => format!("{}", start + 1),
        n => format!("{},{n}", start + 1),
    }
}

/// The hunks of a line diff of `old` and `new`, with [`CONTEXT`] lines.
fn hunks(out: &mut Bounded, old: &[u8], new: &[u8]) {
    let input = InternedInput::new(old, new);
    let mut diff = LineDiff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);
    let changes: Vec<_> = diff.hunks().collect();
    let before: Vec<&[u8]> = input.before.iter().map(|t| input.interner[*t]).collect();
    let after: Vec<&[u8]> = input.after.iter().map(|t| input.interner[*t]).collect();
    let nb = before.len() as u32;

    let mut i = 0;
    while i < changes.len() {
        // Group changes whose context would touch or overlap.
        let mut j = i;
        while j + 1 < changes.len()
            && changes[j + 1].before.start - changes[j].before.end <= 2 * CONTEXT
        {
            j += 1;
        }
        let first = &changes[i];
        let last = &changes[j];
        let b_start = first.before.start.saturating_sub(CONTEXT);
        let b_end = (last.before.end + CONTEXT).min(nb);
        let a_start = first.after.start - (first.before.start - b_start);
        let a_end = last.after.end + (b_end - last.before.end);
        out.line(&format!(
            "@@ -{} +{} @@\n",
            range(b_start, b_end - b_start),
            range(a_start, a_end - a_start)
        ));
        let mut pos = b_start;
        for h in &changes[i..=j] {
            for l in &before[pos as usize..h.before.start as usize] {
                emit(out, ' ', l);
            }
            for l in &before[h.before.start as usize..h.before.end as usize] {
                emit(out, '-', l);
            }
            for l in &after[h.after.start as usize..h.after.end as usize] {
                emit(out, '+', l);
            }
            pos = h.before.end;
        }
        for l in &before[pos as usize..b_end as usize] {
            emit(out, ' ', l);
        }
        i = j + 1;
    }
}

fn emit(out: &mut Bounded, sign: char, line: &[u8]) {
    let mut s = String::with_capacity(line.len() + 32);
    s.push(sign);
    s.push_str(&String::from_utf8_lossy(line));
    if !line.ends_with(b"\n") {
        s.push_str("\n\\ No newline at end of file\n");
    }
    out.line(&s);
}
