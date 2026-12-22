//! The network side of `coroh host`: guest queues, the accept loop, writers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use anyhow::Result;
use coroh_net::{FrameSender, HostEndpoint};
use coroh_proto::{EndpointId, GUEST_FRAME_MAX, HostMsg, RoomKind};
use iroh::endpoint::Connection;
use tokio::sync::mpsc;

use super::{
    CLOSE_GRACE, GUEST_QUEUE, HELLO_MAX, HELLO_TIMEOUT, LoopIn, MAX_PENDING, SEND_TIMEOUT, WAITING_FRAME_MAX,
};

/// Into a guest writer task.
pub(crate) enum Out {
    /// A frame (shared between guests for a broadcast) and its
    /// [`frame_cost`], given back to the queue once written.
    Msg(Arc<HostMsg>, usize),
    /// Finish the stream and close.
    Close,
}

/// What a frame counts against a guest's byte budget: summed row text plus
/// 64 a row for `Rows` and `RowHistory`, summed text plus 256 an entry for
/// `ChatHistory`, 512 for anything else.
pub(crate) fn frame_cost(m: &HostMsg) -> usize {
    match m {
        HostMsg::Rows(rows) | HostMsg::RowHistory { rows, .. } => rows.iter().map(|r| r.text.len() + 64).sum(),
        HostMsg::ChatHistory(entries) => entries.iter().map(|e| e.text.len() + 256).sum(),
        _ => 512,
    }
}

/// One guest's outbound queue: at most [`GUEST_QUEUE`] frames (the channel)
/// and `budget` bytes of [`frame_cost`] queued or being written.
#[derive(Clone)]
pub(crate) struct GuestQueue {
    pub(super) tx: mpsc::Sender<Out>,
    /// Cost of the frames queued and not yet written; the writer lowers it.
    held: Arc<AtomicUsize>,
    budget: usize,
    /// The guest was let into a `CoClaude` room (its `Welcome` is queued):
    /// its reader takes frames as large as its rows need from then on.
    welcomed: Arc<AtomicBool>,
}

impl GuestQueue {
    /// A queue and the receiving half its writer reads.
    pub(crate) fn new(budget: usize) -> (GuestQueue, mpsc::Receiver<Out>, Arc<AtomicUsize>) {
        let (tx, rx) = mpsc::channel(GUEST_QUEUE);
        let held = Arc::new(AtomicUsize::new(0));
        (GuestQueue { tx, held: held.clone(), budget, welcomed: Arc::default() }, rx, held)
    }

    /// Queue a frame, or `Err` if it would pass either bound (the guest is
    /// too slow). A frame into an empty queue is always taken.
    pub(crate) fn push(&self, msg: Arc<HostMsg>) -> Result<(), ()> {
        let cost = frame_cost(&msg);
        let held = self.held.load(Ordering::SeqCst);
        if held > 0 && held + cost > self.budget {
            return Err(());
        }
        if matches!(*msg, HostMsg::Welcome { kind: RoomKind::CoClaude, .. }) {
            // Before it is sent: the guest's rows may follow at once.
            self.welcomed.store(true, Ordering::SeqCst);
        }
        self.held.fetch_add(cost, Ordering::SeqCst);
        if self.tx.try_send(Out::Msg(msg, cost)).is_err() {
            self.held.fetch_sub(cost, Ordering::SeqCst);
            return Err(());
        }
        Ok(())
    }
}

pub(super) struct GuestSlot {
    pub(super) generation: u64,
    pub(super) out: GuestQueue,
    pub(super) conn: Connection,
}

/// Ask the writer to flush + finish; force-close after a grace period in case
/// it's stuck on a non-reading peer.
pub(super) fn close_slot(slot: GuestSlot) {
    let GuestSlot { out, conn, .. } = slot;
    tokio::spawn(async move {
        let _ = tokio::time::timeout(CLOSE_GRACE, out.tx.send(Out::Close)).await;
        tokio::time::sleep(CLOSE_GRACE).await;
        conn.close(0u32.into(), b"bye");
    });
}

// ---------------------------------------------------------------- network

