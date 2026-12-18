//! `coroh host`: PTY + room + iroh accept loop + host TUI.
//!
//! Task layout:
//! - **room loop** (one task) owns the [`Room`] state machine and the map of
//!   guest connections; every input funnels through one channel so ordering
//!   is total. It executes the room's effects and never blocks.
//! - **delivery worker** (one task) delivers `@claude` messages strictly in
//!   order, one at a time, and reports status back to the room loop.
//! - **accept loop** turns each iroh connection into a reader task (frames →
//!   room loop) and a writer task (room frames + mirror stream → guest).
//! - **UI loop** (this task) draws the host TUI, feeds keys to the PTY / room.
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
use coroh_mirror::{CommandSpec, MirrorEvent, PtyHost, ScreenMirror};
use coroh_net::{FrameSender, HostEndpoint, NetOptions};
use coroh_proto::{DeliveryStatus, EndpointId, GridSize, GuestMsg, HostMsg, IdentityId, Role};
use coroh_room::delivery::{ClaudeSocket, ClaudeTarget, DeliveryAdapter, PtyStdin};
use coroh_room::{AgentMessage, Effect, JoinCode, KnownPeer, Room, RoomConfig, RoomInput, Target};
use coroh_tui::{ChatUi, UiAction};
use crossterm::event::Event;
use iroh::endpoint::Connection;
use tokio::sync::{broadcast, mpsc};

use crate::{DeliverMode, HostArgs, bridge, identity, keyfile, plugin, term};

/// Rows the TUI reserves below the agent pane before its first draw tells us
/// the real pane size (the bar).
const RESERVED_ROWS: u16 = coroh_tui::BAR_ROWS;
/// Wait for terminal resizes to settle before resizing the PTY.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(150);
/// Per-guest outbound queue (frames). A guest that falls this far behind on
/// room frames is evicted (the mirror stream has its own lag/resync path).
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
/// Max queued `@claude` deliveries.
const DELIVERY_QUEUE: usize = 64;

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

/// Into the host UI.
#[allow(clippy::large_enum_variant)] // HostMsg is big; these queues are short
enum UiIn {
    Msg(HostMsg),
    /// The join code changed (`/rotate`, `/kick`).
    Code(String),
    /// Open the invite card (`/invite` in Claude).
    ShowInvite,
}

/// Into a guest writer task.
#[allow(clippy::large_enum_variant)]
enum Out {
    Msg(HostMsg),
    /// Start (or restart) the mirror stream: snapshot, then output deltas.
    Mirror,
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

    // The coroh mod inside Claude streams the room's chat into its
    // transcript through this socket (see bridge.rs).
    let bridge_dir = bridge::BridgeDir::create()?;
    let mut env = vec![
        ("COROH".into(), "1".into()),
        ("TERM".into(), "xterm-256color".into()),
    ];
    env.push((
        "COROH_BRIDGE".into(),
        bridge_dir.socket.to_string_lossy().into_owned(),
    ));
    if let Ok(exe) = std::env::current_exe() {
        env.push(("COROH_BIN".into(), exe.to_string_lossy().into_owned()));
    }
    let spec = CommandSpec {
        program: a.agent.clone(),
        args: agent_args(&a)?,
        cwd: Some(std::env::current_dir().context("reading current directory")?),
        env,
    };

    let (cols, rows) = crossterm::terminal::size().context("reading terminal size")?;
    let grid = GridSize {
        rows: rows.saturating_sub(RESERVED_ROWS),
        cols,
    }
    .clamped();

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

    let pty = PtyHost::spawn(spec.clone(), grid, 1024)
        .with_context(|| format!("starting `{}` (is it installed and on PATH?)", spec.program))?;
    let deliverer = Deliverer::new(a.deliver, &spec, &pty, a.sessions_dir.clone())?;

    let room = Room::new(
        RoomConfig {
            host: me,
            host_key: me_id.key.clone(),
            host_kind: me_id.kind,
            host_name: host_name.clone(),
            code: code.clone(),
            approve: code.is_none(),
            ticket: Some(ticket.clone()),
            allow,
            known,
            summon: a.summon.into(),
        },
        pty.grid(),
    );

    let members = room.members();
    let (loop_tx, loop_rx) = mpsc::unbounded_channel::<LoopIn>();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiIn>();
    let (deliver_tx, deliver_rx) = mpsc::channel::<AgentMessage>(DELIVERY_QUEUE);

