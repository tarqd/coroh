//! `coroh host`: PTY + room + iroh accept loop + host TUI.
//!
//! Task layout:
//! - **room loop** (one task) owns the [`Room`] state machine and the map of
//!   guest writers; every input funnels through one channel so ordering is
//!   total. It executes the room's effects.
//! - **accept loop** turns each iroh connection into a reader task (frames →
//!   room loop) and a writer task (room frames + mirror stream → guest).
//! - **UI loop** (this task) draws the host TUI, feeds keys to the PTY / room.
//!
//! Connection generations (`gen`) guard against a peer reconnecting: stale
//! readers' frames and disconnects from an older connection are ignored.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use coroh_mirror::{CommandSpec, MirrorEvent, PtyHost, ScreenMirror};
use coroh_net::{FrameSender, HostEndpoint, NetOptions};
use coroh_proto::{DeliveryStatus, GridSize, GuestMsg, HostMsg, PeerId, Role};
use coroh_room::delivery::{ClaudeSocket, ClaudeTarget, DeliveryAdapter, PtyStdin};
use coroh_room::{AgentMessage, Effect, Room, RoomConfig, RoomInput, Target};
use coroh_tui::{ChatUi, UiAction};
use crossterm::event::Event;
use tokio::sync::{broadcast, mpsc};

use crate::{DeliverMode, HostArgs, keyfile, term};

/// Rows the TUI reserves below the agent pane before its first draw tells us
/// the real pane size (expanded drawer + status line).
const RESERVED_ROWS: u16 = coroh_tui::DEFAULT_DRAWER_ROWS + 1;
/// Wait for terminal resizes to settle before resizing the PTY.
const RESIZE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);
/// Per-guest outbound queue. A guest that falls this far behind on room
/// frames is disconnected (the mirror stream has its own lag/resync path).
const GUEST_QUEUE: usize = 1024;

/// Into the room loop.
enum LoopIn {
    Connected { peer: PeerId, generation: u64, out: mpsc::Sender<Out> },
    Guest { peer: PeerId, generation: u64, msg: GuestMsg },
    Disconnected { peer: PeerId, generation: u64 },
    Input(RoomInput),
}

/// Into a guest writer task.
enum Out {
    Msg(HostMsg),
    /// Start (or restart) the mirror stream: snapshot, then output deltas.
    Mirror,
    /// Finish the stream and close.
    Close,
}

/// Into the host UI.
enum UiIn {
    Msg(HostMsg),
    Autosend(bool),
}

pub async fn run(a: HostArgs) -> Result<()> {
    let secret_key = if a.ephemeral { None } else { Some(keyfile::load_or_create(a.key.as_deref())?) };
    let allowlist = parse_allowlist(&a.allow)?;

    let command = if a.command.is_empty() { vec!["claude".to_string()] } else { a.command.clone() };
    let spec = CommandSpec {
        program: command[0].clone(),
        args: command[1..].to_vec(),
        cwd: None,
        env: vec![("COROH".into(), "1".into()), ("TERM".into(), "xterm-256color".into())],
    };

    let (cols, rows) = crossterm::terminal::size().context("reading terminal size")?;
    let grid = GridSize { rows: rows.saturating_sub(RESERVED_ROWS).max(5), cols: cols.max(20) };

    eprintln!("coroh: starting iroh endpoint…");
    let endpoint = Arc::new(
        HostEndpoint::bind(NetOptions { secret_key, no_relay: a.no_relay })
            .await
            .context("binding iroh endpoint")?,
    );
    let me = endpoint.peer_id();
    let room_secret: [u8; 16] = rand::random();
    let ticket = endpoint.ticket(room_secret).await.context("building ticket")?.to_string();
    if let Some(path) = &a.ticket_file {
        std::fs::write(path, &ticket).with_context(|| format!("writing {}", path.display()))?;
    }
    eprintln!("coroh: share this ticket:\n\n  {ticket}\n");

    let pty = PtyHost::spawn(spec.clone(), grid, 1024).with_context(|| format!("spawning {:?}", command))?;
    let deliverer = Arc::new(Deliverer::new(a.deliver, &spec, &pty, a.sessions_dir.clone())?);

    let room = Room::new(
        RoomConfig {
            room_name: a.room.clone(),
            host: me,
            host_name: a.name.clone(),
            secret: Some(room_secret),
            allowlist,
            autosend: !a.no_autosend,
        },
        grid,
    );

    let (loop_tx, loop_rx) = mpsc::unbounded_channel::<LoopIn>();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel::<UiIn>();

    let room_task = tokio::spawn(room_loop(room, loop_rx, loop_tx.clone(), ui_tx, deliverer));
    let accept_task = tokio::spawn(accept_loop(endpoint.clone(), loop_tx.clone(), pty.clone()));

    let result = ui_loop(&a, &ticket, pty.clone(), loop_tx, ui_rx, !a.no_autosend).await;

    pty.kill();
    accept_task.abort();
    room_task.abort();
    endpoint.close().await;
    eprintln!("coroh: session ended. ticket was:\n  {ticket}");
    result
}

