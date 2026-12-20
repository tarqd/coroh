//! The feed: every event the mod needs, numbered, kept in a ring, served as
//! a stream or by long-poll (`GET /v1/feed`, see the module doc of
//! [`super`] for the shapes).
//!
//! Every event gets the next `n` (from 1, one sequence across all event
//! types). The ring keeps at most [`FEED_CAP`] events and [`FEED_BYTES`] of
//! encoded JSON, oldest dropped.
//!
//! `after` is answered from the ring when every event after it is still
//! held. It needs a reset (`{"t":"reset"}`, or `"reset": true`) when it is
//! absent, older than the ring, or newer than the newest event (a cursor
//! from another daemon).
//!
//! Test-only environment overrides, read once when the daemon starts
//! ([`Limits::from_env`]): `COROH_FEED_CAP` (ring events),
//! `COROH_FEED_MAX_BYTES` (bytes before a stream ends with `reopen`),
//! `COROH_FEED_MAX_MS` (time before it does), `COROH_FEED_HB_MS`
//! (heartbeat interval).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper::body::Bytes;
use serde_json::{Map, Value};
use tokio::sync::{Notify, mpsc};

/// Events kept in the ring.
pub(crate) const FEED_CAP: usize = 4000;
/// Encoded bytes kept in the ring.
pub(crate) const FEED_BYTES: usize = 8 * 1024 * 1024;
/// Lines queued per stream subscriber; one that falls this far behind is
/// dropped (its response ends; the client reconnects with `after`).
pub(crate) const SUB_QUEUE: usize = 1024;
/// A stream ends with `reopen` after this many bytes...
pub(crate) const STREAM_MAX_BYTES: usize = 3 * 1024 * 1024;
/// ...or after this long.
pub(crate) const STREAM_MAX: Duration = Duration::from_secs(8 * 60);
/// Heartbeat interval on a stream.
pub(crate) const HEARTBEAT: Duration = Duration::from_secs(15);
/// Longest long-poll wait, in seconds.
pub(crate) const POLL_MAX_WAIT_S: u64 = 25;
/// Most events in one long-poll answer...
pub(crate) const POLL_MAX_EVENTS: usize = 256;
/// ...and most bytes of them.
pub(crate) const POLL_MAX_BYTES: usize = 1024 * 1024;

/// Bounds, with the test overrides applied.
#[derive(Clone, Debug)]
pub(crate) struct Limits {
    pub cap_events: usize,
    pub cap_bytes: usize,
    pub stream_max_bytes: usize,
    pub stream_max: Duration,
    pub heartbeat: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            cap_events: FEED_CAP,
            cap_bytes: FEED_BYTES,
            stream_max_bytes: STREAM_MAX_BYTES,
            stream_max: STREAM_MAX,
            heartbeat: HEARTBEAT,
        }
    }
}

impl Limits {
    pub fn from_env() -> Self {
        let num = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|v| *v > 0)
        };
        let d = Limits::default();
        Limits {
            cap_events: num("COROH_FEED_CAP").map_or(d.cap_events, |v| v as usize),
            cap_bytes: d.cap_bytes,
            stream_max_bytes: num("COROH_FEED_MAX_BYTES")
                .map_or(d.stream_max_bytes, |v| v as usize),
            stream_max: num("COROH_FEED_MAX_MS").map_or(d.stream_max, Duration::from_millis),
            heartbeat: num("COROH_FEED_HB_MS").map_or(d.heartbeat, Duration::from_millis),
        }
    }
}

pub(crate) struct Feed {
    inner: Mutex<Inner>,
    /// Woken on every push (long-poll waiters).
    notify: Notify,
    /// The `n` of the newest `ended` event (0: none yet).
    ended_n: AtomicU64,
    pub limits: Limits,
}

struct Inner {
    /// The next event's `n`.
    next: u64,
    ring: VecDeque<(u64, Arc<str>)>,
    bytes: usize,
    subs: Vec<mpsc::Sender<(u64, Arc<str>)>>,
}

/// A new stream subscriber's start.
pub(crate) struct Subscription {
    /// The newest `n` when it subscribed.
    pub cursor: u64,
    /// The events after `after` (`n` and line), or `None` if it needs a
    /// reset.
    pub replay: Option<Vec<(u64, Arc<str>)>>,
    /// Live events from here on.
    pub rx: mpsc::Receiver<(u64, Arc<str>)>,
}

