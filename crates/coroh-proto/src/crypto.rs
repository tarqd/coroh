//! Identity proofs and signed chat (docs/identity.md).
//!
//! QUIC/TLS proves a connection's [`EndpointId`]. A signature by an
//! [`IdentityId`]'s key ties an identity to it. Every signed message starts
//! with its own context string, so a signature made for one purpose can't be
//! reused for another, and binds the endpoints involved, so it can't be
//! replayed elsewhere:
//!
//! - [`join_message`]: a guest, for one room, from one (fresh) endpoint.
//! - [`host_message`]: the host, to one guest connection.
//! - [`chat_message`]: one chat line, by its sender, in one room.

use serde::{Deserialize, Serialize};

use crate::{ChatEntry, ChatKind, EndpointId, IdentityId, Kind, Recipient};

/// An ed25519 signature.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sig(#[serde(with = "serde_bytes")] pub [u8; 64]);

impl std::fmt::Debug for Sig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sig({}…)", hex::encode(&self.0[..4]))
    }
}

/// A guest's proof of who it is, for one room (in `Hello`). An enum so a
/// delegated form (an instance holding a pass from the identity) can be
/// added without a protocol change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IdentityProof {
    /// Signed by the identity key itself over [`join_message`].
    Direct { identity: IdentityId, kind: Kind, sig: Sig },
}

/// Who is hosting, proven to one guest connection (in `Welcome`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostProof {
    pub identity: IdentityId,
    pub kind: Kind,
    /// Over [`host_message`].
    pub sig: Sig,
}

/// A chat line's signature. An enum for the same reason as
/// [`IdentityProof`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MsgSig {
    /// Signed by the sender's identity key over [`chat_message`].
    Direct(Sig),
}

/// Who signed a chat entry, and how: enough for anyone to check it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signed {
    pub identity: IdentityId,
    pub endpoint: EndpointId,
    /// The sender's own counter on that connection.
    pub seq: u64,
    pub to: Recipient,
    pub sig: MsgSig,
}

const JOIN: &[u8] = b"coroh-join-v1";
const HOST: &[u8] = b"coroh-host-v1";
const CHAT: &[u8] = b"coroh-msg-v1";

fn kind_byte(k: Kind) -> u8 {
    match k {
        Kind::Person => 0,
        Kind::Bot => 1,
    }
}

/// What a guest signs to join `room` from `guest`.
pub fn join_message(guest: &EndpointId, room: &EndpointId, kind: Kind) -> Vec<u8> {
    let mut m = Vec::with_capacity(JOIN.len() + 65);
    m.extend_from_slice(JOIN);
    m.extend_from_slice(&guest.0);
    m.extend_from_slice(&room.0);
    m.push(kind_byte(kind));
    m
}

/// What the host signs for the guest connection `guest` to `room`. The
/// guest's endpoint is fresh every session, so this is good for exactly one
/// connection.
pub fn host_message(room: &EndpointId, guest: &EndpointId, kind: Kind) -> Vec<u8> {
    let mut m = Vec::with_capacity(HOST.len() + 65);
    m.extend_from_slice(HOST);
    m.extend_from_slice(&room.0);
    m.extend_from_slice(&guest.0);
    m.push(kind_byte(kind));
    m
}

/// What a sender signs for one chat line.
pub fn chat_message(room: &EndpointId, sender: &EndpointId, seq: u64, to: Recipient, text: &str) -> Vec<u8> {
    let mut m = Vec::with_capacity(CHAT.len() + 77 + text.len());
    m.extend_from_slice(CHAT);
    m.extend_from_slice(&room.0);
    m.extend_from_slice(&sender.0);
    m.extend_from_slice(&seq.to_le_bytes());
    m.push(match to {
        Recipient::Room => 0,
        Recipient::Agent => 1,
    });
    m.extend_from_slice(&(text.len() as u32).to_le_bytes());
    m.extend_from_slice(text.as_bytes());
    m
}

