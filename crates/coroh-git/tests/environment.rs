//! `open` against the process environment: `GIT_*` variables have no
//! effect, the user's own git configuration (found through `HOME` and
//! `XDG_CONFIG_HOME`) does. This changes the process environment, so it is
//! its own test binary with a single test. A take of a guest's offer, with
//! the user's configuration naming a filter for every file and the
//! repository's hooks all set, runs neither.

use std::path::Path;

use coroh_git::{IngestLimits, PeerId, Refusal, RoomId, State, Unavailable, open};
use gix::object::tree::EntryKind;
use gix::refs::transaction::PreviousValue;

fn fixture_repo(root: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(root).unwrap();
    gix::init(root).unwrap();
    let opts = gix::open::Options::isolated()
        .config_overrides(["user.name=t", "user.email=t@example.invalid"]);
    let repo = gix::open_opts(root, opts).unwrap();
    let mut ed = repo
        .edit_tree(gix::ObjectId::empty_tree(gix::hash::Kind::Sha1))
        .unwrap();
    for (path, body) in files {
        let full = root.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, body).unwrap();
        let id = repo.write_blob(body.as_bytes()).unwrap().detach();
        ed.upsert(*path, EntryKind::Blob, id).unwrap();
    }
    let tree = ed.write().unwrap().detach();
    let sig = gix::actor::Signature {
        name: "t".into(),
        email: "t@example.invalid".into(),
        time: gix::date::Time::new(1_700_000_000, 0),
    };
    let c = gix::objs::Commit {
        tree,
        parents: Default::default(),
        author: sig.clone(),
        committer: sig,
        encoding: None,
        message: "fixture\n".into(),
        extra_headers: vec![],
    };
    let id = repo.write_object(&c).unwrap().detach();
    let branch = repo.head_name().unwrap().unwrap();
    repo.reference(branch, id, PreviousValue::Any, "fixture")
        .unwrap();
    let mut index = repo.index_from_tree(&tree).unwrap();
    for (e, path) in index.entries_mut_with_paths() {
        let p = root.join(path.to_string());
        let md = gix::index::fs::Metadata::from_path_no_follow(&p).unwrap();
        e.stat = gix::index::entry::Stat::from_fs(&md).unwrap();
    }
    index.write(Default::default()).unwrap();
}

fn listed(root: &Path) -> Vec<(State, String)> {
    open(root, None)
        .unwrap()
        .status()
        .unwrap()
        .entries
        .into_iter()
        .map(|e| (e.state, e.path.to_string()))
        .collect()
}

fn set(k: &str, v: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: this binary runs this one test, on one thread.
    unsafe { std::env::set_var(k, v) }
}

fn unset(k: &str) {
    // SAFETY: as above.
    unsafe { std::env::remove_var(k) }
}

