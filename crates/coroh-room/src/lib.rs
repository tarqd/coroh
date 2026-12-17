//! coroh-room: the host's room logic, **sans-IO**.
//!
//! [`Room`] is a pure state machine: feed it [`RoomInput`]s, get back
//! [`Effect`]s. It never touches the network, the PTY, or the clock (the
//! caller passes `now_ms`). The integration layer (coroh-cli) owns the IO and
//! executes effects. This keeps every moderation rule unit-testable.
//!
//! Also here: [`delivery`] — the harness-agnostic `@claude` delivery adapters
//! (ClaudeSocket primary, PtyStdin fallback). Those *do* IO, but behind the
//! [`delivery::DeliveryAdapter`] trait, driven by the integration layer when
//! the room emits [`Effect::Deliver`].
//!
//! ## Rules (DESIGN.md)
//! - Chat line parsing, in order: leading `/` → slash command; leading
//!   `@claude` (case-insensitive, followed by whitespace or end) → agent
//!   message; else human chat. Empty/whitespace lines are ignored.
//! - Every accepted line becomes a [`coroh_proto::ChatEntry`] with the next
//!   `seq`, appended to the log, and broadcast to **all** members (including
//!   the sender and the host).
//! - `@claude`: assign a [`MsgId`]. autosend on → status `Sent` + emit
//!   `Effect::Deliver`. autosend off → `AwaitingApproval`, host `/approve <id>`
//!   or `/deny <id> [reason]`. Muted senders: their `@claude` lines are
//!   `Rejected{"muted"}` and never delivered (their human chat is dropped with
//!   a Notice to them only).
//! - Status changes are broadcast as `HostMsg::Delivery` and update the stored
//!   entry so late joiners' `ChatHistory` shows the latest status.
//! - Commands. Anyone: `/who` (Notice to sender). Host only: `/autosend on|off`,
//!   `/mute <name|peer-prefix>`, `/unmute …`, `/kick …`, `/approve <id>`,
//!   `/deny <id> [reason]`. Non-host using host commands → Notice "host only".
//!   Mode changes / mutes / kicks produce a System chat line. Unknown command →
//!   Notice. (`/collapse` is client-local and never reaches the room.)
//! - Join: [`RoomInput::Hello`] validated against proto version, room secret,
//!   allowlist (if set), and the kicked set. Accept → `SendTo` Welcome,
//!   ChatHistory, Presence (to joiner), then `Broadcast` Presence + a System
//!   "x joined" line, and `Effect::SendSnapshot(peer)` (integration layer owns
//!   the screen). Reject → `SendTo` Denied + `Disconnect`.
//! - Any GuestMsg from a peer that hasn't completed Hello → Disconnect.
//! - Leave / Bye → remove, broadcast Presence + System line.
//! - Kick → `SendTo` Kicked + `Disconnect`, remember peer in the kicked set.
//! - Name collisions are allowed (identity is the PeerId); presence shows both.
//!
//! ## Edge-case decisions (beyond DESIGN.md)
//! - `@claude` with no body (`@claude`, `@claude   `) → Notice "usage" to the
//!   sender; nothing is logged or delivered, no id is consumed.
//! - `@claudette …` is human chat (the mention must be followed by whitespace
//!   or end of line).
//! - Lines are trimmed; control characters other than `\n`/`\t` are stripped
//!   (no ANSI injection into other members' terminals). Lines longer than
//!   [`MAX_LINE_CHARS`] are refused with a Notice.
//! - Guest names: control chars stripped, trimmed, capped at
//!   [`MAX_NAME_CHARS`]; empty → the peer's short hex id.
//! - Hello from an already-joined peer (e.g. a reconnect raced ahead of the
//!   old connection's `Disconnected`): re-sent Welcome/ChatHistory/Presence +
//!   snapshot, name updated (Presence broadcast if it changed); no second
//!   "joined" line.
//! - Hello validation order: proto version → kicked → own host id → secret →
//!   allowlist. First failure wins.
//! - Frames from unknown peers (never `Connected`, or already kicked/left) →
//!   `Disconnect` only. `Disconnected` for unknown peers → no effects.
//! - `Bye` → leave handling followed by `Disconnect`.
//! - Mutes are remembered by PeerId and survive leave/rejoin. The host can
//!   never be muted or kicked (Notice). Already-muted/not-muted → Notice.
//! - `/autosend` without argument reports the current state; setting the
//!   current state again → Notice, no System line. Turning autosend back on
//!   does **not** flush messages awaiting approval (host still decides).
//! - `/approve` / `/deny` accept `<id>` or `#<id>`. Unknown id or an id not
//!   in `AwaitingApproval` → Notice. Approval delivers even if the sender was
//!   muted/kicked/left meanwhile (the host explicitly chose to).
//! - With autosend off, the host additionally gets a Notice per held message.
//! - `DeliveryUpdate`: unknown id ignored. Terminal states (`Seen`,
//!   `Rejected`, `Failed`) never change. A message in `AwaitingApproval`
//!   only changes through `/approve`/`/deny`. Otherwise `Failed`/`Rejected`
//!   are accepted, and progress statuses only move forward
//!   (`Sent < Delivered < Seen`); regressions/duplicates are ignored.
//! - Peer matching for `/mute` etc.: exact name (case-insensitive) among
//!   joined members (host included, to give a clear "can't mute the host");
//!   if no name matches, hex prefix of the full peer id. >1 match → Notice
//!   listing candidates; 0 → Notice.

