//! Shared setup for the end-to-end tests: the built `coroh`, an isolated
//! config per participant, host/guest launchers.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use coroh_termtest::Term;
use coroh_termtest::emu::Make;
use portable_pty::CommandBuilder;
use tempfile::TempDir;

pub const COROH: &str = env!("CARGO_BIN_EXE_coroh");

/// Generous: CI machines are slow and iroh dials take a moment.
pub const T: Duration = Duration::from_secs(30);

/// One person's coroh: their own config dir and identity.
pub struct Person {
    pub name: &'static str,
    pub dir: TempDir,
}

impl Person {
    pub fn new(name: &'static str) -> Self {
        let dir = tempfile::Builder::new().prefix(&format!("coroh-{name}-")).tempdir().unwrap();
        let p = Self { name, dir };
        let out = std::process::Command::new(COROH)
            .args(["id", "new", name, "--name", name])
            .env("COROH_CONFIG_DIR", p.config())
            .env("HOME", p.dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "coroh id new: {}", String::from_utf8_lossy(&out.stderr));
        p
    }

    pub fn log(&self) -> PathBuf {
        self.dir.path().join("coroh.log")
    }

    pub fn config(&self) -> PathBuf {
        self.dir.path().join("coroh")
    }

    /// `coroh <args…>` as this person.
    pub fn cmd(&self, args: &[&str]) -> CommandBuilder {
        let mut c = CommandBuilder::new(COROH);
        c.args(args);
        c.env("COROH_CONFIG_DIR", self.config());
        c.env("HOME", self.dir.path());
        c.env("COROH_LOG", self.log());
        c.env("USER", self.name);
        c.cwd(self.dir.path());
        c
    }
}

impl Drop for Person {
    /// On failure, keep this person's coroh log next to the raw output, with
    /// IP addresses and tickets blanked (iroh logs every address it tries).
    fn drop(&mut self) {
        if std::thread::panicking() {
            let dir = std::env::var_os("COROH_E2E_ARTIFACTS")
                .map_or_else(|| std::env::temp_dir().join("coroh-e2e"), PathBuf::from);
            let _ = std::fs::create_dir_all(&dir);
            let to = dir.join(format!("{}.log", self.name));
            let log = std::fs::read(self.log()).map(|b| coroh_termtest::norm::private_text(&String::from_utf8_lossy(&b)));
            if log.and_then(|l| std::fs::write(&to, l)).is_ok() {
                eprintln!("{} log: {}", self.name, to.display());
            }
        }
    }
}

/// Wait for the host's `--ticket-file` (ticket, then join code with
/// `--join-code`).
pub fn read_ticket(path: &Path, host: &mut Term) -> (String, Option<String>) {
    let deadline = Instant::now() + T;
    loop {
        if let Ok(s) = std::fs::read_to_string(path) {
            let mut lines = s.lines().map(str::to_owned);
            if let Some(t) = lines.next().filter(|t| !t.is_empty()) {
                return (t, lines.next());
            }
        }
        if Instant::now() >= deadline {
            host.fail("no ticket file");
        }
        host.pump(Duration::from_millis(50));
    }
}

/// A fake agent: prints a banner, then echoes input (`cat` on a tty).
pub fn fake_agent(dir: &Path) -> PathBuf {
    let p = dir.join("agent.sh");
    std::fs::write(&p, "#!/bin/sh\nprintf 'AGENT READY\\r\\n'\nexec cat\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

/// Run `f` once per terminal backend.
pub fn each_backend(mut f: impl FnMut(&'static str, Make)) {
    for (name, make) in coroh_termtest::emu::all() {
        eprintln!("--- backend: {name}");
        f(name, make);
    }
}

/// The terminal is left as coroh found it.
#[track_caller]
pub fn assert_restored(t: &mut Term) {
    let m = t.screen().modes;
    if m.alt_screen || m.mouse_tracking || m.bracketed_paste || !m.cursor_visible || m.kitty_keyboard {
        t.fail(&format!("terminal not restored on exit: {m:?}"));
    }
}

/// The host opens on its invite card (it takes every key until closed).
/// Close it and give the agent the keys.
pub fn host_focus_agent(host: &mut Term) {
    host.wait_text("Send this to whoever should join", T);
    host.send(b"\x1b");
    host.wait_until("invite card closed", T, |s| !s.contains("Send this to whoever should join"));
    // The chip names where keys go: `claude ^]` = the agent.
    if !host.screen().contains("claude ^]") {
        host.send(b"\x1d"); // Ctrl-]
    }
    host.wait_text("claude ^]", T);
}
