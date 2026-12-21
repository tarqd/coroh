//! The offer routes (protocol v11): the host's `/v1/offers*` (the switch,
//! the list, taking and dropping, [`offer_host`]) and the guest's
//! `/v1/offer*` (the switch, a preview, an offer, withdrawing,
//! [`offer_guest`]). The route table stays in [`super`].

use std::time::Duration;

use hyper::StatusCode;
use serde_json::{Value, json};

use super::sync::{data_dir_ok, framed_flag};
use super::{Reply, Resp, bad_request, error, guest_ctl, host_ctl, json_resp, ok_json, query_pairs, token_eq, wrong_state};
use crate::daemon::Daemon;
use crate::daemon::guest_role::GuestState;
use crate::daemon::offer_guest::{self, OfferFail};
use crate::daemon::offer_host::{self, AcceptRefused, TAKE_WAIT_MAX_S, TakeFailure};

fn take_failure(f: TakeFailure) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
    error(status, f.code(), f.message())
}

fn offer_failure(f: OfferFail) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
    error(status, f.code(), f.message())
}

/// `{on: bool}` of a switch route.
fn on_field(body: &Value) -> std::result::Result<bool, Resp> {
    body.get("on").and_then(Value::as_bool).ok_or_else(|| bad_request("bad_request", "on: true or false"))
}

/// An offer number field: 1 to `u32::MAX`.
fn id_field(body: &Value, k: &str) -> std::result::Result<Option<u32>, Resp> {
    match body.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or_else(|| bad_request("bad_request", &format!("{k}: a positive whole number is required"))),
    }
}

/// `{id}` or `{all: true}`: `Some(id)` or `None` for all.
fn one_or_all(body: &Value, k: &str) -> std::result::Result<Option<u32>, Resp> {
    let all = matches!(body.get("all"), Some(Value::Bool(true)));
    match (id_field(body, k)?, all) {
        (Some(id), false) => Ok(Some(id)),
        (None, true) => Ok(None),
        _ => Err(bad_request("bad_request", &format!("give {k} or all: true"))),
    }
}

// ------------------------------------------------------------------ host

/// `GET /v1/offers[?framed=1]` (host): the switch, the list, the room's
/// budget; with `framed`, the `<coroh-offer kind="list">` block.
pub(super) async fn offers_list(d: &Daemon, query: &str) -> Reply {
    let mut framed = false;
    for (k, v) in query_pairs(query)? {
        if k == "framed" {
            framed = framed_flag(&v)?;
        }
    }
    let ctl = host_ctl(d).await?;
    let o = &ctl.offers;
    let reason = o.unavailable();
    let members = ctl.mirror.lock().unwrap().members.clone();
    let guests = members.iter().filter(|m| m.role == coroh_proto::Role::Guest).count();
    let mut v = json!({
        "available": reason.is_none(),
        "reason": reason,
        "root": o.root(),
        "accept": o.accepting(),
        "guests": guests,
        "offers": o.list_json(),
        "kept_bytes": o.kept(),
        "room_bytes": o.room_bytes(),
    });
    if framed {
        v["framed"] = json!(o.list_frame(&members));
    }
    Ok(ok_json(v))
}

/// `POST /v1/offers/accept {on, grant_key?}` (host). On widens what the
/// room accepts: the share's grant key (403 `grant_key`), a repository
/// that can take commits and a room where the host admits every guest
/// (409 `offers_unavailable` with the reason). Off needs the token only.
pub(super) async fn offers_accept(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let on = on_field(&body)?;
    if on {
        let given = body.get("grant_key").and_then(Value::as_str).unwrap_or_default();
        let held = ctl.grant_key.as_deref().unwrap_or_default();
        if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
            return Err(error(
                StatusCode::FORBIDDEN,
                "grant_key",
                "taking work from guests needs the key the share was made with; only the session that shared holds it",
            ));
        }
    }
    match offer_host::set_accept(&ctl, on).await {
        Ok(accept) => Ok(ok_json(json!({ "ok": true, "accept": accept }))),
        Err(AcceptRefused::Ended) => Err(wrong_state("the room has ended")),
        Err(AcceptRefused::Reason(reason)) => Err(json_resp(
            StatusCode::CONFLICT,
            &json!({ "error": {
                "code": "offers_unavailable",
                "reason": reason,
                "message": "this session can't take work from guests here",
            } }),
        )),
    }
}

