//! The bridge from a blocking pack build to an async stream: a [`Body`]
//! (the async end, read by whoever copies it into a stream) and its
//! [`BodyWriter`] (`std::io::Write`, on a blocking thread). The host's SYNC
//! answers use it (`host::sync`), and so does a guest pushing an offered
//! pack (`daemon::offer_guest`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::mpsc;

/// One piece of a [`Body`].
pub(crate) enum Chunk {
    Bytes(Vec<u8>),
    /// Everything was written.
    End,
}

/// How many chunks a [`BodyWriter`] may be ahead of the peer.
pub(crate) const BODY_CHUNKS: usize = 8;
/// A [`BodyWriter`] hands its bytes on in pieces of at most this size, so
/// a body holds at most `BODY_CHUNKS + 1` of them however large one write
/// is (a pack entry is written whole, and may be a large object).
pub(crate) const BODY_CHUNK: usize = 64 * 1024;

/// The bytes after a response header, made by a [`BodyWriter`] on a
/// blocking thread. Dropping it sets `stop` (the maker's interrupt flag)
/// and makes the writer's next write fail with an I/O error.
pub(crate) struct Body {
    pub(crate) chunks: mpsc::Receiver<Chunk>,
    stop: Arc<AtomicBool>,
    pub(crate) done: Option<Box<dyn FnOnce() + Send>>,
    /// Held until the body is dropped (a pack build's permit).
    _kept: Vec<Box<dyn std::any::Any + Send>>,
}

impl Body {
    /// A body and the writer that fills it; `stop` is set when the body is
    /// dropped (sent or not).
    pub fn channel(stop: Arc<AtomicBool>) -> (Body, BodyWriter) {
        let (tx, chunks) = mpsc::channel(BODY_CHUNKS);
        let body = Body { chunks, stop, done: None, _kept: Vec::new() };
        (body, BodyWriter { tx, buf: Vec::with_capacity(BODY_CHUNK) })
    }

    /// A body of `text`, handed on as the guest takes it.
    pub fn text(text: Arc<str>) -> Body {
        let (tx, chunks) = mpsc::channel(BODY_CHUNKS);
        tokio::spawn(async move {
            for piece in text.as_bytes().chunks(BODY_CHUNK) {
                if tx.send(Chunk::Bytes(piece.to_vec())).await.is_err() {
                    return;
                }
            }
            let _ = tx.send(Chunk::End).await;
        });
        Body { chunks, stop: Arc::default(), done: None, _kept: Vec::new() }
    }

    /// Call `f` once the whole body was handed to the guest's stream.
    pub fn on_done(mut self, f: impl FnOnce() + Send + 'static) -> Body {
        self.done = Some(Box::new(f));
        self
    }

    /// Keep `x` until the body is dropped: after it was sent whole, or cut.
    pub fn keep(mut self, x: impl Send + 'static) -> Body {
        self._kept.push(Box::new(x));
        self
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The blocking end of a [`Body`] (`std::io::Write`; call it only off the
/// runtime, as in `spawn_blocking`). A write is handed on in pieces of at
/// most [`BODY_CHUNK`] bytes and blocks while the guest is [`BODY_CHUNKS`]
/// pieces behind, so a large write returns only once all but those last
/// pieces have gone to the guest. It fails once the body is dropped.
/// Dropped without [`BodyWriter::finish`], the body ends incomplete.
pub(crate) struct BodyWriter {
    tx: mpsc::Sender<Chunk>,
    buf: Vec<u8>,
}

impl BodyWriter {
    fn hand_on(&mut self, chunk: Chunk) -> std::io::Result<()> {
        self.tx
            .blocking_send(chunk)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "the answer is no longer wanted"))
    }

    /// Hand on what is buffered, then mark the body complete.
    pub fn finish(mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut self)?;
        self.hand_on(Chunk::End)
    }
}

impl std::io::Write for BodyWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let mut rest = data;
        while !rest.is_empty() {
            let n = (BODY_CHUNK - self.buf.len()).min(rest.len());
            self.buf.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if self.buf.len() >= BODY_CHUNK {
                self.flush()?;
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(BODY_CHUNK));
        self.hand_on(Chunk::Bytes(chunk))
    }
}
