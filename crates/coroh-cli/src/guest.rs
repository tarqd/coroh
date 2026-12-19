//! `coroh join`: dial the host, wait to be let in, then chat in line mode
//! (stdin lines in, chat lines out on stdout; formats in `lineio`).
//!
//! Stdin EOF stops input but keeps the session; Ctrl-C or SIGTERM leaves
//! (a polite `Bye`), exit 0, including while waiting to be let in. Being
//! kicked or refused ends with an error (exit 1), as does the host ending
//! the session before letting you in; the host ending it after ends with
//! exit 0.

use anyhow::{Context, Result, bail};
use coroh_net::{CorohTicket, NetOptions, dial};
use std::collections::HashMap;
use tokio::signal::unix::{SignalKind, signal};

use coroh_proto::crypto::{Verified, verify_entry};
use coroh_proto::text::clean_chat;
use coroh_proto::{ChatEntry, EndpointId, GuestMsg, HostMsg, IdentityProof, MsgSig, PROTO_VERSION, RoomKind};
use tokio::sync::mpsc;

use crate::lineio::{self, clean};
use crate::{JoinArgs, identity};

/// Why the session ended.
enum End {
    Quit,
    HostClosed,
    Kicked(String),
    Error(String),
}

pub async fn run(a: JoinArgs) -> Result<()> {
    let ticket: CorohTicket = a.ticket.trim().parse().context("invalid ticket")?;
    let me_id = identity::resolve(a.identity.as_deref(), a.key.as_deref())?;
    let name = a.name.clone().unwrap_or_else(|| me_id.display.clone());
    // A fresh endpoint every session: who you are is the identity, proven
    // for this connection to this room only.
    let secret_key = iroh::SecretKey::generate();
    let me = EndpointId(*secret_key.public().as_bytes());
    let room = EndpointId(*ticket.addr.id.as_bytes());
    // Listen before connecting, so Ctrl-C always leaves politely.
    let mut sigint = signal(SignalKind::interrupt()).context("listening for SIGINT")?;
    let mut sigterm = signal(SignalKind::terminate()).context("listening for SIGTERM")?;

    let mut code = a.code.clone();
    // Most hosts let you in by approval (you read them the code you're
    // shown); a host using a join code asks for one, and we connect again
    // with it.
    let (conn, host_identity) = loop {
        if let Some(c) = &code
            && coroh_room::JoinCode::parse(c).is_none()
        {
            bail!("that doesn't look like a join code (8 letters/digits, e.g. K7QM-3XPD)");
        }
        eprintln!("coroh: connecting…");
        let identity = IdentityProof::sign(&me_id.key, me_id.kind, &me, &room);
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: name.clone(), code: code.clone(), identity };
        let mut conn = dial(&ticket, hello, NetOptions { secret_key: Some(secret_key.clone()), no_relay: a.no_relay })
            .await
            .context("connecting to host")?;
        let mut first = conn.rx.recv().await.context("waiting for the host")?;
        if let Some(HostMsg::Pending { code: pair, host_name }) = &first {
            eprintln!(
                "coroh: waiting for {} to let you in. Tell them this code: {}",
                clean(host_name),
                clean(pair)
            );
            // Ctrl-C while waiting: withdraw properly, so the host's list
            // clears now rather than at the connection's idle timeout. The
            // host hanging up is not ours to withdraw from: it falls through
            // to the `None` arm below.
            #[allow(clippy::large_enum_variant, reason = "one value, held briefly on the stack")]
            enum Wait {
                Frame(Option<HostMsg>),
                Signal,
            }
            let wait = tokio::select! {
                r = conn.rx.recv() => Wait::Frame(r.context("waiting for the host")?),
                _ = sigint.recv() => Wait::Signal,
                _ = sigterm.recv() => Wait::Signal,
            };
            match wait {
                Wait::Frame(f) => first = f,
                Wait::Signal => {
                    let _ = conn.tx.send(&GuestMsg::Bye).await;
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), conn.tx.finish()).await;
                    conn.conn.close(0u32.into(), b"bye");
                    conn.endpoint.close().await;
                    eprintln!("coroh: stopped waiting");
                    return Ok(());
                }
            }
            if first.is_none() {
                bail!("the host ended the session before letting you in");
            }
        }
        match first {
            Some(HostMsg::Welcome { proto, host_proof, kind, .. }) => {
                if proto != PROTO_VERSION {
                    bail!("host speaks protocol {proto}, we speak {PROTO_VERSION}");
                }
                // Who's hosting, proven to this connection. Without it, hang up.
                if !host_proof.verify(&room, &me) {
                    conn.conn.close(0u32.into(), b"bad host proof");
                    bail!("the host's identity proof doesn't check out; disconnected");
                }
                if kind != RoomKind::Chat {
                    let _ = conn.tx.send(&GuestMsg::Bye).await;
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), conn.tx.finish()).await;
                    conn.conn.close(0u32.into(), b"unsupported room kind");
                    conn.endpoint.close().await;
                    bail!("this room shares a Claude Code session; this build can only join chat rooms");
                }
                break (conn, host_proof.identity);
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
    let coroh_net::GuestConn { mut tx, mut rx, conn, endpoint, .. } = conn;
    let known = identity::peers().unwrap_or_default();
    match known.iter().find(|p| p.id == host_identity) {
        Some(p) => eprintln!("coroh: joined as {name} · {} ✓ is hosting", p.label),
        None => eprintln!("coroh: joined as {name}"),
    }
    let mut checker = EntryChecker { room, last: HashMap::new() };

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

    let mut lines = Some(lineio::stdin_lines());
    let mut client_ref = 0u64;
    let end = loop {
        tokio::select! {
            line = next_line(&mut lines) => match line {
                Some(text) => {
                    if let Some(msg) = signed_chat(&me_id.key, &room, &me, &mut client_ref, &text)
                        && let Err(e) = tx.send(&msg).await
                    {
                        break End::Error(format!("send failed: {e}"));
                    }
                }
                None => lines = None,
            },
            msg = net_rx.recv() => match msg {
                None => break End::HostClosed,
                Some(Err(e)) => break End::Error(e),
                Some(Ok(m)) => match m {
                    HostMsg::Kicked { reason } | HostMsg::Denied { reason } => break End::Kicked(reason),
                    HostMsg::Chat(e) => show_entry(&mut checker, &e),
                    HostMsg::ChatHistory(h) => h.iter().for_each(|e| show_entry(&mut checker, e)),
                    HostMsg::Notice(text) => lineio::print_notice(&text),
                    // System lines already say who came and went.
                    _ => {}
                },
            },
            _ = sigint.recv() => break End::Quit,
            _ = sigterm.recv() => break End::Quit,
        }
    };

    if matches!(end, End::Quit) {
        let _ = tx.send(&GuestMsg::Bye).await;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(1), tx.finish()).await;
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
        End::Kicked(r) => bail!("removed from the room: {}", clean(&r)),
        End::Error(e) => bail!("connection lost: {e}"),
    }
}