/// An identity's secret key, for signing.
#[derive(Clone)]
pub struct SigningKey(ed25519_dalek::SigningKey);

impl SigningKey {
    pub fn from_bytes(secret: &[u8; 32]) -> Self {
        SigningKey(ed25519_dalek::SigningKey::from_bytes(secret))
    }
    pub fn identity(&self) -> IdentityId {
        IdentityId(self.0.verifying_key().to_bytes())
    }
    pub fn sign(&self, msg: &[u8]) -> Sig {
        use ed25519_dalek::Signer;
        Sig(self.0.sign(msg).to_bytes())
    }
}

impl std::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SigningKey({})", self.identity())
    }
}

/// Whether `sig` is `identity`'s signature over `msg` (strict ed25519).
pub fn verify(identity: &IdentityId, msg: &[u8], sig: &Sig) -> bool {
    let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(&identity.0) else { return false };
    key.verify_strict(msg, &ed25519_dalek::Signature::from_bytes(&sig.0)).is_ok()
}

impl IdentityProof {
    /// Sign a join to `room` from `guest`.
    pub fn sign(key: &SigningKey, kind: Kind, guest: &EndpointId, room: &EndpointId) -> Self {
        IdentityProof::Direct { identity: key.identity(), kind, sig: key.sign(&join_message(guest, room, kind)) }
    }

    /// The proven identity and kind, if the proof holds for `guest` joining
    /// `room`.
    pub fn verify(&self, guest: &EndpointId, room: &EndpointId) -> Option<(IdentityId, Kind)> {
        match self {
            IdentityProof::Direct { identity, kind, sig } => {
                verify(identity, &join_message(guest, room, *kind), sig).then_some((*identity, *kind))
            }
        }
    }
}

impl HostProof {
    pub fn sign(key: &SigningKey, kind: Kind, room: &EndpointId, guest: &EndpointId) -> Self {
        HostProof { identity: key.identity(), kind, sig: key.sign(&host_message(room, guest, kind)) }
    }

    /// Whether this proves who hosts `room`, for the connection from `guest`.
    pub fn verify(&self, room: &EndpointId, guest: &EndpointId) -> bool {
        verify(&self.identity, &host_message(room, guest, self.kind), &self.sig)
    }
}

impl MsgSig {
    pub fn sign(key: &SigningKey, room: &EndpointId, sender: &EndpointId, seq: u64, to: Recipient, text: &str) -> Self {
        MsgSig::Direct(key.sign(&chat_message(room, sender, seq, to, text)))
    }

    pub fn verify(
        &self,
        identity: &IdentityId,
        room: &EndpointId,
        sender: &EndpointId,
        seq: u64,
        to: Recipient,
        text: &str,
    ) -> bool {
        match self {
            MsgSig::Direct(sig) => verify(identity, &chat_message(room, sender, seq, to, text), sig),
        }
    }
}

/// The result of checking a chat entry's signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verified {
    /// A system line: written by the host, as trustworthy as the host.
    System,
    /// Signed by `identity`.
    By(IdentityId),
    /// A chat line whose signature is missing or wrong: the host changed or
    /// made it up. Don't act on it.
    Bad,
}

