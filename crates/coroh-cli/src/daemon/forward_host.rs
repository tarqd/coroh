//! Ports on the host daemon (protocol v10, port forwarding): the two steps
//! of sharing one, stopping them, what `/v1/state` and the feed show, and
//! the activity notice. The room holds the list and checks every forward
//! stream against it; `host/forward.rs` serves the streams.
//!
//! - The preview ([`probe`]) and the share's own check connect to the port
//!   on this machine's loopback (`127.0.0.1`, then `::1`). The family the
//!   share found is handed to the room's counters before the port goes on
//!   the list ([`FwdShared::consent`](crate::host::FwdShared::consent)),
//!   and every forward stream connects to that address only, so the
//!   address the consent names is the only one guests reach. Nothing is
//!   read or written on the check's connection; it is dropped at once.
//! - [`share`] widens, so the route has already checked the share's key. It
//!   is refused, with nothing shared, when nothing listens on the port now
//!   (`not_listening`), when a different loopback answers than the preview
//!   showed (`changed`: the person consented to the other one), when the
//!   room is not one where the host admits every guest (`open_room`), and
//!   past [`coroh_proto::forward::PORTS_MAX`] ports (`too_many`). A port
//!   already shared is no change.
//! - [`stop`] narrows: never refused, the token is enough.
//! - The `ports` exposure (one standing entry, the list now) is announced
//!   by each share that adds a port; a stop corrects its text in place, and
//!   the last one takes it down ([`restate`]).
//! - Each forwarded connection that opens is reported by the room
//!   ([`notifier`]); at most one notice a minute per guest identity and
//!   port goes on the feed, with the identity and the port: the guest's
//!   name is looked up when it is shown, and no byte of the connection is
//!   ever here.
//!
//! The routes and their shapes are in the module doc of [`super`].

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coroh_proto::IdentityId;
use coroh_room::{HostAction, HostActionError};
use serde_json::{Value, json};

use super::feed::{Feed, event};
use super::host_role::{self, Exposure, HostCtl, Mirror};
use crate::host::{Family, FwdNotify, probe_loopback};

/// The lowest port that can be shared: those below are system services,
/// not dev servers.
pub(crate) const PORT_MIN: u16 = 1024;
/// How long the preview and the share wait for the loopback connect.
pub(crate) const PROBE_WAIT: Duration = Duration::from_secs(2);
/// At most one activity notice per guest identity and port in this long.
const OPENED_EVERY: Duration = Duration::from_secs(60);

/// `port 3000` or `ports 3000, 5173`.
pub(crate) fn list_text(ports: &[u16]) -> String {
    let list = ports.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
    let s = if ports.len() == 1 { "" } else { "s" };
    format!("port{s} {list}")
}

/// The `ports` exposure text.
pub(crate) fn exposure_text(ports: &[u16]) -> String {
    format!("guests can reach your local {} as if they were on this machine", list_text(ports))
}

/// The activity notice's text (the guest's name is the reader's to add).
fn opened_text(port: u16) -> String {
    format!("a guest opened port {port}")
}

/// Why a share was refused, with nothing shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The room is not one where the host admits every guest.
    OpenRoom,
    /// Nothing listens on the port on this machine's loopback now.
    NotListening,
    /// A different loopback answers than the preview showed.
    Changed,
    /// [`coroh_proto::forward::PORTS_MAX`] ports are shared already.
    TooMany,
}

impl Refused {
    pub fn code(self) -> &'static str {
        match self {
            Refused::OpenRoom => "open_room",
            Refused::NotListening => "not_listening",
            Refused::Changed => "changed",
            Refused::TooMany => "too_many",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Refused::OpenRoom => "sharing a port needs a room where you admit every guest",
            Refused::NotListening => "nothing is listening on that port on this machine's loopback",
            Refused::Changed => {
                "a different loopback address answers on that port than the preview showed; preview it again"
            }
            Refused::TooMany => "at most 8 ports can be shared at once",
        }
    }
}

/// Why a share or a stop could not be made at all (rather than refused
/// with nothing shared, [`Refused`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PortsFailed {
    /// The room loop is gone: the room ended.
    Ended,
    /// The room refused for a reason the routes answer with its own code
    /// (none is reachable through them today).
    Room(HostActionError),
}

/// What listens on `port` on this machine's loopback: the family that
/// answered, or `None`.
pub(crate) async fn probe(port: u16) -> Option<Family> {
    probe_loopback(port, PROBE_WAIT).await
}