/// The next stdin line; pending forever once stdin is closed.
async fn next_line(lines: &mut Option<mpsc::Receiver<String>>) -> Option<String> {
    match lines {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// Print an entry, flagged first if its signature or counter is off.
fn show_entry(checker: &mut EntryChecker, e: &ChatEntry) {
    if !checker.check(e) {
        lineio::print_notice(&format!(
            "unverified message shown as from {}: the host may have changed or made it up",
            clean(&e.from_name)
        ));
    }
    lineio::print_entry(e);
}

/// Clean, number and sign a chat line, as the room expects it (it refuses
/// text that isn't already clean, since it can't change signed text).
/// `None` if nothing's left to send.
fn signed_chat(
    key: &coroh_proto::crypto::SigningKey,
    room: &EndpointId,
    me: &EndpointId,
    client_ref: &mut u64,
    raw: &str,
) -> Option<GuestMsg> {
    let text = clean_chat(raw);
    if text.is_empty() {
        return None;
    }
    *client_ref += 1;
    let sig = MsgSig::sign(key, room, me, *client_ref, &text);
    Some(GuestMsg::Chat { client_ref: *client_ref, text, sig })
}

/// Checks every chat entry's signature, and that each sender's counter goes
/// up (a repeat is a replay). The host relays every line, so a bad one can
/// only be flagged beside it.
struct EntryChecker {
    room: EndpointId,
    last: HashMap<EndpointId, u64>,
}

impl EntryChecker {
    /// Whether `e` checks out: a system line, or a signed line whose
    /// sender's counter went up.
    fn check(&mut self, e: &ChatEntry) -> bool {
        match verify_entry(e, &self.room) {
            Verified::System => true,
            Verified::Bad => false,
            Verified::By(_) => {
                let s = e.signed.as_ref().expect("verified entries are signed");
                let fresh = self.last.get(&s.endpoint).is_none_or(|l| s.seq > *l);
                if fresh {
                    self.last.insert(s.endpoint, s.seq);
                }
                fresh
            }
        }
    }
}

fn prompt_code() -> Result<String> {
    use std::io::{BufRead, Write};
    eprint!("join code: ");
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).context("reading join code")?;
    Ok(line.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use coroh_proto::crypto::SigningKey;
    use coroh_proto::{ChatKind, Signed};

    const ROOM: EndpointId = EndpointId([1; 32]);
    const ME: EndpointId = EndpointId([2; 32]);

    /// A chat entry as the room relays `msg` from `ME`.
    fn relayed(key: &SigningKey, msg: &GuestMsg, seq: u64) -> ChatEntry {
        let GuestMsg::Chat { client_ref, text, sig } = msg.clone() else { panic!("{msg:?}") };
        ChatEntry {
            seq,
            ts_ms: 0,
            from: Some(ME),
            from_name: "gus".into(),
            kind: ChatKind::Human,
            text,
            signed: Some(Signed { identity: key.identity(), endpoint: ME, seq: client_ref, sig }),
        }
    }

    #[test]
    fn signed_chat_cleans_and_counts() {
        let key = SigningKey::from_bytes(&[5; 32]);
        let mut n = 0;
        assert!(signed_chat(&key, &ROOM, &ME, &mut n, " \u{202E} \t").is_none());
        assert_eq!(n, 0, "nothing sent, nothing counted");
        let m = signed_chat(&key, &ROOM, &ME, &mut n, "  hi\x1b[31m  there \n\n\nyou ").unwrap();
        let GuestMsg::Chat { client_ref, text, sig } = &m else { panic!("{m:?}") };
        assert_eq!((*client_ref, text.as_str()), (1, "hi [31m there\n\nyou"));
        assert!(sig.verify(&key.identity(), &ROOM, &ME, 1, text));
        // A command is one line.
        let GuestMsg::Chat { client_ref, text, .. } = signed_chat(&key, &ROOM, &ME, &mut n, "/who\nnow").unwrap() else {
            panic!()
        };
        assert_eq!((client_ref, text.as_str()), (2, "/who now"));
    }

    #[test]
    fn entry_checker_flags_replays_and_bad_signatures() {
        let key = SigningKey::from_bytes(&[5; 32]);
        let mut n = 0;
        let mut c = EntryChecker { room: ROOM, last: HashMap::new() };
        let first = relayed(&key, &signed_chat(&key, &ROOM, &ME, &mut n, "one").unwrap(), 1);
        let second = relayed(&key, &signed_chat(&key, &ROOM, &ME, &mut n, "two").unwrap(), 2);
        assert!(c.check(&first));
        assert!(c.check(&second));
        // The same line again (a replay), or an older one: flagged.
        assert!(!c.check(&second));
        assert!(!c.check(&first));
        // Edited by the host: flagged.
        let mut edited = relayed(&key, &signed_chat(&key, &ROOM, &ME, &mut n, "three").unwrap(), 3);
        edited.text.push('!');
        assert!(!c.check(&edited));
        // Unsigned: fine for a system line, flagged for a chat line.
        let mut sys = first.clone();
        sys.signed = None;
        assert!(!c.check(&sys));
        sys.kind = ChatKind::System;
        sys.from = None;
        assert!(c.check(&sys));
        // Signed for another room: flagged.
        let mut other = EntryChecker { room: EndpointId([9; 32]), last: HashMap::new() };
        assert!(!other.check(&first));
    }
}
