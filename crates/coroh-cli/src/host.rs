//! `coroh host`: the room, the iroh accept loop, the bridge, and a
//! line-mode client for the host.
//!
//! Task layout:
//! - **room loop** (one task) owns the [`Room`] state machine and the map of
//!   guest connections; every input funnels through one channel so ordering
//!   is total. It executes the room's effects and never blocks.
//! - **accept loop** turns each iroh connection into a reader task (frames →
//!   room loop) and a writer task (room frames → guest).
//! - **line loop** (this task) is the host's own client: stdin lines become
//!   [`RoomInput::HostLine`], frames for the host are printed (`lineio`).
//!
//! The room and accept loops do no line IO: the line loop talks to them only
//! through channels (`LoopIn` in, `HostMsg` out), so Phase 2's daemon can
//! replace the line loop alone. Stdin EOF stops input but keeps hosting;
//! Ctrl-C or SIGTERM ends the session.
//!
//! Hostile-guest bounds: Hello must arrive within [`HELLO_TIMEOUT`] and fit in
//! [`HELLO_MAX`] bytes; later guest frames are capped at [`GUEST_FRAME_MAX`];
//! at most [`MAX_PENDING`] connections may be pre-Hello at once; every write
//! to a guest has [`SEND_TIMEOUT`]; a guest whose queue fills is evicted and
//! its connection closed; a disconnected guest's connection is force-closed
//! after [`CLOSE_GRACE`] even if its writer is stuck.
//!
//! Connection generations guard against a peer reconnecting: stale readers'
//! frames and disconnects from an older connection are ignored.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use coroh_net::{FrameSender, HostEndpoint, NetOptions};
use coroh_proto::{EndpointId, GuestMsg, HostMsg, IdentityId, JoinRequest, RoomKind};
use coroh_room::{Effect, JoinCode, KnownPeer, Room, RoomConfig, RoomInput, Target};
use iroh::endpoint::Connection;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::{HostArgs, bridge, identity, keyfile, lineio};

/// Per-guest outbound queue (frames). A guest that falls this far behind on
/// room frames is evicted.
const GUEST_QUEUE: usize = 256;
/// Max time for one frame write to a guest before we give up on it.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
/// After `Disconnect`, how long the writer gets to flush before we close.
const CLOSE_GRACE: Duration = Duration::from_secs(3);
/// A connection must send Hello within this time.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// Max encoded size of a guest's Hello.
const HELLO_MAX: usize = 4 * 1024;
/// Max encoded size of any later guest frame (chat lines are ≤ 2000 chars).
const GUEST_FRAME_MAX: usize = 64 * 1024;
/// Max connections that haven't sent Hello yet.
const MAX_PENDING: usize = 32;

/// Into the room loop.
enum LoopIn {
    Connected {
        peer: EndpointId,
        generation: u64,
        out: mpsc::Sender<Out>,
        conn: Connection,
    },
    Guest {
        peer: EndpointId,
        generation: u64,
        msg: GuestMsg,
    },
    Disconnected {
        peer: EndpointId,
        generation: u64,
    },
    Input(RoomInput),
    Bridge(bridge::BridgeIn),
}

/// Into a guest writer task.
#[allow(clippy::large_enum_variant)] // HostMsg is big; these queues are short
enum Out {
    Msg(HostMsg),
    /// Finish the stream and close.
    Close,
}

struct GuestSlot {
    generation: u64,
    out: mpsc::Sender<Out>,
    conn: Connection,
}

