//! Ports on the guest daemon (protocol v10, port forwarding): the guest's
//! local end. The host offers ports with a `Ports` frame ([`GuestPorts::offer`]);
//! nothing listens on this machine until the guest person opens one
//! ([`GuestPorts::open`], `POST /v1/forward/open`, which needs the join's
//! key). Then a loopback listener takes local connections, and each one is
//! a forward stream of its own to the host ([`coroh_net::open_fwd`]).
//!
//! Which local port. The host's number `P` when it is free on both
//! loopbacks, else one number the OS assigns, never below
//! [`PORT_MIN`]. "Free" means: a connect to `127.0.0.1:P` and to `[::1]:P`
//! are both refused (a server of the guest's own on either family, or on
//! the wildcard address, answers one of them), and binding `P` on both
//! families then succeeds. The binds go through `TcpSocket` with
//! `SO_REUSEADDR` off: tokio's `TcpListener::bind` turns it on, and on
//! macOS a bind to `127.0.0.1:P` then succeeds next to a server holding the
//! wildcard address, taking its loopback traffic. Never one family of `P`:
//! the plain link names `localhost`, which a client may try on `::1`
//! first. An OS-assigned number is bound on `127.0.0.1` first, then the
//! same number on `::1` after the same probe; another number is tried when
//! that fails. On a machine without IPv6 loopback (or with the test knob
//! [`PortsConfig::no_v6`]) only `127.0.0.1` is bound, and the state says
//! so; the knob still probes `::1` where it exists, so a server of the
//! guest's own there keeps its number. Every bind and connect here takes
//! [`loopback`] (the host's local end defines it; `transport_only` holds
//! both files to it).
//!
//! The press takes the number the Open button named, never another: the
//! button shows [`GuestPorts::predict`]'s probe of each offered port (`P`,
//! or `None`: another number, chosen at the press), and
//! [`GuestPorts::open`] gets that number back. `P` is bound only when the
//! button said `P` and `P` is still free on both families; otherwise the
//! open answers [`OpenError::Changed`] with the fresh prediction and binds
//! nothing, so the person presses again on a redrawn button. A button that
//! said another number gets an OS-assigned one, never `P`, even when `P`
//! has come free since.
//!
//! The probes connect to the guest's own servers (and hang up), so they
//! are bounded: one round at a time ([`GuestPorts::predict_soon`]), a
//! request while one runs makes it run once more, rounds start at least
//! [`PREDICT_GAP`] apart, and only a `Ports` frame that changes the list, a
//! close, or a state read when none ran for [`REFRESH_EVERY`] asks for one.
//! At most [`coroh_proto::forward::PORTS_MAX`] ports, two connects each, per
//! round.
//!
//! Each local connection: at most [`PortsConfig::conn_cap`] are open at
//! once across every port (past that the listener accepts and closes at
//! once, never queueing behind the connection's stream limit); each waits
//! for a token of this daemon's own pacing ([`PortsConfig::burst`],
//! [`PortsConfig::per_sec`]) for at most [`PortsConfig::token_wait`], else
//! it is closed; then the stream is opened and the host's answer awaited
//! for at most [`PortsConfig::open_wait`] (a host that never answers holds
//! nothing longer). A host's `FWD_BUSY` or `FWD_RATE` is tried again a few
//! times within that wait, each try taking a pacing token like the first.
//! After the answer, bytes are copied both ways, a half-close passing
//! through. Once the local client has finished sending, the host may stay
//! silent for [`PortsConfig::done_idle`] at most before the connection is
//! cut, so a host that answers and then never finishes holds no slot after
//! the client is gone. How a connection failed is kept per port as a fixed
//! [`Reason`], never anything the host wrote.
//!
//! Cuts. Closing a port ([`GuestPorts::close`]), a `Ports` frame without it,
//! and the role ending ([`GuestPorts::end`]: kicked, left, the room ended,
//! the connection lost, the daemon exiting) close its listeners before
//! they return (a new connection is refused at once) and cut its
//! connections (the stream reset with code 0, the TCP socket closed). The
//! host's cut is the authority; these are the courtesy. A reset with code
//! 0 from the host after the open is an ordinary close: it is how the host
//! answers a stream this side gave up on. As the answer to an open it is a
//! failure (`other`): this side gave nothing up yet.
//!
//! No forwarded byte reaches the daemon's HTTP side, a feed event or state:
//! socket to stream and back, in this file only. Forwarded connections
//! count as nothing for the lease.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use coroh_net::{FwdCall, FwdError, FwdReset, open_fwd};
use coroh_proto::forward::{FWD_OPEN_WAIT, FWD_STREAMS_PER_GUEST, GUEST_OPEN_BURST, GUEST_OPEN_PER_SEC, GUEST_OPEN_WAIT};
use iroh::endpoint::Connection;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::forward_host::PORT_MIN;
use crate::host::{Family, connect_to, loopback};

