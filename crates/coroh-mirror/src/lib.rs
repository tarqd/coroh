//! coroh-mirror: the agent pane.
//!
//! Host side: [`PtyHost`] runs the agent in a PTY it owns, keeps a server-side
//! screen model (vt100) so late joiners get a full snapshot, and fans raw
//! output out to subscribers.
//!
//! Guest side (and the host's own TUI): [`ScreenMirror`] is a vt100 emulator
//! fed from `HostMsg::Snapshot` / `HostMsg::Output`; the TUI renders
//! [`ScreenMirror::screen`].
//!
//! ## Contract (the seam other crates rely on)
//! - **Atomic snapshot+subscribe.** [`PtyHost::snapshot_and_subscribe`] returns
//!   a snapshot and a receiver such that `snapshot + every chunk received` is
//!   exactly the screen history — no gap, no duplicate. The PTY reader thread
//!   holds the same lock while it (1) feeds the parser and (2) broadcasts
//!   the chunk, and only cuts chunks where the VT parser is in ground state.
//! - **Output channel** is a `tokio::sync::broadcast` of [`MirrorEvent`]. A
//!   receiver that lags (`RecvError::Lagged`) must resync: the consumer calls
//!   `snapshot_and_subscribe` again. Capacity is a constructor param.
//! - **Input** ([`PtyHost::write_input`]) is only ever called for the host's own
//!   keystrokes or the PtyStdin delivery adapter — never with guest bytes.
//!   It **never blocks**: bytes are queued (bounded by [`INPUT_QUEUE_BYTES`])
//!   for a dedicated writer thread. A full queue is
//!   [`MirrorError::InputFull`]; after the child exited or [`PtyHost::kill`]
//!   it is [`MirrorError::Closed`]. Each call reaches the PTY as one
//!   contiguous write, in call order, never interleaved with another call.
//! - **Resize** updates PTY + parser atomically w.r.t. the reader and emits
//!   [`MirrorEvent::Resized`] on the channel (consumers then send a fresh
//!   snapshot).
//! - **Grid sizes are clamped** with [`GridSize::clamped`] everywhere a size
//!   enters this crate ([`PtyHost::spawn`], [`PtyHost::resize`],
//!   [`ScreenMirror::new`], [`ScreenMirror::apply_snapshot`]); the clamped
//!   size is the one used and reported by `grid()` / `Resized`.
//! - **Lifetime.** [`PtyHost`] is a cheap `Clone`; when the last clone is
//!   dropped the child is killed (same as [`PtyHost::kill`]) and the internal
//!   threads wind down once it exits.
//! - Must not block the tokio runtime: PTY reads and writes happen on
//!   dedicated `std::thread`s. Every `PtyHost` method only takes short-lived
//!   internal locks that are never held across PTY I/O.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use coroh_proto::GridSize;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::broadcast;

/// What to run in the PTY.
#[derive(Clone, Debug)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Working directory; `None` = inherit.
    pub cwd: Option<std::path::PathBuf>,
    /// Extra env vars layered over the inherited environment.
    pub env: Vec<(String, String)>,
}

/// Events on the output channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MirrorEvent {
    /// Raw PTY output, already applied to the server-side screen model.
    Output(Arc<[u8]>),
    /// Grid changed (to this, already clamped, size); already applied.
    /// Consumers should re-snapshot.
    Resized(GridSize),
    /// Child exited (code if known). No further events follow.
    Exited(Option<i32>),
}

/// A self-contained snapshot of the agent screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub grid: GridSize,
    /// Feed into a fresh emulator of size `grid` to reproduce the screen,
    /// including cursor position and relevant modes.
    pub bytes: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
