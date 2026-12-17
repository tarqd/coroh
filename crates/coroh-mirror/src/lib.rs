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
//!   must hold the same lock while it (1) feeds the parser and (2) broadcasts
//!   the chunk.
//! - **Output channel** is a `tokio::sync::broadcast` of [`MirrorEvent`]. A
//!   receiver that lags (`RecvError::Lagged`) must resync: the consumer calls
//!   `snapshot_and_subscribe` again. Capacity is a constructor param.
//! - **Input** ([`PtyHost::write_input`]) is only ever called for the host's own
//!   keystrokes or the PtyStdin delivery adapter — never with guest bytes.
//! - **Resize** updates PTY + parser atomically w.r.t. the reader and emits
//!   [`MirrorEvent::Resized`] on the channel (consumers then send a fresh
//!   snapshot).
//! - Must not block the tokio runtime: PTY reads happen on a dedicated
//!   `std::thread`; `write_input` may block briefly (PTY writes are small).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex, MutexGuard};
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
    /// Grid changed; already applied. Consumers should re-snapshot.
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
}

fn pty_err(context: &str, e: impl std::fmt::Display) -> MirrorError {
    MirrorError::Pty(format!("{context}: {e}"))
}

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

struct Inner {
    state: Mutex<State>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    child_pid: Option<u32>,
}

/// Host-side PTY owner. Cheap to clone (shared inner).
#[derive(Clone)]
pub struct PtyHost {
    inner: Arc<Inner>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock leaves the vt100 model at worst slightly
    // stale; keep serving rather than cascading the panic.
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl PtyHost {
    /// Spawn `cmd` in a new PTY of `grid` size. `channel_capacity` bounds the
    /// broadcast channel (suggest ~1024 chunks).
    pub fn spawn(
        cmd: CommandSpec,
        grid: GridSize,
        channel_capacity: usize,
    ) -> Result<Self, MirrorError> {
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
        let killer = child.clone_killer();
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| pty_err("clone reader", e))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| pty_err("take writer", e))?;

