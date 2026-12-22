//! What a member's Claude asks to hear about ([`Watch`]), and the path
//! patterns it may name.
//!
//! A watch is a wish, not a grant: every member already gets the frames a
//! watch picks from, and each one's own client matches them against its own
//! list; only commits are matched where they are made ([`check_commits`]:
//! [`crate::GuestMsg::Commits`]). The list travels ([`crate::GuestMsg::Watch`],
//! [`crate::HostMsg::Watches`]) so that the people see what is watched, and
//! because a [`Watch::Topic`] is for the other Claudes to read: no program
//! matches it.

use serde::{Deserialize, Serialize};

use crate::text;

/// Most watches of one member.
pub const WATCH_MAX: usize = 16;
/// Most characters of a path pattern.
pub const WATCH_GLOB_MAX: usize = 120;
/// Most characters of a topic.
pub const WATCH_TOPIC_MAX: usize = 160;
/// Most paths one `Commits` frame names.
pub const UPDATE_PATHS_MAX: usize = 5;
/// Most commits one `Commits` frame counts.
pub const UPDATE_COMMITS_MAX: u32 = 1000;

/// One thing a member's Claude asks to hear about.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Watch {
    /// Paths matching `glob` ([`glob_matches`]): commits that touch them,
    /// live edits to them.
    Path { glob: String, commits: bool, edits: bool },
    /// A port the host starts or stops sharing.
    Ports,
    /// Another member's turn ending.
    Turns,
    /// Free text the other Claudes read. Never matched by a program.
    Topic(String),
}

/// Why a watch, or a list of them, is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WatchError {
    #[error("not a repository-relative path pattern of 1 to 120 characters, with no braces")]
    BadGlob,
    #[error("a topic is one clean line of 1 to 160 characters")]
    BadTopic,
    #[error("a path watch names commits, edits or both")]
    NoEvents,
    #[error("too many watches")]
    TooMany,
    #[error("the same watch twice")]
    Duplicate,
}

/// Whether `s` is one [`text::clean_line`] of 1 to `max` characters.
pub(crate) fn is_line(s: &str, max: usize) -> bool {
    !s.is_empty() && s.chars().count() <= max && text::clean_line(s) == s
}

/// A pattern's bounds: one clean line of 1 to [`WATCH_GLOB_MAX`] characters,
/// `/` separated, relative, no `\`, no `.`, `..` or empty segment (one `/`
/// at the end is allowed). No brace: `{a,b}` is not supported, and taken as
/// itself it would match nothing and say so to nobody.
fn glob_ok(glob: &str) -> bool {
    is_line(glob, WATCH_GLOB_MAX)
        && !glob.contains(['\\', '{', '}'])
        && glob.strip_suffix('/').unwrap_or(glob).split('/').all(|s| !matches!(s, "" | "." | ".."))
}

impl Watch {
    pub fn check(&self) -> Result<(), WatchError> {
        match self {
            Watch::Path { glob, .. } if !glob_ok(glob) => Err(WatchError::BadGlob),
            Watch::Path { commits: false, edits: false, .. } => Err(WatchError::NoEvents),
            Watch::Topic(t) if !is_line(t, WATCH_TOPIC_MAX) => Err(WatchError::BadTopic),
            _ => Ok(()),
        }
    }
}

/// A member's whole list: at most [`WATCH_MAX`], each passing
/// [`Watch::check`], no two equal. An empty list is fine.
pub fn check_watches(list: &[Watch]) -> Result<(), WatchError> {
    if list.len() > WATCH_MAX {
        return Err(WatchError::TooMany);
    }
    list.iter().try_for_each(Watch::check)?;
    if list.iter().enumerate().any(|(i, w)| list[..i].contains(w)) {
        return Err(WatchError::Duplicate);
    }
    Ok(())
}

