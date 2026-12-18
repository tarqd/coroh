//! `coroh` binary — the integration layer.
//!
//! Owns all IO and wires the crates together:
//! - `coroh host [opts] [-- <claude args…>]` — run `claude` in a PTY
//!   (coroh-mirror), run the room (coroh-room), accept guests over iroh
//!   (coroh-net), draw the composed TUI (coroh-tui). Prints a **ticket** (where
//!   the room is) and a **join code** (what admits you; rotates on `/kick`).
//!   The coroh Claude Code plugin is embedded in the binary and passed to
//!   `claude` as `--plugin-dir` (see `plugin.rs`; `--no-plugin` to skip).
//! - `coroh join <ticket> [code]` — dial a host and draw the same TUI with a
//!   read-only agent pane. Prompts for the code if not given.
//!
//! The terminal is in raw/alternate-screen mode while running, so logs go to a
//! file (`--log <path>` or `$COROH_LOG`), never stderr.

mod bridge;
mod guest;
mod host;
mod keyfile;
mod plugin;
mod term;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "coroh", version, about = "Share a coding agent's session: watch, chat, summon with @claude")]
struct Cli {
    /// Write tracing logs here (or set $COROH_LOG). Default: no logs.
    #[arg(long, global = true, env = "COROH_LOG")]
    log: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Host a session: run claude and share it. Args after `--` go to claude.
    Host(HostArgs),
    /// Join a hosted session with a ticket.
    Join(JoinArgs),
    /// Print this machine's coroh peer id (for a host's --allow list).
    Id(IdArgs),
    /// Talk to a running host's chat bridge (used by the coroh Claude Code mod).
    #[command(hide = true)]
    Bridge(BridgeArgs),
}

#[derive(clap::Args)]
pub struct BridgeArgs {
    /// The host's bridge socket. Accepted before or after the subcommand
    /// (the coroh mod passes `bridge watch --socket …`).
    #[arg(long, env = "COROH_BRIDGE", global = true)]
    pub socket: Option<PathBuf>,
    #[command(subcommand)]
    pub cmd: BridgeCmd,
}

#[derive(Subcommand)]
pub enum BridgeCmd {
    /// Stream chat entries (JSON lines) after `--after <seq>`, then live ones.
    Watch {
        #[arg(long)]
        after: Option<u64>,
    },
    /// Open the invite card on the host's screen.
    Invite,
}