use std::collections::{HashMap, HashSet};

use coroh_proto::{
    ChatEntry, ChatKind, DeliveryStatus, GridSize, GuestMsg, HostMsg, Member, MsgId, PROTO_VERSION,
    PeerId, Role, Seq, TimestampMs,
};

pub mod delivery;

/// Max characters kept from a guest's Hello name.
pub const MAX_NAME_CHARS: usize = 32;
/// Max characters in one chat line (after trimming).
pub const MAX_LINE_CHARS: usize = 8192;
/// `from_name` used for System chat lines.
pub const SYSTEM_NAME: &str = "coroh";

/// Static room configuration.
#[derive(Clone, Debug)]
pub struct RoomConfig {
    pub room_name: String,
    pub host: PeerId,
    pub host_name: String,
    /// If `Some`, Hello must carry exactly this secret.
    pub secret: Option<[u8; 16]>,
    /// If `Some`, only these peers (plus the host) may join.
    pub allowlist: Option<HashSet<PeerId>>,
    /// Initial `/autosend` state (DESIGN default: on).
    pub autosend: bool,
}

/// An `@claude` message ready for an adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentMessage {
    pub id: MsgId,
    pub from: PeerId,
    pub from_name: String,
    /// The text with the leading `@claude` stripped and trimmed.
    pub text: String,
}

impl AgentMessage {
    /// The content actually handed to the agent, with coroh's sender label,
    /// e.g. `[coroh] alice (1a2b3c4d): add a cache`.
    pub fn labeled(&self) -> String {
        format!("[coroh] {} ({}): {}", self.from_name, self.from.short(), self.text)
    }
}

/// Inputs from the integration layer.
#[derive(Clone, Debug)]
pub enum RoomInput {
    /// A transport connection was established (identity from iroh). The peer
    /// is "pending" until its Hello arrives.
    Connected { peer: PeerId },
    /// A frame from a connected peer.
    Guest { peer: PeerId, msg: GuestMsg },
    /// Connection closed (any reason).
    Disconnected { peer: PeerId },
    /// The host typed a line in their own chat drawer.
    HostLine { text: String },
    /// A delivery adapter reported progress for an `@claude` message.
    DeliveryUpdate { id: MsgId, status: DeliveryStatus },
    /// The agent screen changed size (for Welcome of future joiners).
    GridChanged(GridSize),
}

/// Who a frame goes to. The host's own TUI is a recipient too, so the host
/// sees the same chat log as everyone (the integration layer routes
/// `Host`-addressed frames to its local UI instead of the network).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Peer(PeerId),
    /// The host's own UI.
    Host,
}

