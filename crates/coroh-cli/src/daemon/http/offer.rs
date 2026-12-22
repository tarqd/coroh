//! The offer routes (protocol v11): the host's `/v1/offers*` (the list,
//! taking and dropping, [`offer_host`]) and the guest's `/v1/offer*` (an
//! offer, withdrawing, [`offer_guest`]). Whether the host takes offers
//! follows its code sharing (`/v1/sync/grant`), not a route here. The route
//! table stays in [`super`].

use std::time::Duration;

use hyper::StatusCode;
use serde_json::{Value, json};

use super::sync::{data_dir_ok, framed_flag};
use super::{Reply, Resp, bad_request, error, guest_ctl, host_ctl, json_resp, ok_json, query_pairs};
use crate::daemon::Daemon;
use crate::daemon::offer_guest::{self, OfferFail};
use crate::daemon::offer_host::{self, TAKE_WAIT_MAX_S, TakeFailure};

fn take_failure(f: TakeFailure) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
    error(status, f.code(), f.message())
}

fn offer_failure(f: OfferFail) -> Resp {
    let status = StatusCode::from_u16(f.status()).unwrap_or(StatusCode::CONFLICT);
    error(status, f.code(), f.message())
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

/// `GET /v1/offers[?framed=1]` (host): whether offers are taken, the list,
/// the room's budget; with `framed`, the `<coroh-offer kind="list">` block.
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

/// The commit and folders of an offer: `work_tree` is the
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

/// `POST /v1/offer {commit?, work_tree?, data_dir?}` (guest): offer it,
/// after fetching the host's commits if none were yet.
pub(super) async fn offer_make(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let p = pick(&body)?;
    let _attached = d.activity.waiting();
    let (n, plan, new) = offer_guest::offer(&ctl, &d.feed, p.commit, (p.work_tree, p.data_dir)).await.map_err(offer_failure)?;
    let mut mine = plan.json();
    mine["n"] = json!(n);
    let list = ctl.offers.json();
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