fn parse_allowlist(hexes: &[String]) -> Result<Option<HashSet<PeerId>>> {
    if hexes.is_empty() {
        return Ok(None);
    }
    let mut set = HashSet::new();
    for h in hexes {
        let bytes = hex::decode(h.trim()).with_context(|| format!("--allow {h}: not hex"))?;
        let Ok(arr) = <[u8; 32]>::try_from(bytes.as_slice()) else {
            bail!("--allow {h}: a peer id is 64 hex chars (see `coroh id`)");
        };
        set.insert(PeerId(arr));
    }
    Ok(Some(set))
}

// ---------------------------------------------------------------- delivery

type PtyWriter = Box<dyn Fn(&[u8]) -> std::io::Result<()> + Send + Sync>;

/// Enum dispatch over the delivery adapters (the trait isn't dyn-safe).
enum Deliverer {
    /// Resolve the Claude session lazily: its registry file appears only once
    /// Claude Code has started inside our PTY.
    Claude { sessions_dir: PathBuf, pid: u32 },
    Pty(PtyStdin<PtyWriter>),
    None,
}

impl Deliverer {
    fn new(mode: DeliverMode, spec: &CommandSpec, pty: &PtyHost, sessions_dir: Option<PathBuf>) -> Result<Self> {
        let is_claude = std::path::Path::new(&spec.program)
            .file_name()
            .is_some_and(|n| n == "claude");
        let mode = match mode {
            DeliverMode::Auto if is_claude => DeliverMode::Claude,
            DeliverMode::Auto => DeliverMode::Pty,
            m => m,
        };
        Ok(match mode {
            DeliverMode::Claude => {
                let pid = pty.child_pid().context("agent pid unknown; use --deliver pty")?;
                let sessions_dir = match sessions_dir {
                    Some(d) => d,
                    None => PathBuf::from(std::env::var_os("HOME").context("HOME not set")?)
                        .join(".claude")
                        .join("sessions"),
                };
                Deliverer::Claude { sessions_dir, pid }
            }
            DeliverMode::Pty => {
                let pty = pty.clone();
                Deliverer::Pty(PtyStdin {
                    write: Box::new(move |b: &[u8]| pty.write_input(b).map_err(std::io::Error::other)),
                })
            }
            DeliverMode::None => Deliverer::None,
            DeliverMode::Auto => unreachable!(),
        })
    }

    async fn deliver(&self, msg: &AgentMessage) -> DeliveryStatus {
        let res = match self {
            Deliverer::Claude { sessions_dir, pid } => match ClaudeTarget::discover(sessions_dir, *pid) {
                Ok(target) => ClaudeSocket::new(target).deliver(msg).await,
                Err(e) => Err(e),
            },
            Deliverer::Pty(p) => p.deliver(msg).await,
            Deliverer::None => {
                return DeliveryStatus::Failed { reason: "delivery disabled in this room".into() };
            }
        };
        match res {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(id = msg.id, "delivery failed: {e}");
                DeliveryStatus::Failed { reason: e.to_string() }
            }
        }
    }
}

