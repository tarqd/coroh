//! coroh wire protocol: the frames exchanged between a host and guests.
//!
//! This crate is the **seam** every other crate builds on. It owns:
//! - who's who: [`EndpointId`] (a connection's transport key) and
//!   [`IdentityId`] (a person's or bot's long-lived key), plus the signed
//!   proofs that tie them together ([`crypto`]; docs/identity.md),
//! - the ordering primitive [`Seq`],
//! - the two directional message enums ([`GuestMsg`] guest→host, [`HostMsg`]
//!   host→guest),
//! - the length-prefixed postcard codec ([`codec`]).
//!
//! Model (DESIGN.md "Wire protocol"): the host is the single ordering point.
//! One shared thing travels on the wire: the **chat log** (append-only,
//! host-sequenced, each line signed by its sender), plus presence and
//! admission. Each room says what it shares ([`RoomKind`] in `Welcome`).
//! Later phases add frames (transcript rows, code sync, port forwarding);
//! none exist yet.
//!
//! Compatibility: bump [`PROTO_VERSION`] on any breaking change to these enums
//! (postcard is not self-describing; variant order matters). Both sides
//! refuse a version that isn't exactly theirs. [`GuestMsg::Hello`] (variant
//! 0, `proto` its first field) and [`HostMsg::Denied`] (variant 1) never move
//! or change shape, so any version can say why it refuses another; every
//! other variant may be renumbered on a bump. The `refusal_frames_are_pinned`
//! test holds the first two to that.

use serde::{Deserialize, Serialize};

pub mod codec;
pub mod crypto;
pub mod text;

pub use crypto::{HostProof, IdentityProof, MsgSig, Sig, Signed};

/// Wire protocol version, sent in [`GuestMsg::Hello`] and [`HostMsg::Welcome`].
pub const PROTO_VERSION: u16 = 7;

/// Hard cap on one encoded frame (bytes, excluding the 4-byte length prefix).
/// `ChatHistory` is the largest frame; see coroh-room's
/// `worst_case_history_frame` test.
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// A connection's transport key: the 32-byte iroh public key (ed25519) that
/// QUIC/TLS authenticates. Fresh per session (a saved room keeps its own).
/// Who is behind it is an [`IdentityId`], proven separately.
/// `Display` shows a short hex prefix for UIs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EndpointId(pub [u8; 32]);

impl EndpointId {
    pub fn short(&self) -> String {
        hex::encode(&self.0[..4])
    }
}
impl std::fmt::Display for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short())
    }
}
impl std::fmt::Debug for EndpointId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EndpointId({})", self.short())
    }
}

/// A person's or bot's long-lived key (ed25519 public key). It never touches
/// the network: it signs proofs that tie it to endpoints ([`crypto`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct IdentityId(pub [u8; 32]);

impl IdentityId {
    pub fn short(&self) -> String {
        hex::encode(&self.0[..4])
    }
}
impl std::fmt::Display for IdentityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.short())
    }
}
impl std::fmt::Debug for IdentityId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "IdentityId({})", self.short())
    }
}

/// What an identity says it is. Self-declared (signed, so nothing in between
/// can change it); a host's own setting for a known peer wins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Person,
    Bot,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Person => "person",
            Kind::Bot => "bot",
        }
    }
}

/// Host-assigned, strictly increasing position in the chat log (starts at 1).
pub type Seq = u64;

/// Unix time in milliseconds.
pub type TimestampMs = u64;

/// Room-level role.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Host,
    Guest,
}

/// A member as shown in presence lists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    /// This connection. One identity can have several (instances).
    pub peer: EndpointId,
    pub identity: IdentityId,
    pub kind: Kind,
    pub name: String,
    pub role: Role,
}