/// The bounds of a `Commits` frame, either way: 1 to [`UPDATE_COMMITS_MAX`]
/// commits, and 1 to [`UPDATE_PATHS_MAX`] paths, each [`crate::check_path`].
pub fn check_commits(count: u32, paths: &[String]) -> bool {
    (1..=UPDATE_COMMITS_MAX).contains(&count)
        && (1..=UPDATE_PATHS_MAX).contains(&paths.len())
        && paths.iter().all(|p| crate::check_path(p))
}

/// Whether `glob` matches the whole of `path` (case-sensitive): `?` is one
/// character other than `/`, `*` any run without `/`, `**` any run, a segment
/// `**/` any number of folders, none included, a `/` at the end everything
/// under that folder, anything else itself. An empty path matches nothing.
///
/// One pass over the pattern, keeping which lengths of `path` the part read
/// so far can match: O(glob * path) whatever the pattern.
pub fn glob_matches(glob: &str, path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let path: Vec<char> = path.chars().collect();
    // reach[i]: the pattern so far matches exactly path[..i].
    let mut reach = vec![false; path.len() + 1];
    reach[0] = true;
    // Before a `**/` that is a whole segment: what matches with no folder.
    let mut none = None;
    let mut starts = true;
    let mut glob_chars = glob.chars().peekable();
    while let Some(c) = glob_chars.next() {
        let first = std::mem::replace(&mut starts, c == '/');
        if c == '*' {
            let any = glob_chars.next_if_eq(&'*').is_some();
            if any && first && glob_chars.peek() == Some(&'/') {
                none = Some(reach.clone());
            }
            for i in 0..path.len() {
                reach[i + 1] |= reach[i] && (any || path[i] != '/');
            }
        } else {
            for i in (0..path.len()).rev() {
                reach[i + 1] = reach[i] && if c == '?' { path[i] != '/' } else { path[i] == c };
            }
            reach[0] = false;
            for (r, had) in reach.iter_mut().zip(none.take().unwrap_or_default()) {
                *r |= had;
            }
        }
    }
    if glob.ends_with('/') {
        return reach[..path.len()].contains(&true);
    }
    reach[path.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(glob: &str) -> Watch {
        Watch::Path { glob: glob.into(), commits: true, edits: true }
    }

    #[test]
    fn watch_check_bounds() {
        for good in ["a", "src/**", "docs/", "*.rs", "src/**/mod.rs", "a b/c.rs", ".github/x", "..a/b", &"é".repeat(WATCH_GLOB_MAX)] {
            assert_eq!(path(good).check(), Ok(()), "{good:?}");
        }
        for bad in [
            "", "/", "/src", "src//a", "src/a//", "./a", "a/../b", "..", ".", "a/.", "a\\b", " a", "a ", "a\nb", "a\u{1b}b", "a\u{202E}b",
            "src/*.{ts,tsx}", "a}", "{a", &"x".repeat(WATCH_GLOB_MAX + 1),
        ] {
            assert_eq!(path(bad).check(), Err(WatchError::BadGlob), "{bad:?}");
        }
        for (commits, edits, ok) in [(true, false, true), (false, true, true), (false, false, false)] {
            let w = Watch::Path { glob: "a".into(), commits, edits };
            assert_eq!(w.check(), if ok { Ok(()) } else { Err(WatchError::NoEvents) });
        }
        let topic = |t: &str| Watch::Topic(t.into()).check();
        assert_eq!(topic(&"é".repeat(WATCH_TOPIC_MAX)), Ok(()));
        for bad in ["", " x", "a\nb", "a\u{2028}b", &"x".repeat(WATCH_TOPIC_MAX + 1)] {
            assert_eq!(topic(bad), Err(WatchError::BadTopic), "{bad:?}");
        }
        assert_eq!(Watch::Ports.check(), Ok(()));
        assert_eq!(Watch::Turns.check(), Ok(()));
    }

    #[test]
    fn check_watches_cases() {
        let list = |n: usize| (0..n).map(|i| path(&format!("f{i}"))).collect::<Vec<_>>();
        assert_eq!(check_watches(&[]), Ok(()));
        assert_eq!(check_watches(&list(WATCH_MAX)), Ok(()));
        assert_eq!(check_watches(&list(WATCH_MAX + 1)), Err(WatchError::TooMany));
        assert_eq!(check_watches(&[Watch::Ports, Watch::Turns, Watch::Ports]), Err(WatchError::Duplicate));
        // The same glob for other events is another watch.
        let edits = Watch::Path { glob: "a".into(), commits: false, edits: true };
        assert_eq!(check_watches(&[path("a"), edits]), Ok(()));
        assert_eq!(check_watches(&[path("a"), path("../a")]), Err(WatchError::BadGlob), "one bad one");
    }

    #[test]
    fn check_commits_bounds() {
        let ok = |count, n: usize| check_commits(count, &vec!["src/a.rs".to_string(); n]);
        assert!(ok(1, 1) && ok(UPDATE_COMMITS_MAX, UPDATE_PATHS_MAX));
        assert!(!ok(0, 1) && !ok(UPDATE_COMMITS_MAX + 1, 1) && !ok(1, 0) && !ok(1, UPDATE_PATHS_MAX + 1));
        let long = "é".repeat(crate::DOING_PATH_MAX);
        assert!(check_commits(1, std::slice::from_ref(&long)));
        for bad in [String::new(), " a".into(), "a\nb".into(), "a\u{202E}b".into(), long + "x"] {
            assert!(!check_commits(1, &["a".into(), bad.clone()]), "{bad:?}");
        }
    }

    #[test]
    fn glob_table() {
        for (glob, yes, no) in [
            ("src/lib.rs", &["src/lib.rs"][..], &["src/lib.rsx", "xsrc/lib.rs", "SRC/lib.rs", "src", "src/libxrs"][..]),
            ("*.rs", &["a.rs", ".rs"], &["src/a.rs", "a.rs/b", "a.r"]),
            ("src/*", &["src/a", "src/a.rs"], &["src/a/b", "src"]),
            ("src/**", &["src/a", "src/a/b/c.rs"], &["src", "srcs/a", "lib/src/a"]),
            ("src/**/mod.rs", &["src/mod.rs", "src/a/mod.rs", "src/a/b/mod.rs"], &["src/a/mod.rs/x", "src/a/xmod", "src/xmod.rs", "srcmod.rs"]),
            ("src/**/*.rs", &["src/lib.rs", "src/a/b.rs"], &["src/lib.ts", "lib.rs"]),
            ("**/mod.rs", &["mod.rs", "a/mod.rs", "a/b/mod.rs"], &["xmod.rs", "a/xmod.rs"]),
            ("**/a/**/b", &["a/b", "x/a/b", "a/y/b", "x/a/y/z/b"], &["ab", "xa/b", "a/yb"]),
            ("a**/b", &["a/b", "ax/b", "a/x/b"], &["ab", "b"]),
            ("app/[id].tsx", &["app/[id].tsx"], &["app/i.tsx"]),
            ("**", &["a", "a/b"], &[]),
            ("docs/", &["docs/a", "docs/a/b.md"], &["docs", "docsx/a", "a/docs/b"]),
            ("*/", &["docs/a", "x/y/z"], &["docs"]),
            ("a?c", &["abc", "aéc"], &["a/c", "ac", "abbc"]),
            ("*a*b", &["xaxb", "ab", "aabab"], &["xa/xb", "ba"]),
        ] {
            for p in yes {
                assert!(glob_matches(glob, p), "{glob} should match {p}");
            }
            for p in no {
                assert!(!glob_matches(glob, p), "{glob} should not match {p}");
            }
            assert!(!glob_matches(glob, ""), "{glob} matches the empty path");
        }
        // The worst patterns stay a table's work.
        let glob = "*a".repeat(WATCH_GLOB_MAX / 2);
        assert!(!glob_matches(&glob, &"a".repeat(crate::DOING_PATH_MAX - 1).replacen('a', "b", 150)));
    }
}
