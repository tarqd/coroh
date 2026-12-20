//! The host's own line-mode client.

use coroh_proto::{HostMsg, JoinRequest};
use coroh_room::RoomInput;
use tokio::sync::mpsc;

use crate::lineio;

use super::LoopIn;

// ---------------------------------------------------------------- host client

/// The host's own line-mode client. Returns on Ctrl-C or SIGTERM (or if the
/// room loop is gone). Stdin EOF only stops input.
pub(super) async fn line_loop(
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
pub(super) fn join_requests_text(list: &[JoinRequest]) -> String {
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
