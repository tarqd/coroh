//! `coroh workspace add|status|release`: one-shot runs the mod's
//! `vcs.isolate`, `vcs.status` and `vcs.release` hooks make (Phase 3 plan,
//! section 6). Each prints one JSON object on stdout and exits; there is no
//! daemon involved, so they work after the room has ended.
//!
//! Every path is derived from `--data-dir` and `--name` by coroh-git
//! (`<data>/wt/<name>`); `--path` and the record file are cross-checks only.
//! A refusal prints `{"error": CODE, "message": TEXT}` and exits 1, with one
//! of the fixed codes of [`coroh_git::workspace::WsError::code`].
//!
//! `--pid` is the Claude Code process the run is for (the mod passes its
//! `CLAUDE_PID`): the session working in a copy holds it, and while another
//! live process holds it, `add` refuses `in_use`, `status` says `in_use`
//! and `release` keeps it. `hold` takes or (`--drop`) lets go of a copy.
//!
//! Deleting a released copy's files is left to a detached
//! `coroh workspace sweep` so a release fits the engine's exit budget; any
//! later run that succeeds starts that sweep again if `<data>/trash` still
//! holds something release put there. A refused run starts none: its
//! `--data-dir` may not be coroh's at all. The sweep also deletes the
//! staging folders a killed copy of a host's code left in `<data>/clone`
//! (`coroh_git::clone::sweep_stale`: every room's, each under its room's
//! lock; never a finished copy).
//!
//! `add` refuses a working copy that is coroh's copy of a host's code
//! (`clone_base`): a worktree of it would write the files the copy left
//! out.

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Subcommand;
use coroh_git::workspace::{self, Release, WsError};
use serde_json::{Value, json};

#[derive(clap::Args)]
pub struct WorkspaceArgs {
    #[command(subcommand)]
    pub cmd: WorkspaceCmd,
}

#[derive(Subcommand)]
pub enum WorkspaceCmd {
    /// Make the workspace: a branch `coroh/<stem>` at the HEAD of the
    /// working copy `--from`, checked out at `<data-dir>/wt/<name>`.
    Add {
        /// The mod's data folder (absolute).
        #[arg(long)]
        data_dir: PathBuf,
        /// The workspace's name: 1 to 40 of a-z, 0-9 and -.
        #[arg(long)]
        name: String,
        /// A folder in the working copy to branch from: its top, or a folder
        /// inside it (the search goes up to the first working copy's top and
        /// no further).
        #[arg(long)]
        from: PathBuf,
        /// Make nothing: answer the copy only if it is already there (and
        /// `--from` is in its repository), else refuse with `gone` or
        /// `no_record`.
        #[arg(long)]
        existing: bool,
        /// The Claude Code process that will work in the copy; it then
        /// holds it.
        #[arg(long)]
        pid: Option<i32>,
    },
    /// The workspace's state: changes, commits beyond its base, whether a
    /// release would remove it.
    Status {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        name: String,
        /// The asking Claude Code process (`in_use` is about the others).
        #[arg(long)]
        pid: Option<i32>,
    },
    /// Remove the workspace if it has no changes and no commits beyond its
    /// base (or whatever it has, with `--discard`).
    Release {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        name: String,
        /// The caller's idea of the workspace's path; must name the derived
        /// one, or nothing is removed.
        #[arg(long)]
        path: PathBuf,
        /// Remove it and its branch even with changes or commits.
        #[arg(long)]
        discard: bool,
        /// The asking Claude Code process: a copy another live process
        /// holds is kept.
        #[arg(long)]
        pid: Option<i32>,
    },
    /// Hold the workspace for the Claude Code process `--pid` (it works
    /// there), or with `--drop` let go of it.
    Hold {
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        pid: i32,
        #[arg(long)]
        drop: bool,
    },
    /// Delete what released workspaces left in `<data-dir>/trash`, and the
    /// staging folders killed copies of a host's code left in
    /// `<data-dir>/clone`.
    #[command(hide = true)]
    Sweep {
        #[arg(long)]
        data_dir: PathBuf,
    },
}

fn hex(id: impl std::fmt::Display) -> String {
    id.to_string()
}

