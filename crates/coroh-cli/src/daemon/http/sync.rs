//! The `/v1/sync/*` routes: the host's code grant and the guest's SYNC,
//! fetch and copy calls. The route table stays in [`super`].

use std::path::{Component, Path};
use std::time::Duration;

use hyper::StatusCode;
use serde_json::{Value, json};

use super::{Reply, Resp, bad_request, code_unavailable, error, guest_ctl, host_ctl, json_resp, ok_json, query_pairs, token_eq, wrong_state};
use crate::daemon::Daemon;
use crate::daemon::clone_guest::{self, CloneFailure, Started};
use crate::daemon::fetch_guest;
use crate::daemon::guest_role::{GuestCtl, GuestState};
use crate::daemon::host_role;
use crate::daemon::sync_guest;
use crate::daemon::sync_host::Code;

/// `GET /v1/sync/preview` (host): what the first step of `/coroh code`
/// shows, all host-owned values.
pub(super) async fn sync_preview(d: &Daemon) -> Reply {
    let ctl = host_ctl(d).await?;
    let h = match &ctl.code {
        Code::Available(h) => h.clone(),
        Code::Unavailable(u) => {
            return Ok(ok_json(json!({
                "available": false,
                "reason": u.code(),
                "root": null,
                "head": null,
                "branch": null,
                "changed": null,
                "new_files": null,
                "uncommitted_reason": null,
            })));
        }
    };
    let root = h.root().to_string_lossy().into_owned();
    let p = tokio::task::spawn_blocking(move || h.preview())
        .await
        .map_err(|e| error(StatusCode::INTERNAL_SERVER_ERROR, "preview_failed", &format!("{e}")))?;
    if p.unavailable.is_none() {
        // Through the room too: a later grant only tells the room a HEAD
        // that differs from the mirror's.
        host_role::note_head(&ctl, p.head.clone());
    }
    Ok(ok_json(json!({
        "available": p.unavailable.is_none(),
        "reason": p.unavailable.map(|u| u.code()),
        "root": root,
        "head": p.head.head.map(hex::encode),
        "branch": p.head.branch,
        "changed": p.counts.map(|c| c.0),
        "new_files": p.counts.map(|c| c.1),
        "uncommitted_reason": p.uncommitted_reason.map(|r| r.code()),
    })))
}

/// A share's `grant_key`: 32 to 128 of `[A-Za-z0-9_-]`.
pub(super) fn grant_key_ok(k: &str) -> bool {
    (32..=128).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// `POST /v1/sync/grant` (host): `{commits?, uncommitted?, grant_key?}`
/// merged into the room's code grant. Turning a level on (any `true`) needs
/// the share's `grant_key` (403 `grant_key` otherwise, and always for a
/// share made without one); turning levels off needs the token only.
pub(super) async fn sync_grant(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let level = |k: &str| match body.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(bad_request("bad_request", &format!("{k}: true or false"))),
    };
    let commits = level("commits")?;
    let uncommitted = level("uncommitted")?;
    if commits == Some(true) || uncommitted == Some(true) {
        let given = body.get("grant_key").and_then(Value::as_str).unwrap_or_default();
        let held = ctl.grant_key.as_deref().unwrap_or_default();
        if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
            return Err(error(
                StatusCode::FORBIDDEN,
                "grant_key",
                "turning code sharing on needs the key the share was made with; only the session that shared holds it",
            ));
        }
    }
    match host_role::set_grant(&ctl, commits, uncommitted)
        .await
        .map_err(|_| wrong_state("the room has ended"))?
    {
        Ok(g) => Ok(ok_json(json!({ "ok": true, "grant": host_role::grant_json(g) }))),
        Err(reason) => Err(code_unavailable(reason)),
    }
}

/// `framed=1` or `framed=0` in a query (absent: 0).
pub(super) fn framed_flag(v: &str) -> std::result::Result<bool, Resp> {
    match v {
        "1" => Ok(true),
        "0" => Ok(false),
        _ => Err(bad_request("bad_query", "framed: 1 or 0")),
    }
}

/// A guest's SYNC call failed: its fixed code and sentence.
fn sync_failure(f: sync_guest::Failure) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::BAD_GATEWAY);
    error(status, f.code(), f.message())
}

/// The host's name as the guest role keeps it (cleaned and capped).
fn host_name(ctl: &GuestCtl) -> String {
    ctl.mirror.lock().unwrap().host_name.clone().unwrap_or_default()
}