/// Outputs for the integration layer to execute, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// Send to every joined guest **and** the host UI.
    Broadcast(HostMsg),
    /// Send to one recipient.
    SendTo(Target, HostMsg),
    /// Send the current screen snapshot to this peer (integration layer owns
    /// the PtyHost; it must use `snapshot_and_subscribe` for this peer).
    SendSnapshot(PeerId),
    /// Close this peer's connection (after flushing prior frames to it).
    Disconnect(PeerId),
    /// Hand this message to the delivery adapter. Results come back as
    /// `RoomInput::DeliveryUpdate`.
    Deliver(AgentMessage),
}

/// Who typed a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sender {
    Host,
    Guest(PeerId),
}

impl Sender {
    fn target(self) -> Target {
        match self {
            Sender::Host => Target::Host,
            Sender::Guest(p) => Target::Peer(p),
        }
    }
}

/// Bookkeeping for one `@claude` message.
struct AgentRecord {
    /// Index into `Room::log`.
    log_idx: usize,
    msg: AgentMessage,
}

/// The room state machine.
pub struct Room {
    cfg: RoomConfig,
    grid: GridSize,
    autosend: bool,
    /// Connected, Hello not yet received.
    pending: HashSet<PeerId>,
    /// Joined guests, in join order: (peer, name).
    guests: Vec<(PeerId, String)>,
    muted: HashSet<PeerId>,
    kicked: HashSet<PeerId>,
    log: Vec<ChatEntry>,
    agent: HashMap<MsgId, AgentRecord>,
    next_seq: Seq,
    next_msg_id: MsgId,
}

impl Room {
    pub fn new(cfg: RoomConfig, grid: GridSize) -> Self {
        let autosend = cfg.autosend;
        Room {
            cfg,
            grid,
            autosend,
            pending: HashSet::new(),
            guests: Vec::new(),
            muted: HashSet::new(),
            kicked: HashSet::new(),
            log: Vec::new(),
            agent: HashMap::new(),
            next_seq: 1,
            next_msg_id: 1,
        }
    }

    /// Feed one input; returns effects in execution order.
    pub fn handle(&mut self, input: RoomInput, now_ms: TimestampMs) -> Vec<Effect> {
        let mut fx = Vec::new();
        match input {
            RoomInput::Connected { peer } => {
                if !self.is_joined(&peer) {
                    self.pending.insert(peer);
                }
            }
            RoomInput::Guest { peer, msg } => self.on_guest(peer, msg, now_ms, &mut fx),
            RoomInput::Disconnected { peer } => {
                self.pending.remove(&peer);
                if self.is_joined(&peer) {
                    self.leave(peer, "left", now_ms, &mut fx);
                }
            }
            RoomInput::HostLine { text } => self.on_line(Sender::Host, &text, now_ms, &mut fx),
            RoomInput::DeliveryUpdate { id, status } => self.on_delivery_update(id, status, &mut fx),
            RoomInput::GridChanged(g) => self.grid = g,
        }
        fx
    }

    pub fn autosend(&self) -> bool {
        self.autosend
    }

    /// Currently joined members, host first.
    pub fn members(&self) -> Vec<Member> {
        let mut out = Vec::with_capacity(self.guests.len() + 1);
        out.push(Member {
            peer: self.cfg.host,
            name: self.cfg.host_name.clone(),
            role: Role::Host,
            muted: false,
        });
        out.extend(self.guests.iter().map(|(p, n)| Member {
            peer: *p,
            name: n.clone(),
            role: Role::Guest,
            muted: self.muted.contains(p),
        }));
        out
    }

    /// The chat log so far (ascending by seq), with latest delivery statuses.
    pub fn chat_log(&self) -> &[ChatEntry] {
        &self.log
    }

    /// Current agent grid (as sent in Welcome).
    pub fn grid(&self) -> GridSize {
        self.grid
    }

    // ---- joins / leaves -------------------------------------------------

    fn is_joined(&self, peer: &PeerId) -> bool {
        self.guests.iter().any(|(p, _)| p == peer)
    }