/// What a room shares, said in [`HostMsg::Welcome`] so a client knows what
/// it joined and can refuse a kind it can't show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoomKind {
    /// Admission, chat and presence only. This is what this version hosts.
    Chat,
    /// A host sharing a Claude Code session. Nothing hosts it yet; it is
    /// defined so a chat-only client can refuse such a room with a clear
    /// message (docs/co-clauding-plan.md, Phase 2).
    CoClaude,
}

/// What kind of chat line this is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    /// A person's (or bot's) line, signed by its sender.
    Human,
    /// Host/system notice (joins, leaves, room changes, command replies that
    /// are meant for everyone). Unsigned: as trustworthy as the host.
    System,
}

/// One entry in the host-sequenced chat log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatEntry {
    pub seq: Seq,
    pub ts_ms: TimestampMs,
    /// `None` for system lines.
    pub from: Option<EndpointId>,
    /// Display name at time of sending (names aren't unique; `from` is).
    pub from_name: String,
    pub kind: ChatKind,
    pub text: String,
    /// The sender's signature over this line (chat lines; `None` for system
    /// lines). Lets anyone check who wrote it without trusting the host:
    /// [`crypto::verify_entry`].
    pub signed: Option<Signed>,
}

/// What someone is drafting, for "is typing" indicators. Sent when it
/// changes and refreshed every couple of seconds while it lasts; receivers
/// drop a state that isn't refreshed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Typing {
    Idle,
    /// A chat line for the room.
    Room,
}

/// guest → host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuestMsg {
    /// First frame on a connection. `code` is a join code as the user typed
    /// it, for rooms that use one (the host normalizes case/dashes/
    /// look-alikes). The endpoint comes from the transport; `identity`
    /// proves who is behind it, for this room only.
    Hello {
        proto: u16,
        name: String,
        code: Option<String>,
        identity: IdentityProof,
    },
    /// A line the guest typed. A line starting with `/` is a command.
    /// `client_ref` is the sender's own counter on this connection (it must
    /// go up) and `sig` signs the line ([`crypto::chat_message`]); `text`
    /// must already be clean ([`text::clean_chat`]): the host refuses a line
    /// rather than change signed text.
    Chat { client_ref: u64, text: String, sig: MsgSig },
    /// Polite leave.
    Bye,
    /// What this guest is drafting (never the text).
    Typing(Typing),
}

/// host → guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostMsg {
    /// Reply to a valid Hello. Always followed by `ChatHistory`, `Presence`
    /// and `RoomState`.
    Welcome {
        proto: u16,
        you: EndpointId,
        /// The room's endpoint (the host's member id).
        host: EndpointId,
        /// Who is hosting, proven for this connection. A guest must check it
        /// ([`HostProof::verify`]) and hang up if it fails.
        host_proof: HostProof,
        /// What this room shares. A client that can't show it hangs up.
        kind: RoomKind,
    },
    /// Hello rejected (wrong join code, not allowlisted, proto mismatch, kicked).
    /// The host closes the connection after sending this.
    Denied { reason: String },
    /// Full chat log so far (late joiners), ascending by seq.
    ChatHistory(Vec<ChatEntry>),
    /// One new chat entry.
    Chat(ChatEntry),
    /// Full presence list (sent on every membership change).
    Presence(Vec<Member>),
    /// A reply meant only for this guest (e.g. `/who`, command errors).
    Notice(String),
    /// You were removed. The host closes the connection after this.
    Kicked { reason: String },
    /// Room-wide settings guests display. Sent to a joiner after `Presence`
    /// and broadcast whenever a value changes.
    /// `locked`: no new guests can join (`/lock`).
    RoomState { locked: bool },
    /// Someone else's drafting state (relayed, throttled, never the text).
    Typing { from: EndpointId, name: String, typing: Typing },
    /// The host lets guests in by approval: show the guest `code` and wait.
    /// The guest tells the host the code (out of band); the host types it to
    /// admit them (`/admit CODE`), and `Welcome` follows. `Denied` if the
    /// request is turned down, times out or is pushed out.
    Pending { code: String, host_name: String },
    /// The room wants a join code and the Hello had none: ask the user for
    /// one and connect again. The host closes the connection after this.
    NeedCode,
    /// Host only (never sent to guests): who is waiting to be let in. Never
    /// carries their codes; the host has to hear those from the guest.
    JoinRequests(Vec<JoinRequest>),
}

