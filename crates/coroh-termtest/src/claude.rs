//! Running the real `claude` binary against [`MockApi`](crate::mock::MockApi)
//! in a throwaway home.
//!
//! Without a seeded config a fresh Claude Code stops at the theme picker and
//! at "use this custom API key?" (default No), and asks to trust the folder.
//! [`ClaudeHome`] writes the answers into `.claude.json` up front. Those keys
//! are not a documented interface: if a new Claude Code version shows a
//! dialog here, the tests wait on it and time out with it on screen.

use std::path::{Path, PathBuf};

use portable_pty::CommandBuilder;
use serde_json::json;
use tempfile::TempDir;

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
        home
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
        cmd.env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
        cmd.env("DISABLE_AUTOUPDATER", "1");
        cmd.env("DISABLE_TELEMETRY", "1");
        for k in ["ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_SSE_PORT"] {
            cmd.env_remove(k);
        }
    }
}