/// How long a probe's connect may take before the port counts as taken.
const PROBE_WAIT: Duration = Duration::from_millis(500);
/// Probe rounds start at least this far apart.
const PREDICT_GAP: Duration = Duration::from_secs(2);
/// A state read asks for a probe round when none ran for this long.
const REFRESH_EVERY: Duration = Duration::from_secs(10);
/// OS-assigned numbers tried before an open gives up.
const BIND_TRIES: usize = 16;
/// The listener's backlog.
const BACKLOG: u32 = 128;
/// Each direction of a local connection copies through this much.
const COPY_BUF: usize = 16 * 1024;
/// How long the host may stay silent once the local client has finished
/// sending, before the connection is cut.
const DONE_IDLE: Duration = Duration::from_secs(60);
/// Waits before trying a stream again after `FWD_BUSY` or `FWD_RATE`.
const RETRY_AFTER: [Duration; 3] = [Duration::from_millis(100), Duration::from_millis(250), Duration::from_millis(500)];

/// The guest's bounds on its own local connections.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PortsConfig {
    /// How long a stream waits for the host's answer ([`FWD_OPEN_WAIT`]).
    pub open_wait: Duration,
    /// How long a new local connection waits for a pacing token
    /// ([`GUEST_OPEN_WAIT`]).
    pub token_wait: Duration,
    /// Streams opened in a burst ([`GUEST_OPEN_BURST`]).
    pub burst: u64,
    /// Tokens per second ([`GUEST_OPEN_PER_SEC`]).
    pub per_sec: u64,
    /// Local connections open at once, every port together
    /// ([`FWD_STREAMS_PER_GUEST`]).
    pub conn_cap: usize,
    /// How long a stream may stay silent from the host once the local
    /// client has finished sending ([`DONE_IDLE`]).
    pub done_idle: Duration,
    /// Test only (`COROH_FWD_NO_V6=1`): behave as on a machine without
    /// IPv6 loopback.
    pub no_v6: bool,
}

impl Default for PortsConfig {
    fn default() -> Self {
        PortsConfig {
            open_wait: FWD_OPEN_WAIT,
            token_wait: GUEST_OPEN_WAIT,
            burst: GUEST_OPEN_BURST,
            per_sec: GUEST_OPEN_PER_SEC,
            conn_cap: FWD_STREAMS_PER_GUEST,
            done_idle: DONE_IDLE,
            no_v6: false,
        }
    }
}

/// How a local connection failed, as the port's state keeps it: a fixed
/// code and sentence, never host text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// The host refused the stream: not a joined guest, or nothing shared.
    Refused,
    /// The host doesn't share the port (any more).
    NotShared,
    /// The host's stream limits stayed full through the retries.
    Busy,
    /// Over the host's rate through the retries.
    Rate,
    /// The host stopped the port, removed the guest, or ended the room.
    Revoked,
    /// The host found the request malformed.
    BadRequest,
    /// The host's time bound (the request, or idle) ran out.
    Timeout,
    /// The host could not reach its own server on the port.
    HostConnect,
    /// The host reset the stream with a code coroh does not use.
    Other,
    /// The connection to the host is gone.
    Connection,
    /// The host answered something other than an open.
    BadAnswer,
    /// The host did not answer within the open wait.
    NoAnswer,
    /// This daemon's own pacing: no token within the wait.
    Paced,
    /// The local connection cap was reached.
    Full,
}

