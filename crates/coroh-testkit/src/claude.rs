//! Running the real `claude` binary against [`MockApi`](crate::mock::MockApi)
//! in a throwaway home.
//!
//! Without a seeded config a fresh Claude Code stops at the theme picker and
//! at "use this custom API key?" (default No), and asks to trust the folder.
//! [`ClaudeHome`] writes the answers into `.claude.json` up front. Those keys
//! are not a documented interface: if a new Claude Code version shows a
//! dialog here, the tests wait on it and time out with it on screen.
//!
//! It also makes Claude's screen deterministic, with documented settings
//! ([`SETTINGS`], the settings reference) and environment ([`ENV`]): one fixed
//! spinner word, no animation, no turn duration or clock, UTC, no tips or
//! suggestions, no cwd in the banner, no telemetry or update checks. The coroh
//! mod's chimes are off, and a stand-in `pbcopy` first on PATH keeps what a mod
//! copies out of the person's own clipboard ([`ClaudeHome::clipboard`]). Some
//! keys need recent versions (`timeFormat`/`timeZone` 2.1.257+,
//! `CLAUDE_CODE_DISABLE_FEATURE_FLAGS` 2.1.319+); older ones ignore them.
//! No model is pinned: a retired one adds warnings and changes the footer.
//! No fixed clock either: Claude shows none with these settings, and
//! macOS can't fake one for the notarized binary.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use portable_pty::CommandBuilder;
use serde_json::json;
use tempfile::TempDir;

use crate::mock::MockApi;
use crate::pty::Term;

/// Dummy key; the mock never checks it.
pub const API_KEY: &str = "sk-ant-api03-coroh-e2e-dummy-key-000000000000";

/// The `claude` to test: `$COROH_E2E_CLAUDE` if set, else `claude` on PATH.
/// `None` when there isn't one; [`require`] decides whether that's a skip.
pub fn binary() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("COROH_E2E_CLAUDE").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join("claude")).find(|p| p.is_file())
}

/// The claude binary, or `None` to skip. With `COROH_E2E_REQUIRE_CLAUDE=1`
/// (CI), a missing binary is a failure, not a skip.
pub fn require() -> Option<PathBuf> {
    let b = binary();
    if b.is_none() {
        assert!(
            std::env::var_os("COROH_E2E_REQUIRE_CLAUDE").is_none_or(|v| v != "1"),
            "COROH_E2E_REQUIRE_CLAUDE=1 but no `claude` found (PATH or $COROH_E2E_CLAUDE)"
        );
        eprintln!("skipping: no `claude` on PATH (set COROH_E2E_CLAUDE or install Claude Code)");
    }
    b
}

/// Wait until `t`'s Claude has `tool`, which a mod registers in its own
/// time: what the mod draws is no proof of it. A plain prompt is sent until
/// a request of its turn lists the tool, so `mock` must answer
/// [`TOOL_PROBE`] with text and `t` have its composer in front.
#[track_caller]
pub fn wait_for_tool(t: &mut Term, mock: &MockApi, tool: &str, timeout: Duration) {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        let from = mock.mark();
        t.type_text(TOOL_PROBE);
        t.pump(Duration::from_millis(300));
        t.send(b"\r");
        let turn = Instant::now() + Duration::from_secs(15).min(timeout);
        while Instant::now() < turn {
            t.pump(Duration::from_millis(100));
            let Some(r) = mock.requests_since(from).into_iter().find(|r| r.is_messages() && r.has_tools() && r.raw.contains(TOOL_PROBE)) else {
                continue;
            };
            let has = r.body["tools"].as_array().is_some_and(|l| l.iter().any(|d| d["name"] == tool));
            // Its turn ends before anything else is typed.
            t.settle(Duration::from_millis(500), Duration::from_secs(5));
            if has {
                return;
            }
            break;
        }
    }
    t.fail(&format!("no request listed the tool {tool}"));
}

/// What [`wait_for_tool`] types.
pub const TOOL_PROBE: &str = "just say hello";

/// `$CLAUDE_CONFIG_DIR/settings.json`.
pub const SETTINGS: &str = r#"{
  "spinnerVerbs": {"mode": "replace", "verbs": ["Working"]},
  "spinnerTipsEnabled": false,
  "prefersReducedMotion": true,
  "showTurnDuration": false,
  "timeFormat": "24-hour",
  "timeZone": "UTC",
  "promptSuggestionEnabled": false,
  "awaySummaryEnabled": false,
  "terminalProgressBarEnabled": false,
  "terminalTitleFromRename": false,
  "companyAnnouncements": [],
  "pluginConfigs": {"coroh@inline": {"options": {"chimes": false}}}
}"#;

