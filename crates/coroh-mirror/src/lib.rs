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

use std::sync::Arc;

use coroh_proto::GridSize;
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

/// Host-side PTY owner. Cheap to clone (shared inner).
#[derive(Clone)]
pub struct PtyHost {
    _todo: (),
}

impl PtyHost {
    /// Spawn `cmd` in a new PTY of `grid` size. `channel_capacity` bounds the
    /// broadcast channel (suggest ~1024 chunks).
    pub fn spawn(cmd: CommandSpec, grid: GridSize, channel_capacity: usize) -> Result<Self, MirrorError> {
        let _ = (cmd, grid, channel_capacity);
        todo!()
    }

    /// Current grid size.
    pub fn grid(&self) -> GridSize {
        todo!()
    }

    /// See module docs: atomic snapshot + subscription.
    pub fn snapshot_and_subscribe(&self) -> (Snapshot, broadcast::Receiver<MirrorEvent>) {
        todo!()
    }

    /// Write bytes to the PTY (host keystrokes / PtyStdin adapter only).
    pub fn write_input(&self, bytes: &[u8]) -> Result<(), MirrorError> {
        let _ = bytes;
        todo!()
    }

    /// Resize PTY + screen model.
    pub fn resize(&self, grid: GridSize) -> Result<(), MirrorError> {
        let _ = grid;
        todo!()
    }

    /// Ask the child to terminate (best effort; `Exited` follows).
    pub fn kill(&self) {
        todo!()
    }
}

/// Client-side emulator fed by snapshot + output frames.
pub struct ScreenMirror {
    _todo: (),
}

impl ScreenMirror {
    pub fn new(grid: GridSize) -> Self {
        let _ = grid;
        todo!()
    }

    /// Replace state with a snapshot (resets the emulator to `snap.grid`).
    pub fn apply_snapshot(&mut self, grid: GridSize, bytes: &[u8]) {
        let _ = (grid, bytes);
        todo!()
    }

    /// Apply incremental output.
    pub fn apply_output(&mut self, bytes: &[u8]) {
        let _ = bytes;
        todo!()
    }

    pub fn grid(&self) -> GridSize {
        todo!()
    }

    /// The vt100 screen for rendering (coroh-tui renders this via tui-term).
    pub fn screen(&self) -> &vt100::Screen {
        todo!()
    }
}