        let (tx, _) = broadcast::channel(channel_capacity.max(1));
        let inner = Arc::new(Inner {
            state: Mutex::new(State {
                parser: vt100::Parser::new(grid.rows, grid.cols, SCROLLBACK),
                tx,
                master: pair.master,
                grid,
                exited: None,
            }),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            child_pid,
        });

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
        {
            let inner = inner.clone();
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
                    // Let the reader forward the child's last output first, so
                    // `Exited` really is the final event.
                    let _ = done_rx.recv_timeout(DRAIN_TIMEOUT);
                    let mut st = lock(&inner.state);
                    if st.exited.is_none() {
                        st.exited = Some(code);
                        let _ = st.tx.send(MirrorEvent::Exited(code));
                    }
                })?;
        }

        Ok(Self { inner })
    }

    /// Current grid size.
    pub fn grid(&self) -> GridSize {
        lock(&self.inner.state).grid
    }

    /// PID of the spawned child, if the platform reports one (captured at spawn).
    pub fn child_pid(&self) -> Option<u32> {
        self.inner.child_pid
    }

    /// `Some(code)` once the child has exited and `Exited` was broadcast.
    /// A receiver obtained after that point will never see `Exited`, so
    /// consumers subscribing late should check this.
    pub fn exit_status(&self) -> Option<Option<i32>> {
        lock(&self.inner.state).exited
    }

    #[cfg(test)]
    fn server_screen(&self) -> vt100::Screen {
        lock(&self.inner.state).parser.screen().clone()
    }

    /// See module docs: atomic snapshot + subscription.
    pub fn snapshot_and_subscribe(&self) -> (Snapshot, broadcast::Receiver<MirrorEvent>) {
        let st = lock(&self.inner.state);
        let snap = Snapshot {
            grid: st.grid,
            bytes: encode_screen(st.parser.screen()),
        };
        (snap, st.tx.subscribe())
    }

    /// Write bytes to the PTY (host keystrokes / PtyStdin adapter only).
    pub fn write_input(&self, bytes: &[u8]) -> Result<(), MirrorError> {
        let mut w = lock(&self.inner.writer);
        w.write_all(bytes)?;
        w.flush()?;
        Ok(())
    }

    /// Resize PTY + screen model.
    pub fn resize(&self, grid: GridSize) -> Result<(), MirrorError> {
        let mut st = lock(&self.inner.state);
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

    /// Ask the child to terminate (best effort; `Exited` follows).
    pub fn kill(&self) {
        if let Err(e) = lock(&self.inner.killer).kill() {
            tracing::debug!(error = %e, "kill pty child");
        }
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
fn complete_prefix_len(buf: &[u8]) -> usize {
    #[derive(Clone, Copy)]
    enum S {
        Ground {
            utf8_need: u8,
        },
        Esc,
        EscIntermediate,
        Csi,
        /// OSC / DCS / SOS / PM / APC string, terminated by BEL or ST.
        Str,
        StrEsc,
    }
    const CAN: u8 = 0x18;
    const SUB: u8 = 0x1a;
    const ESC: u8 = 0x1b;

    let mut s = S::Ground { utf8_need: 0 };
    let mut last = 0;
    let mut i = 0;
    while i < buf.len() {
        let b = buf[i];
        let mut boundary = false;
        s = match s {
            S::Ground { utf8_need } => {
                if utf8_need > 0 {
                    if b & 0xc0 == 0x80 {
                        let need = utf8_need - 1;
                        boundary = need == 0;
                        S::Ground { utf8_need: need }
                    } else {
                        // Invalid sequence: the decoder resyncs; reprocess `b`.
                        s = S::Ground { utf8_need: 0 };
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
            S::Esc => match b {
                CAN | SUB => {
                    boundary = true;
                    S::Ground { utf8_need: 0 }
                }
                ESC => S::Esc,
                b'[' => S::Csi,
                b']' | b'P' | b'X' | b'^' | b'_' => S::Str,
                0x20..=0x2f => S::EscIntermediate,
                0x00..=0x1f => S::Esc,
                _ => {
                    boundary = true;
                    S::Ground { utf8_need: 0 }
                }
            },
            S::EscIntermediate => match b {
                ESC => S::Esc,
                0x30..=0x7e | CAN | SUB => {
                    boundary = true;
                    S::Ground { utf8_need: 0 }
                }
                _ => S::EscIntermediate,
            },
            S::Csi => match b {
                ESC => S::Esc,
                0x40..=0x7e | CAN | SUB => {
                    boundary = true;
                    S::Ground { utf8_need: 0 }
                }
                _ => S::Csi,
            },
            S::Str => match b {
                0x07 | CAN | SUB => {
                    boundary = true;
                    S::Ground { utf8_need: 0 }
                }
                ESC => S::StrEsc,
                _ => S::Str,
            },
            S::StrEsc => {
                if b == b'\\' {
                    boundary = true;
                    S::Ground { utf8_need: 0 }
                } else {
                    // ESC aborted the string and starts a new sequence.
                    s = S::Esc;
                    continue;
                }
            }
        };
        i += 1;
        if boundary {
            last = i;
        }
    }
    last
}

/// Encode `screen` as bytes that reproduce it in a fresh parser of the same
/// size: primary grid (if the alternate screen is active, it is drawn first
/// and then `?1049h` switches over), active grid with attributes and cursor
/// position/visibility, current SGR state, and input modes.
///
/// Not reproduced (vt100 0.16 does not expose them): scroll region (DECSTBM),
/// origin mode, saved-cursor slot, window title.
fn encode_screen(screen: &vt100::Screen) -> Vec<u8> {
    let mut out = Vec::new();
    if screen.alternate_screen() {
        // vt100 only formats the active grid. Render the primary grid from a
        // scratch copy switched back to it (`?47l` leaves the grid contents
        // untouched), then DECRC so the cursor + SGR we leave behind are the
        // primary's *saved* ones: the `?1049h` below re-saves them, so a later
        // `?1049l` restores exactly what it would have on the server.
        let (rows, cols) = screen.size();
        let mut scratch = vt100::Parser::new(rows, cols, 0);
        *scratch.screen_mut() = screen.clone();
        scratch.process(b"\x1b[?47l\x1b8");
        out.extend_from_slice(&scratch.screen().contents_formatted());
        // Save primary cursor, clear + enter the alternate grid.
        out.extend_from_slice(b"\x1b[?1049h");
    }
    out.extend_from_slice(&screen.contents_formatted());
    out.extend_from_slice(&screen.input_mode_formatted());
    out
}

/// Client-side emulator fed by snapshot + output frames.
pub struct ScreenMirror {
    parser: vt100::Parser,
}

impl ScreenMirror {
    pub fn new(grid: GridSize) -> Self {
        Self {
            parser: vt100::Parser::new(grid.rows, grid.cols, SCROLLBACK),
        }
    }

    /// Replace state with a snapshot (resets the emulator to `snap.grid`).
    pub fn apply_snapshot(&mut self, grid: GridSize, bytes: &[u8]) {
        self.parser = vt100::Parser::new(grid.rows, grid.cols, SCROLLBACK);
        self.parser.process(bytes);
    }

    /// Apply incremental output.
    pub fn apply_output(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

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