/// `POST /v1/offers/take {id}` (host): 202 with the take (a running take
/// of the same offer is answered, `new: false`).
pub(super) async fn offers_take(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let id = id_field(&body, "id")?.ok_or_else(|| bad_request("bad_request", "id: a positive whole number is required"))?;
    let (job, new) = offer_host::start(&ctl, id).await.map_err(take_failure)?;
    Ok(json_resp(StatusCode::ACCEPTED, &json!({ "take": job.json(), "new": new })))
}

/// `GET /v1/offers/take[?wait=<s>][&framed=1]` (host): the last take,
/// after waiting up to `wait` seconds (at most 25) for it to finish; with
/// `framed` and a finished take, its `<coroh-offer kind="take">` block.
pub(super) async fn offers_take_job(d: &Daemon, query: &str) -> Reply {
    let (mut wait, mut framed) = (0, false);
    for (k, v) in query_pairs(query)? {
        match k.as_str() {
            "wait" => {
                wait = v
                    .parse::<u64>()
                    .map_err(|_| bad_request("bad_query", "wait: a whole number is required"))?
                    .min(TAKE_WAIT_MAX_S)
            }
            "framed" => framed = framed_flag(&v)?,
            _ => {}
        }
    }
    let ctl = host_ctl(d).await?;
    let Some(job) = ctl.offers.current() else {
        return Ok(ok_json(json!({ "take": null })));
    };
    if wait > 0 && job.running() {
        let _attached = d.activity.waiting();
        job.wait(Duration::from_secs(wait)).await;
    }
    let mut v = json!({ "take": job.json() });
    if framed {
        let members = ctl.mirror.lock().unwrap().members.clone();
        if let Some(f) = job.frame(&members) {
            v["framed"] = json!(f);
        }
    }
    Ok(ok_json(v))
}

/// `POST /v1/offers/take/cancel` (host): narrows, the token is enough.
pub(super) async fn offers_take_cancel(d: &Daemon) -> Reply {
    let ctl = host_ctl(d).await?;
    Ok(ok_json(json!({ "cancelled": offer_host::cancel(&ctl) })))
}

/// `POST /v1/offers/drop {id} | {all: true}` (host): a taken offer's ref is
/// deleted first. Narrows: the token is enough.
pub(super) async fn offers_drop(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let which = one_or_all(&body, "id")?;
    let dropped = offer_host::drop_offers(&ctl, which).await.map_err(take_failure)?;
    Ok(ok_json(json!({ "ok": true, "dropped": dropped })))
}

// ----------------------------------------------------------------- guest

/// `POST /v1/offer/allow {on, join_key?}` (guest). On widens what this
/// machine exposes: the join's key (403 `join_key`), a joined room (409
/// `wrong_state`), a join the host person pressed (403 `rejoin`). Off needs
/// the token only and withdraws every open offer.
pub(super) async fn offer_allow(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let on = on_field(&body)?;
    if on {
        let given = body.get("join_key").and_then(Value::as_str).unwrap_or_default();
        let held = ctl.join_key.as_deref().unwrap_or_default();
        if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
            return Err(error(
                StatusCode::FORBIDDEN,
                "join_key",
                "offering work needs the key the join was made with; only the session that joined holds it",
            ));
        }
        if ctl.state() != GuestState::Joined {
            return Err(wrong_state("not in the room"));
        }
        if !ctl.can_widen() {
            return Err(error(
                StatusCode::FORBIDDEN,
                "rejoin",
                "this join was not let in by the host's own press; leave and join again to offer work",
            ));
        }
    }
    offer_guest::allow(&ctl, &d.feed, on).await;
    Ok(ok_json(json!({ "ok": true, "allow": on })))
}