pub enum MirrorError {
    #[error("pty: {0}")]
    Pty(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// [`PtyHost::write_input`]: the input queue already holds
    /// [`INPUT_QUEUE_BYTES`] (the child isn't reading). Nothing was queued;
    /// the caller may drop the input or retry later.
    #[error("pty input queue full (child not reading)")]
    InputFull,
    /// [`PtyHost::write_input`]: the child exited or was killed; input is no
    /// longer accepted.
    #[error("pty closed")]
    Closed,
}

fn pty_err(context: &str, e: impl std::fmt::Display) -> MirrorError {
    MirrorError::Pty(format!("{context}: {e}"))
}

/// Upper bound on bytes accepted by [`PtyHost::write_input`] but not yet
/// written to the PTY (queued + the write in flight). A single call larger
/// than this always fails with [`MirrorError::InputFull`].
pub const INPUT_QUEUE_BYTES: usize = 1024 * 1024;

/// Server-side parser keeps no scrollback: we mirror the visible grid only.
const SCROLLBACK: usize = 0;
/// If an escape sequence stays incomplete for this many bytes we stop
/// holding it back and forward it anyway (protects against runaway OSC/DCS).
const MAX_HOLDBACK: usize = 64 * 1024;
/// After the child exits, how long the waiter gives the reader to drain the
/// remaining PTY output (and hit EOF) before emitting `Exited`.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Everything the reader thread and `snapshot_and_subscribe`/`resize` must
/// see atomically.
struct State {
    parser: vt100::Parser,
    tx: broadcast::Sender<MirrorEvent>,
    master: Box<dyn MasterPty + Send>,
    grid: GridSize,
    /// `Some(code)` once `Exited` has been broadcast; nothing is sent after.
    exited: Option<Option<i32>>,
}

/// Pending PTY input, drained by the writer thread.
#[derive(Default)]
struct InputQueue {
    chunks: VecDeque<Box<[u8]>>,
    /// Bytes in `chunks` plus the chunk currently being written.
    bytes: usize,
    closed: bool,
}

#[derive(Default)]
struct Input {
    queue: Mutex<InputQueue>,
    ready: Condvar,
}

impl Input {
    /// Refuse further input and drop anything not yet handed to `write`.
    fn close(&self) {
        let mut q = lock(&self.queue);
        q.closed = true;
        let dropped: usize = q.chunks.drain(..).map(|c| c.len()).sum();
        q.bytes -= dropped;
        drop(q);
        self.ready.notify_all();
    }
}

struct Killer {
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// Set (under this mutex) once the waiter reaped the child, so we never
    /// signal a pid that may have been recycled.
    reaped: bool,
}

/// Shared by user handles and the internal reader/waiter threads.
struct Inner {
    state: Mutex<State>,
    input: Arc<Input>,
    killer: Mutex<Killer>,
    child_pid: Option<u32>,
}

impl Inner {
    fn kill(&self) {
        self.input.close();
        let mut k = lock(&self.killer);
        if k.reaped {
            return;
        }
        if let Err(e) = k.killer.kill() {
            tracing::debug!(error = %e, "kill pty child");
        }
    }
}

/// Held only by user-facing [`PtyHost`] clones (never by internal threads),
/// so its drop marks "last user handle gone".
struct Guard {
    inner: Arc<Inner>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.inner.kill();
    }
}

