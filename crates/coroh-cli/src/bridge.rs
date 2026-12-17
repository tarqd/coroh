//! Host ↔ Claude Code mod bridge: the room's chat, streamed to the coroh mod
//! running inside the hosted Claude, which appends each line to the
//! transcript as a row the model never reads.
//!
//! `coroh host` listens on a Unix socket in a fresh 0700 directory and hands
//! its path to Claude as `$COROH_BRIDGE` (and its own binary as
//! `$COROH_BIN`). The mod talks to it through `coroh bridge watch|say`.
//!
//! Protocol: newline-delimited JSON, one object per line, `t` its type. The
//! client's first line is its request:
//! - `{"t":"watch","after":N}` (`after` optional): the host answers with every
//!   kept entry whose `seq > after`, then each new entry and delivery update
//!   as it happens, until either side closes.
//!   - `{"t":"entry","seq","ts","who","kind","text"}`, `kind` one of
//!     `human|agent|system`; an `agent` entry also has `id` and `status`
//!     (and `reason` for `rejected|failed`).
//!   - `{"t":"delivery","id","status"[,"reason"]}`.
//! - `{"t":"say","text":"…"}`: a line as if the host typed it in coroh
//!   (chat, `@claude …` or a `/command`); answered `{"t":"ok"}`.
//!
//! Only broadcast traffic (what every guest sees) crosses the bridge, never
//! host-only notices: the transcript is mirrored to guests.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use coroh_proto::{ChatEntry, ChatKind, DeliveryStatus, HostMsg, MsgId};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

/// Max bytes in a client's request line.
const MAX_REQUEST: usize = 64 * 1024;
/// Lines queued per watcher; a watcher that falls this far behind is dropped
/// (the mod re-watches from its last seq).
pub const WATCH_QUEUE: usize = 1024;

/// What the room loop needs to hear from the bridge.
pub enum BridgeIn {
    /// A host line from the mod (`say`).
    Say(String),
    /// A new watcher: send it history after `after`, then live lines.
    Watch { after: Option<u64>, tx: mpsc::Sender<String> },
}

/// The socket's private directory; removed on drop.
pub struct BridgeDir {
    dir: PathBuf,
    pub socket: PathBuf,
}

impl BridgeDir {
    pub fn create() -> Result<Self> {
        let name = format!("coroh-{}", hex::encode(rand::random::<[u8; 8]>()));
        let dir = std::env::temp_dir().join(name);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        let socket = dir.join("bridge.sock");
        Ok(Self { dir, socket })
    }
}

impl Drop for BridgeDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Accept bridge clients until the task is aborted.
pub fn serve(socket: &Path, to_room: mpsc::UnboundedSender<BridgeIn>) -> Result<tokio::task::JoinHandle<()>> {
    let listener = UnixListener::bind(socket).with_context(|| format!("binding {}", socket.display()))?;
    Ok(tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { break };
            let to_room = to_room.clone();
            tokio::spawn(async move {
                if let Err(e) = client(stream, to_room).await {
                    tracing::debug!("bridge client: {e:#}");
                }
            });
        }
    }))
}

async fn client(stream: UnixStream, to_room: mpsc::UnboundedSender<BridgeIn>) -> Result<()> {
    let (rd, mut wr) = stream.into_split();
    let mut rd = BufReader::new(rd);
    let mut line = Vec::new();
    let n = (&mut rd).take(MAX_REQUEST as u64).read_until(b'\n', &mut line).await?;
    if n == 0 {
        return Ok(());
    }
    let req: Value = serde_json::from_slice(&line).context("request is not JSON")?;
    match req["t"].as_str() {
        Some("say") => {
            let text = req["text"].as_str().context("say: no text")?.to_string();
            to_room.send(BridgeIn::Say(text)).ok().context("room closed")?;
            wr.write_all(b"{\"t\":\"ok\"}\n").await?;
        }
        Some("watch") => {
            let (tx, mut rx) = mpsc::channel(WATCH_QUEUE);
            to_room
                .send(BridgeIn::Watch { after: req["after"].as_u64(), tx })
                .ok()
                .context("room closed")?;
            while let Some(l) = rx.recv().await {
                wr.write_all(l.as_bytes()).await?;
                wr.write_all(b"\n").await?;
            }
        }
        other => bail!("unknown request {other:?}"),
    }
    Ok(())
}


// ------------------------------------------------------------- wire shapes

fn status_fields(status: &DeliveryStatus) -> (&'static str, Option<&str>) {
    match status {
        DeliveryStatus::AwaitingApproval => ("awaiting", None),
        DeliveryStatus::Sent => ("sent", None),
        DeliveryStatus::Delivered => ("delivered", None),
        DeliveryStatus::Seen => ("seen", None),
        DeliveryStatus::Rejected { reason } => ("rejected", Some(reason)),
        DeliveryStatus::Failed { reason } => ("failed", Some(reason)),
    }
}

