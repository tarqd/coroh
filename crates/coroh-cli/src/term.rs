//! Terminal ownership: raw mode + alternate screen + bracketed paste, and a
//! blocking thread that forwards crossterm events into the async world.
//!
//! Mouse capture is on while we own the screen (coroh-tui routes the events:
//! wheel scrolls the chat, the agent gets reports when it asks for them, and
//! drag selects text that [`copy_to_clipboard`] puts on the clipboard).
//! Without it, terminals turn the wheel into ↑/↓ keys in the alternate
//! screen, which would scroll the agent's prompt history.
//!
//! Where the terminal speaks the kitty keyboard protocol we ask for its
//! "disambiguate" level, so modified keys like Shift-Enter arrive as such
//! (otherwise some terminals send them as xterm modifyOtherKeys sequences,
//! which crossterm drops). Keys for the agent are re-encoded either way.
//! The question goes out from the input thread, so a terminal that answers
//! late (slow SSH) or never (serial consoles, some multiplexers) doesn't
//! hold up the first frame; crossterm gives up on it after 2 s, and keys
//! typed meanwhile wait, not lost. Answers that arrive after that are parsed
//! as replies and dropped, never read as keys.
//!
//! Every frame is drawn inside a synchronized update (mode 2026), so
//! terminals that support it (Ghostty, kitty, WezTerm, iTerm2, …) never show
//! a half-painted frame; others ignore the mode.

use std::io::Write;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::{DefaultTerminal, Frame};
use tokio::sync::mpsc;

/// Restores the terminal on drop (also on early return / error).
pub struct TermGuard {
    pub terminal: DefaultTerminal,
    /// We pushed kitty keyboard flags (pop them on drop).
    kitty_keys: bool,
    /// The input thread's keyboard probe, until it answers.
    probe: Option<std::sync::mpsc::Receiver<Probe>>,
}

/// From the input thread's kitty keyboard probe.
enum Probe {
    /// About to write the query.
    Asking,
    /// Whether the terminal speaks the protocol.
    Answer(bool),
}

/// How long [`TermGuard::enter`] waits for the keyboard probe: a terminal
/// nearby answers well within this, so its first frame already has the
/// flags pushed, as when the probe was blocking.
const PROBE_GRACE: Duration = Duration::from_millis(50);

impl TermGuard {
    /// Take over the terminal and start the input thread (its events).
    pub fn enter() -> Result<(Self, mpsc::Receiver<Event>)> {
        // ratatui::init installs a panic hook that restores the terminal too.
        let terminal = ratatui::init();
        crossterm::execute!(std::io::stdout(), EnableBracketedPaste, EnableMouseCapture)?;
        let (probe_tx, probe) = std::sync::mpsc::channel();
        let input = spawn_input(probe_tx);
        let mut guard = Self { terminal, kitty_keys: false, probe: Some(probe) };
        // The query is written to the tty from the input thread: let it go
        // out before frames do, so it can't land inside one.
        if let Some(Ok(Probe::Asking)) = guard.probe.as_ref().map(|p| p.recv_timeout(Duration::from_secs(1))) {
            guard.settle_probe(PROBE_GRACE);
        }
        Ok((guard, input))
    }

    /// Push the kitty flags once the probe says the terminal has them
    /// (waiting up to `wait` for its answer).
    fn settle_probe(&mut self, wait: Duration) {
        let Some(probe) = &self.probe else { return };
        match probe.recv_timeout(wait) {
            Ok(Probe::Answer(true)) => {
                self.probe = None;
                self.kitty_keys = crossterm::execute!(
                    std::io::stdout(),
                    PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
                )
                .is_ok();
            }
            Ok(Probe::Answer(false)) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => self.probe = None,
            Ok(Probe::Asking) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }

    /// Draw one frame, atomically on terminals with synchronized output.
    pub fn draw(&mut self, render: impl FnOnce(&mut Frame)) -> std::io::Result<()> {
        self.settle_probe(Duration::ZERO);
        crossterm::queue!(self.terminal.backend_mut(), BeginSynchronizedUpdate)?;
        let drawn = self.terminal.draw(render).map(drop);
        // End the update even if the draw failed, or the terminal stays frozen.
        let ended = crossterm::execute!(self.terminal.backend_mut(), EndSynchronizedUpdate);
        drawn.and(ended)
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        if self.kitty_keys {
            let _ = crossterm::execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = crossterm::execute!(std::io::stdout(), DisableMouseCapture, DisableBracketedPaste);
        ratatui::restore();
    }
}

/// Spawn the input thread: it asks the terminal about the kitty keyboard
/// protocol (answering on `probe`), then forwards events. It stops when the
/// receiver is dropped.
fn spawn_input(probe: std::sync::mpsc::Sender<Probe>) -> mpsc::Receiver<Event> {
    let (tx, rx) = mpsc::channel(256);
    std::thread::Builder::new()
        .name("coroh-input".into())
        .spawn(move || {
            // Blocks this thread only: until the answer, or 2 s (crossterm's
            // timeout) on a terminal that never answers. Events that arrive
            // meanwhile are kept for the loop below.
            let _ = probe.send(Probe::Asking);
            let _ = probe.send(Probe::Answer(matches!(crossterm::terminal::supports_keyboard_enhancement(), Ok(true))));
            loop {
                if tx.is_closed() {
                    break;
                }
                match event::poll(Duration::from_millis(100)) {
                    Ok(true) => match event::read() {
                        Ok(ev) => {
                            if tx.blocking_send(ev).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            tracing::warn!("terminal read failed: {e}");
                            break;
                        }
                    },
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!("terminal poll failed: {e}");
                        break;
                    }
                }
            }
        })
        .expect("spawn input thread");
    rx
}

/// Put `text` on the system clipboard via OSC 52 (the terminal must allow it).
pub fn copy_to_clipboard(text: &str) {
    copy_base64_to_clipboard(&base64(text.as_bytes()));
}

/// OSC 52 with an already-encoded payload. Callers must pass base64 only
/// (no escape characters).
pub fn copy_base64_to_clipboard(b64: &str) {
    debug_assert!(b64.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')));
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{b64}\x07").and_then(|()| out.flush());
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            s.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

/// Frame pacing: redraw at most this often.
pub const FRAME: Duration = Duration::from_millis(16);

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(super::base64(i.as_bytes()), o);
        }
    }
}
