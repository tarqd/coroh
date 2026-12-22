//! The `/v1/sync/*` routes: the host's code grant and the guest's SYNC,
//! fetch and copy calls. The route table stays in [`super`].

use std::path::{Component, Path};
use std::time::Duration;

use hyper::StatusCode;
use serde_json::{Value, json};

use super::{Reply, Resp, bad_request, code_unavailable, error, failure, guest_ctl, host_ctl, json_resp, ok_json, query_pairs, token_eq, wrong_state};
use crate::daemon::limit::{Limit, RAISED_MAX};
use crate::daemon::{Daemon, RoleState};
use crate::daemon::clone_guest::{self, CloneFailure, Started};
use crate::daemon::fetch_guest;
use crate::daemon::guest_role::{GuestCtl, GuestState};
use crate::daemon::host_role::{self, HostCtl};
use crate::daemon::sync_guest;

/// A share's `grant_key`: 32 to 128 of `[A-Za-z0-9_-]`.
pub(super) fn grant_key_ok(k: &str) -> bool {
    (32..=128).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The share's `grant_key` in the body, or 403: `what` says what needs it.
fn need_grant_key(ctl: &HostCtl, body: &Value, what: &str) -> std::result::Result<(), Resp> {
    let given = body.get("grant_key").and_then(Value::as_str).unwrap_or_default();
    let held = ctl.grant_key.as_deref().unwrap_or_default();
    if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
        return Err(error(
            StatusCode::FORBIDDEN,
            "grant_key",
            &format!("{what} needs the key the share was made with; only the session that shared holds it"),
        ));
    }
    Ok(())
}

/// Whether the body has the key the join was made with (never, for a join
/// made without one).
fn join_key_ok(ctl: &GuestCtl, body: &Value) -> bool {
    let given = body.get("join_key").and_then(Value::as_str).unwrap_or_default();
    let held = ctl.join_key.as_deref().unwrap_or_default();
    !held.is_empty() && token_eq(given.as_bytes(), held.as_bytes())
}

/// `POST /v1/limit {transfer: "default" | "off" | <bytes>, grant_key? |
/// join_key?}` (host or guest): this person's size warning
/// ([`Limit`]) for the room. Raising it or turning it off needs the
/// key the share (403 `grant_key`) or the join (403 `join_key`) was made
/// with; back to the default needs the token only. It widens nothing for
/// anyone else, so a join the host let in by itself may too. Answers
/// `{ok, limit}` as state shows it.
pub(super) async fn limit(d: &Daemon, body: Value) -> Reply {
    const WHAT: &str = "changing the size warning";
    let guest = matches!(&*d.role.lock().await, RoleState::Guest(_));
    let to = |body: &Value| match body.get("transfer") {
        Some(Value::String(s)) if s == "default" => Ok(Limit::Default),
        Some(Value::String(s)) if s == "off" => Ok(Limit::Off),
        Some(v) if v.as_u64().is_some_and(|n| (1..=RAISED_MAX).contains(&n)) => {
            Ok(Limit::Raised(v.as_u64().expect("looked at")))
        }
        _ => Err(bad_request("bad_request", "transfer: \"default\", \"off\" or a size of 1 to 2^50 bytes")),
    };
    let to = if guest {
        let ctl = guest_ctl(d).await?;
        if ctl.state() == GuestState::Ended {
            return Err(wrong_state("the room has ended"));
        }
        let to = to(&body)?;
        if to != Limit::Default && !join_key_ok(&ctl, &body) {
            return Err(error(
                StatusCode::FORBIDDEN,
                "join_key",
                &format!("{WHAT} needs the key the join was made with; only the session that joined holds it"),
            ));
        }
        ctl.fetch.limit.set(to);
        to
    } else {
        let ctl = host_ctl(d).await?;
        let to = to(&body)?;
        if to != Limit::Default {
            need_grant_key(&ctl, &body, WHAT)?;
        }
        ctl.offers.limit.set(to);
        // Which open offers are over it has changed.
        ctl.offers.push_offers();
        to
    };
    Ok(ok_json(json!({ "ok": true, "limit": to.json() })))
}

/// `POST /v1/sync/grant` (host): `{commits?, uncommitted?, grant_key?}`,
/// the person's two switches (`commits`: code sharing as a whole). Both are
/// on from the share. Turning one back on (any `true`) needs the share's
/// `grant_key` (403 `grant_key` otherwise, and always for a share made
/// without one); turning one off needs the token only. Answers the grant
/// that makes, and why the uncommitted level is not in it if the repository
/// refuses it now.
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
        need_grant_key(&ctl, &body, "turning code sharing back on")?;
    }
    match host_role::set_grant(&ctl, commits, uncommitted)
        .await
        .map_err(|_| wrong_state("the room has ended"))?
    {
        Ok(g) => {
            let why = ctl.code.host().and_then(|h| h.uncommitted_reason());
            Ok(ok_json(json!({
                "ok": true,
                "grant": host_role::grant_json(g),
                "uncommitted_reason": why.map(|r| r.code()),
            })))
        }
        Err(reason) => Err(code_unavailable(reason)),
    }
}

