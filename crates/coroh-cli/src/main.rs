//! `coroh` binary: the integration layer.
//!
//! Owns all IO and wires the crates together:
//! - `coroh host [opts]`: run the room (coroh-room) and accept guests over
//!   iroh (coroh-net). Prints a **ticket** (where the room is); guests are
//!   let in by approval (`/admit CODE`) or, with `--join-code`, by a shared
//!   code that rotates on `/kick`. Chat is plain lines: stdin in, stdout
//!   out (`lineio.rs`).
//! - `coroh join <ticket> [code]`: dial a host, wait to be let in, then
//!   chat the same way.
//! - `coroh id|room|peer`: identities, saved rooms, known peers.
//! - `coroh bridge watch` (hidden): stream a running host's chat as JSON
//!   lines from its bridge socket.
//!
//! Line mode is the interim interface: the Claude Code mod becomes the
//! interface in Phase 2 (docs/co-clauding-plan.md). The binary never
//! launches Claude and never touches the terminal beyond line IO. Status
//! lines go to stderr; tracing logs go to a file (`--log <path>` or
//! `$COROH_LOG`).

mod bridge;
mod guest;
mod host;
mod identity;
mod keyfile;
mod lineio;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "coroh",
    version,
    about = "Rooms over iroh for co-clauding: identities, admission, chat",
    long_about = "Rooms over iroh for co-clauding: identities, admission, chat.\n\n\
                  `host` and `join` are a plain line-mode room (stdin lines in, stdout lines out); \
                  the Claude Code mod becomes the interface in Phase 2."
)]
struct Cli {
    /// Write tracing logs here (or set $COROH_LOG). Default: no logs.
    #[arg(long, global = true, env = "COROH_LOG")]
    log: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Host a room: chat over stdin/stdout, guests join with the ticket.
    Host(HostArgs),
    /// Join a hosted room with a ticket.
    Join(JoinArgs),
    /// Your identities: `coroh id` prints yours (to give a host); `new`,
    /// `ls`, `name`, `rm`, `default`.
    Id(IdArgs),
    /// Saved rooms: a room keeps its ticket across sessions.
    Room(RoomArgs),
    /// Known peers: your labels for other people's and bots' identities.
    Peer(PeerArgs),
    /// Talk to a running host's bridge socket (printed by `coroh host`).
    #[command(hide = true)]
    Bridge(BridgeArgs),
}

#[derive(clap::Args)]
pub struct BridgeArgs {
    /// The host's bridge socket (`coroh host` prints it). Accepted before or
    /// after the subcommand.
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
}

#[derive(clap::Args)]
pub struct HostArgs {
    /// Your display name for this session. Default: your identity's
    /// (`coroh id name`).
    #[arg(long)]
    pub name: Option<String>,
    /// Let this peer in without asking, this session: a known peer's label
    /// (`coroh peer ls`) or an identity id. Repeatable. Everyone else asks.
    #[arg(long = "allow", value_name = "PEER")]
    pub allow: Vec<String>,
    /// Like --allow, for each line of FILE (label or id; `#` comments).
    #[arg(long, value_name = "FILE")]
    pub allow_from_file: Option<PathBuf>,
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

    #[test]
    fn bridge_argv_parses() {
        for argv in [
            &["coroh", "bridge", "watch", "--socket", "/s"][..],
            &["coroh", "bridge", "watch", "--socket", "/s", "--after", "41"],
            &["coroh", "bridge", "--socket", "/s", "watch"],
        ] {
            let cli = Cli::try_parse_from(argv).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
            let Cmd::Bridge(b) = cli.cmd else { panic!("not bridge") };
            assert_eq!(b.socket.as_deref(), Some(std::path::Path::new("/s")));
        }
    }

    /// Terminal-sharing flags are gone, not silently ignored.
    #[test]
    fn removed_host_flags_are_errors() {
        for argv in [
            &["coroh", "host", "--summon", "off"][..],
            &["coroh", "host", "--", "x"],
            &["coroh", "host", "--agent", "bash"],
            &["coroh", "host", "--no-plugin"],
            &["coroh", "bridge", "invite", "--socket", "/s"],
        ] {
            assert!(Cli::try_parse_from(argv).is_err(), "{argv:?} parsed");
        }
        assert!(Cli::try_parse_from(["coroh", "host", "--no-relay", "--join-code"]).is_ok());
    }
}
