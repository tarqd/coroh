//! Terminal ownership: raw mode + alternate screen + bracketed paste, and a
//! blocking thread that forwards crossterm events into the async world.

use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event};
use ratatui::DefaultTerminal;
use tokio::sync::mpsc;

/// Restores the terminal on drop (also on early return / error).
pub struct TermGuard {
    pub terminal: DefaultTerminal,
}

impl TermGuard {
    pub fn enter() -> Result<Self> {
        // ratatui::init installs a panic hook that restores the terminal too.
        let terminal = ratatui::init();
        crossterm::execute!(std::io::stdout(), EnableBracketedPaste)?;
        Ok(Self { terminal })
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
        ratatui::restore();
    }
}

/// Spawn the input thread. It stops when the receiver is dropped.
pub fn spawn_input() -> mpsc::Receiver<Event> {
    let (tx, rx) = mpsc::channel(256);
    std::thread::Builder::new()
        .name("coroh-input".into())
        .spawn(move || {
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

/// Frame pacing: redraw at most this often.
pub const FRAME: Duration = Duration::from_millis(16);

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