impl Inner {
    fn newest(&self) -> u64 {
        self.next - 1
    }

    /// The events after `after`, or `None` if `after` needs a reset.
    fn since(&self, after: Option<u64>) -> Option<impl Iterator<Item = &(u64, Arc<str>)>> {
        let after = after?;
        let first = self.ring.front().map_or(self.next, |(n, _)| *n);
        if after.saturating_add(1) < first || after > self.newest() {
            return None;
        }
        let skip = (after + 1 - first) as usize;
        Some(self.ring.iter().skip(skip))
    }
}

impl Feed {
    pub fn new(limits: Limits) -> Self {
        Feed {
            inner: Mutex::new(Inner {
                next: 1,
                ring: VecDeque::new(),
                bytes: 0,
                subs: Vec::new(),
            }),
            notify: Notify::new(),
            ended_n: AtomicU64::new(0),
            limits,
        }
    }

    /// Number `ev` (an object with `t`), keep it and send it to subscribers.
    /// Returns its `n`.
    pub fn push(&self, mut ev: Map<String, Value>) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let n = inner.next;
        inner.next += 1;
        if ev.get("t").and_then(Value::as_str) == Some("ended") {
            self.ended_n.store(n, Ordering::SeqCst);
        }
        ev.insert("n".into(), Value::from(n));
        let line: Arc<str> = Value::Object(ev).to_string().into();
        inner.bytes += line.len();
        inner.ring.push_back((n, line.clone()));
        while inner.ring.len() > self.limits.cap_events || inner.bytes > self.limits.cap_bytes {
            match inner.ring.pop_front() {
                Some((_, old)) => inner.bytes -= old.len(),
                None => break,
            }
        }
        // A full or gone subscriber is dropped.
        inner.subs.retain(|s| s.try_send((n, line.clone())).is_ok());
        drop(inner);
        self.notify.notify_waiters();
        n
    }

    /// The newest `n` (0 before the first event).
    pub fn newest(&self) -> u64 {
        self.inner.lock().unwrap().newest()
    }

    /// Whether a reader that has every event up to `n` has an `ended`.
    pub fn ended_by(&self, n: u64) -> bool {
        let e = self.ended_n.load(Ordering::SeqCst);
        e != 0 && n >= e
    }

    /// Replay after `after` and live events from the same instant.
    pub fn subscribe(&self, after: Option<u64>) -> Subscription {
        let mut inner = self.inner.lock().unwrap();
        let (tx, rx) = mpsc::channel(SUB_QUEUE);
        inner.subs.push(tx);
        Subscription {
            cursor: inner.newest(),
            replay: inner.since(after).map(|it| it.cloned().collect()),
            rx,
        }
    }

    /// One long-poll answer, as JSON text: at once if there are events after
    /// `after` (or it needs a reset), else when one arrives, else after
    /// `wait` with none. Also the `n` of its last event (0 if none).
    pub async fn poll(&self, after: Option<u64>, wait: Duration) -> (String, u64) {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(answer) = self.poll_now(after) {
                return answer;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                let cursor = after.unwrap_or(0);
                return (
                    format!("{{\"events\":[],\"cursor\":{cursor},\"reset\":false}}"),
                    0,
                );
            }
        }
    }

    /// The answer if there is one now, and the `n` of its last event.
    fn poll_now(&self, after: Option<u64>) -> Option<(String, u64)> {
        let inner = self.inner.lock().unwrap();
        let Some(events) = inner.since(after) else {
            let cursor = inner.newest();
            return Some((
                format!("{{\"events\":[],\"cursor\":{cursor},\"reset\":true}}"),
                0,
            ));
        };
        let mut out = String::from("{\"events\":[");
        let mut count = 0;
        let mut cursor = after.unwrap_or(0);
        for (n, line) in events {
            // Always at least one, however big.
            if count == POLL_MAX_EVENTS || (count > 0 && out.len() + line.len() > POLL_MAX_BYTES) {
                break;
            }
            if count > 0 {
                out.push(',');
            }
            out.push_str(line);
            cursor = *n;
            count += 1;
        }
        if count == 0 {
            return None;
        }
        out.push_str(&format!("],\"cursor\":{cursor},\"reset\":false}}"));
        Some((out, cursor))
    }
}