pub async fn run(a: HostArgs) -> Result<()> {
    // Who's hosting (signs for each guest, and the host's chat lines), and
    // where: a saved room keeps its address (ticket); otherwise a fresh one
    // every session. A saved room is held for the whole session.
    let me_id = identity::resolve(a.identity.as_deref(), a.key.as_deref())?;
    let (room_key, _lock) = match &a.room {
        Some(name) => {
            let r = identity::room_load(name)?;
            let lock = identity::lock_for_hosting(&r.key_path, &format!("room {name}"))?;
            (Some(r.key), Some(lock))
        }
        None => (None, None),
    };
    let host_name = a.name.clone().unwrap_or_else(|| me_id.display.clone());
    let known_peers = identity::peers()?;
    let mut allow: HashSet<IdentityId> = HashSet::new();
    for spec in &a.allow {
        allow.insert(identity::resolve_peer(spec, &known_peers).context("--allow")?);
    }
    if let Some(f) = &a.allow_from_file {
        let text = std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?;
        allow.extend(identity::parse_allow_file(&text, &known_peers).with_context(|| f.display().to_string())?);
    }
    let known: HashMap<IdentityId, KnownPeer> =
        known_peers.into_iter().map(|p| (p.id, KnownPeer { label: p.label, kind: p.kind })).collect();

    // Ctrl-C and SIGTERM end the session. Listen before announcing
    // anything, so a signal can't arrive before we handle it.
    let mut sigint = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut sigterm = signal(SignalKind::terminate()).context("listening for SIGTERM")?;

    // Broadcast chat as JSON lines to local clients (see bridge.rs).
    let bridge_dir = bridge::BridgeDir::create()?;

    eprintln!("coroh: starting iroh endpoint…");
    let endpoint = Arc::new(
        HostEndpoint::bind(NetOptions {
            secret_key: room_key,
            no_relay: a.no_relay,
        })
        .await
        .context("binding iroh endpoint")?,
    );
    let me = endpoint.peer_id();
    let ticket = endpoint
        .ticket()
        .await
        .context("building ticket")?
        .to_string();
    let code = a.join_code.then(JoinCode::random);
    let ticket_file = a.ticket_file.clone();
    write_ticket_file(ticket_file.as_deref(), &ticket, code.as_ref())?;
    match &code {
        Some(code) => {
            eprintln!("coroh: share the ticket and the join code (ideally over different channels):\n");
            eprintln!("  ticket: {ticket}\n  code:   {code}\n");
        }
        None => {
            eprintln!("coroh: share this; guests show you a code, and you /admit it:\n");
            eprintln!("  coroh join {ticket}\n");
        }
    }

    let room = Room::new(RoomConfig {
        host: me,
        host_key: me_id.key.clone(),
        host_kind: me_id.kind,
        host_name: host_name.clone(),
        code: code.clone(),
        approve: code.is_none(),
        ticket: Some(ticket.clone()),
        allow,
        known,
        kind: RoomKind::Chat,
    });

    let (loop_tx, loop_rx) = mpsc::unbounded_channel::<LoopIn>();
    let (host_tx, host_rx) = mpsc::unbounded_channel::<HostMsg>();

    let (bridge_tx, mut bridge_rx) = mpsc::unbounded_channel();
    let bridge_task = bridge::serve(&bridge_dir.socket, bridge_tx)?;
    eprintln!("coroh: bridge socket: {}", bridge_dir.socket.display());
    let bridge_fwd = {
        let loop_tx = loop_tx.clone();
        tokio::spawn(async move {
            while let Some(b) = bridge_rx.recv().await {
                if loop_tx.send(LoopIn::Bridge(b)).is_err() {
                    break;
                }
            }
        })
    };
    let room_task = tokio::spawn(room_loop(room, loop_rx, host_tx, ticket.clone(), ticket_file));
    let accept_task = tokio::spawn(accept_loop(endpoint.clone(), loop_tx.clone()));

    eprintln!("coroh: hosting as {host_name}. Type to chat; /help lists commands; Ctrl-C ends the session.");
    line_loop(loop_tx, host_rx, &mut sigint, &mut sigterm).await;

    bridge_task.abort();
    bridge_fwd.abort();
    drop(bridge_dir);
    accept_task.abort();
    room_task.abort();
    if tokio::time::timeout(Duration::from_secs(3), endpoint.close())
        .await
        .is_err()
    {
        tracing::warn!("endpoint close timed out");
    }
    eprintln!("coroh: session ended.");
    Ok(())
}

