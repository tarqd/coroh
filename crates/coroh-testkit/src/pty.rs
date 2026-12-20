//! A program running in a PTY, displayed by an [`Emulator`], the way a user's
//! terminal would: output is parsed into a screen and the terminal's query
//! answers are written back to the program.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::emu::{Emulator, Make, Screen};
use crate::norm;

pub struct Term {
    label: String,
    emu: Box<dyn Emulator>,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    rx: mpsc::Receiver<Vec<u8>>,
    eof: bool,
    /// Every byte the program wrote, for failure artifacts.
    transcript: Vec<u8>,
    started: Instant,
    first_output: Option<Duration>,
    /// Query answers on their way back (see [`Emulator::reply_delay`]).
    in_flight: VecDeque<(Instant, Vec<u8>)>,
}

impl Term {
    /// Run `cmd` at `cols`×`rows` in a fresh emulator from `make`. Its
    /// environment is what the caller set on `cmd`, the emulator's (TERM,
    /// TERM_PROGRAM) and [`PASS_ENV`] from the test's own; nothing else
    /// leaks in (tests often run inside Claude Code, whose session variables
    /// would otherwise reach the Claude under test).
    pub fn spawn(label: impl Into<String>, mut cmd: CommandBuilder, (cols, rows): (u16, u16), make: Make) -> Result<Self> {
        let label = label.into();
        let emu = make(cols, rows);
        isolate_env(&mut cmd);
        for (k, v) in emu.env() {
            cmd.env(k, v);
        }
        let pair = native_pty_system()
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .context("openpty")?;
        let child = pair.slave.spawn_command(cmd).context("spawn")?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().context("pty reader")?;
        let writer = pair.master.take_writer().context("pty writer")?;
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("pty-{label}"))
            .spawn(move || {
                let mut buf = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx.send(buf[..n].to_vec()).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .context("reader thread")?;
        Ok(Self {
            label,
            emu,
            master: pair.master,
            writer,
            child,
            rx,
            eof: false,
            transcript: Vec::new(),
            started: Instant::now(),
            first_output: None,
            in_flight: VecDeque::new(),
        })
    }

    pub fn backend(&self) -> &'static str {
        self.emu.name()
    }