/// A stream response's lines, written by a task into the returned channel:
/// `open`, then `reset` or the replay, then live events with heartbeats,
/// until `reopen` (byte or time cap) or the subscriber is dropped.
/// `took_ended` is set once an `ended` event is handed to the response.
pub(crate) fn stream(
    feed: &Arc<Feed>,
    after: Option<u64>,
    took_ended: Arc<AtomicBool>,
) -> mpsc::Receiver<Bytes> {
    let (tx, rx) = mpsc::channel::<Bytes>(16);
    let sub = feed.subscribe(after);
    let limits = feed.limits.clone();
    let feed = feed.clone();
    tokio::spawn(async move {
        let Subscription {
            cursor,
            replay,
            rx: mut live,
        } = sub;
        let mut written = 0usize;
        // Each send fails only when the response is gone.
        macro_rules! send {
            ($line:expr) => {{
                let mut b = String::from(&*$line);
                b.push('\n');
                written += b.len();
                if tx.send(Bytes::from(b)).await.is_err() {
                    return;
                }
            }};
        }
        // An event: `took_ended` holds while it reaches the response.
        macro_rules! send_event {
            ($n:expr, $line:expr) => {{
                let ended = feed.ended_by($n);
                if ended {
                    took_ended.store(true, Ordering::SeqCst);
                }
                let mut b = String::from(&*$line);
                b.push('\n');
                written += b.len();
                if tx.send(Bytes::from(b)).await.is_err() {
                    took_ended.store(false, Ordering::SeqCst);
                    return;
                }
            }};
        }
        // The last line of the response.
        macro_rules! reopen {
            () => {{
                let _ = tx.send(Bytes::from_static(b"{\"t\":\"reopen\"}\n")).await;
                return;
            }};
        }
        send!(format!("{{\"t\":\"open\",\"cursor\":{cursor}}}"));
        match replay {
            None => send!("{\"t\":\"reset\"}"),
            Some(lines) => {
                for (n, l) in lines {
                    send_event!(n, l);
                    if written >= limits.stream_max_bytes {
                        reopen!();
                    }
                }
            }
        }
        let deadline = tokio::time::sleep(limits.stream_max);
        tokio::pin!(deadline);
        let mut hb = tokio::time::interval_at(
            tokio::time::Instant::now() + limits.heartbeat,
            limits.heartbeat,
        );
        loop {
            if written >= limits.stream_max_bytes {
                reopen!();
            }
            tokio::select! {
                l = live.recv() => match l {
                    Some((n, l)) => send_event!(n, l),
                    // Dropped for falling behind: end the response.
                    None => return,
                },
                _ = hb.tick() => send!("{\"t\":\"hb\"}"),
                _ = &mut deadline => reopen!(),
            }
        }
    });
    rx
}