/// Environment for Claude (on top of the mock's URL and key).
pub const ENV: &[(&str, &str)] = &[
    ("TZ", "UTC"),
    ("LANG", "C.UTF-8"),
    ("LC_ALL", "C.UTF-8"),
    ("CLAUDE_CODE_HIDE_CWD", "1"),
    ("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1"),
    ("CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY", "1"),
    ("CLAUDE_CODE_DISABLE_FEATURE_FLAGS", "1"),
    ("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "false"),
    ("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", "0"),
    ("CLAUDE_CODE_DISABLE_OFFICIAL_MARKETPLACE_AUTOINSTALL", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("DISABLE_TELEMETRY", "1"),
    ("DISABLE_ERROR_REPORTING", "1"),
    ("DISABLE_COST_WARNINGS", "1"),
    ("DISABLE_INSTALLATION_CHECKS", "1"),
    ("DISABLE_AUTOUPDATER", "1"),
    ("DISABLE_UPDATES", "1"),
];

pub struct ClaudeHome {
    dir: TempDir,
    api_url: String,
}

impl ClaudeHome {
    pub fn new(api_url: &str) -> Self {
        let dir = tempfile::Builder::new().prefix("coroh-e2e-").tempdir().expect("tempdir");
        let home = Self { dir, api_url: api_url.to_owned() };
        for d in [home.home(), home.config_dir(), home.workdir()] {
            std::fs::create_dir_all(d).expect("mkdir");
        }
        let work = std::fs::canonicalize(home.workdir()).expect("canonicalize workdir");
        let tail: String = API_KEY.chars().rev().take(20).collect::<Vec<_>>().into_iter().rev().collect();
        let config = json!({
            "hasCompletedOnboarding": true,
            "theme": "dark",
            "lastOnboardingVersion": "99.0.0",
            "customApiKeyResponses": {"approved": [tail], "rejected": []},
            "projects": {work.to_string_lossy(): {"hasTrustDialogAccepted": true, "hasCompletedProjectOnboarding": true}},
        });
        std::fs::write(home.config_dir().join(".claude.json"), serde_json::to_vec_pretty(&config).unwrap()).expect("write config");
        std::fs::write(home.config_dir().join("settings.json"), SETTINGS).expect("write settings");
        let bin = home.root().join("bin");
        std::fs::create_dir_all(&bin).expect("mkdir");
        let pbcopy = bin.join("pbcopy");
        std::fs::write(&pbcopy, format!("#!/bin/sh\nexec cat > '{}'\n", home.clipboard().display())).expect("write pbcopy");
        std::fs::set_permissions(&pbcopy, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        home
    }

    /// What Claude's `$.ui.copy` last put on the clipboard on macOS (absent: nothing).
    pub fn clipboard(&self) -> PathBuf {
        self.root().join("clipboard")
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }
    pub fn home(&self) -> PathBuf {
        self.root().join("home")
    }
    /// `CLAUDE_CONFIG_DIR` (sessions live in `sessions/` under it).
    pub fn config_dir(&self) -> PathBuf {
        self.root().join("claude")
    }
    /// The project folder Claude runs in (trusted in the seeded config).
    pub fn workdir(&self) -> PathBuf {
        self.root().join("work")
    }

    /// Point `cmd` (claude, or coroh running claude) at the mock, in this
    /// home. (coroh's own config is the caller's: `COROH_CONFIG_DIR`.)
    pub fn apply(&self, cmd: &mut CommandBuilder) {
        cmd.cwd(self.workdir());
        cmd.env("HOME", self.home());
        cmd.env("CLAUDE_CONFIG_DIR", self.config_dir());
        cmd.env("ANTHROPIC_BASE_URL", &self.api_url);
        cmd.env("ANTHROPIC_API_KEY", API_KEY);
        let outer = std::env::var_os("PATH").unwrap_or_default();
        let path = std::iter::once(self.root().join("bin")).chain(std::env::split_paths(&outer));
        cmd.env("PATH", std::env::join_paths(path).expect("PATH"));
        for (k, v) in ENV {
            cmd.env(k, v);
        }
        // The outer environment (a developer's login token, an enclosing
        // Claude Code session's variables) never reaches the child:
        // `Term::spawn` passes only what's set here plus `pty::PASS_ENV`.
    }

    /// `bin` (a `claude`) as a plain child process pointed at the mock, in
    /// this home, run in [`workdir`](Self::workdir). Its environment is
    /// cleared: only what's set here plus [`PASS_ENV`](crate::pty::PASS_ENV)
    /// from ours, as with [`apply`](Self::apply).
    pub fn command(&self, bin: &Path) -> Command {
        let mut c = Command::new(bin);
        c.env_clear();
        for k in crate::pty::PASS_ENV {
            if let Some(v) = std::env::var_os(k) {
                c.env(k, v);
            }
        }
        c.current_dir(self.workdir())
            .env("HOME", self.home())
            .env("CLAUDE_CONFIG_DIR", self.config_dir())
            .env("ANTHROPIC_BASE_URL", &self.api_url)
            .env("ANTHROPIC_API_KEY", API_KEY);
        for (k, v) in ENV {
            c.env(k, v);
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_sets_only_its_own_env_and_pass_env() {
        let home = ClaudeHome::new("http://127.0.0.1:9");
        let c = home.command(Path::new("/bin/claude"));
        let env: std::collections::HashMap<_, _> =
            c.get_envs().map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|v| v.to_string_lossy().into_owned()))).collect();
        assert_eq!(env["ANTHROPIC_BASE_URL"].as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(env["CLAUDE_CONFIG_DIR"].as_deref(), Some(home.config_dir().to_str().unwrap()));
        assert_eq!(env["TZ"].as_deref(), Some("UTC"));
        for k in env.keys() {
            let ours = ["HOME", "CLAUDE_CONFIG_DIR", "ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY"].contains(&k.as_str())
                || ENV.iter().any(|(e, _)| e == k)
                || crate::pty::PASS_ENV.contains(&k.as_str());
            assert!(ours, "unexpected variable {k}");
        }
        assert_eq!(c.get_current_dir(), Some(home.workdir().as_path()));
        assert!(home.config_dir().join(".claude.json").is_file());
    }
}