/// `POST /v1/sync/clones {allow, grant_key?}` (host): the person's one box:
/// whether guests outside this repository may take a full clone of it (and
/// read the uncommitted level, if shared). Allowing needs the share's
/// `grant_key`; stopping needs the token only.
pub(super) async fn sync_clones(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let allow = match body.get("allow") {
        Some(Value::Bool(b)) => *b,
        _ => return Err(bad_request("bad_request", "allow: true or false is required")),
    };
    if allow {
        need_grant_key(&ctl, &body, "allowing full clones")?;
    }
    match host_role::set_clones(&ctl, allow)
        .await
        .map_err(|_| wrong_state("the room has ended"))?
    {
        Ok(()) => Ok(ok_json(json!({ "ok": true, "clones": allow }))),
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
    let resp = sync_guest::ask(&ctl, &coroh_proto::SyncReq::Status, d.sync_timing).await.map_err(sync_failure)?.resp;
    let code = ctl.mirror.lock().unwrap().code.clone();
    let mut v = sync_guest::files_answer(&code, &resp);
    if want_framed {
        v["framed"] = json!(d.spill.text(sync_guest::changes_frame(&host_name(&ctl), &code, &resp)).await);
    }
    Ok(ok_json(v))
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
    let got = sync_guest::ask(&ctl, &req, d.sync_timing).await.map_err(sync_failure)?;
    let (spill, host) = (d.spill.clone(), host_name(&ctl));
    // Up to 16 MiB of text is cleaned, framed and written.
    let answer = move || {
        let mut v = sync_guest::diff_answer(&got);
        if want_framed {
            v["framed"] = json!(spill.text_now(sync_guest::diff_frame(&host, path.as_deref(), &got)));
        }
        ok_json(v)
    };
    Ok(tokio::task::spawn_blocking(answer).await.expect("BUG: framing a diff panicked"))
}

/// A fetch could not start: its fixed code and sentence.
fn fetch_failure(f: fetch_guest::FetchFailure) -> Resp {
    failure(f.status(), f.json())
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
    if want_framed && let Some(a) = job.frame(&host_name(&ctl)) {
        v["framed"] = json!(d.spill.text(a).await);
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
    failure(f.status(), f.json())
}

/// An absolute path with no `.` or `..` part.
pub(super) fn folder_ok(p: &str) -> bool {
    let path = Path::new(p);
    path.is_absolute()
        && p.split('/').all(|part| part != "." && part != "..")
        && path.components().all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

/// `POST /v1/sync/clone {folder, data_dir, join_key}` (guest): a clone of
/// the host's repository in `folder`, staged in `<data_dir>/clone`. Checked
/// in this order, the first failure answering and nothing created before
/// the last passes: the join's key (403 `join_key`), the state (409
/// `wrong_state`), the host person's press (403 `rejoin`), the body (400
/// `bad_request` for `data_dir`, `bad_folder` for `folder`), then
/// [`clone_guest::start`]'s.
pub(super) async fn sync_clone(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    if !join_key_ok(&ctl, &body) {
        return Err(clone_failure(CloneFailure::JoinKey));
    }
    if ctl.state() != GuestState::Joined {
        return Err(clone_failure(CloneFailure::WrongState));
    }
    if !ctl.can_widen() {
        return Err(clone_failure(CloneFailure::Rejoin));
    }
    let path = |k: &str, bad: CloneFailure| match body.get(k) {
        Some(Value::String(p)) if folder_ok(p) => Ok(p.clone()),
        _ => Err(clone_failure(bad)),
    };
    let data_dir = path("data_dir", CloneFailure::BadRequest)?;
    let folder = path("folder", CloneFailure::BadFolder)?;
    match clone_guest::start(&ctl, Path::new(&data_dir), Path::new(&folder)).await.map_err(clone_failure)? {
        Started::Running(job) => Ok(json_resp(StatusCode::ACCEPTED, &json!({ "clone": job.json(), "new": false }))),
        Started::Exists { path, tip } => Ok(ok_json(json!({ "exists": true, "path": path, "tip": tip.to_string() }))),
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
    use super::folder_ok;

    #[test]
    fn a_folder_is_absolute_with_no_dot_parts() {
        for ok in ["/a", "/a/b", "/a/b/", "/a/.b", "/a/..b/c", "/a b/c"] {
            assert!(folder_ok(ok), "{ok}");
        }
        for bad in ["", "a", "a/b", "./a", "/a/./b", "/a/../b", "/a/..", "/a/.", "/.."] {
            assert!(!folder_ok(bad), "{bad}");
        }
    }
}