/// `--ticket-file`: ticket on line 1, current join code on line 2.
fn write_ticket_file(path: Option<&std::path::Path>, ticket: &str, code: Option<&JoinCode>) -> Result<()> {
    match (path, code) {
        (Some(p), Some(code)) => keyfile::write_private(p, &format!("{ticket}\n{code}\n")),
        (Some(p), None) => keyfile::write_private(p, &format!("{ticket}\n")),
        (None, _) => Ok(()),
    }
}

// ---------------------------------------------------------------- room loop

struct Ctx {
    guests: HashMap<EndpointId, GuestSlot>,
    /// Frames for the host's own client.
    host_tx: mpsc::UnboundedSender<HostMsg>,
    ticket: String,
    ticket_file: Option<PathBuf>,
    /// Bridge watchers (`coroh bridge watch`): broadcast chat lines.
    watchers: Vec<mpsc::Sender<String>>,
}

async fn room_loop(
    mut room: Room,
    mut rx: mpsc::UnboundedReceiver<LoopIn>,
    host_tx: mpsc::UnboundedSender<HostMsg>,
    ticket: String,
    ticket_file: Option<PathBuf>,
) {
    let mut ctx = Ctx {
        guests: HashMap::new(),
        host_tx,
        ticket,
        ticket_file,
        watchers: Vec::new(),
    };

    while let Some(inp) = rx.recv().await {
        let input = match inp {
            LoopIn::Connected {
                peer,
                generation,
                out,
                conn,
            } => {
                if let Some(old) = ctx.guests.insert(
                    peer,
                    GuestSlot {
                        generation,
                        out,
                        conn,
                    },
                ) {
                    tracing::info!(%peer, "peer reconnected; closing older connection");
                    close_slot(old);
                    // Let the room forget the old session before the new one.
                    apply(&mut room, RoomInput::Disconnected { peer }, &mut ctx);
                }
                RoomInput::Connected { peer }
            }
            LoopIn::Guest {
                peer,
                generation,
                msg,
            } => {
                if ctx.guests.get(&peer).map(|g| g.generation) != Some(generation) {
                    continue;
                }
                RoomInput::Guest { peer, msg }
            }
            LoopIn::Disconnected { peer, generation } => {
                if ctx.guests.get(&peer).map(|g| g.generation) != Some(generation) {
                    continue;
                }
                ctx.guests.remove(&peer);
                RoomInput::Disconnected { peer }
            }
            LoopIn::Input(i) => i,
            LoopIn::Bridge(bridge::BridgeIn::Watch { after, tx }) => {
                let backlog = room
                    .chat_log()
                    .iter()
                    .filter(|e| after.is_none_or(|a| e.seq > a));
                if backlog
                    .map(bridge::entry_line)
                    .all(|l| tx.try_send(l).is_ok())
                {
                    ctx.watchers.push(tx);
                }
                continue;
            }
        };
        apply(&mut room, input, &mut ctx);
    }
}

/// Ask the writer to flush + finish; force-close after a grace period in case
/// it's stuck on a non-reading peer.
fn close_slot(slot: GuestSlot) {
    let GuestSlot { out, conn, .. } = slot;
    tokio::spawn(async move {
        let _ = tokio::time::timeout(CLOSE_GRACE, out.send(Out::Close)).await;
        tokio::time::sleep(CLOSE_GRACE).await;
        conn.close(0u32.into(), b"bye");
    });
}