    let (bridge_tx, mut bridge_rx) = mpsc::unbounded_channel();
    let bridge_task = bridge::serve(&bridge_dir.socket, bridge_tx)?;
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
    let delivery_task = tokio::spawn(delivery_worker(deliverer, deliver_rx, loop_tx.clone()));
    let room_task = tokio::spawn(room_loop(
        room,
        loop_rx,
        ui_tx,
        deliver_tx,
        ticket.clone(),
        ticket_file,
    ));
    let accept_task = tokio::spawn(accept_loop(endpoint.clone(), loop_tx.clone(), pty.clone()));

    let result = ui_loop(
        pty.clone(),
        loop_tx,
        ui_rx,
        &ticket,
        code.as_ref(),
        members,
        a.summon.into(),
    )
    .await;

    pty.kill();
    bridge_task.abort();
    bridge_fwd.abort();
    drop(bridge_dir);
    accept_task.abort();
    room_task.abort();
    delivery_task.abort();
    if tokio::time::timeout(Duration::from_secs(3), endpoint.close())
        .await
        .is_err()
    {
        tracing::warn!("endpoint close timed out");
    }
    // The terminal is restored by now: say why the session ended.
    if let Some(why) = result? {
        eprintln!("coroh: {why}");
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

// ---------------------------------------------------------------- delivery

type PtyWriter = Box<dyn Fn(&[u8]) -> std::io::Result<()> + Send + Sync>;

fn is_claude(program: &str) -> bool {
    std::path::Path::new(program)
        .file_name()
        .is_some_and(|n| n == "claude")
}

/// The agent's argv: for `claude`, `--plugin-dir <coroh plugin>` first, then
/// the user's pass-through args.
fn agent_args(a: &HostArgs) -> Result<Vec<String>> {
    let mut args = Vec::new();
    if is_claude(&a.agent) && !a.no_plugin {
        let dir = match &a.plugin_dir {
            Some(d) => d
                .canonicalize()
                .with_context(|| format!("plugin dir {}", d.display()))?,
            None => plugin::materialize(&plugin::default_cache_base()?)
                .context("installing the coroh plugin")?,
        };
        let dir = dir
            .into_os_string()
            .into_string()
            .map_err(|d| anyhow::anyhow!("plugin dir is not UTF-8: {d:?}"))?;
        args.extend(["--plugin-dir".to_string(), dir]);
    }
    args.extend(a.claude_args.iter().cloned());
    Ok(args)
}

/// Enum dispatch over the delivery adapters (the trait isn't dyn-safe).
enum Deliverer {
    /// Resolve the Claude session lazily: its registry file appears only once
    /// Claude Code has started inside our PTY.
    Claude {
        sessions_dir: PathBuf,
        pid: u32,
    },
    Pty(PtyStdin<PtyWriter>),
    None,
}

impl Deliverer {
    fn new(
        mode: DeliverMode,
        spec: &CommandSpec,
        pty: &PtyHost,
        sessions_dir: Option<PathBuf>,
    ) -> Result<Self> {
        let mode = match mode {
            DeliverMode::Auto if is_claude(&spec.program) => DeliverMode::Claude,
            // PtyStdin lets guests type into the agent's terminal; never the
            // silent default for an unknown program.
            DeliverMode::Auto => {
                eprintln!(
                    "coroh: agent is not `claude`; @claude delivery is off. \
                     Use --deliver pty to type messages into its terminal."
                );
                DeliverMode::None
            }
            m => m,
        };
        Ok(match mode {
            DeliverMode::Claude => {
                let pid = pty
                    .child_pid()
                    .context("agent pid unknown; use --deliver pty")?;
                // Claude Code keeps its state in $CLAUDE_CONFIG_DIR when set,
                // else ~/.claude.
                let sessions_dir = match sessions_dir {
                    Some(d) => d,
                    None => match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
                        Some(d) => PathBuf::from(d),
                        None => PathBuf::from(std::env::var_os("HOME").context("HOME not set")?).join(".claude"),
                    }
                    .join("sessions"),
                };
                Deliverer::Claude { sessions_dir, pid }
            }
            DeliverMode::Pty => {
                eprintln!(
                    "coroh: --deliver pty: approved @claude lines are TYPED into the agent's terminal \
                     (no untrusted-peer tagging). Consider --summon approve."
                );
                let pty = pty.clone();
                Deliverer::Pty(PtyStdin {
                    write: Box::new(move |b: &[u8]| {
                        pty.write_input(b).map_err(std::io::Error::other)
                    }),
                    bracketed: false,
                })
            }
            DeliverMode::None => Deliverer::None,
            DeliverMode::Auto => unreachable!(),
        })
    }

    async fn deliver(&self, msg: &AgentMessage) -> DeliveryStatus {
        let res = match self {
            Deliverer::Claude { sessions_dir, pid } => {
                match ClaudeTarget::discover(sessions_dir, *pid) {
                    Ok(target) => ClaudeSocket::new(target).deliver(msg).await,
                    Err(e) => Err(e),
                }
            }
            Deliverer::Pty(p) => p.deliver(msg).await,
            Deliverer::None => {
                return DeliveryStatus::Failed {
                    reason: "delivery disabled in this room".into(),
                };
            }
        };
        match res {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(id = msg.id, "delivery failed: {e}");
                DeliveryStatus::Failed {
                    reason: e.to_string(),
                }
            }
        }
    }
}