pub(super) async fn accept_loop(endpoint: Arc<HostEndpoint>, loop_tx: mpsc::UnboundedSender<LoopIn>, queue_bytes: usize) {
    let pending = Arc::new(AtomicUsize::new(0));
    let mut generation = 0u64;
    while let Some(conn) = endpoint.accept().await {
        let peer = conn.peer;
        if pending.load(Ordering::SeqCst) >= MAX_PENDING {
            tracing::warn!(%peer, "too many pending connections; refusing");
            conn.conn.close(2u32.into(), b"busy");
            continue;
        }
        pending.fetch_add(1, Ordering::SeqCst);
        generation += 1;
        tracing::info!(%peer, generation, "guest connected");
        let (out_tx, out_rx, held) = GuestQueue::new(queue_bytes);
        let welcomed = out_tx.welcomed.clone();
        let coroh_net::HostConn {
            tx, mut rx, conn, ..
        } = conn;
        // Register before the reader can forward anything (same channel ⇒ ordered).
        if loop_tx
            .send(LoopIn::Connected {
                peer,
                generation,
                out: out_tx,
                conn: conn.clone(),
            })
            .is_err()
        {
            break;
        }
        tokio::spawn(guest_writer(peer, tx, out_rx, held, conn.clone()));
        let loop_tx = loop_tx.clone();
        let pending = pending.clone();
        tokio::spawn(async move {
            // First frame: small, and on a deadline.
            let first = tokio::time::timeout(HELLO_TIMEOUT, rx.recv_max(HELLO_MAX)).await;
            pending.fetch_sub(1, Ordering::SeqCst);
            let mut next = match first {
                Ok(Ok(Some(msg))) => Some(msg),
                Ok(Ok(None)) => None,
                Ok(Err(e)) => {
                    tracing::debug!(%peer, "bad first frame: {e}");
                    None
                }
                Err(_) => {
                    tracing::debug!(%peer, "no Hello within {HELLO_TIMEOUT:?}");
                    None
                }
            };
            while let Some(msg) = next.take() {
                if loop_tx
                    .send(LoopIn::Guest {
                        peer,
                        generation,
                        msg,
                    })
                    .is_err()
                {
                    break;
                }
                let max = || if welcomed.load(Ordering::SeqCst) { GUEST_FRAME_MAX } else { WAITING_FRAME_MAX };
                match rx.recv_within(max).await {
                    Ok(m) => next = m,
                    Err(e) => tracing::debug!(%peer, "read ended: {e}"),
                }
            }
            let _ = loop_tx.send(LoopIn::Disconnected { peer, generation });
            conn.close(0u32.into(), b"bye");
        });
    }
}

/// Where a guest writer puts frames (the guest's stream; a stub in tests).
pub(super) trait FrameSink {
    /// One frame, with a deadline.
    async fn send(&mut self, m: &HostMsg) -> Result<(), String>;
    async fn finish(&mut self);
}

impl FrameSink for FrameSender<HostMsg> {
    /// A deadline on progress, so a non-reading peer can't pin the
    /// writer: [`SEND_TIMEOUT`] with no byte of the frame taken. Not on the
    /// whole frame: a large one (a history chunk) goes one stream window
    /// per round trip, and a guest reading steadily over a slow relayed
    /// link must not be dropped as too slow for it.
    async fn send(&mut self, m: &HostMsg) -> Result<(), String> {
        FrameSender::send_within(self, m, SEND_TIMEOUT).await.map_err(|e| e.to_string())
    }

    async fn finish(&mut self) {
        let _ = tokio::time::timeout(SEND_TIMEOUT, FrameSender::finish(self)).await;
    }
}

/// Writes room frames to one guest.
async fn guest_writer(
    peer: EndpointId,
    tx: FrameSender<HostMsg>,
    rx: mpsc::Receiver<Out>,
    held: Arc<AtomicUsize>,
    conn: Connection,
) {
    if let Err(e) = write_frames(tx, rx, &held).await {
        tracing::debug!(%peer, "write ended: {e}");
    }
    conn.close(0u32.into(), b"bye");
}

/// The writer's loop: each frame's cost leaves `held` once it is written.
pub(super) async fn write_frames(mut tx: impl FrameSink, mut rx: mpsc::Receiver<Out>, held: &AtomicUsize) -> Result<(), String> {
    loop {
        match rx.recv().await {
            None | Some(Out::Close) => {
                tx.finish().await;
                return Ok(());
            }
            Some(Out::Msg(m, cost)) => {
                tx.send(&m).await?;
                held.fetch_sub(cost, Ordering::SeqCst);
            }
        }
    }
}