fn apply(room: &mut Room, input: RoomInput, ctx: &mut Ctx) {
    let effects = room.handle(input, lineio::now_ms());
    // Broadcasts go to *joined* guests only; pending (pre-Hello) connections
    // are in `guests` too but must not see room traffic.
    let joined: HashSet<EndpointId> = room.members().into_iter().map(|m| m.peer).collect();
    let mut overflowed = Vec::new();

    let mut send = |peer: EndpointId, out: Out, guests: &HashMap<EndpointId, GuestSlot>| {
        if let Some(slot) = guests.get(&peer)
            && slot.out.try_send(out).is_err()
        {
            overflowed.push(peer);
        }
    };

    for eff in effects {
        match eff {
            Effect::Broadcast(msg) => {
                for p in ctx.guests.keys().filter(|p| joined.contains(p)) {
                    send(*p, Out::Msg(msg.clone()), &ctx.guests);
                }
                if let Some(line) = bridge::broadcast_line(&msg) {
                    // A full or gone watcher is dropped; it can watch again
                    // from its last seq.
                    ctx.watchers.retain(|w| w.try_send(line.clone()).is_ok());
                }
                let _ = ctx.host_tx.send(msg);
            }
            Effect::SendTo(Target::Host, msg) => {
                let _ = ctx.host_tx.send(msg);
            }
            Effect::SendTo(Target::Peer(p), msg) => send(p, Out::Msg(msg), &ctx.guests),
            Effect::Disconnect(p) => {
                if let Some(slot) = ctx.guests.remove(&p) {
                    close_slot(slot);
                }
            }
            Effect::RotateCode => {
                // Answer inline: the room denies every join until it has a
                // new code, so there's no window where the old one works.
                // The room tells the host the new code.
                let code = JoinCode::random();
                if let Err(e) = write_ticket_file(ctx.ticket_file.as_deref(), &ctx.ticket, Some(&code)) {
                    tracing::warn!("updating ticket file: {e:#}");
                }
                apply(room, RoomInput::SetJoinCode(code), ctx);
            }
            Effect::SavePeer { label, identity: id, replace } => {
                let text = match identity::add_peer(&label, id, replace) {
                    Ok(()) => format!("saved {id} as {label}: they show as {label} from now on"),
                    Err(e) => format!("couldn't save {label}: {e:#}"),
                };
                let _ = ctx.host_tx.send(HostMsg::Notice(text));
            }
        }
    }

    // Slow consumers: evict now, through the room, so a reconnect that's
    // already queued sees a consistent state.
    overflowed.sort();
    overflowed.dedup();
    for p in overflowed {
        if let Some(slot) = ctx.guests.remove(&p) {
            tracing::warn!(%p, "guest outbound queue full; evicting");
            slot.conn.close(1u32.into(), b"too slow");
            apply(room, RoomInput::Disconnected { peer: p }, ctx);
        }
    }
}

// ---------------------------------------------------------------- network

async fn accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>) {
    let pending = Arc::new(AtomicUsize::new(0));
    let mut generation = 0u64;
    while let Some(conn) = endpoint.accept().await {
        let peer = conn.peer;
        if pending.load(Ordering::SeqCst) >= MAX_PENDING {
            tracing::warn!(%peer, "too many pending connections; refusing");
            conn.conn.close(2u32.into(), b"busy");
            continue;
        }
        pending.fetch_add(1, Ordering::SeqCst);
        generation += 1;
        tracing::info!(%peer, generation, "guest connected");
        let (out_tx, out_rx) = mpsc::channel(GUEST_QUEUE);
        let coroh_net::HostConn {
            tx, mut rx, conn, ..
        } = conn;
        // Register before the reader can forward anything (same channel ⇒ ordered).
        if loop_tx
            .send(LoopIn::Connected {
                peer,
                generation,
                out: out_tx,
                conn: conn.clone(),
            })
            .is_err()
        {
            break;
        }
        tokio::spawn(guest_writer(peer, tx, out_rx, conn.clone()));
        let loop_tx = loop_tx.clone();
        let pending = pending.clone();
        tokio::spawn(async move {
            // First frame: small, and on a deadline.
            let first = tokio::time::timeout(HELLO_TIMEOUT, rx.recv_max(HELLO_MAX)).await;
            pending.fetch_sub(1, Ordering::SeqCst);
            let mut next = match first {
                Ok(Ok(Some(msg))) => Some(msg),
                Ok(Ok(None)) => None,
                Ok(Err(e)) => {
                    tracing::debug!(%peer, "bad first frame: {e}");
                    None
                }
                Err(_) => {
                    tracing::debug!(%peer, "no Hello within {HELLO_TIMEOUT:?}");
                    None
                }
            };
            while let Some(msg) = next.take() {
                if loop_tx
                    .send(LoopIn::Guest {
                        peer,
                        generation,
                        msg,
                    })
                    .is_err()
                {
                    break;
                }
                match rx.recv_max(GUEST_FRAME_MAX).await {
                    Ok(m) => next = m,
                    Err(e) => tracing::debug!(%peer, "read ended: {e}"),
                }
            }
            let _ = loop_tx.send(LoopIn::Disconnected { peer, generation });
            conn.close(0u32.into(), b"bye");
        });
    }
}

