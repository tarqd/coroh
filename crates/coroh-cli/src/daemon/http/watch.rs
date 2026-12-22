//! The watch routes: this session's own watches and everyone else's
//! (`/v1/watches`), and the updates waiting for this session's Claude
//! (`/v1/updates`); [`watch`](crate::daemon::watch) keeps both. The route
//! table stays in [`super`].

use coroh_proto::{EndpointId, Member, Watch};
use coroh_room::RoomInput;
use hyper::StatusCode;
use serde_json::{Value, json};

use super::sync::framed_flag;
use super::{Reply, Resp, Sharing, bad_request, error, json_resp, ok_json, query_pairs, sharing, wrong_state};
use crate::daemon::Daemon;
use crate::daemon::changes::Changes;
use crate::daemon::feed::event;
use crate::daemon::watch::{self, Change, ChangeError, Room, Watching};
use crate::guest::GuestCmd;
use crate::host::LoopIn;

impl Sharing {
    fn watching(&self) -> &Watching {
        match self {
            Sharing::Host(ctl) => &ctl.watching,
            Sharing::Guest(ctl) => &ctl.watching,
        }
    }

    pub(super) fn changes(&self) -> &Changes {
        match self {
            Sharing::Host(ctl) => &ctl.changes,
            Sharing::Guest(ctl) => &ctl.changes,
        }
    }

    /// This daemon's own endpoint and the members now.
    fn members(&self) -> (Option<EndpointId>, Vec<Member>) {
        match self {
            Sharing::Host(ctl) => (Some(ctl.me), ctl.mirror.lock().unwrap().members.clone()),
            Sharing::Guest(ctl) => {
                let m = ctl.mirror.lock().unwrap();
                (m.me, m.members.clone())
            }
        }
    }

    /// Hand the room the whole own list; `false` if the room is gone.
    async fn send_watches(&self, list: Vec<Watch>) -> bool {
        match self {
            Sharing::Host(ctl) => ctl.loop_tx.send(LoopIn::Input(RoomInput::HostWatches(list))).is_ok(),
            Sharing::Guest(ctl) => ctl.send(GuestCmd::Watch(list)).await,
        }
    }
}

/// `GET /v1/watches[?framed=1|topics]`: what everyone watches; with
/// `framed`, the `<coroh-watches>` or the `<coroh-topics>` block (absent
/// while no other member has a topic).
pub(super) async fn watches(d: &Daemon, query: &str) -> Reply {
    let role = sharing(d).await?;
    let (mut framed, mut topics) = (false, false);
    for (k, v) in query_pairs(query)? {
        if k == "framed" {
            topics = v == "topics";
            framed = !topics && framed_flag(&v)?;
        }
    }
    let (me, members) = role.members();
    let Some(me) = me else { return Err(wrong_state("not in the room")) };
    let (w, room) = (role.watching(), Room { me, members: &members });
    let mut out = w.json(room);
    if framed {
        out["framed"] = json!(w.framed(room));
    }
    if topics && let Some(a) = w.framed_topics(room) {
        out["framed"] = json!(d.spill.text(a).await);
    }
    Ok(ok_json(out))
}

fn bad_watch(e: coroh_proto::WatchError) -> Resp {
    let (reason, message) = watch::refusal(e);
    json_resp(
        StatusCode::BAD_REQUEST,
        &json!({ "error": { "code": "bad_watch", "reason": reason, "message": message } }),
    )
}

fn parse_change(body: &Value) -> std::result::Result<Change, &'static str> {
    let field = |k: &str| body.get(k).filter(|v| !v.is_null());
    match (field("add"), field("remove"), field("clear")) {
        (Some(add), None, None) => watch::parse(add).map(Change::Add),
        (None, Some(id), None) => {
            let id = id.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("remove: a watch's id is required")?;
            let by_person = match field("by").map(Value::as_str) {
                None => false,
                Some(Some("person")) => true,
                Some(_) => return Err("by: person, or left out"),
            };
            Ok(Change::Remove { id, by_person })
        }
        (None, None, Some(Value::Bool(true))) => Ok(Change::Clear),
        _ => Err("give one of add, remove or clear: true"),
    }
}

/// `POST /v1/watches`: change this session's own list and tell the room the
/// whole of it.
pub(super) async fn change(d: &Daemon, body: Value) -> Reply {
    let role = sharing(d).await?;
    let change = parse_change(&body).map_err(|why| bad_request("bad_request", why))?;
    let w = role.watching();
    let _order = w.order.lock().await;
    let list = w.change(change).map_err(|e| match e {
        ChangeError::Bad(e) => bad_watch(e),
        ChangeError::NoSuchWatch => error(StatusCode::NOT_FOUND, "no_such_watch", "no watch of this session has that id"),
    })?;
    if !role.send_watches(list).await {
        return Err(wrong_state("the room has ended"));
    }
    let mine = w.mine_json();
    d.feed.push(event("watches", json!({ "mine": mine })));
    Ok(ok_json(json!({ "ok": true, "mine": mine })))
}

/// `GET /v1/updates[?framed=1]`: what waits for this session's Claude. It
/// removes nothing: [`ack`] does, given this answer's `upto` (with `framed`,
/// the last update that the block or its file has).
pub(super) async fn updates(d: &Daemon, query: &str) -> Reply {
    let role = sharing(d).await?;
    let mut framed = false;
    for (k, v) in query_pairs(query)? {
        if k == "framed" {
            framed = framed_flag(&v)?;
        }
    }
    Ok(ok_json(role.watching().updates(framed.then_some(&*d.spill))))
}

/// `POST /v1/updates/ack {upto}`: the items up to `upto` were handed over.
pub(super) async fn ack(d: &Daemon, body: Value) -> Reply {
    let role = sharing(d).await?;
    let upto = body
        .get("upto")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad_request("bad_request", "upto: a whole number is required"))?;
    Ok(ok_json(json!({ "ok": true, "left": role.watching().ack(upto) })))
}
