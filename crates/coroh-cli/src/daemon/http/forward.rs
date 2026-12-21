//! The `/v1/forward/*` routes: the host's shared ports (the steps of
//! `/coroh forward`, [`forward_host`]) and the guest's open ports
//! ([`crate::daemon::forward_guest`]). The route table stays in
//! [`super`].

use hyper::StatusCode;
use serde_json::{Value, json};

use super::{
    Reply, Resp, bad_request, error, guest_ctl, host_ctl, json_resp, ok_json, query_pairs, token_eq, wrong_state,
};
use crate::daemon::Daemon;
use crate::daemon::forward_guest::OpenError;
use crate::daemon::forward_host::{self, PORT_MIN, PortsFailed, Refused};
use crate::daemon::guest_role::{self, GuestState};
use crate::host::Family;

/// 400 `bad_port`: below [`PORT_MIN`] (or 0).
fn bad_port() -> Resp {
    bad_request("bad_port", "ports below 1024 can't be shared")
}

/// 409 `port_unavailable` with the reason.
pub(super) fn port_unavailable(r: Refused) -> Resp {
    json_resp(
        StatusCode::CONFLICT,
        &json!({ "error": { "code": "port_unavailable", "reason": r.code(), "message": r.message() } }),
    )
}

/// A port a share may name: [`PORT_MIN`] to 65535.
fn shareable(port: u16) -> std::result::Result<u16, Resp> {
    if port < PORT_MIN { Err(bad_port()) } else { Ok(port) }
}

/// A JSON port number: 0 to 65535 (`Err`: 400 `bad_request`). Which of
/// them a route takes is its own check.
fn port_field(v: Option<&Value>) -> std::result::Result<Option<u16>, Resp> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(n) => n
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| bad_request("bad_request", "port: a port number, 0 to 65535")),
    }
}

/// A share or stop that could not be made at all.
fn ports_failed(e: PortsFailed) -> Resp {
    match e {
        PortsFailed::Ended => wrong_state("the room has ended"),
        PortsFailed::Room(e) => super::action_error(e),
    }
}

/// `GET /v1/forward/preview?port=<n>` (host): what the first step of
/// `/coroh forward` shows, all host-owned values: whether anything listens
/// on the port on this machine's loopback, the address that answered,
/// whether it is shared already, and how many guests would get it (every
/// identity admitted and not kicked, online or not).
pub(super) async fn forward_preview(d: &Daemon, query: &str) -> Reply {
    let ctl = host_ctl(d).await?;
    let mut port = None;
    for (k, v) in query_pairs(query)? {
        if k == "port" {
            port = Some(v.parse::<u16>().map_err(|_| bad_request("bad_query", "port: a whole number from 1024 to 65535"))?);
        }
    }
    let port = shareable(port.ok_or_else(|| bad_request("bad_query", "port: a port number is required"))?)?;
    let found = forward_host::probe(port).await;
    // Who gets the port: every identity admitted and not kicked, online or
    // not (an offline one gets it back on reconnect with no notice).
    let guests = ctl.fwd.audience();
    Ok(ok_json(json!({
        "port": port,
        "listening": found.is_some(),
        "address": found.map(Family::address),
        "shared": ctl.ports().contains(&port),
        "guests": guests,
    })))
}

/// `POST /v1/forward {port, address, grant_key}` (host): share `port` as
/// the preview showed it answering at `address` (`127.0.0.1` or `::1`).
/// Widens, so it needs the share's `grant_key` (403 `grant_key` otherwise,
/// and always for a share made without one).
pub(super) async fn forward_share(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let port = port_field(body.get("port"))?.ok_or_else(|| bad_request("bad_request", "port: a whole number from 1024 to 65535"))?;
    let port = shareable(port)?;
    let shown = match body.get("address").and_then(Value::as_str) {
        Some("127.0.0.1") => Family::V4,
        Some("::1") => Family::V6,
        _ => return Err(bad_request("bad_request", "address: 127.0.0.1 or ::1, as the preview showed it")),
    };
    let given = body.get("grant_key").and_then(Value::as_str).unwrap_or_default();
    let held = ctl.grant_key.as_deref().unwrap_or_default();
    if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
        return Err(error(
            StatusCode::FORBIDDEN,
            "grant_key",
            "sharing a port needs the key the share was made with; only the session that shared holds it",
        ));
    }
    match forward_host::share(&ctl, port, shown).await.map_err(ports_failed)? {
        Ok(ports) => Ok(ok_json(json!({ "ok": true, "ports": ports }))),
        Err(r) => Err(port_unavailable(r)),
    }
}

