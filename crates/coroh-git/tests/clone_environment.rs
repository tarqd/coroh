//! A guest's copy against the process environment: the guest's own git
//! configuration (found through `HOME`, `XDG_CONFIG_HOME` and the
//! `GIT_CONFIG_*` variables) defines a filter driver, a template folder, a
//! default branch, a hooks path and line-ending conversion, and none of
//! them applies to the copy. This changes the process environment, so it
//! is its own test binary with a single test.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use coroh_git::clone::{Begun, CloneLayout, CloneLimits, begin};
use coroh_git::{IngestLimits, RoomId, open};
use gix::object::tree::EntryKind;
use gix::refs::transaction::PreviousValue;

fn host_repo(root: &Path, files: &[(&str, &str)]) -> gix::ObjectId {
    std::fs::create_dir_all(root).unwrap();
    gix::init(root).unwrap();
    let opts = gix::open::Options::isolated().config_overrides(["user.name=t", "user.email=t@example.invalid"]);
    let repo = gix::open_opts(root, opts).unwrap();
    let mut ed = repo.edit_tree(gix::ObjectId::empty_tree(gix::hash::Kind::Sha1)).unwrap();
    for (path, body) in files {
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
        message: "host\n".into(),
        extra_headers: vec![],
    };
    let id = repo.write_object(&c).unwrap().detach();
    let branch = repo.head_name().unwrap().unwrap();
    repo.reference(branch, id, PreviousValue::Any, "host").unwrap();
    id
}

fn set(k: &str, v: impl AsRef<std::ffi::OsStr>) {
    // SAFETY: the only test in this binary; nothing else reads the
    // environment concurrently.
    unsafe { std::env::set_var(k, v) }
}

#[test]
fn no_user_filter_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let home = base.join("home");
    std::fs::create_dir_all(home.join("templates/hooks")).unwrap();
    std::fs::write(home.join("templates/hooks/post-checkout"), "#!/bin/sh\ntouch CANARY_HOOK\n").unwrap();
    let canary = base.join("canary");
    let config = format!(
        "[filter \"canary\"]\n\
         \tsmudge = sh -c 'touch {c}-smudge; cat'\n\
         \tclean = cat\n\
         \tprocess = sh -c 'touch {c}-process'\n\
         \trequired = true\n\
         [init]\n\
         \ttemplateDir = {t}\n\
         \tdefaultBranch = from-the-user\n\
         [core]\n\
         \tautocrlf = true\n\
         \thooksPath = {t}/hooks\n\
         \tsymlinks = true\n",
        c = canary.display(),
        t = home.join("templates").display(),
    );
    std::fs::write(home.join(".gitconfig"), &config).unwrap();
    std::fs::create_dir_all(home.join("git")).unwrap();
    std::fs::write(home.join("git").join("config"), &config).unwrap();
    set("HOME", &home);
    set("XDG_CONFIG_HOME", &home);
    set("GIT_CONFIG_GLOBAL", home.join(".gitconfig"));
    set("GIT_CONFIG_COUNT", "1");
    set("GIT_CONFIG_KEY_0", "filter.canary.smudge");
    set("GIT_CONFIG_VALUE_0", format!("sh -c 'touch {}-env; cat'", canary.display()));
    set("GIT_CONFIG_PARAMETERS", format!("'filter.canary.smudge'='touch {}-params'", canary.display()));
    set("GIT_TEMPLATE_DIR", home.join("templates"));

    let files = [
        (".gitattributes", "* filter=canary\n"),
        ("a.txt", "line one\nline two\n"),
        ("sub/b.txt", "b\n"),
    ];
    let host = base.join("host");
    let tip = host_repo(&host, &files);

    // The configuration is real: git itself runs the driver with it.
    let git_ok = Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success());
    if git_ok {
        let control = base.join("control");
        // Its checkout fails (the driver is required and does not speak the
        // protocol); that it started is what counts.
        let _ = Command::new("git")
            .args(["clone", "-q", host.to_str().unwrap(), control.to_str().unwrap()])
            .output()
            .unwrap();
        let ran: Vec<_> = std::fs::read_dir(&base)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("canary"))
            .map(|e| e.path())
            .collect();
        assert!(!ran.is_empty(), "the control did not run the driver: the test would prove nothing");
        for p in ran {
            std::fs::remove_file(p).unwrap();
        }
    } else {
        eprintln!("skipped the control run: no git on PATH");
    }

    let sender = open(&host, None).unwrap();
    let stop = AtomicBool::new(false);
    let mut pack = Vec::new();
    sender.build_pack(&[tip], &[], &stop).unwrap().write_to(&mut pack, &stop).unwrap();

    let data = base.join("data");
    let room = RoomId::parse("0123456789abcdef").unwrap();
    let layout = CloneLayout::to(&data, &room, &base.join("copy")).unwrap();
    let Begun::Making(m) = begin(&layout, &CloneLimits::default()).unwrap() else {
        panic!("a fresh place");
    };
    let q = m.repo().ingest(&mut &pack[..], tip, None, &IngestLimits::default(), &stop).unwrap();
    let made = m.finish(q, &stop).unwrap();

    let ran: Vec<_> = std::fs::read_dir(&base)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("canary"))
        .collect();
    assert!(ran.is_empty(), "a driver of the guest's ran: {ran:?}");
    // No conversion, no template, no hook, the coroh branch.
    assert_eq!(std::fs::read(made.path.join("a.txt")).unwrap(), b"line one\nline two\n");
    assert_eq!(std::fs::read(made.path.join("sub/b.txt")).unwrap(), b"b\n");
    let dot_git = made.path.join(".git");
    assert!(!dot_git.join("hooks").exists());
    assert!(!made.path.join("CANARY_HOOK").exists());
    assert_eq!(std::fs::read_to_string(dot_git.join("HEAD")).unwrap(), "ref: refs/heads/coroh/01234567\n");
    let cfg = std::fs::read_to_string(dot_git.join("config")).unwrap();
    assert!(cfg.contains("\tsymlinks = false\n"), "{cfg}");
    for word in ["filter", "autocrlf", "hooksPath", "template", "defaultBranch"] {
        assert!(!cfg.contains(word), "{word} in {cfg}");
    }
}