/// Host-side PTY owner. Cheap to clone (shared inner). Dropping the last
/// clone kills the child; see the module docs.
#[derive(Clone)]
pub struct PtyHost {
    guard: Arc<Guard>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock leaves the vt100 model at worst slightly
    // stale; keep serving rather than cascading the panic.
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl PtyHost {
    /// Spawn `cmd` in a new PTY of `grid` size (clamped with
    /// [`GridSize::clamped`]). `channel_capacity` bounds the broadcast
    /// channel (suggest ~1024 chunks).
    pub fn spawn(
        cmd: CommandSpec,
        grid: GridSize,
        channel_capacity: usize,
    ) -> Result<Self, MirrorError> {
        let grid = grid.clamped();
        let pair = native_pty_system()
            .openpty(pty_size(grid))
            .map_err(|e| pty_err("openpty", e))?;

        let mut builder = CommandBuilder::new(&cmd.program);
        builder.args(&cmd.args);
        if let Some(cwd) = &cmd.cwd {
            builder.cwd(cwd);
        }
        for (k, v) in &cmd.env {
            builder.env(k, v);
        }
        let mut child = pair
            .slave
            .spawn_command(builder)
            .map_err(|e| pty_err("spawn", e))?;
        // Drop our slave handle so the master sees EOF once the child (and
        // anything it forked that inherited the tty) is gone.
        drop(pair.slave);

        let child_pid = child.process_id();
        let mut killer = child.clone_killer();
        // From here on, failing must not leave the child running.
        let fail = |killer: &mut Box<dyn ChildKiller + Send + Sync>, e: MirrorError| {
            let _ = killer.kill();
            e
        };
        let reader = match pair.master.try_clone_reader() {
            Ok(r) => r,
            Err(e) => return Err(fail(&mut killer, pty_err("clone reader", e))),
        };
        let writer = match pair.master.take_writer() {
            Ok(w) => w,
            Err(e) => return Err(fail(&mut killer, pty_err("take writer", e))),
        };

        let (tx, _) = broadcast::channel(channel_capacity.max(1));
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                parser: vt100::Parser::new(grid.rows, grid.cols, SCROLLBACK),
                tx,
                master: pair.master,
                grid,
                exited: None,
            }),
            input: Arc::new(Input::default()),
            killer: Mutex::new(Killer {
                killer,
                reaped: false,
            }),
            child_pid,
        });
        // Created before the threads so an early return below kills the
        // child (via Guard::drop) instead of leaking it.
        let host = Self {
            guard: Arc::new(Guard {
                inner: inner.clone(),
            }),
        };

        {
            let input = inner.input.clone();
            std::thread::Builder::new()
                .name("coroh-pty-writer".into())
                .spawn(move || writer_loop(&input, writer))?;
        }
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        {
            let inner = inner.clone();
            std::thread::Builder::new()
                .name("coroh-pty-reader".into())
                .spawn(move || {
                    reader_loop(&inner, reader);
                    let _ = done_tx.send(());
                })?;
        }
        std::thread::Builder::new()
            .name("coroh-pty-wait".into())
            .spawn(move || {
                let code = match child.wait() {
                    Ok(status) if status.signal().is_some() => None,
                    Ok(status) => i32::try_from(status.exit_code()).ok(),
                    Err(e) => {
                        tracing::warn!(error = %e, "waiting for pty child failed");
                        None
                    }
                };
                lock(&inner.killer).reaped = true;
                inner.input.close();
                // Let the reader forward the child's last output first, so
                // `Exited` really is the final event.
                let _ = done_rx.recv_timeout(DRAIN_TIMEOUT);
                let mut st = lock(&inner.state);
                if st.exited.is_none() {
                    st.exited = Some(code);
                    let _ = st.tx.send(MirrorEvent::Exited(code));
                }
            })?;

        Ok(host)
    }

    fn inner(&self) -> &Inner {
        &self.guard.inner
    }

    /// Current (clamped) grid size.
    pub fn grid(&self) -> GridSize {
        lock(&self.inner().state).grid
    }

    /// PID of the spawned child, if the platform reports one (captured at spawn).
    pub fn child_pid(&self) -> Option<u32> {
        self.inner().child_pid
    }

    /// `Some(code)` once the child has exited and `Exited` was broadcast.
    /// A receiver obtained after that point will never see `Exited`, so
    /// consumers subscribing late should check this.
    pub fn exit_status(&self) -> Option<Option<i32>> {
        lock(&self.inner().state).exited
    }

    #[cfg(test)]
    fn server_screen(&self) -> vt100::Screen {
        lock(&self.inner().state).parser.screen().clone()
    }

    #[cfg(all(test, target_os = "linux"))]
    fn inner_weak(&self) -> std::sync::Weak<Inner> {
        Arc::downgrade(&self.guard.inner)
    }

    /// See module docs: atomic snapshot + subscription.
    pub fn snapshot_and_subscribe(&self) -> (Snapshot, broadcast::Receiver<MirrorEvent>) {
        let st = lock(&self.inner().state);
        let snap = Snapshot {
            grid: st.grid,
            bytes: encode_screen(st.parser.screen()),
        };
        (snap, st.tx.subscribe())
    }

    /// Queue bytes for the PTY (host keystrokes / PtyStdin adapter only).
    ///
    /// Never blocks: the bytes are handed to a dedicated writer thread.
    /// - `Ok(())`: queued. Each call is written as one contiguous unit, in
    ///   the order calls returned `Ok`, never interleaved with other calls.
    ///   (Delivery is still best effort: if the child exits first, queued
    ///   bytes are discarded.)
    /// - [`MirrorError::InputFull`]: accepting `bytes` would exceed
    ///   [`INPUT_QUEUE_BYTES`] of unwritten input (the child isn't reading).
    ///   Nothing was queued.
    /// - [`MirrorError::Closed`]: the child exited, [`PtyHost::kill`] was
    ///   called, or a PTY write failed. Permanent.
    ///
    /// If the child stops reading, the writer thread can block inside the
    /// PTY `write` indefinitely; it holds no lock that any `PtyHost` method
    /// needs while doing so, and on exit/kill it is simply abandoned (it ends
    /// if that write ever returns).
    pub fn write_input(&self, bytes: &[u8]) -> Result<(), MirrorError> {
        let input = &self.inner().input;
        let mut q = lock(&input.queue);
        if q.closed {
            return Err(MirrorError::Closed);
        }
        if bytes.is_empty() {
            return Ok(());
        }
        if bytes.len() > INPUT_QUEUE_BYTES - q.bytes {
            return Err(MirrorError::InputFull);
        }
        q.bytes += bytes.len();
        q.chunks.push_back(bytes.into());
        drop(q);
        input.ready.notify_one();
        Ok(())
    }

    /// Resize PTY + screen model. `grid` is clamped with
    /// [`GridSize::clamped`]; a no-op if the clamped size is unchanged.
    pub fn resize(&self, grid: GridSize) -> Result<(), MirrorError> {
        let grid = grid.clamped();
        let mut st = lock(&self.inner().state);
        if st.grid == grid {
            return Ok(());
        }
        st.master
            .resize(pty_size(grid))
            .map_err(|e| pty_err("resize", e))?;
        st.parser.screen_mut().set_size(grid.rows, grid.cols);
        st.grid = grid;
        if st.exited.is_none() {
            let _ = st.tx.send(MirrorEvent::Resized(grid));
        }
        Ok(())
    }

    /// Ask the child to terminate (best effort: SIGHUP on unix; `Exited`
    /// follows once it is gone). Input is closed immediately: further
    /// [`PtyHost::write_input`] calls return [`MirrorError::Closed`].
    pub fn kill(&self) {
        self.inner().kill();
    }
}

