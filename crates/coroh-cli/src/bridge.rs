//! `coroh bridge watch`: a client of a daemon's feed, printing its events
//! on stdout. It is the Claude Code mod's third feed transport, after the
//! HTTP stream and long-poll (`daemon/mod.rs` has the feed's contract): the
//! mod spawns it as a child and reads its stdout.
//!
//! `coroh bridge watch --socket <daemon socket> --token-file <info json>
//! [--after <n>]`:
//! - The token is the `token` field of the info file (`<sid>.json`, which
//!   `daemon start` writes), never an argument, since other processes can
//!   list argv.
//! - It opens `GET /v1/feed?after=<n>` in stream mode (`--after` defaults
//!   to 0, the first attach after `daemon start`) and prints every event (a
//!   line with `n`) exactly as the daemon wrote it, one per line, flushed.
//!   `open`, `hb` and `reopen` are not printed. A `reset` is printed as
//!   `{"t":"reset","cursor":<n>}`, `n` from that response's `open` line, and
//!   it goes on from that cursor (the reader then recovers from
//!   `/v1/state`, `/v1/chat` and, on a guest, `/v1/rows`).
//! - When a response ends (`reopen`, a dropped subscriber, an error, no
//!   bytes for [`IDLE`]) it opens the next from the last `n` printed: at
//!   once after `reopen`, otherwise after a backoff of 0.5 s doubling to 5 s
//!   (reset by a response that opens).
//! - It exits 0 after printing an `ended` event, and when its stdout is
//!   closed: a write fails, or (stdout a pipe or socket) the reader hangs up
//!   even while no event is due, so an orphaned watcher doesn't hold the
//!   daemon's lease. It exits 1, with a `coroh:` line on stderr, on a 401,
//!   on a token file it can't read, and when no attempt has opened a feed
//!   response for [`GIVE_UP`] (the daemon is gone).

use std::io::Write;
use std::os::fd::AsFd;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use http_body_util::BodyExt;
use hyper::StatusCode;
use hyper::body::Incoming;
use serde_json::Value;
use tokio::time::Instant;

use crate::daemon::http::{LineSplitter, open_stream};
use crate::{BridgeArgs, BridgeCmd};

/// No feed response for this long: the daemon is gone.
pub const GIVE_UP: Duration = Duration::from_secs(10);
/// A response that sends nothing (not even a heartbeat, every 15 s) for
/// this long is dead.
pub const IDLE: Duration = Duration::from_secs(45);
const BACKOFF_MIN: Duration = Duration::from_millis(500);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// Longest line held while it arrives. The daemon's are far shorter.
const LINE_MAX: usize = 16 * 1024 * 1024;

pub async fn run_client(a: BridgeArgs) -> Result<()> {
    let BridgeCmd::Watch {
        socket,
        token_file,
        after,
    } = a.cmd;
    match watch(&socket, &token_file, after).await {
        Ok(()) => Ok(()),
        Err(e) => {
            eprintln!("coroh: {e:#}");
            std::process::exit(1);
        }
    }
}

/// The `token` field of the daemon's info file.
fn read_token(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading the token file {}", path.display()))?;
    let v: Value = serde_json::from_str(&text)
        .with_context(|| format!("the token file {} is not JSON", path.display()))?;
    match v["token"].as_str() {
        Some(t) if !t.is_empty() => Ok(t.to_string()),
        _ => bail!("the token file {} has no token", path.display()),
    }
}

/// How one response ended.
enum Ended {
    /// An `ended` event was printed, or stdout is closed: exit 0.
    Done,
    /// `{"t":"reopen"}`: open the next at once.
    Reopen,
    /// Anything else: open the next after a backoff.
    Broken(anyhow::Error),
}