/// A guest waiting for the host's approval.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    pub peer: EndpointId,
    pub identity: IdentityId,
    /// After the host's own setting for a known peer.
    pub kind: Kind,
    /// The host's own label for a known peer, else the name they gave.
    pub name: String,
    /// A peer the host saved (`coroh peer`): `name` is the host's label.
    pub known: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_host_and_guest() {
        let key = crypto::SigningKey::from_bytes(&[4; 32]);
        let host_proof = HostProof::sign(&key, Kind::Person, &EndpointId([2; 32]), &EndpointId([1; 32]));
        let msgs = vec![
            HostMsg::Welcome {
                proto: PROTO_VERSION,
                you: EndpointId([1; 32]),
                host: EndpointId([2; 32]),
                host_proof,
                kind: RoomKind::Chat,
            },
            HostMsg::Chat(ChatEntry {
                seq: 1,
                ts_ms: 2,
                from: Some(EndpointId([7; 32])),
                from_name: "alice".into(),
                kind: ChatKind::Human,
                text: "add a cache\nplease".into(),
                signed: None,
            }),
        ];
        for m in msgs {
            let b = codec::encode(&m).unwrap();
            let (back, used): (HostMsg, usize) = codec::decode(&b).unwrap().unwrap();
            assert_eq!(used, b.len());
            assert_eq!(back, m);
        }
        let identity = IdentityProof::sign(&key, Kind::Person, &EndpointId([1; 32]), &EndpointId([2; 32]));
        let g = GuestMsg::Hello { proto: PROTO_VERSION, name: "bob".into(), code: Some("K7QM-3XPD".into()), identity };
        let b = codec::encode(&g).unwrap();
        assert_eq!(codec::decode::<GuestMsg>(&b).unwrap().unwrap().0, g);
    }

    /// A host of any version must decode any guest's Hello far enough to
    /// read `proto`, and any guest must decode the host's `Denied`; see the
    /// compatibility rule in the crate docs. Postcard writes the variant
    /// index as a varint, then the fields in order.
    #[test]
    fn refusal_frames_are_pinned() {
        let key = crypto::SigningKey::from_bytes(&[4; 32]);
        let identity = IdentityProof::sign(&key, Kind::Person, &EndpointId([1; 32]), &EndpointId([2; 32]));
        let hello = GuestMsg::Hello { proto: PROTO_VERSION, name: "bob".into(), code: None, identity: identity.clone() };
        let b = codec::encode(&hello).unwrap();
        let mut want = vec![0x00];
        want.extend_from_slice(&postcard::to_allocvec(&PROTO_VERSION).unwrap());
        assert_eq!(&b[4..4 + want.len()], &want[..], "Hello must be variant 0 with proto first");
        // The rest of its shape: name, optional code, identity proof, in order.
        let fields = postcard::to_allocvec(&(PROTO_VERSION, "bob", None::<String>, &identity)).unwrap();
        assert_eq!(&b[5..], &fields[..], "Hello's fields must not change");

        let b = codec::encode(&HostMsg::Denied { reason: "no".into() }).unwrap();
        assert_eq!(&b[4..], &[0x01, 2, b'n', b'o'], "Denied must be variant 1 with only a reason");
    }

    #[test]
    fn partial_frame_needs_more() {
        let b = codec::encode(&GuestMsg::Bye).unwrap();
        assert!(codec::decode::<GuestMsg>(&b[..b.len() - 1]).unwrap().is_none());
        assert!(codec::decode::<GuestMsg>(&b[..2]).unwrap().is_none());
    }
}