fn pty_size(grid: GridSize) -> PtySize {
    PtySize {
        rows: grid.rows,
        cols: grid.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Owns the PTY writer. Never holds the queue lock across `write`.
fn writer_loop(input: &Input, mut w: Box<dyn Write + Send>) {
    loop {
        let chunk = {
            let mut q = lock(&input.queue);
            loop {
                if q.closed {
                    drop(q);
                    // Dropping portable-pty's writer may itself write (EOT);
                    // we hold no lock here, so at worst this thread lingers.
                    drop(w);
                    return;
                }
                if let Some(c) = q.chunks.pop_front() {
                    break c;
                }
                q = input.ready.wait(q).unwrap_or_else(|p| p.into_inner());
            }
        };
        let res = w.write_all(&chunk).and_then(|()| w.flush());
        lock(&input.queue).bytes -= chunk.len();
        if let Err(e) = res {
            tracing::debug!(error = %e, "pty write failed; closing input");
            input.close();
        }
    }
}

fn reader_loop(inner: &Inner, mut reader: Box<dyn Read + Send>) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            // EIO is how Linux reports "slave side closed".
            Err(_) => break,
        };
        pending.extend_from_slice(&buf[..n]);
        let cut = if pending.len() > MAX_HOLDBACK {
            pending.len()
        } else {
            complete_prefix_len(&pending)
        };
        if cut > 0 {
            let chunk: Arc<[u8]> = pending.drain(..cut).collect::<Vec<u8>>().into();
            publish(inner, chunk);
        }
    }
    if !pending.is_empty() {
        publish(inner, pending.into());
    }
}