    fn name_of(&self, sender: Sender) -> String {
        match sender {
            Sender::Host => self.cfg.host_name.clone(),
            Sender::Guest(p) => self
                .guests
                .iter()
                .find(|(q, _)| *q == p)
                .map(|(_, n)| n.clone())
                .unwrap_or_else(|| p.short()),
        }
    }

    fn on_guest(&mut self, peer: PeerId, msg: GuestMsg, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let joined = self.is_joined(&peer);
        let pending = self.pending.contains(&peer);
        match msg {
            GuestMsg::Hello { proto, name, secret } if pending || joined => {
                self.on_hello(peer, proto, &name, secret, joined, now_ms, fx)
            }
            _ if !joined => {
                // Pre-Hello frame, or a peer we don't know (left / kicked).
                self.pending.remove(&peer);
                fx.push(Effect::Disconnect(peer));
            }
            GuestMsg::Chat { text, .. } => self.on_line(Sender::Guest(peer), &text, now_ms, fx),
            GuestMsg::Bye => {
                self.leave(peer, "left", now_ms, fx);
                fx.push(Effect::Disconnect(peer));
            }
            GuestMsg::Hello { .. } => unreachable!("handled above"),
        }
    }

    fn deny_reason(&self, peer: &PeerId, proto: u16, secret: Option<[u8; 16]>) -> Option<String> {
        if proto != PROTO_VERSION {
            return Some(format!(
                "protocol version mismatch (host {PROTO_VERSION}, you {proto})"
            ));
        }
        if self.kicked.contains(peer) {
            return Some("you were kicked from this room".into());
        }
        if *peer == self.cfg.host {
            return Some("cannot join as the host's own id".into());
        }
        if let Some(want) = &self.cfg.secret {
            let ok = secret.is_some_and(|got| ct_eq(want, &got));
            if !ok {
                return Some("bad room secret".into());
            }
        }
        if let Some(allow) = &self.cfg.allowlist
            && !allow.contains(peer)
        {
            return Some("not on this room's allowlist".into());
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn on_hello(
        &mut self,
        peer: PeerId,
        proto: u16,
        raw_name: &str,
        secret: Option<[u8; 16]>,
        already_joined: bool,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) {
        self.pending.remove(&peer);
        if let Some(reason) = self.deny_reason(&peer, proto, secret) {
            if already_joined {
                // Can't normally happen (kick removes membership), but be safe.
                self.guests.retain(|(p, _)| *p != peer);
                fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
            }
            fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::Denied { reason }));
            fx.push(Effect::Disconnect(peer));
            return;
        }
        let name = sanitize_name(raw_name, &peer);
        let mut name_changed = false;
        if already_joined {
            if let Some(slot) = self.guests.iter_mut().find(|(p, _)| *p == peer)
                && slot.1 != name
            {
                slot.1 = name.clone();
                name_changed = true;
            }
        } else {
            self.guests.push((peer, name.clone()));
        }

        let to = Target::Peer(peer);
        fx.push(Effect::SendTo(
            to,
            HostMsg::Welcome {
                proto: PROTO_VERSION,
                you: peer,
                host: self.cfg.host,
                room_name: self.cfg.room_name.clone(),
                grid: self.grid,
            },
        ));
        fx.push(Effect::SendTo(to, HostMsg::ChatHistory(self.log.clone())));
        fx.push(Effect::SendTo(to, HostMsg::Presence(self.members())));
        if !already_joined {
            fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
            self.system(format!("{name} ({}) joined", peer.short()), now_ms, fx);
        } else if name_changed {
            fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
        }
        fx.push(Effect::SendSnapshot(peer));
    }

    /// Remove a joined guest; broadcast Presence + System line `"<name> <verb>"`.
    fn leave(&mut self, peer: PeerId, verb: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let Some(pos) = self.guests.iter().position(|(p, _)| *p == peer) else {
            return;
        };
        let (_, name) = self.guests.remove(pos);
        fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
        self.system(format!("{name} ({}) {verb}", peer.short()), now_ms, fx);
    }

    // ---- chat log -------------------------------------------------------

