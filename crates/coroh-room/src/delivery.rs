//! `@claude` delivery adapters (DESIGN.md "Delivery adapters").
//!
//! The integration layer calls [`DeliveryAdapter::deliver`] for each
//! `Effect::Deliver` and feeds the returned status back to the room as
//! `RoomInput::DeliveryUpdate`. `Seen` arrives later from a separate signal
//! (Claude `UserPromptSubmit` hook) — out of scope for v1 adapters.
//!
//! ## ClaudeSocket wire format (verified, v2.1.349)
//! Newline-delimited JSON over the session's unix socket; write both lines
//! together, read nothing back:
//! ```text
//! {"type":"auth","token":"<peerToken>"}
//! {"type":"user","message":{"role":"user","content":"<labeled text>"},"priority":"next","uuid":"<dedupe id>"}
//! ```
//! - Body MUST be nested (`message.content`); flat is rejected.
//! - NEVER send a `from-mode` field (that's the hold-gate bypass we reject).
//! - Discovery: `~/.claude/sessions/<pid>.json` has `messagingSocketPath` and
//!   `sessionId`; token in `~/.claude/sessions/<pid>.<hex(sha256(lowercase(socketPath)))>.key`
//!   as JSON `{"peerToken":"…"}`.

use std::path::PathBuf;

use crate::AgentMessage;
use coroh_proto::DeliveryStatus;

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("session discovery: {0}")]
    Discovery(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Harness-agnostic delivery seam.
pub trait DeliveryAdapter: Send + Sync + 'static {
    /// Deliver one message. `Ok(Delivered)` on success. Errors are mapped by
    /// the caller to `DeliveryStatus::Failed { reason }`.
    fn deliver(
        &self,
        msg: &AgentMessage,
    ) -> impl std::future::Future<Output = Result<DeliveryStatus, DeliveryError>> + Send;
}

/// A resolved Claude Code session target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaudeTarget {
    pub pid: u32,
    pub session_id: String,
    pub socket_path: PathBuf,
    pub token: String,
}

impl ClaudeTarget {
    /// Resolve from `<sessions_dir>/<pid>.json` + key file.
    /// `sessions_dir` is normally `~/.claude/sessions`.
    pub fn discover(sessions_dir: &std::path::Path, pid: u32) -> Result<Self, DeliveryError> {
        let _ = (sessions_dir, pid);
        todo!()
    }
}

/// Primary adapter: Claude Code cross-session inbox socket.
pub struct ClaudeSocket {
    pub target: ClaudeTarget,
}

impl ClaudeSocket {
    /// The exact bytes written for `msg` (auth line + user line, each `\n`
    /// terminated). Public for tests.
    pub fn frame(&self, msg: &AgentMessage) -> Vec<u8> {
        let _ = msg;
        todo!()
    }
}

impl DeliveryAdapter for ClaudeSocket {
    async fn deliver(&self, msg: &AgentMessage) -> Result<DeliveryStatus, DeliveryError> {
        let _ = msg;
        todo!()
    }
}

/// Fallback adapter: write the labeled text + `\r` to the agent's stdin via a
/// caller-supplied writer (the integration layer passes a closure that calls
/// `PtyHost::write_input`). Best-effort; no untrusted-peer tagging.
pub struct PtyStdin<F>
where
    F: Fn(&[u8]) -> std::io::Result<()> + Send + Sync + 'static,
{
    pub write: F,
}

impl<F> DeliveryAdapter for PtyStdin<F>
where
    F: Fn(&[u8]) -> std::io::Result<()> + Send + Sync + 'static,
{
    async fn deliver(&self, msg: &AgentMessage) -> Result<DeliveryStatus, DeliveryError> {
        let _ = msg;
        todo!()
    }
}