pub fn entry_line(e: &ChatEntry) -> String {
    let mut v = json!({
        "t": "entry",
        "seq": e.seq,
        "ts": e.ts_ms,
        "who": e.from_name,
        "text": e.text,
    });
    match &e.kind {
        ChatKind::Human => v["kind"] = "human".into(),
        ChatKind::System => v["kind"] = "system".into(),
        ChatKind::ToAgent { id, status } => {
            let (s, reason) = status_fields(status);
            v["kind"] = "agent".into();
            v["id"] = (*id).into();
            v["status"] = s.into();
            if let Some(r) = reason {
                v["reason"] = r.into();
            }
        }
    }
    v.to_string()
}

pub fn delivery_line(id: MsgId, status: &DeliveryStatus) -> String {
    let (s, reason) = status_fields(status);
    let mut v = json!({ "t": "delivery", "id": id, "status": s });
    if let Some(r) = reason {
        v["reason"] = r.into();
    }
    v.to_string()
}

/// The bridge line for a broadcast, if it is chat traffic.
pub fn broadcast_line(msg: &HostMsg) -> Option<String> {
    match msg {
        HostMsg::Chat(e) => Some(entry_line(e)),
        HostMsg::Delivery { id, status } => Some(delivery_line(*id, status)),
        _ => None,
    }
}

// ------------------------------------------------------------- client side

/// `coroh bridge watch|say`, run by the mod.
pub async fn run_client(a: crate::BridgeArgs) -> Result<()> {
    let socket = a.socket.context("no bridge socket: pass --socket or set $COROH_BRIDGE")?;
    let stream = UnixStream::connect(&socket)
        .await
        .with_context(|| format!("connecting to {}", socket.display()))?;
    let (rd, mut wr) = stream.into_split();
    let req = match a.cmd {
        crate::BridgeCmd::Watch { after } => json!({ "t": "watch", "after": after }),
        crate::BridgeCmd::Say => {
            let mut text = String::new();
            tokio::io::stdin().read_to_string(&mut text).await?;
            json!({ "t": "say", "text": text.trim_end_matches(['\r', '\n']) })
        }
    };
    wr.write_all(format!("{req}\n").as_bytes()).await?;
    let mut out = tokio::io::stdout();
    let mut lines = BufReader::new(rd).lines();
    while let Some(l) = lines.next_line().await? {
        out.write_all(l.as_bytes()).await?;
        out.write_all(b"\n").await?;
        out.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use coroh_proto::PeerId;

    #[test]
    fn wire_shapes() {
        let e = ChatEntry {
            seq: 3,
            ts_ms: 10,
            from: Some(PeerId([1; 32])),
            from_name: "alice".into(),
            kind: ChatKind::ToAgent { id: 7, status: DeliveryStatus::Failed { reason: "nope".into() } },
            text: "fix it".into(),
        };
        let v: Value = serde_json::from_str(&entry_line(&e)).unwrap();
        assert_eq!(v["t"], "entry");
        assert_eq!(v["kind"], "agent");
        assert_eq!((v["id"].as_u64(), v["status"].as_str(), v["reason"].as_str()), (Some(7), Some("failed"), Some("nope")));
        let d: Value = serde_json::from_str(&delivery_line(7, &DeliveryStatus::Seen)).unwrap();
        assert_eq!((d["t"].as_str(), d["status"].as_str()), (Some("delivery"), Some("seen")));
        assert!(broadcast_line(&HostMsg::Notice("x".into())).is_none());
    }

    #[tokio::test]
    async fn say_and_watch_over_the_socket() {
        let dir = BridgeDir::create().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let server = serve(&dir.socket, tx).unwrap();

        let mut s = UnixStream::connect(&dir.socket).await.unwrap();
        s.write_all(b"{\"t\":\"say\",\"text\":\"hi\"}\n").await.unwrap();
        let mut reply = String::new();
        s.read_to_string(&mut reply).await.unwrap();
        assert_eq!(reply, "{\"t\":\"ok\"}\n");
        assert!(matches!(rx.recv().await, Some(BridgeIn::Say(t)) if t == "hi"));

        let mut w = UnixStream::connect(&dir.socket).await.unwrap();
        w.write_all(b"{\"t\":\"watch\",\"after\":2}\n").await.unwrap();
        let Some(BridgeIn::Watch { after, tx }) = rx.recv().await else { panic!("no watch") };
        assert_eq!(after, Some(2));
        tx.send("{\"t\":\"x\"}".into()).await.unwrap();
        drop(tx);
        let mut got = String::new();
        w.read_to_string(&mut got).await.unwrap();
        assert_eq!(got, "{\"t\":\"x\"}\n");
        server.abort();
    }
}