#[test]
fn environment_overrides_are_ignored_and_user_config_is_honoured() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let root = base.join("repo");
    let other = base.join("other");
    fixture_repo(&root, &[("a.txt", "a\n"), ("sub/b.txt", "b\n")]);
    fixture_repo(&other, &[("other.txt", "o\n")]);
    std::fs::write(root.join("new.txt"), "new\n").unwrap();
    std::fs::write(other.join("other-new.txt"), "x\n").unwrap();

    let home = base.join("home");
    let xdg = base.join("xdg");
    std::fs::create_dir_all(xdg.join("git")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    set("HOME", &home);
    set("XDG_CONFIG_HOME", &xdg);
    for k in ["GIT_CONFIG_GLOBAL", "GIT_CONFIG_SYSTEM", "GIT_CONFIG_COUNT"] {
        unset(k);
    }
    set("GIT_CONFIG_NOSYSTEM", "1");

    let plain = [(State::Untracked, "new.txt".to_owned())];
    assert_eq!(listed(&root), plain);

    // GIT_* variables pointing at another repository change nothing.
    let evil_config = base.join("evil.gitconfig");
    std::fs::write(&evil_config, "[core]\n\tautocrlf = true\n").unwrap();
    set("GIT_DIR", other.join(".git"));
    set("GIT_WORK_TREE", &other);
    set("GIT_INDEX_FILE", other.join(".git/index"));
    set("GIT_OBJECT_DIRECTORY", other.join(".git/objects"));
    set("GIT_COMMON_DIR", other.join(".git"));
    set("GIT_CONFIG_GLOBAL", &evil_config);
    set("GIT_CONFIG_COUNT", "1");
    set("GIT_CONFIG_KEY_0", "core.autocrlf");
    set("GIT_CONFIG_VALUE_0", "true");
    let r = open(&root, None).unwrap();
    assert_eq!(r.work_tree(), root);
    assert_eq!(r.common_dir(), root.join(".git"));
    assert_eq!(r.uncommitted_refusal().unwrap(), None);
    assert_eq!(listed(&root), plain);
    // Still no upward search.
    assert_eq!(
        open(&root.join("sub"), None).unwrap_err(),
        Unavailable::NoRepo
    );
    for k in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_0",
    ] {
        unset(k);
    }

    // The user's global excludes hide files, as in git: the default XDG
    // ignore file...
    std::fs::write(root.join("xdg-secret.txt"), "s\n").unwrap();
    std::fs::write(xdg.join("git/ignore"), "xdg-secret.txt\n").unwrap();
    assert_eq!(listed(&root), plain);
    // ...and a configured `core.excludesFile`.
    std::fs::write(root.join("secret.env"), "TOKEN=1\n").unwrap();
    let global_ignore = home.join("global-ignore");
    std::fs::write(&global_ignore, "secret.env\n").unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        format!("[core]\n\texcludesFile = {}\n", global_ignore.display()),
    )
    .unwrap();
    let listed_now = listed(&root);
    assert!(
        !listed_now.iter().any(|(_, p)| p == "secret.env"),
        "{listed_now:?}"
    );

    // The user's core.autocrlf refuses the uncommitted level.
    std::fs::write(home.join(".gitconfig"), "[core]\n\tautocrlf = input\n").unwrap();
    assert_eq!(
        open(&root, None).unwrap().uncommitted_refusal().unwrap(),
        Some(Refusal::Filters)
    );
    // And a global attributes file with a filter does too.
    std::fs::remove_file(home.join(".gitconfig")).unwrap();
    assert_eq!(
        open(&root, None).unwrap().uncommitted_refusal().unwrap(),
        None
    );
    std::fs::write(xdg.join("git/attributes"), "*.txt text\n").unwrap();
    assert_eq!(
        open(&root, None).unwrap().uncommitted_refusal().unwrap(),
        Some(Refusal::Filters)
    );

    // A take runs no hook and no filter: the user's configuration names a
    // filter for every file, and every hook the repository could run would
    // leave a marker.
    let marker = base.join("ran");
    std::fs::write(
        home.join(".gitconfig"),
        format!(
            "[filter \"mark\"]\n\tclean = touch '{m}'\n\tsmudge = touch '{m}'\n\tprocess = touch '{m}'\n",
            m = marker.display()
        ),
    )
    .unwrap();
    std::fs::write(xdg.join("git/attributes"), "* filter=mark\n").unwrap();
    let hooks = root.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    for hook in [
        "pre-commit",
        "post-commit",
        "post-checkout",
        "post-merge",
        "post-receive",
        "post-update",
        "reference-transaction",
        "pre-auto-gc",
    ] {
        use std::os::unix::fs::PermissionsExt;
        let path = hooks.join(hook);
        std::fs::write(&path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let sender = base.join("sender");
    fixture_repo(&sender, &[("offered.txt", "offered\n")]);
    let from = open(&sender, None).unwrap();
    let tip = from.head().unwrap().unwrap();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let mut pack = Vec::new();
    from.build_pack(&[tip], &[], &stop).unwrap().write_to(&mut pack, &stop).unwrap();
    let host = open(&root, None).unwrap();
    let q = host
        .ingest(&mut &pack[..], tip, None, &IngestLimits::default(), &stop)
        .unwrap();
    let room = RoomId::parse("0123456789abcdef").unwrap();
    let guest = PeerId::parse("fedcba9876543210").unwrap();
    host.set_offer_ref(&room, &guest, 1, q).unwrap();
    assert_eq!(host.offer_ref(&room, &guest, 1).unwrap(), Some(tip));
    assert!(!root.join("offered.txt").exists());
    assert!(!marker.exists(), "a hook or filter ran during a take");
}