/// `GET /v1/sync/files[?framed=1]` (guest): the host's changed files, asked
/// on a SYNC stream of the guest's own (see [`sync_guest`]).
pub(super) async fn sync_files(d: &Daemon, query: &str) -> Reply {
    let mut want_framed = false;
    for (k, v) in query_pairs(query)? {
        if k == "framed" {
            want_framed = framed_flag(&v)?;
        }
    }
    let ctl = guest_ctl(d).await?;
    let resp = sync_guest::ask(&ctl, &coroh_proto::SyncReq::Status, d.sync_timing).await.map_err(sync_failure)?;
    let code = ctl.mirror.lock().unwrap().code.clone();
    Ok(ok_json(sync_guest::files_answer(&host_name(&ctl), &code, &resp, want_framed)))
}

/// `GET /v1/sync/diff[?path=<p>][&framed=1]` (guest): the host's
/// uncommitted diff, of every changed file or of the one whose path is
/// exactly `p`.
pub(super) async fn sync_diff(d: &Daemon, query: &str) -> Reply {
    let mut want_framed = false;
    let mut path = None;
    for (k, v) in query_pairs(query)? {
        match k.as_str() {
            "framed" => want_framed = framed_flag(&v)?,
            "path" => path = Some(v),
            _ => {}
        }
    }
    if let Some(p) = &path
        && coroh_proto::sync::check_path(p.as_bytes()).is_err()
    {
        return Err(bad_request(
            "bad_query",
            &format!("path: 1 to {} bytes, no NUL", coroh_proto::sync::PATH_MAX),
        ));
    }
    let ctl = guest_ctl(d).await?;
    let req = coroh_proto::SyncReq::Diff { path: path.as_ref().map(|p| p.as_bytes().to_vec()) };
    let resp = sync_guest::ask(&ctl, &req, d.sync_timing).await.map_err(sync_failure)?;
    Ok(ok_json(sync_guest::diff_answer(&host_name(&ctl), path.as_deref(), &resp, want_framed)))
}

/// A fetch could not start: its fixed code and sentence.
fn fetch_failure(f: fetch_guest::FetchFailure) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
    error(status, f.code(), f.message())
}

/// `POST /v1/sync/fetch {uncommitted?}` (guest): start a fetch job (202),
/// or answer the one running (202, `running: true` already).
pub(super) async fn sync_fetch(d: &Daemon, body: Value) -> Reply {
    let uncommitted = match body.get("uncommitted") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_request("bad_request", "uncommitted: true or false")),
    };
    let ctl = guest_ctl(d).await?;
    let (job, new) = fetch_guest::start(&ctl, uncommitted).map_err(fetch_failure)?;
    Ok(json_resp(StatusCode::ACCEPTED, &json!({ "job": job.json(), "new": new })))
}

/// `GET /v1/sync/job[?wait=<s>][&framed=1]` (guest): the last fetch job,
/// after waiting up to `wait` seconds (at most 25) for it to finish. While
/// it waits the request counts as attached for the lease.
pub(super) async fn sync_job(d: &Daemon, query: &str) -> Reply {
    let mut wait = 0;
    let mut want_framed = false;
    for (k, v) in query_pairs(query)? {
        match k.as_str() {
            "wait" => {
                wait = v
                    .parse::<u64>()
                    .map_err(|_| bad_request("bad_query", "wait: a whole number is required"))?
                    .min(fetch_guest::JOB_WAIT_MAX_S)
            }
            "framed" => want_framed = framed_flag(&v)?,
            _ => {}
        }
    }
    let ctl = guest_ctl(d).await?;
    let Some(job) = ctl.fetch.current() else {
        return Ok(ok_json(json!({ "job": null })));
    };
    if wait > 0 && job.running() {
        let _attached = d.activity.waiting();
        job.wait(Duration::from_secs(wait)).await;
    }
    let mut v = json!({ "job": job.json() });
    if want_framed && let Some(f) = job.frame(&host_name(&ctl)) {
        v["framed"] = json!(f);
    }
    Ok(ok_json(v))
}

/// `POST /v1/sync/cancel` (guest): stop the running fetch job.
pub(super) async fn sync_cancel(d: &Daemon) -> Reply {
    let ctl = guest_ctl(d).await?;
    Ok(ok_json(json!({ "cancelled": fetch_guest::cancel(&ctl) })))
}