    fn push_entry(
        &mut self,
        from: Option<PeerId>,
        from_name: String,
        kind: ChatKind,
        text: String,
        now_ms: TimestampMs,
        fx: &mut Vec<Effect>,
    ) -> usize {
        let entry = ChatEntry { seq: self.next_seq, ts_ms: now_ms, from, from_name, kind, text };
        self.next_seq += 1;
        self.log.push(entry.clone());
        fx.push(Effect::Broadcast(HostMsg::Chat(entry)));
        self.log.len() - 1
    }

    fn system(&mut self, text: String, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        self.push_entry(None, SYSTEM_NAME.into(), ChatKind::System, text, now_ms, fx);
    }

    fn notice(fx: &mut Vec<Effect>, to: Target, text: impl Into<String>) {
        fx.push(Effect::SendTo(to, HostMsg::Notice(text.into())));
    }

    fn on_line(&mut self, sender: Sender, raw: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let text = sanitize_line(raw);
        if text.is_empty() {
            return;
        }
        if text.chars().count() > MAX_LINE_CHARS {
            Self::notice(fx, sender.target(), format!("line too long (max {MAX_LINE_CHARS} chars)"));
            return;
        }
        if let Some(cmd) = text.strip_prefix('/') {
            self.on_command(sender, cmd, now_ms, fx);
            return;
        }
        let from_peer = match sender {
            Sender::Host => self.cfg.host,
            Sender::Guest(p) => p,
        };
        let muted = matches!(sender, Sender::Guest(p) if self.muted.contains(&p));
        let from_name = self.name_of(sender);

        if let Some(body) = parse_agent(&text) {
            if body.is_empty() {
                Self::notice(fx, sender.target(), "usage: @claude <message>");
                return;
            }
            let id = self.next_msg_id;
            self.next_msg_id += 1;
            let msg = AgentMessage { id, from: from_peer, from_name: from_name.clone(), text: body.to_string() };
            let status = if muted {
                DeliveryStatus::Rejected { reason: "muted".into() }
            } else if self.autosend {
                DeliveryStatus::Sent
            } else {
                DeliveryStatus::AwaitingApproval
            };
            let idx = self.push_entry(
                Some(from_peer),
                from_name.clone(),
                ChatKind::ToAgent { id, status: status.clone() },
                text.clone(),
                now_ms,
                fx,
            );
            self.agent.insert(id, AgentRecord { log_idx: idx, msg: msg.clone() });
            match status {
                DeliveryStatus::Sent => fx.push(Effect::Deliver(msg)),
                DeliveryStatus::AwaitingApproval => Self::notice(
                    fx,
                    Target::Host,
                    format!("@claude #{id} from {from_name} awaits approval: /approve {id} or /deny {id} [reason]"),
                ),
                _ => {}
            }
            return;
        }

        if muted {
            Self::notice(fx, sender.target(), "you are muted; your message was not sent");
            return;
        }
        self.push_entry(Some(from_peer), from_name, ChatKind::Human, text, now_ms, fx);
    }

    // ---- delivery status ------------------------------------------------

    fn set_status(&mut self, id: MsgId, status: DeliveryStatus, fx: &mut Vec<Effect>) {
        let Some(rec) = self.agent.get(&id) else { return };
        if let Some(ChatEntry { kind: ChatKind::ToAgent { status: s, .. }, .. }) = self.log.get_mut(rec.log_idx) {
            *s = status.clone();
        }
        fx.push(Effect::Broadcast(HostMsg::Delivery { id, status }));
    }

    fn status_of(&self, id: MsgId) -> Option<&DeliveryStatus> {
        let rec = self.agent.get(&id)?;
        match &self.log.get(rec.log_idx)?.kind {
            ChatKind::ToAgent { status, .. } => Some(status),
            _ => None,
        }
    }

    fn on_delivery_update(&mut self, id: MsgId, new: DeliveryStatus, fx: &mut Vec<Effect>) {
        let Some(cur) = self.status_of(id) else { return };
        if transition_allowed(cur, &new) {
            self.set_status(id, new, fx);
        }
    }