/// One message at a time, in room order.
async fn delivery_worker(
    deliverer: Deliverer,
    mut rx: mpsc::Receiver<AgentMessage>,
    loop_tx: mpsc::UnboundedSender<LoopIn>,
) {
    while let Some(msg) = rx.recv().await {
        let status = deliverer.deliver(&msg).await;
        if loop_tx
            .send(LoopIn::Input(RoomInput::DeliveryUpdate {
                id: msg.id,
                status,
            }))
            .is_err()
        {
            break;
        }
    }
}

// ---------------------------------------------------------------- room loop

struct Ctx {
    guests: HashMap<EndpointId, GuestSlot>,
    ui_tx: mpsc::UnboundedSender<UiIn>,
    deliver_tx: mpsc::Sender<AgentMessage>,
    ticket: String,
    ticket_file: Option<PathBuf>,
    /// Bridge watchers (the mod's `coroh bridge watch`): broadcast chat lines.
    watchers: Vec<mpsc::Sender<String>>,
}

async fn room_loop(
    mut room: Room,
    mut rx: mpsc::UnboundedReceiver<LoopIn>,
    ui_tx: mpsc::UnboundedSender<UiIn>,
    deliver_tx: mpsc::Sender<AgentMessage>,
    ticket: String,
    ticket_file: Option<PathBuf>,
) {
    let mut ctx = Ctx {
        guests: HashMap::new(),
        ui_tx,
        deliver_tx,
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
            LoopIn::Bridge(bridge::BridgeIn::Invite) => {
                let _ = ctx.ui_tx.send(UiIn::ShowInvite);
                continue;
            }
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
    let effects = room.handle(input, term::now_ms());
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
                    // A full or gone watcher is dropped; the mod re-watches.
                    ctx.watchers.retain(|w| w.try_send(line.clone()).is_ok());
                }
                let _ = ctx.ui_tx.send(UiIn::Msg(msg));
            }
            Effect::SendTo(Target::Host, msg) => {
                let _ = ctx.ui_tx.send(UiIn::Msg(msg));
            }
            Effect::SendTo(Target::Peer(p), msg) => send(p, Out::Msg(msg), &ctx.guests),
            Effect::SendSnapshot(p) => send(p, Out::Mirror, &ctx.guests),
            Effect::Disconnect(p) => {
                if let Some(slot) = ctx.guests.remove(&p) {
                    close_slot(slot);
                }
            }
            Effect::RotateCode => {
                // Answer inline: the room denies every join until it has a
                // new code, so there's no window where the old one works.
                let code = JoinCode::random();
                if let Err(e) = write_ticket_file(ctx.ticket_file.as_deref(), &ctx.ticket, Some(&code)) {
                    tracing::warn!("updating ticket file: {e:#}");
                }
                let _ = ctx.ui_tx.send(UiIn::Code(code.to_string()));
                apply(room, RoomInput::SetJoinCode(code), ctx);
            }
            Effect::SavePeer { label, identity: id, replace } => {
                let text = match identity::add_peer(&label, id, replace) {
                    Ok(()) => format!("saved {id} as {label}: they show as {label} from now on"),
                    Err(e) => format!("couldn't save {label}: {e:#}"),
                };
                let _ = ctx.ui_tx.send(UiIn::Msg(HostMsg::Notice(text)));
            }
            Effect::Deliver(msg) => {
                let id = msg.id;
                if ctx.deliver_tx.try_send(msg).is_err() {
                    // Resolve inline after this batch (re-entrancy below).
                    overflowed_delivery(room, id, ctx);
                }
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

fn overflowed_delivery(room: &mut Room, id: u64, ctx: &mut Ctx) {
    tracing::warn!(id, "delivery queue full");
    let status = DeliveryStatus::Failed {
        reason: "delivery queue full".into(),
    };
    apply(room, RoomInput::DeliveryUpdate { id, status }, ctx);
}

// ---------------------------------------------------------------- network

async fn accept_loop(
    endpoint: Arc<HostEndpoint>,
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    pty: PtyHost,
) {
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
        tokio::spawn(guest_writer(peer, tx, out_rx, pty.clone(), conn.clone()));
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

/// Writes room frames and, once started, the mirror stream to one guest.
async fn guest_writer(
    peer: EndpointId,
    mut tx: FrameSender<HostMsg>,
    mut rx: mpsc::Receiver<Out>,
    pty: PtyHost,
    conn: Connection,
) {
    let mut mirror: Option<broadcast::Receiver<MirrorEvent>> = None;
    let res: Result<(), String> = async {
        loop {
            tokio::select! {
                out = rx.recv() => match out {
                    None | Some(Out::Close) => {
                        let _ = tokio::time::timeout(SEND_TIMEOUT, tx.finish()).await;
                        return Ok(());
                    }
                    Some(Out::Msg(m)) => send(&mut tx, &m).await?,
                    Some(Out::Mirror) => mirror = Some(send_snapshot(&pty, &mut tx).await?),
                },
                ev = recv_mirror(&mut mirror) => match ev {
                    Ok(MirrorEvent::Output(b)) => send(&mut tx, &HostMsg::Output(b.to_vec())).await?,
                    Ok(MirrorEvent::Resized(g)) => {
                        send(&mut tx, &HostMsg::Resize(g)).await?;
                        mirror = Some(send_snapshot(&pty, &mut tx).await?);
                    }
                    Ok(MirrorEvent::Exited(code)) => {
                        send(&mut tx, &HostMsg::AgentExited { code }).await?;
                        mirror = None;
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::debug!(%peer, n, "mirror lagged; resyncing");
                        mirror = Some(send_snapshot(&pty, &mut tx).await?);
                    }
                    Err(broadcast::error::RecvError::Closed) => mirror = None,
                },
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

async fn send_snapshot(
    pty: &PtyHost,
    tx: &mut FrameSender<HostMsg>,
) -> Result<broadcast::Receiver<MirrorEvent>, String> {
    let (snap, sub) = pty.snapshot_and_subscribe();
    send(
        tx,
        &HostMsg::Snapshot {
            grid: snap.grid,
            bytes: snap.bytes,
        },
    )
    .await?;
    // A subscription made after exit never sees `Exited`; report it directly.
    if let Some(code) = pty.exit_status() {
        send(tx, &HostMsg::AgentExited { code }).await?;
    }
    Ok(sub)
}

/// Pending forever when there's no subscription (keeps `select!` simple).
async fn recv_mirror(
    rx: &mut Option<broadcast::Receiver<MirrorEvent>>,
) -> Result<MirrorEvent, broadcast::error::RecvError> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

// ---------------------------------------------------------------- host UI

/// Runs until the host quits (`Ok(None)`) or the agent exits
/// (`Ok(Some(why))`, printed once the terminal is restored).
async fn ui_loop(
    pty: PtyHost,
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    mut ui_rx: mpsc::UnboundedReceiver<UiIn>,
    ticket: &str,
    code: Option<&JoinCode>,
    members: Vec<coroh_proto::Member>,
    summon: coroh_proto::Summon,
) -> Result<Option<String>> {
    let mut ui = ChatUi::new(Role::Host);
    ui.set_presence(members);
    ui.set_room_state(summon, false);
    ui.set_invite(ticket.to_string(), code.map(ToString::to_string));
    let mut ended = None;

    let (snap, sub) = pty.snapshot_and_subscribe();
    let mut screen = ScreenMirror::new(snap.grid);
    screen.apply_snapshot(snap.grid, &snap.bytes);
    let mut sub = Some(sub);

    let mut guard = term::TermGuard::enter()?;
    let mut input = term::spawn_input();
    let mut tick = tokio::time::interval(term::FRAME);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    // The PTY follows the pane's size.
    let mut resize_at: Option<tokio::time::Instant> = Some(tokio::time::Instant::now());

    loop {
        tokio::select! {
            ev = input.recv() => {
                let Some(ev) = ev else { break };
                let action = match ev {
                    Event::Key(k) => ui.handle_key(k),
                    Event::Paste(s) => ui.handle_paste(s),
                    Event::Mouse(m) => ui.handle_mouse(m),
                    Event::Resize(..) => {
                        resize_at = Some(tokio::time::Instant::now() + RESIZE_DEBOUNCE);
                        None
                    }
                    _ => None,
                };
                dirty = true;
                match action {
                    Some(UiAction::Quit) => break,
                    Some(UiAction::SendLine(text)) => {
                        let _ = loop_tx.send(LoopIn::Input(RoomInput::HostLine { text }));
                    }
                    // Guests only; the host's @claude is PtyInput.
                    Some(UiAction::Ask(_)) => {}
                    Some(UiAction::PtyInput(bytes)) => {
                        // Non-blocking: queued to the PTY writer thread.
                        if let Err(e) = pty.write_input(&bytes) {
                            ui.notice(format!("agent input dropped: {e}"));
                        }
                    }
                    None => {}
                }
                if let Some(t) = ui.take_typing() {
                    let _ = loop_tx.send(LoopIn::Input(RoomInput::HostTyping(t)));
                }
            }
            msg = ui_rx.recv() => {
                let Some(msg) = msg else { break };
                dirty = true;
                match msg {
                    UiIn::Msg(m) => apply_host_msg(&mut ui, m),
                    UiIn::Code(c) => ui.set_invite(ticket.to_string(), Some(c)),
                    UiIn::ShowInvite => ui.show_invite(),
                }
            }
            ev = recv_mirror(&mut sub) => {
                dirty = true;
                match ev {
                    Ok(MirrorEvent::Output(b)) => {
                        screen.apply_output(&b);
                        // The agent's own copy (e.g. its select-to-copy).
                        for b64 in screen.take_clipboard() {
                            term::copy_base64_to_clipboard(&b64);
                        }
                    }
                    Ok(MirrorEvent::Resized(_)) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        let (snap, s) = pty.snapshot_and_subscribe();
                        screen.apply_snapshot(snap.grid, &snap.bytes);
                        sub = Some(s);
                    }
                    Ok(MirrorEvent::Exited(code)) => {
                        // The session is the agent: end it with the agent.
                        ended = Some(match code {
                            Some(0) | None => "the agent exited".to_string(),
                            Some(c) => format!("the agent exited with code {c}"),
                        });
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => sub = None,
                }
            }
            _ = tick.tick(), if dirty || resize_at.is_some() || ui.has_timers() => {
                dirty |= ui.expire(std::time::Instant::now());
                if let Some(t) = ui.take_typing() {
                    let _ = loop_tx.send(LoopIn::Input(RoomInput::HostTyping(t)));
                }
                if dirty {
                    dirty = false;
                    guard.draw(|f| coroh_tui::draw(f, &mut ui, screen.screen()))?;
                    if let Some(text) = ui.take_copied() {
                        term::copy_to_clipboard(&text);
                    }
                }
                // Size the PTY to the pane.
                if let (Some(at), Some(area)) = (resize_at, ui.pane_area())
                    && tokio::time::Instant::now() >= at
                {
                    resize_at = None;
                    let want = GridSize { rows: area.height, cols: area.width }.clamped();
                    if want != pty.grid() && sub.is_some() {
                        if let Err(e) = pty.resize(want) {
                            ui.notice(format!("resize failed: {e}"));
                        } else {
                            let _ = loop_tx.send(LoopIn::Input(RoomInput::GridChanged(want)));
                        }
                    }
                }
            }
        }
    }
    drop(guard);
    Ok(ended)
}

/// Shared by host and guest UIs: apply a room frame to the chat UI. Screen
/// frames are handled by the caller.
pub fn apply_host_msg(ui: &mut ChatUi, m: HostMsg) {
    match m {
        HostMsg::Presence(members) => ui.set_presence(members),
        HostMsg::Notice(text) => ui.notice(text),
        HostMsg::RoomState { summon, locked } => ui.set_room_state(summon, locked),
        HostMsg::Typing { from, name, typing } => ui.set_typing(from, name, typing),
        HostMsg::JoinRequests(list) => ui.set_requests(list),
        HostMsg::AgentExited { code } => ui.notice(format!(
            "agent exited ({})",
            code.map_or("?".into(), |c| c.to_string())
        )),
        // The room's chat shows in the agent's transcript (the coroh mod).
        HostMsg::ChatHistory(_) | HostMsg::Chat(_) | HostMsg::Delivery { .. } => {}
        HostMsg::Welcome { .. }
        | HostMsg::Denied { .. }
        | HostMsg::Kicked { .. }
        | HostMsg::Snapshot { .. }
        | HostMsg::Output(_)
        | HostMsg::Resize(_)
        | HostMsg::Pending { .. }
        | HostMsg::NeedCode => {}
    }
}