/// A feed event of type `t` with these fields.
pub(crate) fn event(t: &str, fields: Value) -> Map<String, Value> {
    let mut m = match fields {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    m.insert("t".into(), Value::from(t));
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn feed(cap: usize) -> Feed {
        Feed::new(Limits {
            cap_events: cap,
            ..Limits::default()
        })
    }

    fn ns(answer: &str) -> (Vec<u64>, u64, bool) {
        let v: Value = serde_json::from_str(answer).unwrap();
        let ns = v["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["n"].as_u64().unwrap())
            .collect();
        (
            ns,
            v["cursor"].as_u64().unwrap(),
            v["reset"].as_bool().unwrap(),
        )
    }

    #[test]
    fn numbers_and_ring_cap() {
        let f = feed(3);
        for i in 0..5 {
            assert_eq!(f.push(event("notice", json!({"text": i}))), i + 1);
        }
        assert_eq!(f.newest(), 5);
        // Ring holds 3..=5: after 2 is still whole, after 1 is not.
        assert_eq!(ns(&f.poll_now(Some(2)).unwrap().0), (vec![3, 4, 5], 5, false));
        assert_eq!(ns(&f.poll_now(Some(1)).unwrap().0), (vec![], 5, true));
        assert_eq!(ns(&f.poll_now(None).unwrap().0), (vec![], 5, true));
        // Up to date: nothing yet. Ahead of the feed: reset.
        assert!(f.poll_now(Some(5)).is_none());
        assert_eq!(ns(&f.poll_now(Some(9)).unwrap().0), (vec![], 5, true));
    }

    #[test]
    fn empty_feed() {
        let f = feed(10);
        assert!(f.poll_now(Some(0)).is_none());
        assert_eq!(ns(&f.poll_now(None).unwrap().0), (vec![], 0, true));
    }

    #[test]
    fn byte_cap_drops_oldest() {
        let f = Feed::new(Limits {
            cap_bytes: 300,
            ..Limits::default()
        });
        for _ in 0..10 {
            f.push(event("notice", json!({"text": "x".repeat(80)})));
        }
        let inner = f.inner.lock().unwrap();
        assert!(
            inner.bytes <= 300 && !inner.ring.is_empty(),
            "{}",
            inner.bytes
        );
        assert_eq!(inner.ring.back().unwrap().0, 10);
    }

    #[test]
    fn poll_answer_is_capped() {
        let f = feed(FEED_CAP);
        for _ in 0..(POLL_MAX_EVENTS + 10) {
            f.push(event("hb", json!({})));
        }
        let (got, cursor, _) = ns(&f.poll_now(Some(0)).unwrap().0);
        assert_eq!(
            (got.len(), cursor),
            (POLL_MAX_EVENTS, POLL_MAX_EVENTS as u64)
        );
    }

    #[test]
    fn subscribers_get_live_events_and_slow_ones_are_dropped() {
        let f = feed(FEED_CAP);
        f.push(event("notice", json!({})));
        let mut s = f.subscribe(Some(0));
        assert_eq!((s.cursor, s.replay.as_ref().unwrap().len()), (1, 1));
        assert!(f.subscribe(None).replay.is_none());
        f.push(event("notice", json!({})));
        assert!(s.rx.try_recv().unwrap().1.contains("\"n\":2"));
        for _ in 0..=SUB_QUEUE {
            f.push(event("notice", json!({})));
        }
        // Its queue filled: dropped, so its channel ends after what it holds.
        let mut got = 0;
        while s.rx.try_recv().is_ok() {
            got += 1;
        }
        assert_eq!(got, SUB_QUEUE);
        assert!(
            f.inner.lock().unwrap().subs.is_empty(),
            "full and gone subscribers are dropped"
        );
    }

    #[tokio::test]
    async fn a_stream_and_a_poll_say_when_they_hand_over_ended() {
        let f = Arc::new(feed(FEED_CAP));
        f.push(event("notice", json!({})));
        assert!(!f.ended_by(1));
        let took = Arc::new(AtomicBool::new(false));
        let mut rx = stream(&f, Some(0), took.clone());
        let mut got = String::new();
        while !got.contains("notice") {
            got.push_str(std::str::from_utf8(&rx.recv().await.unwrap()).unwrap());
        }
        assert!(!took.load(Ordering::SeqCst), "no ended yet");
        let n = f.push(event("ended", json!({"reason": "stop"})));
        assert!(f.ended_by(n) && !f.ended_by(n - 1));
        while !got.contains("ended") {
            got.push_str(std::str::from_utf8(&rx.recv().await.unwrap()).unwrap());
        }
        assert!(took.load(Ordering::SeqCst));
        // A replay that carries it counts too.
        let took = Arc::new(AtomicBool::new(false));
        let mut rx = stream(&f, Some(1), took.clone());
        let mut got = String::new();
        while !got.contains("ended") {
            got.push_str(std::str::from_utf8(&rx.recv().await.unwrap()).unwrap());
        }
        assert!(took.load(Ordering::SeqCst));
        assert_eq!(f.poll_now(Some(0)).unwrap().1, n);
        assert_eq!(f.poll_now(None).unwrap().1, 0, "a reset carries no event");
    }

    #[tokio::test]
    async fn poll_waits_for_an_event() {
        let f = Arc::new(feed(FEED_CAP));
        let f2 = f.clone();
        let t = tokio::spawn(async move { f2.poll(Some(0), Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        f.push(event("notice", json!({})));
        assert_eq!(ns(&t.await.unwrap().0), (vec![1], 1, false));
        let empty = f.poll(Some(1), Duration::from_millis(30)).await;
        assert_eq!(ns(&empty.0), (vec![], 1, false));
    }
}