async fn watch(socket: &Path, token_file: &Path, mut after: u64) -> Result<()> {
    let token = read_token(token_file)?;
    watch_stdout_hangup();
    let mut backoff = BACKOFF_MIN;
    let mut failing_since: Option<Instant> = None;
    loop {
        let why = match open_stream(socket, &format!("/v1/feed?after={after}"), &token).await {
            Ok((StatusCode::OK, body)) => {
                failing_since = None;
                backoff = BACKOFF_MIN;
                match pump(body, &mut after).await {
                    Ended::Done => return Ok(()),
                    Ended::Reopen => continue,
                    Ended::Broken(e) => {
                        tracing::debug!("bridge: feed response ended: {e:#}");
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                        continue;
                    }
                }
            }
            Ok((StatusCode::UNAUTHORIZED, _)) => {
                bail!(
                    "the daemon at {} refused the token in {} (401)",
                    socket.display(),
                    token_file.display()
                )
            }
            Ok((status, _)) => anyhow!("the daemon answered {status}"),
            Err(e) => e,
        };
        let since = *failing_since.get_or_insert_with(Instant::now);
        let left = GIVE_UP.saturating_sub(since.elapsed());
        if left.is_zero() {
            return Err(why.context(format!(
                "no feed from {} for {} s",
                socket.display(),
                GIVE_UP.as_secs()
            )));
        }
        tracing::debug!("bridge: {why:#}");
        tokio::time::sleep(backoff.min(left)).await;
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

/// Print one response's events; `*after` follows the last `n` printed.
async fn pump(mut body: Incoming, after: &mut u64) -> Ended {
    let mut lines = LineSplitter::default();
    let mut cursor: Option<u64> = None;
    loop {
        let frame = match tokio::time::timeout(IDLE, body.frame()).await {
            Err(_) => return Ended::Broken(anyhow!("nothing for {} s", IDLE.as_secs())),
            Ok(None) => return Ended::Broken(anyhow!("the response ended without reopen")),
            Ok(Some(Err(e))) => return Ended::Broken(e.into()),
            Ok(Some(Ok(f))) => f,
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        lines.push(&data);
        while let Some(line) = lines.next_line() {
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            if let Some(n) = v["n"].as_u64() {
                if n <= *after {
                    continue; // already printed
                }
                if print(line).is_err() {
                    return Ended::Done;
                }
                *after = n;
                if v["t"] == "ended" {
                    return Ended::Done;
                }
                continue;
            }
            match v["t"].as_str() {
                Some("open") => cursor = v["cursor"].as_u64(),
                Some("reset") => {
                    let Some(c) = cursor else {
                        return Ended::Broken(anyhow!("reset before open"));
                    };
                    if print(format!("{{\"t\":\"reset\",\"cursor\":{c}}}").as_bytes()).is_err() {
                        return Ended::Done;
                    }
                    *after = c;
                }
                Some("reopen") => return Ended::Reopen,
                _ => {} // `hb`, and anything newer than this client
            }
        }
        if lines.pending() > LINE_MAX {
            return Ended::Broken(anyhow!("a feed line over {LINE_MAX} bytes"));
        }
    }
}

/// One line on stdout, flushed. An error means stdout is closed.
fn print(line: &[u8]) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(line)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// When stdout is a pipe or a socket, exit 0 as soon as its reader hangs
/// up, without waiting for an event to write.
fn watch_stdout_hangup() {
    use rustix::fs::{FileType, fstat};
    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

    let stdout = std::io::stdout();
    let Ok(st) = fstat(stdout.as_fd()) else {
        return;
    };
    if !matches!(
        FileType::from_raw_mode(st.st_mode),
        FileType::Fifo | FileType::Socket
    ) {
        return;
    }
    let Ok(fd) = stdout.as_fd().try_clone_to_owned() else {
        return;
    };
    // SAFETY: `fd` is an `OwnedFd` the `AsyncFd` owns: it stays open, and
    // the same descriptor, until the `AsyncFd` is dropped.
    let Ok(fd) = (unsafe { AsyncFd::register_with_interest(fd, Interest::WRITABLE) }) else {
        return;
    };
    tokio::spawn(async move {
        loop {
            let Ok(mut ready) = fd.writable().await else {
                return;
            };
            if ready.ready().is_write_closed() {
                std::process::exit(0);
            }
            ready.clear_ready();
        }
    });
}