/// Feed the server model and broadcast under one lock: this is what makes
/// `snapshot_and_subscribe` gap- and duplicate-free.
fn publish(inner: &Inner, chunk: Arc<[u8]>) {
    let mut st = lock(&inner.state);
    if st.exited.is_some() {
        return;
    }
    st.parser.process(&chunk);
    let _ = st.tx.send(MirrorEvent::Output(chunk));
}

/// Length of the longest prefix of `buf` that leaves a VT parser in ground
/// state on a complete UTF-8 boundary.
///
/// Chunks are only cut there so the server parser is never mid-sequence when
/// a snapshot is taken; otherwise the tail of a split escape sequence in the
/// next `Output` would be misparsed by a mirror that started from the snapshot.
///
/// Mirrors the state machine of `vte` 0.15 (vt100's parser). In every
/// non-ground state ESC starts a new escape sequence and CAN/SUB abort to
/// ground. String terminators differ by kind: OSC also ends on BEL; DCS
/// passthrough also ends on a raw 0x9C byte; SOS/PM/APC and the DCS header /
/// ignore states end only via ESC/CAN/SUB.
fn complete_prefix_len(buf: &[u8]) -> usize {
    #[derive(Clone, Copy)]
    enum S {
        Ground {
            utf8_need: u8,
        },
        Esc,
        EscIntermediate,
        Csi,
        Osc,
        DcsEntry,
        DcsParam,
        DcsIntermediate,
        DcsIgnore,
        DcsPassthrough,
        /// SOS / PM / APC.
        SosPmApc,
    }
    const BEL: u8 = 0x07;
    const CAN: u8 = 0x18;
    const SUB: u8 = 0x1a;
    const ESC: u8 = 0x1b;
    const ST_C1: u8 = 0x9c;

    let mut s = S::Ground { utf8_need: 0 };
    let mut last = 0;
    let mut i = 0;
    while i < buf.len() {
        let b = buf[i];
        let mut boundary = false;
        let ground = S::Ground { utf8_need: 0 };
        s = match s {
            S::Ground { utf8_need } => {
                if utf8_need > 0 {
                    if b & 0xc0 == 0x80 {
                        let need = utf8_need - 1;
                        boundary = need == 0;
                        S::Ground { utf8_need: need }
                    } else {
                        // Invalid sequence: the decoder resyncs; reprocess `b`.
                        s = ground;
                        continue;
                    }
                } else if b == ESC {
                    S::Esc
                } else {
                    let need = match b {
                        0xc2..=0xdf => 1,
                        0xe0..=0xef => 2,
                        0xf0..=0xf4 => 3,
                        _ => 0,
                    };
                    boundary = need == 0;
                    S::Ground { utf8_need: need }
                }
            }
            // "Anywhere" transitions shared by all non-ground states.
            _ if b == CAN || b == SUB => {
                boundary = true;
                ground
            }
            _ if b == ESC => S::Esc,
            S::Esc => match b {
                b'[' => S::Csi,
                b']' => S::Osc,
                b'P' => S::DcsEntry,
                b'X' | b'^' | b'_' => S::SosPmApc,
                0x20..=0x2f => S::EscIntermediate,
                0x30..=0x7e => {
                    boundary = true;
                    ground
                }
                // C0 controls execute; DEL and 8-bit bytes are ignored.
                _ => S::Esc,
            },
            S::EscIntermediate => match b {
                0x30..=0x7e => {
                    boundary = true;
                    ground
                }
                _ => S::EscIntermediate,
            },
            S::Csi => match b {
                0x40..=0x7e => {
                    boundary = true;
                    ground
                }
                _ => S::Csi,
            },
            S::Osc => match b {
                BEL => {
                    boundary = true;
                    ground
                }
                _ => S::Osc,
            },
            S::DcsEntry => match b {
                0x20..=0x2f => S::DcsIntermediate,
                0x30..=0x3f => S::DcsParam,
                0x40..=0x7e => S::DcsPassthrough,
                _ => S::DcsEntry,
            },
            S::DcsParam => match b {
                0x20..=0x2f => S::DcsIntermediate,
                0x3c..=0x3f => S::DcsIgnore,
                0x40..=0x7e => S::DcsPassthrough,
                _ => S::DcsParam,
            },
            S::DcsIntermediate => match b {
                0x30..=0x3f => S::DcsIgnore,
                0x40..=0x7e => S::DcsPassthrough,
                _ => S::DcsIntermediate,
            },
            S::DcsIgnore => S::DcsIgnore,
            S::DcsPassthrough => match b {
                ST_C1 => {
                    boundary = true;
                    ground
                }
                _ => S::DcsPassthrough,
            },
            S::SosPmApc => S::SosPmApc,
        };
        i += 1;
        if boundary {
            last = i;
        }
    }
    last
}