/// A copy could not start: its fixed code and sentence.
fn clone_failure(f: CloneFailure) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
    error(status, f.code(), f.message())
}

/// A copy's `data_dir`: absolute, with no `.` or `..` part.
pub(super) fn data_dir_ok(p: &str) -> bool {
    let path = Path::new(p);
    path.is_absolute()
        && p.split('/').all(|part| part != "." && part != "..")
        && path.components().all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

/// `POST /v1/sync/clone {data_dir, join_key, dry?}` (guest): a copy of the
/// host's committed code in `<data_dir>/clone/coroh-<room8>`. Checked in
/// this order, the first failure answering and nothing created before the
/// last passes: the join's key (403 `join_key`), the state (409
/// `wrong_state`), the host person's press (403 `rejoin`), the body (400
/// `bad_request`), then [`clone_guest::start`]'s. `dry` (the first step)
/// creates nothing.
pub(super) async fn sync_clone(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let given = body.get("join_key").and_then(Value::as_str).unwrap_or_default();
    let held = ctl.join_key.as_deref().unwrap_or_default();
    if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
        return Err(clone_failure(CloneFailure::JoinKey));
    }
    if ctl.state() != GuestState::Joined {
        return Err(clone_failure(CloneFailure::WrongState));
    }
    if !ctl.can_widen() {
        return Err(clone_failure(CloneFailure::Rejoin));
    }
    let data_dir = match body.get("data_dir") {
        Some(Value::String(p)) if data_dir_ok(p) => p.clone(),
        _ => return Err(clone_failure(CloneFailure::BadRequest)),
    };
    let dry = match body.get("dry") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(clone_failure(CloneFailure::BadRequest)),
    };
    match clone_guest::start(&ctl, Path::new(&data_dir), dry).await.map_err(clone_failure)? {
        Started::Running(job) if dry => Ok(ok_json(json!({ "running": true, "path": job.json()["path"] }))),
        Started::Running(job) => Ok(json_resp(StatusCode::ACCEPTED, &json!({ "clone": job.json(), "new": false }))),
        Started::Exists { path, tip, withheld } => {
            Ok(ok_json(json!({ "exists": true, "path": path, "tip": tip.to_string(), "withheld": withheld })))
        }
        Started::Free { path, last_error } => {
            Ok(ok_json(json!({ "exists": false, "path": path, "last_error": last_error })))
        }
        Started::New(job) => Ok(json_resp(StatusCode::ACCEPTED, &json!({ "clone": job.json(), "new": true }))),
    }
}

/// `GET /v1/sync/clone[?wait=<s>]` (guest): the last copy job, after
/// waiting up to `wait` seconds (at most 25) for it to finish; the wait
/// counts as attached for the lease. There is no frame for a copy.
pub(super) async fn sync_clone_job(d: &Daemon, query: &str) -> Reply {
    let mut wait = 0;
    for (k, v) in query_pairs(query)? {
        if k == "wait" {
            wait = v
                .parse::<u64>()
                .map_err(|_| bad_request("bad_query", "wait: a whole number is required"))?
                .min(fetch_guest::JOB_WAIT_MAX_S);
        }
    }
    let ctl = guest_ctl(d).await?;
    let Some(job) = ctl.fetch.current_clone() else {
        return Ok(ok_json(json!({ "clone": null })));
    };
    if wait > 0 && job.running() {
        let _attached = d.activity.waiting();
        job.wait(Duration::from_secs(wait)).await;
    }
    Ok(ok_json(json!({ "clone": job.json() })))
}

/// `POST /v1/sync/clone/cancel` (guest): stop the running copy. Narrows:
/// the token is enough.
pub(super) async fn sync_clone_cancel(d: &Daemon) -> Reply {
    let ctl = guest_ctl(d).await?;
    Ok(ok_json(json!({ "cancelled": clone_guest::cancel(&ctl) })))
}

#[cfg(test)]
mod tests {
    use super::data_dir_ok;

    #[test]
    fn a_data_dir_is_absolute_with_no_dot_parts() {
        for ok in ["/a", "/a/b", "/a/b/", "/a/.b", "/a/..b/c", "/a b/c"] {
            assert!(data_dir_ok(ok), "{ok}");
        }
        for bad in ["", "a", "a/b", "./a", "/a/./b", "/a/../b", "/a/..", "/a/.", "/.."] {
            assert!(!data_dir_ok(bad), "{bad}");
        }
    }
}