    /// The program's process id (to kill it hard, as a crash would).
    pub fn pid(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Process output for up to `wait` (returns early once something
    /// arrived and the stream went quiet for a moment). Query answers due by
    /// now are written back.
    pub fn pump(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        let mut got = false;
        loop {
            self.deliver_replies();
            let now = Instant::now();
            let left = deadline.saturating_duration_since(now);
            let mut step = if got { left.min(Duration::from_millis(5)) } else { left };
            // Wake up for the next answer due, but don't count it as quiet.
            let reply_due = self.in_flight.front().map(|(due, _)| due.saturating_duration_since(now));
            let for_reply = reply_due.is_some_and(|d| d < step);
            if let Some(d) = reply_due {
                step = step.min(d);
            }
            match self.rx.recv_timeout(step) {
                Ok(chunk) => {
                    got = true;
                    self.first_output.get_or_insert_with(|| self.started.elapsed());
                    self.transcript.extend_from_slice(&chunk);
                    self.emu.feed(&chunk);
                    let replies = self.emu.take_replies();
                    if !replies.is_empty() {
                        self.in_flight.push_back((Instant::now() + self.emu.reply_delay(), replies));
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) if for_reply => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.deliver_replies();
                    return;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.eof = true;
                    return;
                }
            }
        }
    }

    fn deliver_replies(&mut self) {
        let now = Instant::now();
        while self.in_flight.front().is_some_and(|(due, _)| *due <= now) {
            let (_, replies) = self.in_flight.pop_front().expect("front");
            // The program may be gone; its loss shows elsewhere.
            let _ = self.writer.write_all(&replies).and_then(|()| self.writer.flush());
        }
    }

    /// Query answers not yet delivered (a laggy terminal's).
    pub fn replies_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    pub fn screen(&self) -> Screen {
        Screen { backend: self.emu.name(), rows: self.emu.rows(), cursor: self.emu.cursor(), modes: self.emu.modes() }
    }

    /// Pump until `pred` holds, or panic after `timeout` with the screen and
    /// a saved transcript.
    #[track_caller]
    pub fn wait_until(&mut self, what: &str, timeout: Duration, mut pred: impl FnMut(&Screen) -> bool) -> Screen {
        let deadline = Instant::now() + timeout;
        loop {
            let s = self.screen();
            if pred(&s) {
                return s;
            }
            if Instant::now() >= deadline || (self.eof && self.rx.try_recv().is_err()) {
                self.fail(&format!("timed out waiting for {what}"));
            }
            self.pump(Duration::from_millis(50));
        }
    }

    #[track_caller]
    pub fn wait_text(&mut self, needle: &str, timeout: Duration) -> Screen {
        self.wait_until(&format!("{needle:?} on screen"), timeout, |s| s.contains(needle))
    }

    /// Panic with everything useful: the screen, and where the raw output
    /// was saved.
    #[track_caller]
    pub fn fail(&mut self, why: &str) -> ! {
        let saved = self.save_transcript();
        panic!(
            "{} [{}]: {why} (after {:.1?})\n{}\nraw output: {}",
            self.label,
            self.emu.name(),
            self.started.elapsed(),
            self.screen(),
            saved.map_or_else(|e| format!("not saved: {e}"), |p| p.display().to_string())
        );
    }

    /// Write the raw output to `$COROH_E2E_ARTIFACTS` (else the temp dir),
    /// with IP addresses and tickets blanked ([`norm::private_bytes`]): safe
    /// to attach to an issue or keep as a baseline.
    pub fn save_transcript(&self) -> Result<PathBuf> {
        let dir = std::env::var_os("COROH_E2E_ARTIFACTS").map_or_else(|| std::env::temp_dir().join("coroh-e2e"), PathBuf::from);
        std::fs::create_dir_all(&dir)?;
        let name: String = self.label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let path = dir.join(format!("{name}-{}.out", self.emu.name()));
        std::fs::write(&path, norm::private_bytes(&self.transcript))?;
        Ok(path)
    }

    pub fn transcript(&self) -> &[u8] {
        &self.transcript
    }

    /// Pump until the screen hasn't changed for `quiet` (at most `max`), and
    /// return it: for snapshots, after spinners and late redraws are done.
    pub fn settle(&mut self, quiet: Duration, max: Duration) -> Screen {
        let deadline = Instant::now() + max;
        let mut last = self.screen();
        let mut since = Instant::now();
        while Instant::now() < deadline && since.elapsed() < quiet {
            self.pump(Duration::from_millis(50));
            let s = self.screen();
            if s != last {
                last = s;
                since = Instant::now();
            }
        }
        last
    }

    /// Time from spawn to the first byte of output.
    pub fn first_output(&self) -> Option<Duration> {
        self.first_output
    }

    pub fn send(&mut self, bytes: impl AsRef<[u8]>) {
        self.writer.write_all(bytes.as_ref()).and_then(|()| self.writer.flush()).expect("write to pty");
    }

    /// Type text one key at a time, with a short gap (as a person would, so
    /// nothing arrives as a paste).
    pub fn type_text(&mut self, text: &str) {
        for ch in text.chars() {
            let mut b = [0u8; 4];
            self.send(ch.encode_utf8(&mut b).as_bytes());
            self.pump(Duration::from_millis(2));
        }
    }

    /// A left click at (row, col), zero-based, as an SGR mouse report (press
    /// then release). A program that turned mouse tracking on reads it as a
    /// click there; Claude Code gives a pane `Input` the keys this way.
    pub fn click(&mut self, (row, col): (u16, u16)) {
        let (r, c) = (row + 1, col + 1);
        self.send(format!("\x1b[<0;{c};{r}M"));
        self.pump(Duration::from_millis(30));
        self.send(format!("\x1b[<0;{c};{r}m"));
        self.pump(Duration::from_millis(200));
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.emu.resize(cols, rows);
        self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).expect("resize pty");
    }

    /// Pump until the program exits; its exit code.
    #[track_caller]
    pub fn wait_exit(&mut self, timeout: Duration) -> u32 {
        let deadline = Instant::now() + timeout;
        loop {
            self.pump(Duration::from_millis(50));
            if let Ok(Some(st)) = self.child.try_wait() {
                // Drain what it wrote on the way out.
                self.pump(Duration::from_millis(100));
                return st.exit_code();
            }
            if Instant::now() >= deadline {
                self.fail("timed out waiting for exit");
            }
        }
    }
}

/// Variables a child inherits from the test's environment.
pub const PASS_ENV: &[&str] = &["PATH", "TMPDIR", "SHELL", "USER", "LOGNAME", "XDG_RUNTIME_DIR", "RUST_LOG", "RUST_BACKTRACE"];

/// Keep only what the caller set on `cmd`, plus [`PASS_ENV`].
fn isolate_env(cmd: &mut CommandBuilder) {
    let set: Vec<(String, String)> = cmd.iter_extra_env_as_str().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
    cmd.env_clear();
    for k in PASS_ENV {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    for (k, v) in set {
        cmd.env(k, v);
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        let _ = self.child.kill();
        if std::thread::panicking() {
            let _ = self.save_transcript();
        }
    }
}
