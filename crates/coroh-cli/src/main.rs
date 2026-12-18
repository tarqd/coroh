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
mod identity;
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
    /// Your identities: `coroh id` prints yours (to give a host); `new`,
    /// `ls`, `name`, `rm`, `default`.
    Id(IdArgs),
    /// Saved rooms: a room keeps its ticket across sessions.
    Room(RoomArgs),
    /// Known peers: your labels for other people's and bots' identities.
    Peer(PeerArgs),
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
    /// Your display name for this session. Default: your identity's
    /// (`coroh id name`).
    #[arg(long)]
    pub name: Option<String>,
    /// Agent program to run instead of `claude` (testing / other agents).
    #[arg(long, hide = true, default_value = "claude")]
    pub agent: String,
    /// Let this peer in without asking, this session: a known peer's label
    /// (`coroh peer ls`) or an identity id. Repeatable. Everyone else asks.
    #[arg(long = "allow", value_name = "PEER")]
    pub allow: Vec<String>,
    /// Like --allow, for each line of FILE (label or id; `#` comments).
    #[arg(long, value_name = "FILE")]
    pub allow_from_file: Option<PathBuf>,
    /// Who may summon claude with @claude at start (change later with /summon).
    #[arg(long, value_enum, default_value_t = SummonMode::Auto)]
    pub summon: SummonMode,
    /// How @claude messages reach the agent.
    #[arg(long, value_enum, default_value_t = DeliverMode::Auto)]
    pub deliver: DeliverMode,
    /// Claude Code sessions dir (for --deliver claude). Default:
    /// $CLAUDE_CONFIG_DIR/sessions, else ~/.claude/sessions.
    #[arg(long)]
    pub sessions_dir: Option<PathBuf>,
    /// Host a saved room (`coroh room new standup` first), so it keeps one
    /// ticket across sessions. Default: a fresh room every session.
    #[arg(long, value_name = "ROOM")]
    pub room: Option<String>,
    /// Host as this identity (`coroh id ls`). Default: your default identity.
    #[arg(long = "as", value_name = "IDENTITY", env = "COROH_IDENTITY", conflicts_with = "key")]
    pub identity: Option<String>,
    /// Host as the identity in this key file, which you manage yourself.
    #[arg(long, value_name = "FILE")]
    pub key: Option<PathBuf>,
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
    /// Your display name for this session. Default: your identity's
    /// (`coroh id name`).
    #[arg(long)]
    pub name: Option<String>,
    /// Join as this identity (`coroh id ls`). Default: your default identity.
    #[arg(long = "as", value_name = "IDENTITY", env = "COROH_IDENTITY", conflicts_with = "key")]
    pub identity: Option<String>,
    /// Join as the identity in this key file, which you manage yourself.
    #[arg(long, value_name = "FILE")]
    pub key: Option<PathBuf>,
    /// Disable iroh relays/discovery (direct addresses only, e.g. LAN).
    #[arg(long)]
    pub no_relay: bool,
}

#[derive(clap::Args)]
pub struct IdArgs {
    #[command(subcommand)]
    pub cmd: Option<IdCmd>,
}

#[derive(Subcommand)]
pub enum IdCmd {
    /// Print an identity's id (default: your default identity).
    Show { identity: Option<String> },
    /// Make a new identity (e.g. one per bot). The first is your default.
    New {
        identity: String,
        /// Its display name. Default: the identity name.
        #[arg(long)]
        name: Option<String>,
        /// It's a bot, not a person: others see it marked (bot).
        #[arg(long)]
        bot: bool,
    },
    /// List identities: name, display name, kind, id.
    Ls,
    /// Set a display name: `coroh id name "Tarq"` (your default identity)
    /// or `coroh id name ci-bot "CI bot"`.
    Name {
        #[arg(num_args = 1..=2, required = true, value_names = ["IDENTITY", "NAME"])]
        args: Vec<String>,
    },
    /// Make this identity the one used without --as.
    Default { identity: String },
    /// Delete an identity's key (its id is gone for good).
    Rm { identity: String },
}