/// The commit and folders of an offer or a preview: `work_tree` is the
/// folder the session works in (it picks the checkout a missing commit is
/// read from), `data_dir` coroh's data folder (for this room's copy).
struct Pick {
    commit: Option<coroh_proto::Oid>,
    work_tree: Option<String>,
    data_dir: Option<String>,
}

fn pick(body: &Value) -> std::result::Result<Pick, Resp> {
    let bad = || bad_request("bad_request", "commit: 40 lowercase hex; work_tree, data_dir: absolute paths");
    let commit = match body.get("commit") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) => {
            let mut o = [0u8; 20];
            hex::decode_to_slice(s, &mut o).map_err(|_| bad())?;
            Some(o)
        }
        Some(_) => return Err(bad()),
    };
    let path = |k: &str| match body.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(p)) if data_dir_ok(p) => Ok(Some(p.clone())),
        Some(_) => Err(bad()),
    };
    Ok(Pick { commit, work_tree: path("work_tree")?, data_dir: path("data_dir")? })
}

/// `POST /v1/offer/preview {commit?, work_tree?, data_dir?}` (guest): what
/// an offer would send; sends nothing. A refusal about the commit (no base,
/// nothing new, too many, unrelated, too big, not a commit, not on a
/// branch) still names the
/// source and its folder (`error.source`, `error.root`): this machine's own
/// values, for the switch's consent.
pub(super) async fn offer_preview(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let p = pick(&body)?;
    let plan = match offer_guest::preview(&ctl, p.commit, (p.work_tree.clone(), p.data_dir.clone())).await {
        Ok(plan) => plan,
        Err(
            f @ (OfferFail::NoBase
            | OfferFail::NothingNew
            | OfferFail::TooMany
            | OfferFail::Unrelated
            | OfferFail::TooBig
            | OfferFail::BadCommit
            | OfferFail::NotOnBranch),
        ) => {
            let c = ctl.clone();
            let (tree, dir) = (p.work_tree, p.data_dir);
            let found = tokio::task::spawn_blocking(move || offer_guest::source_root(&c, tree.as_deref(), dir.as_deref()))
                .await
                .ok()
                .flatten();
            let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
            let mut err = json!({ "code": f.code(), "message": f.message() });
            if let Some((source, root)) = found {
                err["source"] = json!(source);
                err["root"] = json!(root);
            }
            return Err(json_resp(status, &json!({ "error": err })));
        }
        Err(f) => return Err(offer_failure(f)),
    };
    let mut v = plan.json();
    let s = ctl.offers.json(ctl.can_widen());
    v["allow"] = s["allow"].clone();
    v["host_open"] = s["host_open"].clone();
    Ok(ok_json(v))
}

/// `POST /v1/offer {commit?, work_tree?, data_dir?}` (guest): offer it.
pub(super) async fn offer_make(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let p = pick(&body)?;
    let (n, plan, new) = offer_guest::offer(&ctl, &d.feed, p.commit, (p.work_tree, p.data_dir)).await.map_err(offer_failure)?;
    let mut mine = plan.json();
    mine["n"] = json!(n);
    let list = ctl.offers.json(ctl.can_widen());
    if let Some(row) = list["list"].as_array().and_then(|l| l.iter().find(|r| r["n"] == json!(n))) {
        mine["state"] = row["state"].clone();
    }
    Ok(ok_json(json!({ "ok": true, "offer": mine, "new": new })))
}

/// `POST /v1/offer/withdraw {n} | {all: true}` (guest): narrows, the token
/// is enough.
pub(super) async fn offer_withdraw(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let which = one_or_all(&body, "n")?;
    let gone = offer_guest::withdraw(&ctl, &d.feed, which).await;
    Ok(ok_json(json!({ "ok": true, "withdrawn": gone })))
}