/// Share `port` with every guest admitted now or later, as the preview
/// showed it answering at `shown` (module doc). `Ok(Ok(list))`: the ports
/// shared now.
pub(crate) async fn share(ctl: &HostCtl, port: u16, shown: Family) -> Result<Result<Vec<u16>, Refused>, PortsFailed> {
    let _order = ctl.ports_lock.lock().await;
    if ctl.fwd.listed().contains(&port) {
        return Ok(Ok(ctl.fwd.listed()));
    }
    let found = match probe(port).await {
        None => return Ok(Err(Refused::NotListening)),
        Some(f) if f != shown => return Ok(Err(Refused::Changed)),
        Some(f) => f,
    };
    // The port keeps to `found` from the moment it is on the list.
    ctl.fwd.consent(port, found);
    let answer = host_role::action(ctl, HostAction::SharePort(port)).await;
    ctl.fwd.withdraw(port);
    match answer.map_err(|_| PortsFailed::Ended)? {
        Ok(()) => {}
        Err(HostActionError::OpenRoom) => return Ok(Err(Refused::OpenRoom)),
        Err(HostActionError::TooManyPorts) => return Ok(Err(Refused::TooMany)),
        Err(e) => return Err(PortsFailed::Room(e)),
    }
    // The room loop answered after updating the counters' list, so the
    // port has its entry now.
    ctl.fwd.note(port, Some(found));
    let list = ctl.fwd.listed();
    ctl.expose(Exposure::Ports(list.clone()));
    Ok(Ok(list))
}

/// Stop sharing `port` (`None`: every port). The ports shared after it.
pub(crate) async fn stop(ctl: &HostCtl, port: Option<u16>) -> Result<Vec<u16>, PortsFailed> {
    let _order = ctl.ports_lock.lock().await;
    host_role::action(ctl, HostAction::StopPort(port))
        .await
        .map_err(|_| PortsFailed::Ended)?
        .map_err(PortsFailed::Room)?;
    let list = ctl.fwd.listed();
    restate(&ctl.mirror, &list);
    Ok(list)
}

/// Bring the standing `ports` exposure in line with `list` without
/// announcing anything: its text corrected, or the entry gone once nothing
/// is shared. Announcing is [`share`]'s.
pub(crate) fn restate(mirror: &Mutex<Mirror>, list: &[u16]) {
    let mut m = mirror.lock().unwrap();
    if list.is_empty() {
        m.exposure.retain(|(x, _)| !matches!(x, Exposure::Ports(_)));
    } else if let Some((x, _)) = m.exposure.iter_mut().find(|(x, _)| matches!(x, Exposure::Ports(_))) {
        *x = Exposure::Ports(list.to_vec());
    }
}

/// `ports` in a host's `/v1/state`: each shared port, ascending, with the
/// address it keeps to (`null` before it has one), whether the last
/// connect found a server, the connections open and the bytes each way.
pub(crate) fn ports_json(ctl: &HostCtl) -> Value {
    let ports: Vec<Value> = ctl
        .ports()
        .into_iter()
        .filter_map(|p| {
            ctl.fwd.counts(p).map(|c| {
                json!({
                    "port": p,
                    "address": c.family.map(Family::address),
                    "listening": c.listening,
                    "open": c.open,
                    "bytes_in": c.bytes_in,
                    "bytes_out": c.bytes_out,
                })
            })
        })
        .collect();
    json!(ports)
}

/// What the room tells of each forwarded connection that opens: an
/// activity notice on the feed, at most one a minute per guest identity
/// and port.
pub(crate) fn notifier(feed: Arc<Feed>) -> FwdNotify {
    let seen: Mutex<HashMap<(IdentityId, u16), Instant>> = Mutex::default();
    Arc::new(move |identity: IdentityId, port: u16| {
        let now = Instant::now();
        {
            let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
            if seen.get(&(identity, port)).is_some_and(|t| now.duration_since(*t) < OPENED_EVERY) {
                return;
            }
            seen.retain(|_, t| now.duration_since(*t) < OPENED_EVERY);
            seen.insert((identity, port), now);
        }
        feed.push(event(
            "notice",
            json!({
                "text": opened_text(port),
                "activity": "port_open",
                "identity": hex::encode(identity.0),
                "port": port,
            }),
        ));
    })
}

#[cfg(test)]
#[path = "forward_host_tests.rs"]
pub(super) mod tests;
