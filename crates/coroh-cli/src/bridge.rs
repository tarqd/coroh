//! The bridge: a running `coroh host`'s link to local clients. Today it
//! streams the room's chat; Phase 2 makes it the Claude Code mod's link to
//! the daemon (docs/co-clauding-plan.md), adding write requests (send a
//! line, admit, kick, …) and maybe HTTP framing, since a mod can reach a
//! Unix socket with `$.http`.
//!
//! `coroh host` listens on a Unix socket in a fresh 0700 directory (removed
//! when the session ends) and prints its path on stderr (`coroh: bridge
//! socket: <path>`). The directory's mode is the only access control.
//! `coroh bridge watch` is the client; `$COROH_BRIDGE` is only the default
//! for its `--socket`.
//!
//! Protocol: newline-delimited JSON, one object per line, `t` its type. The
//! client's first line is its request:
//! - `{"t":"watch","after":N}` (`after` optional): the host answers with every
//!   kept entry whose `seq > after`, then each new entry as it happens, until
//!   either side closes. Each is
//!   `{"t":"entry","seq","ts","who","kind","text"}`, `kind` one of
//!   `human|system`.
//!
//! Any other request gets no reply: the host closes the connection.
//!
//! Only broadcast traffic (what every guest sees) crosses the bridge, never
//! host-only notices (join requests, codes).

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use coroh_proto::{ChatEntry, ChatKind, HostMsg};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

/// Max bytes in a client's request line.
const MAX_REQUEST: usize = 64 * 1024;
/// Lines queued per watcher; a watcher that falls this far behind is dropped
/// (it can watch again from its last seq).
pub const WATCH_QUEUE: usize = 1024;

/// What the room loop needs to hear from the bridge.
pub enum BridgeIn {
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
    // One arm today; Phase 2 adds write requests here.
    match req["t"].as_str() {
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

pub fn entry_line(e: &ChatEntry) -> String {
    let kind = match e.kind {
        ChatKind::Human => "human",
        ChatKind::System => "system",
    };
    json!({
        "t": "entry",
        "seq": e.seq,
        "ts": e.ts_ms,
        "who": e.from_name,
        "kind": kind,
        "text": e.text,
    })
    .to_string()
}

/// The bridge line for a broadcast, if it is chat traffic.
pub fn broadcast_line(msg: &HostMsg) -> Option<String> {
    match msg {
        HostMsg::Chat(e) => Some(entry_line(e)),
        _ => None,
    }
}

// ------------------------------------------------------------- client side

/// `coroh bridge watch`: print the host's chat as JSON lines until it closes.
pub async fn run_client(a: crate::BridgeArgs) -> Result<()> {
    let socket = a.socket.context("no bridge socket: pass --socket or set $COROH_BRIDGE")?;
    let stream = UnixStream::connect(&socket)
        .await
        .with_context(|| format!("connecting to {}", socket.display()))?;
    let (rd, mut wr) = stream.into_split();
    let req = match a.cmd {
        crate::BridgeCmd::Watch { after } => json!({ "t": "watch", "after": after }),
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
    use coroh_proto::EndpointId;

    #[test]
    fn wire_shapes() {
        let mut e = ChatEntry {
            seq: 3,
            ts_ms: 10,
            from: Some(EndpointId([1; 32])),
            from_name: "alice".into(),
            kind: ChatKind::Human,
            text: "fix it".into(),
            signed: None,
        };
        let v: Value = serde_json::from_str(&entry_line(&e)).unwrap();
        assert_eq!(v, json!({ "t": "entry", "seq": 3, "ts": 10, "who": "alice", "kind": "human", "text": "fix it" }));
        e.kind = ChatKind::System;
        let v: Value = serde_json::from_str(&entry_line(&e)).unwrap();
        assert_eq!(v["kind"], "system");
        for gone in ["id", "status", "reason"] {
            assert!(v.get(gone).is_none(), "{gone}");
        }
        assert_eq!(broadcast_line(&HostMsg::Chat(e.clone())), Some(entry_line(&e)));
        assert!(broadcast_line(&HostMsg::Notice("x".into())).is_none());
    }

    #[tokio::test]
    async fn watch_over_the_socket() {
        let dir = BridgeDir::create().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let server = serve(&dir.socket, tx).unwrap();

        let mut w = UnixStream::connect(&dir.socket).await.unwrap();
        w.write_all(b"{\"t\":\"watch\",\"after\":2}\n").await.unwrap();
        let Some(BridgeIn::Watch { after, tx }) = rx.recv().await else { panic!("no watch") };
        assert_eq!(after, Some(2));
        tx.send("{\"t\":\"x\"}".into()).await.unwrap();
        drop(tx);
        let mut got = String::new();
        w.read_to_string(&mut got).await.unwrap();
        assert_eq!(got, "{\"t\":\"x\"}\n");

        // Anything else (the old `invite` included): no reply, closed socket.
        let mut u = UnixStream::connect(&dir.socket).await.unwrap();
        u.write_all(b"{\"t\":\"invite\"}\n").await.unwrap();
        let mut got = String::new();
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), u.read_to_string(&mut got)).await;
        assert!(matches!(read, Ok(Ok(0))), "{read:?} {got:?}");
        assert!(rx.try_recv().is_err(), "nothing reached the room");

        // The directory is private, and goes away with the session.
        use std::os::unix::fs::PermissionsExt;
        let parent = dir.socket.parent().unwrap().to_path_buf();
        assert_eq!(std::fs::metadata(&parent).unwrap().permissions().mode() & 0o777, 0o700);
        server.abort();
        drop(dir);
        assert!(!parent.exists());
    }
}