/// A scratch parser holding a copy of `screen`.
fn scratch(screen: &vt100::Screen) -> vt100::Parser {
    let (rows, cols) = screen.size();
    let mut p = vt100::Parser::new(rows, cols, 0);
    *p.screen_mut() = screen.clone();
    p
}

/// `screen` with the primary (`alt == false`) or alternate grid active.
/// `?47h`/`?47l` only switch grids in vt100: no save, restore or clear.
fn grid_view(screen: &vt100::Screen, alt: bool) -> vt100::Parser {
    let mut p = scratch(screen);
    p.process(if alt { b"\x1b[?47h" } else { b"\x1b[?47l" });
    p
}

/// The active grid's saved cursor (DECSC slot) and the screen's saved SGR,
/// found by running DECRC on a copy.
fn saved_cursor(view: &vt100::Screen) -> vt100::Parser {
    let mut p = scratch(view);
    p.process(b"\x1b8");
    p
}

/// Encode the active grid of `view` (which must be the same grid that is
/// active in the target emulator at this point of the stream): saved cursor
/// + saved SGR (via DECSC), then contents, cursor and current SGR.
///
/// One state can't be fully encoded: the cursor in the pending-wrap position
/// (past the last column) over an *empty* last cell (reachable only by
/// erasing that cell — IL/DL/ED/EL — right after printing into it), with no
/// earlier row ending in a non-empty cell. vt100's `contents_formatted` then
/// positions the cursor with a DECSC/DECRC pair, so that grid's saved cursor
/// becomes the live cursor (and, if it is the active grid, the saved SGR is
/// that cell's). The visible screen and cursor are still exact.
fn encode_grid(out: &mut Vec<u8>, view: &vt100::Screen) {
    let saved = saved_cursor(view);
    let saved = saved.screen();
    let (row, col) = saved.cursor_position();
    let (_, cols) = saved.size();
    if col >= cols {
        // Saved in the pending-wrap state (cursor past the last column):
        // only reachable by printing into the last column. The cell is
        // repainted by `contents_formatted` below.
        out.extend_from_slice(format!("\x1b[{};{}HX", row + 1, cols).as_bytes());
    } else {
        out.extend_from_slice(format!("\x1b[{};{}H", row + 1, col + 1).as_bytes());
    }
    out.extend_from_slice(&saved.attributes_formatted());
    out.extend_from_slice(b"\x1b7");
    // Starts with SGR reset + clear screen, so the above leaves no trace
    // except the DECSC slot.
    out.extend_from_slice(&view.contents_formatted());
}

/// Whether the active grid of `view` is indistinguishable from a grid that
/// was never touched (blank cells, cursor and saved cursor at home).
fn grid_is_pristine(view: &vt100::Screen) -> bool {
    let (rows, cols) = view.size();
    let blank = vt100::Parser::new(1, 1, 0);
    let blank = blank.screen().cell(0, 0);
    view.cursor_position() == (0, 0)
        && saved_cursor(view).screen().cursor_position() == (0, 0)
        && (0..rows).all(|r| (0..cols).all(|c| view.cell(r, c) == blank))
}