impl Reason {
    pub fn code(self) -> &'static str {
        match self {
            Reason::Refused => "refused",
            Reason::NotShared => "not_shared",
            Reason::Busy => "busy",
            Reason::Rate => "rate",
            Reason::Revoked => "revoked",
            Reason::BadRequest => "bad_request",
            Reason::Timeout => "timeout",
            Reason::HostConnect => "host_connect",
            Reason::Other => "other",
            Reason::Connection => "connection",
            Reason::BadAnswer => "bad_answer",
            Reason::NoAnswer => "no_answer",
            Reason::Paced => "paced",
            Reason::Full => "full",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Reason::Refused => "the host refused the connection",
            Reason::NotShared => "the host doesn't share this port",
            Reason::Busy => "the host has too many forwarded connections open; try again shortly",
            Reason::Rate => "connections opened too fast for the host; try again shortly",
            Reason::Revoked => "the host stopped sharing this port, or the room ended",
            Reason::BadRequest => "the host refused the request as malformed",
            Reason::Timeout => "the host's time limit for the connection ran out",
            Reason::HostConnect => "the host's server on this port isn't answering",
            Reason::Other => "the host ended the connection",
            Reason::Connection => "the connection to the host is gone",
            Reason::BadAnswer => "the host answered something unexpected",
            Reason::NoAnswer => "the host didn't answer in time",
            Reason::Paced => "too many connections opened at once here; try again shortly",
            Reason::Full => "too many forwarded connections are open here",
        }
    }

    fn of_reset(r: FwdReset) -> Reason {
        match r {
            FwdReset::Refused => Reason::Refused,
            FwdReset::NotShared => Reason::NotShared,
            FwdReset::Busy => Reason::Busy,
            FwdReset::Rate => Reason::Rate,
            FwdReset::Revoked => Reason::Revoked,
            FwdReset::BadRequest => Reason::BadRequest,
            FwdReset::Timeout => Reason::Timeout,
            FwdReset::Connect => Reason::HostConnect,
            FwdReset::Other(_) => Reason::Other,
        }
    }

    /// How a stream ended. `None`: an ordinary close (a reset with code 0
    /// is how the host answers a stream this side gave up on).
    fn of_error(e: &FwdError) -> Option<Reason> {
        match e {
            FwdError::Reset(FwdReset::Other(0)) => None,
            FwdError::Reset(r) => Some(Reason::of_reset(*r)),
            FwdError::Closed => Some(Reason::Connection),
            FwdError::BadAnswer => Some(Reason::BadAnswer),
        }
    }

    /// How an open failed: always a reason (code 0 before the open is
    /// `other`, never the ordinary close it is after).
    fn of_answer(e: &FwdError) -> Reason {
        Reason::of_error(e).unwrap_or(Reason::Other)
    }
}

/// One port's counters while it is open.
#[derive(Debug, Default)]
pub(crate) struct Stats {
    /// Local connections open now.
    pub conns: AtomicUsize,
    /// Bytes from local clients to the host.
    pub sent: AtomicU64,
    /// Bytes from the host to local clients.
    pub received: AtomicU64,
    last: Mutex<Option<Reason>>,
}

impl Stats {
    fn note(&self, r: Reason) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
    }

    pub fn last(&self) -> Option<Reason> {
        *self.last.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What the state shows of one offered port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PortView {
    /// The host's number.
    pub port: u16,
    /// The local number: the bound one once opened, else the prediction
    /// (`None`: another number, chosen at the press).
    pub local: Option<u16>,
    pub opened: bool,
    /// Whether `::1` is bound too (`false`: `127.0.0.1` only).
    pub v6: bool,
    pub conns: usize,
    pub sent: u64,
    pub received: u64,
    pub last: Option<Reason>,
}

/// Why an open could not be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenError {
    /// Not let in yet, or the connection is gone.
    NotJoined,
    /// The host doesn't offer the port.
    NotOffered,
    /// No loopback number could be bound on both families.
    Bind,
    /// The number the Open button named is not the one the press would
    /// take now: the fresh prediction (`None`: another number).
    Changed(Option<u16>),
}

/// What every local connection's task needs.
struct Shared {
    cfg: PortsConfig,
    /// The role's connection once let in (the guest role's own slot).
    conn: Arc<Mutex<Option<Connection>>>,
    /// Local connections open, every port together.
    conns: Arc<AtomicUsize>,
    bucket: Bucket,
}

/// A port's listener, shared with its accept task, which holds the lock
/// only while it polls: taken out (and so closed) by the cut itself.
type Listener = Arc<Mutex<Option<TcpListener>>>;

/// One open port.
struct Run {
    local: u16,
    v6: bool,
    stats: Arc<Stats>,
    /// Dropped to cut every connection of the port.
    _cut: watch::Sender<()>,
    listeners: Vec<Listener>,
    accept: Vec<AbortHandle>,
    #[cfg(test)]
    addrs: Vec<std::net::SocketAddr>,
}

