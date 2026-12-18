//! `coroh join`: dial the host, render the mirror read-only, chat.

use anyhow::{Context, Result, bail};
use coroh_mirror::ScreenMirror;
use coroh_net::{CorohTicket, NetOptions, dial};
use coroh_proto::{GuestMsg, HostMsg, PROTO_VERSION, Recipient, Role};
use coroh_tui::{ChatUi, UiAction};
use crossterm::event::Event;
use tokio::sync::mpsc;

use crate::{JoinArgs, host::apply_host_msg, keyfile, term};

/// Why the session ended, printed after the terminal is restored.
enum End {
    Quit,
    HostClosed,
    AgentExited,
    Kicked(String),
    Error(String),
}

pub async fn run(a: JoinArgs) -> Result<()> {
    let ticket: CorohTicket = a.ticket.trim().parse().context("invalid ticket")?;
    let secret_key = if a.ephemeral { None } else { Some(keyfile::load_or_create(a.key.as_deref())?) };

    let mut code = a.code.clone();
    // Handshake before taking over the terminal, so waiting and denials
    // print plainly. Most hosts let you in by approval (you read them the
    // code you're shown); a host using a join code asks for one, and we
    // connect again with it.
    let (conn, room_name, grid) = loop {
        if let Some(c) = &code
            && coroh_room::JoinCode::parse(c).is_none()
        {
            bail!("that doesn't look like a join code (8 letters/digits, e.g. K7QM-3XPD)");
        }
        eprintln!("coroh: connecting…");
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: a.name.clone(), code: code.clone() };
        let mut conn = dial(&ticket, hello, NetOptions { secret_key: secret_key.clone(), no_relay: a.no_relay })
            .await
            .context("connecting to host")?;
        let mut first = conn.rx.recv().await.context("waiting for the host")?;
        if let Some(HostMsg::Pending { code: pair, host_name }) = &first {
            eprintln!(
                "\ncoroh: waiting for {} to let you in. Tell them this code:\n\n    {}\n",
                clean(host_name),
                clean(pair)
            );
            // Ctrl-C while waiting: withdraw properly, so the host's list
            // clears now rather than at the connection's idle timeout.
            first = tokio::select! {
                r = conn.rx.recv() => r.context("waiting for the host")?,
                _ = tokio::signal::ctrl_c() => {
                    let _ = conn.tx.send(&GuestMsg::Bye).await;
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), conn.tx.finish()).await;
                    conn.conn.close(0u32.into(), b"bye");
                    conn.endpoint.close().await;
                    eprintln!("coroh: stopped waiting");
                    return Ok(());
                }
            };
        }
        match first {
            Some(HostMsg::Welcome { proto, room_name, grid, .. }) => {
                if proto != PROTO_VERSION {
                    bail!("host speaks protocol {proto}, we speak {PROTO_VERSION}");
                }
                break (conn, clean(&room_name), grid.clamped());
            }
            Some(HostMsg::NeedCode) if code.is_none() => {
                eprintln!("coroh: this host lets guests in with a join code.");
                code = Some(prompt_code()?);
            }
            Some(HostMsg::Denied { reason }) => bail!("host refused: {}", clean(&reason)),
            Some(other) => bail!("unexpected frame from host: {other:?}"),
            None => bail!("host closed the connection"),
        }
    };
    let coroh_net::GuestConn { mut tx, mut rx, conn, endpoint, me, .. } = conn;

    // FrameReceiver::recv is not cancel-safe; give it its own task.
    let (net_tx, mut net_rx) = mpsc::channel::<Result<HostMsg, String>>(1024);
    let reader = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(Some(m)) => {
                    if net_tx.send(Ok(m)).await.is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = net_tx.send(Err(e.to_string())).await;
                    break;
                }
            }
        }
    });

    let mut ui = ChatUi::new(Role::Guest);
    ui.set_me(me);
    ui.set_connection_status(format!("in {} as {me}", clean(&room_name)));
    let mut screen = ScreenMirror::new(grid);

    let mut guard = term::TermGuard::enter()?;
    let mut input = term::spawn_input();
    let mut tick = tokio::time::interval(term::FRAME);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dirty = true;
    let mut client_ref = 0u64;

    let end = loop {
        tokio::select! {
            ev = input.recv() => {
                let Some(ev) = ev else { break End::Quit };
                let action = match ev {
                    Event::Key(k) => ui.handle_key(k),
                    Event::Paste(s) => ui.handle_paste(s),
                    Event::Mouse(m) => ui.handle_mouse(m),
                    _ => None,
                };
                dirty = true;
                match action {
                    Some(UiAction::Quit) => break End::Quit,
                    Some(UiAction::SendLine(text)) => {
                        client_ref += 1;
                        if let Err(e) = tx.send(&GuestMsg::Chat { client_ref, to: Recipient::Room, text }).await {
                            break End::Error(format!("send failed: {e}"));
                        }
                    }
                    Some(UiAction::Ask(text)) => {
                        client_ref += 1;
                        if let Err(e) = tx.send(&GuestMsg::Chat { client_ref, to: Recipient::Agent, text }).await {
                            break End::Error(format!("send failed: {e}"));
                        }
                    }
                    // Guests never drive the agent.
                    Some(UiAction::PtyInput(_)) | None => {}
                }
                if let Some(t) = ui.take_typing()
                    && let Err(e) = tx.send(&GuestMsg::Typing(t)).await
                {
                    break End::Error(format!("send failed: {e}"));
                }
            }
            msg = net_rx.recv() => {
                dirty = true;
                match msg {
                    None => break End::HostClosed,
                    Some(Err(e)) => break End::Error(e),
                    Some(Ok(m)) => match m {
                        HostMsg::Snapshot { grid, bytes } => screen.apply_snapshot(grid, &bytes),
                        HostMsg::Output(b) => screen.apply_output(&b),
                        HostMsg::Kicked { reason } => break End::Kicked(reason),
                        HostMsg::Denied { reason } => break End::Kicked(reason),
                        HostMsg::AgentExited { .. } => break End::AgentExited,
                        // Resize: a fresh Snapshot follows; nothing to do.
                        other => apply_host_msg(&mut ui, other),
                    },
                }
            }
            _ = tick.tick(), if dirty || ui.has_timers() => {
                ui.expire(std::time::Instant::now());
                if let Some(t) = ui.take_typing()
                    && let Err(e) = tx.send(&GuestMsg::Typing(t)).await
                {
                    break End::Error(format!("send failed: {e}"));
                }
                dirty = false;
                guard.terminal.draw(|f| coroh_tui::draw(f, &mut ui, screen.screen()))?;
                if let Some(text) = ui.take_copied() {
                    term::copy_to_clipboard(&text);
                }
                // The host's program may not write to a guest's clipboard.
                screen.take_clipboard();
            }
        }
    };
    drop(guard);

    if matches!(end, End::Quit) {
        let _ = tx.send(&GuestMsg::Bye).await;
        let _ = tx.finish().await;
    }
    reader.abort();
    conn.close(0u32.into(), b"bye");
    endpoint.close().await;

    match end {
        End::Quit => Ok(()),
        End::HostClosed => {
            eprintln!("coroh: the host ended the session");
            Ok(())
        }
        End::AgentExited => {
            eprintln!("coroh: the host's agent exited; session ended");
            Ok(())
        }
        End::Kicked(r) => bail!("removed from the room: {}", clean(&r)),
        End::Error(e) => bail!("connection lost: {e}"),
    }
}

/// Host-supplied text printed outside the TUI (after the terminal is
/// restored) must not carry terminal escapes: drop C0/C1 controls and DEL,
/// and cap the length.
fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

fn prompt_code() -> Result<String> {
    use std::io::{BufRead, Write};
    eprint!("join code: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).context("reading join code")?;
    Ok(line.trim().to_string())
}