/// Encode `screen` as bytes that reproduce it in a fresh parser of the same
/// size. Both grids are reproduced (the inactive one first, then a `?47h` /
/// `?47l` switch, then the active one), each with its contents, cursor
/// position and saved cursor (DECSC/`?1049h` slot), plus the saved and
/// current SGR, cursor visibility and input modes. Grids are switched with
/// `?47h`/`?47l` (pure switches in vt100), so whichever of `?47l` / `?1049l`
/// the stream later uses to leave the alternate screen restores exactly what
/// it would on the server. An untouched inactive alternate grid is skipped.
///
/// Not reproduced (vt100 0.16 does not expose them): scroll region (DECSTBM),
/// origin mode, window title; plus the saved-cursor corner case described
/// on `encode_grid`.
fn encode_screen(screen: &vt100::Screen) -> Vec<u8> {
    let mut out = Vec::new();
    if screen.alternate_screen() {
        encode_grid(&mut out, grid_view(screen, false).screen());
        out.extend_from_slice(b"\x1b[?47h");
        encode_grid(&mut out, screen);
    } else {
        let alt = grid_view(screen, true);
        if !grid_is_pristine(alt.screen()) {
            out.extend_from_slice(b"\x1b[?47h");
            encode_grid(&mut out, alt.screen());
            out.extend_from_slice(b"\x1b[?47l");
        }
        encode_grid(&mut out, screen);
    }
    out.extend_from_slice(&screen.input_mode_formatted());
    out
}

/// Max OSC 52 payload (base64 bytes) [`ScreenMirror`] keeps; larger copies
/// are dropped.
pub const MAX_CLIPBOARD_B64: usize = 1024 * 1024;
/// Max pending clipboard writes kept between [`ScreenMirror::take_clipboard`]
/// calls (oldest dropped).
const MAX_CLIPBOARD_PENDING: usize = 4;

/// Collects OSC 52 clipboard writes (base64 payloads, validated).
#[derive(Default)]
struct ClipboardCb(VecDeque<String>);

impl vt100::Callbacks for ClipboardCb {
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        let ok = !data.is_empty()
            && data.len() <= MAX_CLIPBOARD_B64
            && data.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
        if !ok {
            return;
        }
        if self.0.len() == MAX_CLIPBOARD_PENDING {
            self.0.pop_front();
        }
        // Validated ASCII above.
        self.0.push_back(String::from_utf8_lossy(data).into_owned());
    }
}

/// Client-side emulator fed by snapshot + output frames.
pub struct ScreenMirror {
    parser: vt100::Parser<ClipboardCb>,
}

impl ScreenMirror {
    /// A blank emulator of `grid` (clamped with [`GridSize::clamped`]).
    pub fn new(grid: GridSize) -> Self {
        let grid = grid.clamped();
        Self {
            parser: vt100::Parser::new_with_callbacks(grid.rows, grid.cols, SCROLLBACK, ClipboardCb::default()),
        }
    }

    /// Clipboard writes (OSC 52) the program made since the last call, as
    /// base64 payloads containing only base64 characters. Only the host
    /// should forward these to its terminal: a guest's clipboard must not be
    /// writable by the host's program.
    pub fn take_clipboard(&mut self) -> Vec<String> {
        self.parser.callbacks_mut().0.drain(..).collect()
    }

    /// Replace state with a snapshot: resets the emulator to `grid`
    /// (clamped with [`GridSize::clamped`]) and feeds `bytes`.
    pub fn apply_snapshot(&mut self, grid: GridSize, bytes: &[u8]) {
        *self = Self::new(grid);
        self.parser.process(bytes);
    }

    /// Apply incremental output.
    pub fn apply_output(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    /// The emulator's (clamped) grid size.
    pub fn grid(&self) -> GridSize {
        let (rows, cols) = self.parser.screen().size();
        GridSize { rows, cols }
    }

    /// The vt100 screen for rendering (coroh-tui renders this via tui-term).
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }
}

#[cfg(test)]
mod tests;
