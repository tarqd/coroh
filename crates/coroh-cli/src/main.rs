//! `coroh` binary — the integration layer.
//!
//! Owns all IO and wires the crates together:
//! - `coroh host [opts] [-- <agent cmd…>]` — spawn the agent in a PTY
//!   (coroh-mirror), run the room (coroh-room), accept guests over iroh
//!   (coroh-net), draw the composed TUI (coroh-tui).
//! - `coroh join <ticket> [opts]` — dial a host and draw the same TUI with a
//!   read-only agent pane.
//!
//! The terminal is in raw/alternate-screen mode while running, so logs go to a
//! file (`--log <path>` or `$COROH_LOG`), never stderr.

mod guest;
mod host;
mod keyfile;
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
    /// Host a session: run the agent and share it.
    Host(HostArgs),
    /// Join a hosted session with a ticket.
    Join(JoinArgs),
    /// Print this machine's coroh peer id (for a host's --allow list).
    Id(IdArgs),
}

#[derive(clap::Args)]
pub struct HostArgs {
    /// Your display name.
    #[arg(long, default_value_t = default_name())]
    pub name: String,
    /// Room name shown to guests.
    #[arg(long, default_value = "coroh")]
    pub room: String,
    /// Only allow these peer ids (64-hex, from `coroh id`). Repeatable.
    /// Without it, anyone holding the ticket may join.
    #[arg(long = "allow", value_name = "PEER_HEX")]
    pub allow: Vec<String>,
    /// Start with @claude auto-delivery off (host approves each message).
    #[arg(long)]
    pub no_autosend: bool,
    /// How @claude messages reach the agent.
    #[arg(long, value_enum, default_value_t = DeliverMode::Auto)]
    pub deliver: DeliverMode,
    /// Claude Code sessions dir (for --deliver claude).
    #[arg(long)]
    pub sessions_dir: Option<PathBuf>,
    /// Identity key file (created if missing). Default: ~/.config/coroh/key.
    #[arg(long)]
    pub key: Option<PathBuf>,
    /// Use a fresh throwaway identity instead of the key file.
    #[arg(long, conflicts_with = "key")]
    pub ephemeral: bool,
    /// Disable iroh relays/discovery (direct addresses only, e.g. LAN).
    #[arg(long)]
    pub no_relay: bool,
    /// Also write the ticket to this file (scripts, tests).
    #[arg(long)]
    pub ticket_file: Option<PathBuf>,
    /// Agent command (default: `claude`).
    #[arg(last = true)]
    pub command: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum DeliverMode {
    /// `claude` agent → Claude inbox socket; anything else → PTY stdin.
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
    /// Ticket printed by `coroh host`.
    pub ticket: String,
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
        Cmd::Id(a) => {
            let key = keyfile::load_or_create(a.key.as_deref())?;
            println!("{}", hex::encode(key.public().as_bytes()));
            Ok(())
        }
    }
}