// ---------------------------------------------------------------- room loop

async fn room_loop(
    mut room: Room,
    mut rx: mpsc::UnboundedReceiver<LoopIn>,
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    ui_tx: mpsc::UnboundedSender<UiIn>,
    deliverer: Arc<Deliverer>,
) {
    let mut guests: HashMap<PeerId, (u64, mpsc::Sender<Out>)> = HashMap::new();
    let mut autosend = room.autosend();

    while let Some(inp) = rx.recv().await {
        let input = match inp {
            LoopIn::Connected { peer, generation, out } => {
                if let Some((_, old)) = guests.insert(peer, (generation, out)) {
                    tracing::info!(%peer, "peer reconnected; closing older connection");
                    let _ = old.try_send(Out::Close);
                    // Let the room forget the old session before the new one.
                    apply(&mut room, RoomInput::Disconnected { peer }, &mut guests, &loop_tx, &ui_tx, &deliverer);
                }
                RoomInput::Connected { peer }
            }
            LoopIn::Guest { peer, generation, msg } => {
                if guests.get(&peer).map(|g| g.0) != Some(generation) {
                    continue;
                }
                RoomInput::Guest { peer, msg }
            }
            LoopIn::Disconnected { peer, generation } => {
                if guests.get(&peer).map(|g| g.0) != Some(generation) {
                    continue;
                }
                guests.remove(&peer);
                RoomInput::Disconnected { peer }
            }
            LoopIn::Input(i) => i,
        };
        apply(&mut room, input, &mut guests, &loop_tx, &ui_tx, &deliverer);
        if room.autosend() != autosend {
            autosend = room.autosend();
            let _ = ui_tx.send(UiIn::Autosend(autosend));
        }
    }
}

fn apply(
    room: &mut Room,
    input: RoomInput,
    guests: &mut HashMap<PeerId, (u64, mpsc::Sender<Out>)>,
    loop_tx: &mpsc::UnboundedSender<LoopIn>,
    ui_tx: &mpsc::UnboundedSender<UiIn>,
    deliverer: &Arc<Deliverer>,
) {
    let effects = room.handle(input, term::now_ms());
    // Broadcasts go to *joined* guests only; pending (pre-Hello) connections
    // are in `guests` too but must not see room traffic.
    let joined: HashSet<PeerId> = room.members().into_iter().map(|m| m.peer).collect();
    let mut overflowed = Vec::new();

    let mut send = |peer: PeerId, out: Out, guests: &mut HashMap<PeerId, (u64, mpsc::Sender<Out>)>| {
        if let Some((_, tx)) = guests.get(&peer)
            && tx.try_send(out).is_err()
        {
            overflowed.push(peer);
        }
    };

    for eff in effects {
        match eff {
            Effect::Broadcast(msg) => {
                let peers: Vec<PeerId> = guests.keys().copied().filter(|p| joined.contains(p)).collect();
                for p in peers {
                    send(p, Out::Msg(msg.clone()), guests);
                }
                let _ = ui_tx.send(UiIn::Msg(msg));
            }
            Effect::SendTo(Target::Host, msg) => {
                let _ = ui_tx.send(UiIn::Msg(msg));
            }
            Effect::SendTo(Target::Peer(p), msg) => send(p, Out::Msg(msg), guests),
            Effect::SendSnapshot(p) => send(p, Out::Mirror, guests),
            Effect::Disconnect(p) => {
                if let Some((_, tx)) = guests.remove(&p) {
                    // Queue Close behind whatever was queued (Denied/Kicked).
                    let tx2 = tx.clone();
                    tokio::spawn(async move {
                        let _ = tx2.send(Out::Close).await;
                    });
                }
            }
            Effect::Deliver(msg) => {
                let deliverer = deliverer.clone();
                let loop_tx = loop_tx.clone();
                tokio::spawn(async move {
                    let status = deliverer.deliver(&msg).await;
                    let _ = loop_tx.send(LoopIn::Input(RoomInput::DeliveryUpdate { id: msg.id, status }));
                });
            }
        }
    }

    for p in overflowed {
        tracing::warn!(%p, "guest outbound queue full; disconnecting");
        // Dropping the sender ends the writer task (it finishes the stream);
        // tell the room directly since the reader's report will be stale.
        if guests.remove(&p).is_some() {
            let _ = loop_tx.send(LoopIn::Input(RoomInput::Disconnected { peer: p }));
        }
    }
}