impl Drop for Run {
    fn drop(&mut self) {
        // The listeners close here, before the cut returns: a new
        // connection is refused at once. (Aborting the accept tasks alone
        // closes them only when a worker gets round to dropping the task.)
        for l in &self.listeners {
            drop(l.lock().unwrap_or_else(|e| e.into_inner()).take());
        }
        for a in &self.accept {
            a.abort();
        }
    }
}

#[derive(Default)]
struct State {
    /// The host's last valid list.
    offered: Vec<u16>,
    /// The number each offered port would take (see [`GuestPorts::predict`]).
    predicted: HashMap<u16, Option<u16>>,
    /// When the last probe round started.
    round_at: Option<Instant>,
    /// A probe round is running; `again`: run it once more after.
    predicting: bool,
    again: bool,
    open: BTreeMap<u16, Run>,
    ended: bool,
}

/// The guest role's ports: what the host offers and what is open here.
pub(crate) struct GuestPorts {
    shared: Arc<Shared>,
    state: Mutex<State>,
    /// One open at a time, so two presses don't bind twice.
    opening: tokio::sync::Mutex<()>,
}

impl GuestPorts {
    pub fn new(cfg: PortsConfig, conn: Arc<Mutex<Option<Connection>>>) -> GuestPorts {
        GuestPorts {
            shared: Arc::new(Shared { cfg, conn, conns: Arc::default(), bucket: Bucket::new(cfg.burst, cfg.per_sec) }),
            state: Mutex::default(),
            opening: tokio::sync::Mutex::new(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The host's list (already checked: sorted, at most `PORTS_MAX`, no
    /// 0). Opens nothing; a port no longer offered is closed here. `true`
    /// if anything changed.
    pub fn offer(&self, list: Vec<u16>) -> bool {
        let mut st = self.lock();
        if st.ended || st.offered == list {
            return false;
        }
        st.open.retain(|p, _| list.contains(p));
        st.predicted.retain(|p, _| list.contains(p));
        st.offered = list;
        true
    }

    /// Probe each offered port that is not open (module doc): the number
    /// it would take now. `true` if a prediction changed. One round; the
    /// daemon asks through [`predict_soon`](Self::predict_soon).
    pub async fn predict(&self) -> bool {
        let (todo, probe_v6) = {
            let mut st = self.lock();
            st.round_at = Some(Instant::now());
            let todo: Vec<u16> = st.offered.iter().copied().filter(|p| !st.open.contains_key(p)).collect();
            (todo, self.families().1)
        };
        let mut found = Vec::with_capacity(todo.len());
        for p in todo {
            found.push((p, (p >= PORT_MIN && free(p, probe_v6).await).then_some(p)));
        }
        let mut st = self.lock();
        let mut changed = false;
        for (p, local) in found {
            if st.offered.contains(&p) && !st.open.contains_key(&p) && st.predicted.get(&p) != Some(&local) {
                st.predicted.insert(p, local);
                changed = true;
            }
        }
        changed
    }

    /// Ask for a probe round, off the caller's task (module doc): one runs
    /// at a time, a request while one runs makes it run once more, and
    /// rounds start at least [`PREDICT_GAP`] apart. `then` runs after each
    /// round that changed a prediction.
    pub fn predict_soon(self: &Arc<Self>, then: impl Fn() + Send + 'static) {
        {
            let mut st = self.lock();
            if st.ended || st.offered.is_empty() {
                return;
            }
            if st.predicting {
                st.again = true;
                return;
            }
            st.predicting = true;
        }
        let me = self.clone();
        tokio::spawn(async move {
            loop {
                let next = me.lock().round_at.map(|t| t + PREDICT_GAP);
                if let Some(at) = next {
                    tokio::time::sleep_until(at).await;
                }
                if me.predict().await {
                    then();
                }
                let mut st = me.lock();
                if st.again && !st.ended {
                    st.again = false;
                    continue;
                }
                st.predicting = false;
                return;
            }
        });
    }

    /// From a state read: [`predict_soon`](Self::predict_soon) when no
    /// round is running and none started for [`REFRESH_EVERY`]. Never waits
    /// for the probes.
    pub fn refresh_soon(self: &Arc<Self>, then: impl Fn() + Send + 'static) {
        let due = {
            let st = self.lock();
            !st.predicting && st.round_at.is_none_or(|t| t.elapsed() >= REFRESH_EVERY)
        };
        if due {
            self.predict_soon(then);
        }
    }

    /// Which families are bound and which probed: `::1` is bound where it
    /// exists unless the knob says otherwise, and probed wherever it exists.
    fn families(&self) -> (bool, bool) {
        let have = v6_loopback();
        (have && !self.shared.cfg.no_v6, have)
    }

    /// Open `port` on the number the Open button named (`want`; `None`:
    /// another number): bind its loopback listeners (module doc) and serve
    /// them. An open port is no change. `Changed` with the fresh
    /// prediction when `want` is not the number the press would take.
    pub async fn open(&self, port: u16, want: Option<u16>) -> Result<PortView, OpenError> {
        let _one = self.opening.lock().await;
        {
            let st = self.lock();
            if st.ended {
                return Err(OpenError::NotJoined);
            }
            if !st.offered.contains(&port) {
                return Err(OpenError::NotOffered);
            }
            if st.open.contains_key(&port) {
                return Ok(view(&st, port));
            }
        }
        if self.shared.conn.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            return Err(OpenError::NotJoined);
        }
        let (v6, probe_v6) = self.families();
        let (local, listeners) = match want {
            Some(n) if n == port => match bind_exact(port, v6, probe_v6).await {
                Some(l) => (port, l),
                // Taken since the button was drawn: the button says
                // another number now.
                None => return Err(self.changed(port, None)),
            },
            Some(_) => {
                let fresh = (port >= PORT_MIN && free(port, probe_v6).await).then_some(port);
                return Err(self.changed(port, fresh));
            }
            None => bind_other(port, v6, probe_v6).await.map_err(|e| {
                tracing::warn!(port, "no loopback port could be bound: {e}");
                OpenError::Bind
            })?,
        };
        let (cut, cut_rx) = watch::channel(());
        let stats = Arc::new(Stats::default());
        #[cfg(test)]
        let addrs = listeners.iter().filter_map(|l| l.local_addr().ok()).collect();
        let listeners: Vec<Listener> = listeners.into_iter().map(|l| Arc::new(Mutex::new(Some(l)))).collect();
        let accept = listeners
            .iter()
            .map(|l| {
                tokio::spawn(accept_loop(l.clone(), port, self.shared.clone(), stats.clone(), cut_rx.clone()))
                    .abort_handle()
            })
            .collect();
        let run = Run {
            local,
            v6,
            stats,
            _cut: cut,
            listeners,
            accept,
            #[cfg(test)]
            addrs,
        };
        let mut st = self.lock();
        // A `Ports` frame or the end may have come meanwhile.
        if st.ended || !st.offered.contains(&port) {
            return Err(if st.ended { OpenError::NotJoined } else { OpenError::NotOffered });
        }
        st.open.insert(port, run);
        st.predicted.remove(&port);
        tracing::info!(port, local, "port opened");
        Ok(view(&st, port))
    }

    /// The press's number no longer holds: keep and return the fresh
    /// prediction.
    fn changed(&self, port: u16, fresh: Option<u16>) -> OpenError {
        let mut st = self.lock();
        if st.offered.contains(&port) && !st.open.contains_key(&port) {
            st.predicted.insert(port, fresh);
        }
        OpenError::Changed(fresh)
    }

    /// Close `port` (`None`: every port); its listeners are closed when
    /// this returns. The ports open after it. (Freed numbers are worth a
    /// new prediction: the caller asks for one.)
    pub fn close(&self, port: Option<u16>) -> Vec<u16> {
        let mut st = self.lock();
        match port {
            Some(p) => {
                st.open.remove(&p);
            }
            None => st.open.clear(),
        }
        st.open.keys().copied().collect()
    }

    /// The role ended: everything closed, nothing offered, for good.
    pub fn end(&self) {
        let mut st = self.lock();
        st.ended = true;
        st.open.clear();
        st.offered.clear();
        st.predicted.clear();
    }

    /// Every offered port, ascending.
    pub fn view(&self) -> Vec<PortView> {
        let st = self.lock();
        st.offered.iter().map(|p| view(&st, *p)).collect()
    }

    /// Test only: local connections open now, every port together.
    #[cfg(test)]
    pub fn conns(&self) -> usize {
        self.shared.conns.load(Ordering::SeqCst)
    }

    /// Test only: the addresses `port`'s listeners are bound to.
    #[cfg(test)]
    pub fn bound(&self, port: u16) -> Vec<std::net::SocketAddr> {
        self.lock().open.get(&port).map(|r| r.addrs.clone()).unwrap_or_default()
    }
}

fn view(st: &State, port: u16) -> PortView {
    match st.open.get(&port) {
        Some(r) => PortView {
            port,
            local: Some(r.local),
            opened: true,
            v6: r.v6,
            conns: r.stats.conns.load(Ordering::SeqCst),
            sent: r.stats.sent.load(Ordering::Relaxed),
            received: r.stats.received.load(Ordering::Relaxed),
            last: r.stats.last(),
        },
        None => PortView {
            port,
            local: st.predicted.get(&port).copied().flatten(),
            opened: false,
            v6: false,
            conns: 0,
            sent: 0,
            received: 0,
            last: None,
        },
    }
}

// ---------------------------------------------------------------- binding

/// Whether this machine has IPv6 loopback (a bind to `::1` works).
fn v6_loopback() -> bool {
    TcpSocket::new_v6().and_then(|s| s.bind(loopback(Family::V6, 0))).is_ok()
}

/// Whether a connect to `port` on `family`'s loopback is refused, which is
/// what free means; anything else (an answer, a slow connect, another
/// error) counts as taken.
async fn refused(family: Family, port: u16) -> bool {
    match tokio::time::timeout(PROBE_WAIT, connect_to(family, port)).await {
        Ok(Err(e)) => e.kind() == std::io::ErrorKind::ConnectionRefused,
        _ => false,
    }
}

/// Whether `port` is free on `127.0.0.1` and (with `v6`) on `::1`.
async fn free(port: u16, v6: bool) -> bool {
    refused(Family::V4, port).await && (!v6 || refused(Family::V6, port).await)
}

/// One listener on `family`'s loopback, `SO_REUSEADDR` off.
fn bind_one(family: Family, port: u16) -> std::io::Result<TcpListener> {
    let s = match family {
        Family::V4 => TcpSocket::new_v4()?,
        Family::V6 => TcpSocket::new_v6()?,
    };
    s.set_reuseaddr(false)?;
    s.bind(loopback(family, port))?;
    s.listen(BACKLOG)
}

/// The host's number `want` itself (module doc): free by the probe
/// (`probe_v6`: `::1` too), then bound on `127.0.0.1` and (with `v6`) on
/// `::1`. `None` if any step fails; nothing stays bound then.
async fn bind_exact(want: u16, v6: bool, probe_v6: bool) -> Option<Vec<TcpListener>> {
    if want < PORT_MIN || !free(want, probe_v6).await {
        return None;
    }
    let first = bind_one(Family::V4, want).ok()?;
    if !v6 {
        return Some(vec![first]);
    }
    bind_one(Family::V6, want).ok().map(|second| vec![first, second])
}

/// An OS-assigned number, never `avoid` (the host's) or below
/// [`PORT_MIN`]: bound on `127.0.0.1`, then (with `v6`) the same number on
/// `::1` once the probe (`probe_v6`) finds it free there.
async fn bind_other(avoid: u16, v6: bool, probe_v6: bool) -> std::io::Result<(u16, Vec<TcpListener>)> {
    for _ in 0..BIND_TRIES {
        let first = bind_one(Family::V4, 0)?;
        let n = first.local_addr()?.port();
        if n < PORT_MIN || n == avoid {
            continue;
        }
        if probe_v6 && !refused(Family::V6, n).await {
            continue;
        }
        if !v6 {
            return Ok((n, vec![first]));
        }
        if let Ok(second) = bind_one(Family::V6, n) {
            return Ok((n, vec![first, second]));
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "no loopback port free on both families"))
}

// ---------------------------------------------------------------- serving

/// A local connection slot, every port together; given back on drop.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(count: &Arc<AtomicUsize>, cap: usize) -> Option<Slot> {
        count
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < cap).then_some(n + 1))
            .ok()
            .map(|_| Slot(count.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One of the port's open connections, counted while held.
struct Open(Arc<Stats>);

impl Open {
    fn new(stats: &Arc<Stats>) -> Open {
        stats.conns.fetch_add(1, Ordering::SeqCst);
        Open(stats.clone())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.0.conns.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn accept_loop(l: Listener, port: u16, shared: Arc<Shared>, stats: Arc<Stats>, cut: watch::Receiver<()>) {
    loop {
        // The lock is held only while polling: the cut takes the listener
        // out between two polls.
        let accepted = std::future::poll_fn(|cx| match l.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(l) => l.poll_accept(cx).map(Some),
            None => Poll::Ready(None),
        })
        .await;
        let tcp = match accepted {
            // Cut: the listener is closed.
            None => return,
            Some(Ok((tcp, _))) => tcp,
            Some(Err(e)) => {
                // Out of descriptors, say: never spin.
                tracing::debug!(port, "accept: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        // At the cap: accepted and closed at once, never queued.
        let Some(slot) = Slot::take(&shared.conns, shared.cfg.conn_cap) else {
            stats.note(Reason::Full);
            drop(tcp);
            continue;
        };
        let _ = tcp.set_nodelay(true);
        tokio::spawn(serve(tcp, port, shared.clone(), stats.clone(), cut.clone(), slot));
    }
}

/// One local connection: a pacing token, the stream, the copy.
async fn serve(tcp: TcpStream, port: u16, shared: Arc<Shared>, stats: Arc<Stats>, mut cut: watch::Receiver<()>, _slot: Slot) {
    let _open = Open::new(&stats);
    let token = tokio::select! {
        _ = cut.changed() => return,
        ok = shared.bucket.take(shared.cfg.token_wait) => ok,
    };
    if !token {
        stats.note(Reason::Paced);
        return;
    }
    let deadline = Instant::now() + shared.cfg.open_wait;
    let mut retries = RETRY_AFTER.iter();
    let call = loop {
        let Some(conn) = shared.conn.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            stats.note(Reason::Connection);
            return;
        };
        let answer = tokio::select! {
            _ = cut.changed() => return,
            r = tokio::time::timeout_at(deadline, open_fwd(&conn, port)) => r,
        };
        match answer {
            Err(_) => {
                stats.note(Reason::NoAnswer);
                return;
            }
            Ok(Ok(call)) => break call,
            Ok(Err(FwdError::Reset(r))) if r.try_again() => match retries.next() {
                Some(after) if Instant::now() + *after < deadline => {
                    tokio::select! {
                        _ = cut.changed() => return,
                        _ = tokio::time::sleep(*after) => {}
                    }
                    // A retry is a stream like the first: it waits for a
                    // token of this daemon's pacing, within the open wait.
                    let wait = deadline.saturating_duration_since(Instant::now()).min(shared.cfg.token_wait);
                    let token = tokio::select! {
                        _ = cut.changed() => return,
                        ok = shared.bucket.take(wait) => ok,
                    };
                    if !token {
                        stats.note(Reason::of_reset(r));
                        return;
                    }
                }
                _ => {
                    stats.note(Reason::of_reset(r));
                    return;
                }
            },
            Ok(Err(e)) => {
                stats.note(Reason::of_answer(&e));
                return;
            }
        }
    };
    copy(tcp, call, &stats, cut, shared.cfg.done_idle).await;
}

/// How a copy ended.
enum End {
    /// Both directions finished.
    Done,
    /// Cut here (close, a `Ports` frame, the role's end).
    Cut,
    /// The local client finished sending and the host then stayed silent
    /// for the grace.
    Idle,
    /// The local client's socket failed.
    Local,
    /// The stream failed.
    Stream(FwdError),
}

/// Copy both ways until both directions are done, the stream or the local
/// socket fails, the port is cut, or the host stays silent for `done_idle`
/// after the local client finished sending.
async fn copy(tcp: TcpStream, call: FwdCall, stats: &Stats, mut cut: watch::Receiver<()>, done_idle: Duration) {
    let (mut rd, mut wr) = tcp.into_split();
    let FwdCall { mut send, mut recv } = call;
    // Bytes from the host on this connection, for the grace.
    let moved = AtomicU64::new(0);
    let end = {
        // Local client to host; its end of file finishes the stream.
        let up = async {
            let mut buf = vec![0u8; COPY_BUF];
            loop {
                match rd.read(&mut buf).await {
                    Ok(0) => {
                        let _ = send.finish();
                        return Ok(());
                    }
                    Ok(n) => {
                        send.write_all(&buf[..n]).await.map_err(|e| Some(FwdError::from(e)))?;
                        stats.sent.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Err(_) => return Err(None),
                }
            }
        };
        // Host to local client; the stream's finish shuts the write half.
        let down = async {
            let mut buf = vec![0u8; COPY_BUF];
            loop {
                match recv.read(&mut buf).await {
                    Ok(Some(n)) => {
                        moved.fetch_add(n as u64, Ordering::Relaxed);
                        wr.write_all(&buf[..n]).await.map_err(|_| None)?;
                        stats.received.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Ok(None) => {
                        let _ = wr.shutdown().await;
                        return Ok(());
                    }
                    Err(e) => return Err(Some(FwdError::from(e))),
                }
            }
        };
        tokio::pin!(up, down);
        let (mut up_done, mut down_done) = (false, false);
        // Once the local client finished sending: when the grace runs out
        // unless the host sent something meanwhile.
        let mut idle_at: Option<Instant> = None;
        let mut idle_seen = 0u64;
        loop {
            let r: Result<(), Option<FwdError>> = tokio::select! {
                _ = cut.changed() => break End::Cut,
                _ = tokio::time::sleep_until(idle_at.unwrap_or_else(Instant::now)), if idle_at.is_some() && !down_done => {
                    let now = moved.load(Ordering::Relaxed);
                    if now == idle_seen {
                        break End::Idle;
                    }
                    idle_seen = now;
                    idle_at = Some(Instant::now() + done_idle);
                    continue;
                }
                r = &mut up, if !up_done => {
                    up_done = r.is_ok();
                    if up_done {
                        idle_seen = moved.load(Ordering::Relaxed);
                        idle_at = Some(Instant::now() + done_idle);
                    }
                    r
                }
                r = &mut down, if !down_done => { down_done = r.is_ok(); r }
            };
            match r {
                Err(None) => break End::Local,
                Err(Some(e)) => break End::Stream(e),
                Ok(()) if up_done && down_done => break End::Done,
                Ok(()) => {}
            }
        }
    };
    match end {
        End::Done => {}
        End::Cut | End::Local | End::Idle => {
            let _ = send.reset(0u32.into());
            let _ = recv.stop(0u32.into());
        }
        End::Stream(e) => {
            if let Some(r) = Reason::of_error(&e) {
                stats.note(r);
            }
            let _ = send.reset(0u32.into());
            let _ = recv.stop(0u32.into());
        }
    }
    // The TCP halves drop here: the local client sees the close.
}

// ---------------------------------------------------------------- pacing

/// This daemon's own pacing of the streams it opens: a token bucket of
/// `burst` tokens refilled at `per_sec`, kept as the time the next token is
/// due (the generic cell rate algorithm), so waiting connections are served
/// in the order they came: each reserves the next token as it arrives and
/// sleeps until it is due. (Polling a shared count instead let a connection
/// that came later take the token a waiting one was woken for, again and
/// again: tokio wakes the timers of one millisecond last in, first out, and
/// a page from a server without keep-alive left five of a browser's six
/// connections waiting past the wait.) A connection cut while it waits
/// leaves its token unused.
struct Bucket {
    /// Between two tokens; `None`: no refill (`per_sec` 0, tests only).
    interval: Option<Duration>,
    /// How far ahead of now the next token may be due and still be taken
    /// at once: `burst - 1` intervals.
    tolerance: Duration,
    burst: u64,
    st: Mutex<Due>,
}

struct Due {
    /// When the next token is due (at or before now: the bucket is full).
    next: Instant,
    /// Tokens taken, counted only without a refill.
    taken: u64,
}

impl Bucket {
    fn new(burst: u64, per_sec: u64) -> Bucket {
        let interval = (per_sec > 0).then(|| Duration::from_secs_f64(1.0 / per_sec as f64));
        let tolerance = interval.map_or(Duration::ZERO, |i| i.saturating_mul(u32::try_from(burst.saturating_sub(1)).unwrap_or(u32::MAX)));
        Bucket { interval, tolerance, burst, st: Mutex::new(Due { next: Instant::now(), taken: 0 }) }
    }

    /// Take a token, waiting for it at most `wait`; `false` (after the
    /// wait) if none comes within it.
    async fn take(&self, wait: Duration) -> bool {
        let now = Instant::now();
        let at = {
            let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
            match self.interval {
                _ if self.burst == 0 => None,
                None => (st.taken < self.burst).then(|| {
                    st.taken += 1;
                    now
                }),
                Some(interval) => {
                    let from = st.next.max(now);
                    let at = from.checked_sub(self.tolerance).map_or(now, |t| t.max(now));
                    (at <= now + wait).then(|| {
                        st.next = from + interval;
                        at
                    })
                }
            }
        };
        match at {
            Some(at) => {
                tokio::time::sleep_until(at).await;
                true
            }
            None => {
                tokio::time::sleep(wait).await;
                false
            }
        }
    }
}

#[cfg(test)]
#[path = "forward_guest_tests.rs"]
pub(crate) mod tests;