#[derive(clap::Args)]
pub struct RoomArgs {
    #[command(subcommand)]
    pub cmd: RoomCmd,
}

#[derive(Subcommand)]
pub enum RoomCmd {
    /// Save a new room; host it with `coroh host --room NAME`.
    New { room: String },
    /// List saved rooms.
    Ls,
    /// Delete a saved room (its ticket stops working for good).
    Rm { room: String },
}

#[derive(clap::Args)]
pub struct PeerArgs {
    #[command(subcommand)]
    pub cmd: PeerCmd,
}

#[derive(Subcommand)]
pub enum PeerCmd {
    /// Save an identity id under a label (they get it from `coroh id`).
    Add {
        label: String,
        id: String,
        /// Mark them a bot, whatever they say they are.
        #[arg(long)]
        bot: bool,
        /// The label already holds another key: replace it with this one
        /// (only if they told you their key changed). Keeps the label's
        /// other settings.
        #[arg(long)]
        replace: bool,
    },
    /// List known peers.
    Ls,
    /// Forget a known peer.
    Rm { label: String },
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
        Cmd::Id(a) => run_id(a),
        Cmd::Room(a) => run_room(a),
        Cmd::Peer(a) => run_peer(a),
    }
}

fn run_id(a: IdArgs) -> Result<()> {
    match a.cmd.unwrap_or(IdCmd::Show { identity: None }) {
        IdCmd::Show { identity: i } => {
            let id = identity::resolve(i.as_deref(), None)?;
            println!("{}", identity::hex_id(&id.id()));
        }
        IdCmd::New { identity: i, name, bot } => {
            let kind = if bot { coroh_proto::Kind::Bot } else { coroh_proto::Kind::Person };
            let id = identity::create(&i, name.as_deref(), kind)?;
            println!("{}", identity::hex_id(&id.id()));
        }
        IdCmd::Ls => {
            let default = identity::default_name()?;
            for id in identity::list()? {
                let mark = if default.as_deref() == Some(id.name.as_str()) { "  (default)" } else { "" };
                println!(
                    "{:<16} {:<20} {:<6} {}{mark}",
                    id.name,
                    id.display,
                    id.kind.as_str(),
                    identity::hex_id(&id.id())
                );
            }
        }
        IdCmd::Name { args } => {
            let (i, n) = match args.as_slice() {
                [n] => (identity::resolve(None, None)?.name, n),
                [i, n] => (i.clone(), n),
                _ => unreachable!("clap: 1..=2 args"),
            };
            identity::set_display_name(&i, n)?;
        }
        IdCmd::Default { identity: i } => identity::set_default(&i)?,
        IdCmd::Rm { identity: i } => identity::remove(&i)?,
    }
    Ok(())
}

fn run_room(a: RoomArgs) -> Result<()> {
    match a.cmd {
        RoomCmd::New { room } => {
            identity::room_create(&room)?;
        }
        RoomCmd::Ls => {
            for r in identity::room_list()? {
                println!("{}", r.name);
            }
        }
        RoomCmd::Rm { room } => identity::room_remove(&room)?,
    }
    Ok(())
}

fn run_peer(a: PeerArgs) -> Result<()> {
    match a.cmd {
        PeerCmd::Add { label, id, bot, replace } => {
            let Some(id) = identity::parse_identity_id(&id) else {
                anyhow::bail!("{id}: an identity id is 64 hex characters (from `coroh id`)");
            };
            identity::add_peer(&label, id, replace)?;
            if bot {
                identity::set_peer_kind(&label, coroh_proto::Kind::Bot)?;
            }
        }
        PeerCmd::Ls => {
            for p in identity::peers()? {
                let kind = p.kind.map(|k| k.as_str()).unwrap_or("");
                println!("{:<16} {:<6} {}", p.label, kind, identity::hex_id(&p.id));
            }
        }
        PeerCmd::Rm { label } => identity::remove_peer(&label)?,
    }
    Ok(())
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