/// `POST /v1/forward/stop {port?}` (host): stop sharing `port`, or every
/// port. Narrows, so the token is enough, and it is never refused.
pub(super) async fn forward_stop(d: &Daemon, body: Value) -> Reply {
    let ctl = host_ctl(d).await?;
    let port = port_field(body.get("port"))?;
    if port == Some(0) {
        return Err(bad_request("bad_port", "port 0 is never shared"));
    }
    let ports = forward_host::stop(&ctl, port).await.map_err(ports_failed)?;
    Ok(ok_json(json!({ "ok": true, "ports": ports })))
}

/// `POST /v1/forward/open {port, join_key, local}` (guest): open the
/// offered `port` on this machine's loopback, on `local`, the number the
/// Open button named (`null`: another number). Widens what reaches the
/// host from here, so it needs the join's `join_key` (403 `join_key`
/// otherwise, and always for a join made without one): the token is
/// readable by any process of this user, the key lives in the joining
/// session's memory only. And only a join the host let in by its person's
/// press may open (403 `rejoin` for one let in straight away, which can be
/// made with any key). 409 `changed` with the fresh `local` when the press
/// would take another number than the button named; nothing is opened.
pub(super) async fn forward_open(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let port = port_field(body.get("port"))?.ok_or_else(|| bad_request("bad_request", "port: a port number"))?;
    if port == 0 {
        return Err(bad_request("bad_port", "port 0 is never offered"));
    }
    let want = match body.get("local") {
        None => return Err(bad_request("bad_request", "local: the number the Open button named, or null for another")),
        Some(v) => port_field(Some(v))?,
    };
    let given = body.get("join_key").and_then(Value::as_str).unwrap_or_default();
    let held = ctl.join_key.as_deref().unwrap_or_default();
    if held.is_empty() || !token_eq(given.as_bytes(), held.as_bytes()) {
        return Err(error(
            StatusCode::FORBIDDEN,
            "join_key",
            "opening a port needs the key the join was made with; only the session that joined holds it",
        ));
    }
    if ctl.state() != GuestState::Joined {
        return Err(wrong_state("not in the room: a port opens once let in"));
    }
    if !ctl.can_open_ports() {
        return Err(error(
            StatusCode::FORBIDDEN,
            "rejoin",
            "the host let this join in without asking its person; to open a port, leave and join again",
        ));
    }
    let view = ctl.ports.open(port, want).await.map_err(|e| match e {
        OpenError::NotJoined => wrong_state("not in the room: a port opens once let in"),
        OpenError::NotOffered => error(StatusCode::NOT_FOUND, "not_offered", "the host doesn't share that port"),
        OpenError::Bind => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "bind_failed",
            "no free port on this machine's loopback could be taken for it",
        ),
        OpenError::Changed(local) => {
            guest_role::push_ports(&ctl, &d.feed);
            json_resp(
                StatusCode::CONFLICT,
                &json!({ "error": {
                    "code": "changed",
                    "message": "the number this port would take has changed; press Open again",
                    "local": local,
                } }),
            )
        }
    })?;
    guest_role::push_ports(&ctl, &d.feed);
    let host = ctl.mirror.lock().unwrap().host_identity;
    Ok(ok_json(json!({ "ok": true, "port": guest_role::port_json(&view, host) })))
}

/// `POST /v1/forward/close {port?}` (guest): close `port`, or every open
/// port: its listener goes at once and its connections are cut. Narrows,
/// so the token is enough, and it is never refused. `opened` is the ports
/// open after it.
pub(super) async fn forward_close(d: &Daemon, body: Value) -> Reply {
    let ctl = guest_ctl(d).await?;
    let port = port_field(body.get("port"))?;
    if port == Some(0) {
        return Err(bad_request("bad_port", "port 0 is never offered"));
    }
    let before = ctl.ports.view();
    let opened = ctl.ports.close(port);
    if before.iter().filter(|p| p.opened).count() != opened.len() {
        guest_role::push_ports(&ctl, &d.feed);
        // Freed numbers are worth a new prediction.
        guest_role::predict_soon(&ctl, &d.feed);
    }
    Ok(ok_json(json!({ "ok": true, "opened": opened })))
}