/// Check a chat entry from `room`. Doesn't check `seq` order: a client that
/// cares keeps the last seq per endpoint and refuses one that doesn't go up.
pub fn verify_entry(entry: &ChatEntry, room: &EndpointId) -> Verified {
    let Some(s) = &entry.signed else {
        return if entry.kind == ChatKind::System { Verified::System } else { Verified::Bad };
    };
    let to_matches = match entry.kind {
        ChatKind::Human => s.to == Recipient::Room,
        ChatKind::ToAgent { .. } => s.to == Recipient::Agent,
        ChatKind::System => false,
    };
    if to_matches
        && entry.from == Some(s.endpoint)
        && s.sig.verify(&s.identity, room, &s.endpoint, s.seq, s.to, &entry.text)
    {
        Verified::By(s.identity)
    } else {
        Verified::Bad
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeliveryStatus;

    fn key(b: u8) -> SigningKey {
        SigningKey::from_bytes(&[b; 32])
    }
    const ROOM: EndpointId = EndpointId([1; 32]);
    const GUEST: EndpointId = EndpointId([2; 32]);

    #[test]
    fn join_proofs_bind_room_guest_and_kind() {
        let p = IdentityProof::sign(&key(7), Kind::Bot, &GUEST, &ROOM);
        assert_eq!(p.verify(&GUEST, &ROOM), Some((key(7).identity(), Kind::Bot)));
        // Another room, another connection, or a flipped kind: no.
        assert_eq!(p.verify(&GUEST, &EndpointId([9; 32])), None);
        assert_eq!(p.verify(&EndpointId([9; 32]), &ROOM), None);
        let IdentityProof::Direct { identity, sig, .. } = p;
        assert_eq!(IdentityProof::Direct { identity, kind: Kind::Person, sig }.verify(&GUEST, &ROOM), None);
        // Not a valid key at all: no (and no panic).
        assert!(!verify(&IdentityId([0xff; 32]), b"x", &Sig([0; 64])));
    }

    #[test]
    fn host_proofs_are_per_connection() {
        let p = HostProof::sign(&key(3), Kind::Person, &ROOM, &GUEST);
        assert!(p.verify(&ROOM, &GUEST));
        assert!(!p.verify(&ROOM, &EndpointId([4; 32])));
        assert!(!p.verify(&EndpointId([4; 32]), &GUEST));
        // A join signature can't stand in for a host one (different context).
        let IdentityProof::Direct { sig, .. } = IdentityProof::sign(&key(3), Kind::Person, &ROOM, &GUEST);
        assert!(!HostProof { sig, ..p }.verify(&ROOM, &GUEST));
    }

    #[test]
    fn chat_entries_verify_only_as_signed() {
        let k = key(5);
        let text = "hello\nworld";
        let sig = MsgSig::sign(&k, &ROOM, &GUEST, 3, Recipient::Room, text);
        let mut e = ChatEntry {
            seq: 10,
            ts_ms: 0,
            from: Some(GUEST),
            from_name: "alice".into(),
            kind: ChatKind::Human,
            text: text.into(),
            signed: Some(Signed { identity: k.identity(), endpoint: GUEST, seq: 3, to: Recipient::Room, sig }),
        };
        assert_eq!(verify_entry(&e, &ROOM), Verified::By(k.identity()));
        assert_eq!(verify_entry(&e, &EndpointId([8; 32])), Verified::Bad);
        // The host edits the text, re-labels the sender or the recipient: bad.
        let mut edited = e.clone();
        edited.text.push('!');
        assert_eq!(verify_entry(&edited, &ROOM), Verified::Bad);
        let mut moved = e.clone();
        moved.from = Some(EndpointId([6; 32]));
        assert_eq!(verify_entry(&moved, &ROOM), Verified::Bad);
        e.kind = ChatKind::ToAgent { id: 1, status: DeliveryStatus::Sent };
        assert_eq!(verify_entry(&e, &ROOM), Verified::Bad);
        // Unsigned: fine for a system line, bad for anything else.
        e.signed = None;
        assert_eq!(verify_entry(&e, &ROOM), Verified::Bad);
        e.kind = ChatKind::System;
        assert_eq!(verify_entry(&e, &ROOM), Verified::System);
    }

    #[test]
    fn sigs_round_trip_postcard() {
        let p = IdentityProof::sign(&key(1), Kind::Person, &GUEST, &ROOM);
        let bytes = postcard::to_allocvec(&p).unwrap();
        assert_eq!(postcard::from_bytes::<IdentityProof>(&bytes).unwrap(), p);
    }
}