#[derive(clap::Args)]
pub struct HostArgs {
    /// Your display name.
    #[arg(long, default_value_t = default_name())]
    pub name: String,
    /// Agent program to run instead of `claude` (testing / other agents).
    #[arg(long, hide = true, default_value = "claude")]
    pub agent: String,
    /// Room name shown to guests.
    #[arg(long, default_value = "coroh")]
    pub room: String,
    /// Only allow these peer ids (64-hex, from `coroh id`). Repeatable.
    /// Without it, anyone holding the ticket may join.
    #[arg(long = "allow", value_name = "PEER_HEX")]
    pub allow: Vec<String>,
    /// Who may summon claude with @claude at start (change later with /summon).
    #[arg(long, value_enum, default_value_t = SummonMode::Auto)]
    pub summon: SummonMode,
    /// How @claude messages reach the agent.
    #[arg(long, value_enum, default_value_t = DeliverMode::Auto)]
    pub deliver: DeliverMode,
    /// Claude Code sessions dir (for --deliver claude).
    #[arg(long)]
    pub sessions_dir: Option<PathBuf>,
    /// Keep this session at a stable address: use (or create) this identity
    /// key file. Default: a fresh identity, and so a fresh ticket, every
    /// session (several sessions can run at once).
    #[arg(long)]
    pub key: Option<PathBuf>,
    /// A fresh identity for this session (the default; kept for scripts).
    #[arg(long, hide = true, conflicts_with = "key")]
    pub ephemeral: bool,
    /// Admit guests with a shared join code instead of approving each one
    /// (for when you can't be there to approve, e.g. unattended hosting).
    #[arg(long)]
    pub join_code: bool,
    /// Disable iroh relays/discovery (direct addresses only, e.g. LAN).
    #[arg(long)]
    pub no_relay: bool,
    /// Also write the ticket (and, with --join-code, the join code) to this
    /// file, one per line (scripts, tests). Created 0600; the code line is
    /// updated on rotation.
    #[arg(long)]
    pub ticket_file: Option<PathBuf>,
    /// Don't load the coroh Claude Code plugin into `claude`.
    #[arg(long, conflicts_with = "plugin_dir")]
    pub no_plugin: bool,
    /// Load the coroh plugin from this dir (e.g. a checkout's plugin/coroh)
    /// instead of the copy embedded in this binary.
    #[arg(long, env = "COROH_PLUGIN_DIR", value_name = "DIR")]
    pub plugin_dir: Option<PathBuf>,
    /// Arguments passed through to `claude` (everything after `--`).
    #[arg(last = true, value_name = "CLAUDE_ARGS")]
    pub claude_args: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum SummonMode {
    /// Guests' @claude messages are delivered right away.
    Auto,
    /// Guests' @claude messages wait for /approve.
    Approve,
    /// Guests can't summon claude.
    Off,
}

impl From<SummonMode> for coroh_proto::Summon {
    fn from(m: SummonMode) -> Self {
        match m {
            SummonMode::Auto => Self::Auto,
            SummonMode::Approve => Self::Approve,
            SummonMode::Off => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DeliverMode {
    /// `claude` → Claude inbox socket; other agents → off.
    Auto,
    /// Claude Code cross-session inbox socket.
    Claude,
    /// Type into the agent's terminal.
    Pty,
    /// Never deliver (chat-only room).
    None,
}

#[derive(clap::Args)]
pub struct JoinArgs {
    /// Ticket printed by `coroh host` (where the room is).
    pub ticket: String,
    /// Join code, for a host that uses one (`--join-code`; e.g. K7QM-3XPD).
    /// Usually not needed: the host lets you in. Asked for if the host
    /// wants one.
    pub code: Option<String>,
    /// Your display name.
    #[arg(long, default_value_t = default_name())]
    pub name: String,
    /// Identity key file (created if missing). Default: ~/.config/coroh/key.
    #[arg(long)]
    pub key: Option<PathBuf>,
    /// Use a fresh throwaway identity instead of the key file.
    #[arg(long, conflicts_with = "key")]
    pub ephemeral: bool,
    /// Disable iroh relays/discovery (direct addresses only, e.g. LAN).
    #[arg(long)]
    pub no_relay: bool,
}

#[derive(clap::Args)]
pub struct IdArgs {
    #[arg(long)]
    pub key: Option<PathBuf>,
}

fn default_name() -> String {
    std::env::var("USER").unwrap_or_else(|_| "anon".into())
}

fn init_logging(path: Option<&PathBuf>) -> Result<()> {
    let Some(path) = path else { return Ok(()) };
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "coroh=debug,coroh_net=debug,coroh_room=debug,iroh=warn".into()),
        )
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .init();
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_logging(cli.log.as_ref())?;
    match cli.cmd {
        Cmd::Host(a) => host::run(a).await,
        Cmd::Join(a) => guest::run(a).await,
        Cmd::Bridge(a) => bridge::run_client(a).await,
        Cmd::Id(a) => {
            let key = keyfile::load_or_create(a.key.as_deref())?;
            println!("{}", hex::encode(key.public().as_bytes()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exact argv the coroh mod spawns (plugin/coroh/hooks/register.tsx).
    #[test]
    fn bridge_argv_from_the_mod_parses() {
        for argv in [
            &["coroh", "bridge", "watch", "--socket", "/s"][..],
            &["coroh", "bridge", "watch", "--socket", "/s", "--after", "41"],
            &["coroh", "bridge", "--socket", "/s", "watch"],
            &["coroh", "bridge", "invite", "--socket", "/s"],
        ] {
            let cli = Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
            let Cmd::Bridge(b) = cli.cmd else { panic!("not bridge") };
            assert_eq!(b.socket.as_deref(), Some(std::path::Path::new("/s")));
        }
    }
}