fn answer(cmd: &WorkspaceCmd) -> Result<Value, WsError> {
    Ok(match cmd {
        WorkspaceCmd::Add {
            data_dir,
            name,
            from,
            existing,
            pid,
        } => {
            let a = if *existing {
                workspace::add_existing(data_dir, name, from, *pid)?
            } else {
                workspace::add(data_dir, name, from, *pid)?
            };
            json!({
                "path": a.path.to_string_lossy(),
                "branch": a.branch,
                "revision": hex(a.revision),
                "existing": a.existing,
            })
        }
        WorkspaceCmd::Status { data_dir, name, pid } => {
            let s = workspace::status(data_dir, name, *pid)?;
            json!({
                "path": s.path.to_string_lossy(),
                "exists": s.exists,
                "branch": s.branch,
                "recorded_branch": s.recorded_branch,
                "head": s.head.map(hex),
                "base": hex(s.base),
                "dirty": s.dirty,
                "changes": s.changes.iter().map(|c| json!({ "path": c.path, "state": c.state })).collect::<Vec<_>>(),
                "changes_more": s.changes_more,
                "unpublished": s.unpublished,
                "unpublished_more": s.unpublished_more,
                "recorded_tip": s.recorded_tip.map(hex),
                "in_use": s.in_use,
                "unfinished": s.unfinished,
                "releasable": s.releasable,
            })
        }
        WorkspaceCmd::Release {
            data_dir,
            name,
            path,
            discard,
            pid,
        } => match workspace::release(data_dir, name, path, *discard, *pid)? {
            Release::Released { branch_deleted, .. } => json!({
                "released": true,
                "branch_deleted": branch_deleted,
            }),
            Release::Kept { branch } => json!({
                "released": false,
                "kept": Release::kept_text(&branch),
                "branch": branch,
            }),
            Release::InUse => json!({
                "released": false,
                "in_use": true,
                "kept": Release::IN_USE_TEXT,
            }),
        },
        WorkspaceCmd::Hold {
            data_dir,
            name,
            pid,
            drop,
        } => json!({ "held": workspace::hold(data_dir, name, *pid, *drop)? }),
        WorkspaceCmd::Sweep { data_dir } => {
            // Both run, whichever fails.
            let trash = workspace::sweep_trash(data_dir);
            let staging = coroh_git::clone::sweep_stale(data_dir).map_err(clone_error);
            json!({ "removed": trash?, "staging_removed": staging? })
        }
    })
}

/// A copy's sweep error as a workspace refusal.
fn clone_error(e: coroh_git::clone::CloneError) -> WsError {
    use coroh_git::clone::CloneError;
    match e {
        CloneError::Place => WsError::BadDataDir,
        CloneError::Busy => WsError::Busy,
        CloneError::Git(e) => WsError::Git(e),
        CloneError::Io(e) => WsError::Io(e),
        other => WsError::Io(std::io::Error::other(other.code())),
    }
}

fn data_dir(cmd: &WorkspaceCmd) -> &Path {
    match cmd {
        WorkspaceCmd::Add { data_dir, .. }
        | WorkspaceCmd::Status { data_dir, .. }
        | WorkspaceCmd::Release { data_dir, .. }
        | WorkspaceCmd::Hold { data_dir, .. }
        | WorkspaceCmd::Sweep { data_dir } => data_dir,
    }
}

/// Start `coroh workspace sweep` in its own session, not waited for.
fn spawn_sweep(data_dir: &Path) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["workspace", "sweep", "--data-dir"])
        .arg(data_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid is async-signal-safe and touches no memory of ours.
    unsafe {
        cmd.pre_exec(|| {
            rustix::process::setsid()
                .map(drop)
                .map_err(std::io::Error::from)
        });
    }
    // Best effort: a later run starts it again.
    let _ = cmd.spawn();
}

pub fn run(a: WorkspaceArgs) -> Result<()> {
    let result = answer(&a.cmd);
    if result.is_ok()
        && !matches!(a.cmd, WorkspaceCmd::Sweep { .. })
        && workspace::trash_pending(data_dir(&a.cmd))
    {
        spawn_sweep(data_dir(&a.cmd));
    }
    match result {
        Ok(v) => {
            println!("{v}");
            Ok(())
        }
        Err(e) => {
            println!("{}", json!({ "error": e.code(), "message": e.to_string() }));
            eprintln!("coroh workspace: {e}");
            std::process::exit(1);
        }
    }
}