/// Writes room frames to one guest.
async fn guest_writer(peer: EndpointId, mut tx: FrameSender<HostMsg>, mut rx: mpsc::Receiver<Out>, conn: Connection) {
    let res: Result<(), String> = async {
        loop {
            match rx.recv().await {
                None | Some(Out::Close) => {
                    let _ = tokio::time::timeout(SEND_TIMEOUT, tx.finish()).await;
                    return Ok(());
                }
                Some(Out::Msg(m)) => send(&mut tx, &m).await?,
            }
        }
    }
    .await;
    if let Err(e) = res {
        tracing::debug!(%peer, "write ended: {e}");
    }
    conn.close(0u32.into(), b"bye");
}

/// One frame with a deadline, so a non-reading peer can't pin this task.
async fn send(tx: &mut FrameSender<HostMsg>, m: &HostMsg) -> Result<(), String> {
    match tokio::time::timeout(SEND_TIMEOUT, tx.send(m)).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("send timed out".into()),
    }
}

// ---------------------------------------------------------------- host client

/// The host's own line-mode client. Returns on Ctrl-C or SIGTERM (or if the
/// room loop is gone). Stdin EOF only stops input.
async fn line_loop(
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    mut host_rx: mpsc::UnboundedReceiver<HostMsg>,
    sigint: &mut tokio::signal::unix::Signal,
    sigterm: &mut tokio::signal::unix::Signal,
) {
    let mut lines = Some(lineio::stdin_lines());
    loop {
        tokio::select! {
            line = next_line(&mut lines) => match line {
                Some(text) => {
                    if loop_tx.send(LoopIn::Input(RoomInput::HostLine { text })).is_err() {
                        break;
                    }
                }
                None => lines = None,
            },
            msg = host_rx.recv() => match msg {
                Some(m) => show(m),
                None => break,
            },
            _ = sigint.recv() => break,
            _ = sigterm.recv() => break,
        }
    }
}

/// The next stdin line; pending forever once stdin is closed.
async fn next_line(lines: &mut Option<mpsc::Receiver<String>>) -> Option<String> {
    match lines {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Print a frame meant for the host.
fn show(m: HostMsg) {
    match m {
        HostMsg::Chat(e) => lineio::print_entry(&e),
        HostMsg::ChatHistory(h) => h.iter().for_each(lineio::print_entry),
        HostMsg::Notice(text) => lineio::print_notice(&text),
        HostMsg::JoinRequests(list) if !list.is_empty() => lineio::print_notice(&join_requests_text(&list)),
        // System lines already say who came and went, and what changed.
        _ => {}
    }
}

/// `asking to join: alice ✓ (1a2b3c4d), bob (5e6f7a8b) · /admit the code their screen shows`
fn join_requests_text(list: &[JoinRequest]) -> String {
    let who: Vec<String> = list
        .iter()
        .map(|r| {
            let known = if r.known { " ✓" } else { "" };
            let bot = if r.kind == coroh_proto::Kind::Bot { " (bot)" } else { "" };
            format!("{}{known}{bot} ({})", lineio::clean(&r.name), r.identity.short())
        })
        .collect();
    format!("asking to join: {} · /admit the code their screen shows", who.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use coroh_proto::{IdentityId, Kind};

    #[test]
    fn join_requests_name_who_and_how_to_admit() {
        let r = |name: &str, known, kind| JoinRequest {
            peer: EndpointId([9; 32]),
            identity: IdentityId([0x1a; 32]),
            kind,
            name: name.into(),
            known,
        };
        let text = join_requests_text(&[r("alice", true, Kind::Person), r("ci", false, Kind::Bot)]);
        assert_eq!(
            text,
            "asking to join: alice ✓ (1a1a1a1a), ci (bot) (1a1a1a1a) · /admit the code their screen shows"
        );
    }
}