// ---------------------------------------------------------------- network

async fn accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>, pty: PtyHost) {
    let mut generation = 0u64;
    while let Some(conn) = endpoint.accept().await {
        generation += 1;
        let peer = conn.peer;
        tracing::info!(%peer, generation, "guest connected");
        let (out_tx, out_rx) = mpsc::channel(GUEST_QUEUE);
        // Register before the reader can forward anything (same channel ⇒ ordered).
        if loop_tx.send(LoopIn::Connected { peer, generation, out: out_tx }).is_err() {
            break;
        }
        let coroh_net::HostConn { tx, mut rx, conn, .. } = conn;
        let conn_w = conn.clone();
        tokio::spawn(guest_writer(peer, tx, out_rx, pty.clone(), conn_w));
        let loop_tx = loop_tx.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(Some(msg)) => {
                        if loop_tx.send(LoopIn::Guest { peer, generation, msg }).is_err() {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        tracing::debug!(%peer, "read ended: {e}");
                        break;
                    }
                }
            }
            let _ = loop_tx.send(LoopIn::Disconnected { peer, generation });
            drop(conn);
        });
    }
}

/// Writes room frames and, once started, the mirror stream to one guest.
async fn guest_writer(
    peer: PeerId,
    mut tx: FrameSender<HostMsg>,
    mut rx: mpsc::Receiver<Out>,
    pty: PtyHost,
    conn: iroh::endpoint::Connection,
) {
    let mut mirror: Option<broadcast::Receiver<MirrorEvent>> = None;
    let res: Result<(), coroh_net::NetError> = async {
        loop {
            tokio::select! {
                out = rx.recv() => match out {
                    None | Some(Out::Close) => {
                        let _ = tx.finish().await;
                        return Ok(());
                    }
                    Some(Out::Msg(m)) => tx.send(&m).await?,
                    Some(Out::Mirror) => mirror = Some(send_snapshot(&pty, &mut tx).await?),
                },
                ev = recv_mirror(&mut mirror) => match ev {
                    Ok(MirrorEvent::Output(b)) => tx.send(&HostMsg::Output(b.to_vec())).await?,
                    Ok(MirrorEvent::Resized(g)) => {
                        tx.send(&HostMsg::Resize(g)).await?;
                        mirror = Some(send_snapshot(&pty, &mut tx).await?);
                    }
                    Ok(MirrorEvent::Exited(code)) => {
                        tx.send(&HostMsg::AgentExited { code }).await?;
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

async fn send_snapshot(
    pty: &PtyHost,
    tx: &mut FrameSender<HostMsg>,
) -> Result<broadcast::Receiver<MirrorEvent>, coroh_net::NetError> {
    let (snap, sub) = pty.snapshot_and_subscribe();
    tx.send(&HostMsg::Snapshot { grid: snap.grid, bytes: snap.bytes }).await?;
    // A subscription made after exit never sees `Exited`; report it directly.
    if let Some(code) = pty.exit_status() {
        tx.send(&HostMsg::AgentExited { code }).await?;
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

async fn ui_loop(
    a: &HostArgs,
    ticket: &str,
    pty: PtyHost,
    loop_tx: mpsc::UnboundedSender<LoopIn>,
    mut ui_rx: mpsc::UnboundedReceiver<UiIn>,
    autosend: bool,
) -> Result<()> {
    let mut ui = ChatUi::new(Role::Host, a.room.clone());
    ui.set_autosend(autosend);
    ui.set_connection_status("hosting".into());
    ui.notice(format!("ticket: {ticket}"));
    ui.notice("Ctrl-] switch focus (agent/chat) · Ctrl-\\ collapse chat · Ctrl-Q quit".into());

    let (snap, sub) = pty.snapshot_and_subscribe();
    let mut screen = ScreenMirror::new(snap.grid);
    screen.apply_snapshot(snap.grid, &snap.bytes);
    let mut sub = Some(sub);

    let mut guard = term::TermGuard::enter()?;
    let mut input = term::spawn_input();
    let mut tick = tokio::time::interval(term::FRAME);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    // PTY follows the *terminal* size (pane with the drawer expanded), never
    // the drawer's collapse state (DESIGN: collapsing never resizes the PTY).
    let mut resize_at: Option<tokio::time::Instant> = Some(tokio::time::Instant::now());

    loop {
        tokio::select! {
            ev = input.recv() => {
                let Some(ev) = ev else { break };
                let action = match ev {
                    Event::Key(k) => ui.handle_key(k),
                    Event::Paste(s) => ui.handle_paste(s),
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
                    Some(UiAction::PtyInput(bytes)) => {
                        if let Err(e) = pty.write_input(&bytes) {
                            ui.notice(format!("agent input failed: {e}"));
                        }
                    }
                    None => {}
                }
            }
            msg = ui_rx.recv() => {
                let Some(msg) = msg else { break };
                dirty = true;
                match msg {
                    UiIn::Autosend(on) => ui.set_autosend(on),
                    UiIn::Msg(m) => apply_host_msg(&mut ui, m),
                }
            }
            ev = recv_mirror(&mut sub) => {
                dirty = true;
                match ev {
                    Ok(MirrorEvent::Output(b)) => screen.apply_output(&b),
                    Ok(MirrorEvent::Resized(_)) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        let (snap, s) = pty.snapshot_and_subscribe();
                        screen.apply_snapshot(snap.grid, &snap.bytes);
                        sub = Some(s);
                    }
                    Ok(MirrorEvent::Exited(code)) => {
                        ui.notice(format!("agent exited ({}). Ctrl-Q to quit.", code.map_or("?".into(), |c| c.to_string())));
                        ui.set_connection_status("agent exited".into());
                        sub = None;
                    }
                    Err(broadcast::error::RecvError::Closed) => sub = None,
                }
            }
            _ = tick.tick(), if dirty || resize_at.is_some() => {
                if dirty {
                    dirty = false;
                    guard.terminal.draw(|f| coroh_tui::draw(f, &mut ui, screen.screen()))?;
                }
                // Size the PTY to the pane the TUI gives it with the drawer expanded.
                if let (Some(at), Some(area)) = (resize_at, ui.pane_area())
                    && tokio::time::Instant::now() >= at
                {
                    resize_at = None;
                    let collapsed_extra = if ui.collapsed() { coroh_tui::DEFAULT_DRAWER_ROWS - 1 } else { 0 };
                    let rows = area.height.saturating_sub(collapsed_extra);
                    let want = GridSize { rows: rows.max(5), cols: area.width.max(20) };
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
    Ok(())
}

/// Shared by host and guest UIs: apply a room frame to the chat UI. Screen
/// frames are handled by the caller.
pub fn apply_host_msg(ui: &mut ChatUi, m: HostMsg) {
    match m {
        HostMsg::ChatHistory(entries) => ui.set_history(entries),
        HostMsg::Chat(e) => ui.push_entry(e),
        HostMsg::Delivery { id, status } => ui.update_delivery(id, status),
        HostMsg::Presence(members) => ui.set_presence(members),
        HostMsg::Notice(text) => ui.notice(text),
        HostMsg::AgentExited { code } => {
            ui.notice(format!("agent exited ({})", code.map_or("?".into(), |c| c.to_string())))
        }
        HostMsg::RoomState { autosend } => ui.set_autosend(autosend),
        HostMsg::Welcome { .. }
        | HostMsg::Denied { .. }
        | HostMsg::Kicked { .. }
        | HostMsg::Snapshot { .. }
        | HostMsg::Output(_)
        | HostMsg::Resize(_) => {}
    }
}