    // ---- commands -------------------------------------------------------

    fn on_command(&mut self, sender: Sender, cmd: &str, now_ms: TimestampMs, fx: &mut Vec<Effect>) {
        let to = sender.target();
        let (name, rest) = match cmd.split_once(char::is_whitespace) {
            Some((n, r)) => (n, r.trim()),
            None => (cmd, ""),
        };
        let name = name.to_ascii_lowercase();
        let host_only = matches!(name.as_str(), "autosend" | "mute" | "unmute" | "kick" | "approve" | "deny");
        if host_only && sender != Sender::Host {
            Self::notice(fx, to, format!("host only: /{name}"));
            return;
        }
        match name.as_str() {
            "who" => {
                let list: Vec<String> = self
                    .members()
                    .iter()
                    .map(|m| {
                        let mut s = format!("{} ({}", m.name, m.peer.short());
                        if m.role == Role::Host {
                            s.push_str(", host");
                        }
                        if m.muted {
                            s.push_str(", muted");
                        }
                        s.push(')');
                        s
                    })
                    .collect();
                Self::notice(fx, to, format!("{} in room: {}", list.len(), list.join(", ")));
            }
            "autosend" => match rest.to_ascii_lowercase().as_str() {
                "" => Self::notice(fx, to, format!("autosend is {}", on_off(self.autosend))),
                arg @ ("on" | "off") => {
                    let want = arg == "on";
                    if want == self.autosend {
                        Self::notice(fx, to, format!("autosend is already {arg}"));
                    } else {
                        self.autosend = want;
                        let text = if want {
                            "autosend on: @claude messages are delivered automatically"
                        } else {
                            "autosend off: @claude messages now need host approval"
                        };
                        self.system(text.into(), now_ms, fx);
                    }
                }
                _ => Self::notice(fx, to, "usage: /autosend on|off"),
            },
            "mute" | "unmute" | "kick" => {
                let (who, reason) = match rest.split_once(char::is_whitespace) {
                    Some((w, r)) => (w, r.trim()),
                    None => (rest, ""),
                };
                if who.is_empty() {
                    let extra = if name == "kick" { " [reason]" } else { "" };
                    Self::notice(fx, to, format!("usage: /{name} <name|peer-id-prefix>{extra}"));
                    return;
                }
                let peer = match self.resolve(who) {
                    Ok(p) => p,
                    Err(e) => return Self::notice(fx, to, e),
                };
                if peer == self.cfg.host {
                    return Self::notice(fx, to, format!("cannot {name} the host"));
                }
                let pname = self.name_of(Sender::Guest(peer));
                let label = format!("{pname} ({})", peer.short());
                match name.as_str() {
                    "mute" => {
                        if !self.muted.insert(peer) {
                            return Self::notice(fx, to, format!("{label} is already muted"));
                        }
                        self.system(format!("{label} was muted by the host"), now_ms, fx);
                        fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
                    }
                    "unmute" => {
                        if !self.muted.remove(&peer) {
                            return Self::notice(fx, to, format!("{label} is not muted"));
                        }
                        self.system(format!("{label} was unmuted by the host"), now_ms, fx);
                        fx.push(Effect::Broadcast(HostMsg::Presence(self.members())));
                    }
                    _ => {
                        let reason = if reason.is_empty() { "kicked by host".to_string() } else { reason.to_string() };
                        fx.push(Effect::SendTo(Target::Peer(peer), HostMsg::Kicked { reason }));
                        fx.push(Effect::Disconnect(peer));
                        self.kicked.insert(peer);
                        self.leave(peer, "was kicked by the host", now_ms, fx);
                    }
                }
            }
            "approve" | "deny" => {
                let (id_s, reason) = match rest.split_once(char::is_whitespace) {
                    Some((i, r)) => (i, r.trim()),
                    None => (rest, ""),
                };
                let Ok(id) = id_s.trim_start_matches('#').parse::<MsgId>() else {
                    let extra = if name == "deny" { " [reason]" } else { "" };
                    return Self::notice(fx, to, format!("usage: /{name} <id>{extra}"));
                };
                match self.status_of(id) {
                    None => return Self::notice(fx, to, format!("no @claude message #{id}")),
                    Some(DeliveryStatus::AwaitingApproval) => {}
                    Some(s) => {
                        return Self::notice(fx, to, format!("#{id} is not awaiting approval (status: {})", status_label(s)));
                    }
                }
                if name == "approve" {
                    self.set_status(id, DeliveryStatus::Sent, fx);
                    let msg = self.agent[&id].msg.clone();
                    fx.push(Effect::Deliver(msg));
                } else {
                    let reason = if reason.is_empty() { "denied by host".to_string() } else { reason.to_string() };
                    self.set_status(id, DeliveryStatus::Rejected { reason }, fx);
                }
            }
            _ => Self::notice(fx, to, format!("unknown command: /{name}")),
        }
    }

    /// Resolve a `/mute`-style target among joined members (host included).
    fn resolve(&self, who: &str) -> Result<PeerId, String> {
        let members = self.members();
        let who_lc = who.to_lowercase();
        let by_name: Vec<&Member> = members.iter().filter(|m| m.name.to_lowercase() == who_lc).collect();
        let candidates = if !by_name.is_empty() {
            by_name
        } else if who.chars().all(|c| c.is_ascii_hexdigit()) {
            let prefix = who.to_ascii_lowercase();
            members.iter().filter(|m| hex::encode(m.peer.0).starts_with(&prefix)).collect()
        } else {
            Vec::new()
        };
        match candidates.as_slice() {
            [] => Err(format!("no member matches '{who}'")),
            [m] => Ok(m.peer),
            many => {
                let list: Vec<String> = many.iter().map(|m| format!("{} ({})", m.name, m.peer.short())).collect();
                Err(format!("'{who}' is ambiguous: {}; use a longer peer-id prefix", list.join(", ")))
            }
        }
    }
}

// ---- helpers ------------------------------------------------------------

/// If `text` is addressed to the agent, the trimmed body after `@claude`.
fn parse_agent(text: &str) -> Option<&str> {
    const TAG: &str = "@claude";
    let head = text.get(..TAG.len())?;
    if !head.eq_ignore_ascii_case(TAG) {
        return None;
    }
    let rest = &text[TAG.len()..];
    match rest.chars().next() {
        None => Some(""),
        Some(c) if c.is_whitespace() => Some(rest.trim()),
        Some(_) => None,
    }
}

fn sanitize_line(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect::<String>()
        .trim()
        .to_string()
}

fn sanitize_name(raw: &str, peer: &PeerId) -> String {
    let cleaned: String = raw.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let name: String = cleaned.trim().chars().take(MAX_NAME_CHARS).collect();
    let name = name.trim_end().to_string();
    if name.is_empty() { peer.short() } else { name }
}

fn ct_eq(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

fn status_label(s: &DeliveryStatus) -> String {
    match s {
        DeliveryStatus::AwaitingApproval => "awaiting approval".into(),
        DeliveryStatus::Sent => "sent".into(),
        DeliveryStatus::Delivered => "delivered".into(),
        DeliveryStatus::Seen => "seen".into(),
        DeliveryStatus::Rejected { reason } => format!("rejected: {reason}"),
        DeliveryStatus::Failed { reason } => format!("failed: {reason}"),
    }
}

/// Whether an adapter-reported `DeliveryUpdate` may move `cur` to `new`.
fn transition_allowed(cur: &DeliveryStatus, new: &DeliveryStatus) -> bool {
    use DeliveryStatus::*;
    fn rank(s: &DeliveryStatus) -> u8 {
        match s {
            Sent => 1,
            Delivered => 2,
            Seen => 3,
            _ => 0,
        }
    }
    match cur {
        Seen | Rejected { .. } | Failed { .. } | AwaitingApproval => false,
        Sent | Delivered => match new {
            Failed { .. } | Rejected { .. } => true,
            AwaitingApproval => false,
            _ => rank(new) > rank(cur),
        },
    }
}

#[cfg(test)]
mod tests;
