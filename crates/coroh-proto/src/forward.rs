//! Port forwarding (protocol v10): a host shares TCP ports on its own
//! loopback with the room's admitted guests. The list of shared ports
//! travels on the control stream ([`crate::HostMsg::Ports`], checked with
//! [`check_ports`]); each forwarded TCP connection is one bidi stream of
//! its own.
//!
//! A forward stream is a bidi stream the guest opens with the stream-kind
//! byte `2` (coroh-net's `STREAM_FORWARD`). After that byte it carries:
//! - guest to host: one length-prefixed postcard [`FwdReq`], at most
//!   [`FWD_REQ_MAX`] bytes ([`crate::codec`] framing);
//! - host to guest: the one byte [`FWD_OPEN`], once the host's connect to
//!   its own loopback port succeeded;
//! - after that, raw bytes both ways, a half-close passing through (TCP
//!   shutdown on one side is the stream's finish on the other).
//!
//! Every failure is a stream reset (and stop) with one of the codes below;
//! no error text crosses the wire. The guest opens every stream; the host
//! never opens one.
//!
//! Nothing a guest sends names an address: [`FwdReq`] carries a port
//! number only, which the host checks against its list at the moment the
//! stream is opened, and the host connects to loopback literals only.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::sync::OutOfBounds;

// ---------------------------------------------------------------- bounds

/// Most bytes of one encoded [`FwdReq`] frame (excluding the 4-byte prefix).
pub const FWD_REQ_MAX: usize = 16;
/// Most ports one room shares at once (entries in [`crate::HostMsg::Ports`]).
pub const PORTS_MAX: usize = 8;
/// Most forward streams open at once per guest identity, across all of its
/// endpoint instances.
pub const FWD_STREAMS_PER_GUEST: usize = 32;
/// Most forward streams open at once in one room, all guests together.
pub const FWD_STREAMS_PER_ROOM: usize = 128;
/// New forward streams the host's endpoint may hold for its room loop; a
/// stream that finds the queue full is reset with [`FWD_BUSY`].
pub const FWD_QUEUE: usize = 64;
/// How long the host waits for the request after the kind byte.
pub const FWD_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the host waits for its loopback connect.
pub const FWD_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a guest waits for [`FWD_OPEN`] after sending its request.
pub const FWD_OPEN_WAIT: Duration = Duration::from_secs(10);
/// A forward stream with no byte moving either way for this long is reset
/// with [`FWD_TIMEOUT`]. There is no minimum rate: a quiet websocket is
/// normal.
pub const FWD_IDLE: Duration = Duration::from_secs(30 * 60);

/// The guest paces its own opens (token bucket): streams it may open in a
/// burst.
pub const GUEST_OPEN_BURST: u64 = 64;
/// Tokens per second the guest's bucket refills.
pub const GUEST_OPEN_PER_SEC: u64 = 32;
/// How long a new local connection on the guest waits for a token before
/// it is closed.
pub const GUEST_OPEN_WAIT: Duration = Duration::from_secs(2);

/// The host's backstop rate (token bucket, per identity): streams a guest
/// may open in a burst before the host answers [`FWD_RATE`]. Set well
/// above the guest's own pacing, so a well-behaved guest never meets it.
pub const FWD_RATE_BURST: u64 = 128;
/// Tokens per second the host's backstop bucket refills.
pub const FWD_RATE_PER_SEC: u64 = 64;

// ---------------------------------------------------------------- answer

/// The host's one answer byte: its loopback connect succeeded and raw
/// bytes follow both ways.
pub const FWD_OPEN: u8 = 1;

// ---------------------------------------------------------------- reset codes

// Application error codes a forward stream is reset (and stopped) with.
// They share one space with coroh-net's `STREAM_REFUSED` (2) and the SYNC
// codes (3 to 8); these take new values so a log line is unambiguous.
// `STREAM_REFUSED` on a forward stream means the peer is not a joined
// guest or no port is shared; the host has read no request byte.

/// The port the request names is not on the host's list.
pub const FWD_NOT_SHARED: u32 = 16;
/// The guest's or the room's limit of open forward streams is reached
/// ([`FWD_STREAMS_PER_GUEST`], [`FWD_STREAMS_PER_ROOM`]), or the host's
/// queue of new forward streams is full ([`FWD_QUEUE`]).
pub const FWD_BUSY: u32 = 17;
/// Over the host's backstop rate ([`FWD_RATE_BURST`], [`FWD_RATE_PER_SEC`]).
pub const FWD_RATE: u32 = 18;
/// The port was stopped, the guest was kicked or left, or the room ended.
pub const FWD_REVOKED: u32 = 19;
/// The request was too big, didn't decode, or named port 0.
pub const FWD_BAD_REQUEST: u32 = 20;
/// The request didn't arrive within [`FWD_REQUEST_TIMEOUT`], or the stream
/// was idle past [`FWD_IDLE`].
pub const FWD_TIMEOUT: u32 = 21;
/// The port is shared, but the host could not connect to it on its own
/// loopback (or, after [`FWD_OPEN`], its connection to it failed).
pub const FWD_CONNECT: u32 = 22;

// ---------------------------------------------------------------- messages

/// The one request on a forward stream (guest to host): which shared port
/// to connect to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FwdReq {
    pub port: u16,
}

impl FwdReq {
    /// The bounds: the port is not 0.
    pub fn check(&self) -> Result<(), OutOfBounds> {
        if self.port == 0 {
            return Err(OutOfBounds("port"));
        }
        Ok(())
    }
}

/// Checks [`crate::HostMsg::Ports`]'s list: at most [`PORTS_MAX`] entries,
/// strictly ascending (so sorted with no duplicates), and no 0. A guest
/// that gets a list failing this treats it as empty.
pub fn check_ports(ports: &[u16]) -> Result<(), OutOfBounds> {
    if ports.len() > PORTS_MAX || ports.first() == Some(&0) || ports.windows(2).any(|w| w[1] <= w[0]) {
        return Err(OutOfBounds("ports"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    fn enc<T: Serialize>(m: &T) -> Vec<u8> {
        postcard::to_allocvec(m).unwrap()
    }

    /// Postcard writes a `u16` as a varint; these bytes are the v10 wire
    /// format of the request.
    #[test]
    fn request_is_pinned() {
        assert_eq!(enc(&FwdReq { port: 1 }), [1]);
        assert_eq!(enc(&FwdReq { port: 127 }), [0x7f]);
        assert_eq!(enc(&FwdReq { port: 3000 }), [0xb8, 0x17]);
        assert_eq!(enc(&FwdReq { port: u16::MAX }), [0xff, 0xff, 0x03]);
        let b = codec::encode(&FwdReq { port: 5173 }).unwrap();
        assert_eq!(b, [0, 0, 0, 2, 0xb5, 0x28]);
    }

    #[test]
    fn request_round_trip() {
        for port in [1, 80, 1024, 3000, 5173, 8080, u16::MAX] {
            let r = FwdReq { port };
            assert_eq!(r.check(), Ok(()), "{port}");
            let b = codec::encode(&r).unwrap();
            assert!(b.len() - 4 <= FWD_REQ_MAX, "{} bytes", b.len());
            let (back, used) = codec::decode::<FwdReq>(&b).unwrap().unwrap();
            assert_eq!((back, used), (r, b.len()));
        }
    }

    #[test]
    fn request_refuses_port_zero() {
        assert_eq!(FwdReq { port: 0 }.check(), Err(OutOfBounds("port")));
        // Port 0 still decodes: the bound is `check`'s, after decoding.
        let b = codec::encode(&FwdReq { port: 0 }).unwrap();
        assert_eq!(codec::decode::<FwdReq>(&b).unwrap().unwrap().0, FwdReq { port: 0 });
    }

    #[tokio::test]
    async fn request_bounds_on_the_stream() {
        // A frame announcing more than FWD_REQ_MAX bytes is refused before
        // its body is read.
        let (mut a, mut b) = tokio::io::duplex(1024);
        tokio::io::AsyncWriteExt::write_all(&mut a, &((FWD_REQ_MAX as u32 + 1).to_be_bytes())).await.unwrap();
        let err = codec::read_frame_max::<FwdReq, _>(&mut b, FWD_REQ_MAX).await.unwrap_err();
        assert!(matches!(err, codec::CodecError::TooLarge(17)), "{err:?}");
        // A number past u16 does not decode.
        for body in [&[0xff, 0xff, 0x04][..], &[0x80, 0x80, 0x80, 0x01]] {
            let mut frame = (body.len() as u32).to_be_bytes().to_vec();
            frame.extend_from_slice(body);
            assert!(codec::decode::<FwdReq>(&frame).is_err(), "{body:?}");
        }
        // An empty body, and a cut varint, do not decode.
        assert!(codec::decode::<FwdReq>(&[0, 0, 0, 0]).is_err());
        assert!(codec::decode::<FwdReq>(&[0, 0, 0, 1, 0x80]).is_err());
    }

    #[test]
    fn ports_list_bounds() {
        assert_eq!(check_ports(&[]), Ok(()), "nothing shared");
        assert_eq!(check_ports(&[3000]), Ok(()));
        assert_eq!(check_ports(&[1, 3000, 5173, u16::MAX]), Ok(()));
        let full: Vec<u16> = (1..=PORTS_MAX as u16).map(|i| 3000 + i).collect();
        assert_eq!(check_ports(&full), Ok(()));
        let over: Vec<u16> = (1..=PORTS_MAX as u16 + 1).map(|i| 3000 + i).collect();
        assert_eq!(check_ports(&over), Err(OutOfBounds("ports")), "9 ports");
        let many: Vec<u16> = (1..=1000).collect();
        assert_eq!(check_ports(&many), Err(OutOfBounds("ports")), "1000 ports");
        assert_eq!(check_ports(&[0]), Err(OutOfBounds("ports")), "port 0");
        assert_eq!(check_ports(&[0, 3000]), Err(OutOfBounds("ports")), "port 0 first");
        assert_eq!(check_ports(&[3000, 3000]), Err(OutOfBounds("ports")), "duplicate");
        assert_eq!(check_ports(&[5173, 3000]), Err(OutOfBounds("ports")), "descending");
        assert_eq!(check_ports(&[3000, 5173, 4000]), Err(OutOfBounds("ports")), "unsorted tail");
    }

    #[test]
    fn reset_codes_are_distinct_and_new() {
        let codes = [FWD_NOT_SHARED, FWD_BUSY, FWD_RATE, FWD_REVOKED, FWD_BAD_REQUEST, FWD_TIMEOUT, FWD_CONNECT];
        assert_eq!(codes, [16, 17, 18, 19, 20, 21, 22]);
        // Not coroh-net's STREAM_REFUSED (2), nor a SYNC code (3 to 8).
        use crate::sync::*;
        let taken = [2, SYNC_BUSY, SYNC_REVOKED, SYNC_RATE, SYNC_BAD_REQUEST, SYNC_TIMEOUT, SYNC_ABORTED];
        for c in codes {
            assert!(!taken.contains(&c), "{c}");
        }
    }

    /// The limits' values, and how they relate: the host's backstop rate
    /// sits above the guest's own pacing, and a guest's streams fit within
    /// the room's.
    #[test]
    fn limits_hold_together() {
        assert_eq!((PORTS_MAX, FWD_STREAMS_PER_GUEST, FWD_STREAMS_PER_ROOM, FWD_QUEUE), (8, 32, 128, 64));
        assert_eq!((GUEST_OPEN_BURST, GUEST_OPEN_PER_SEC), (64, 32));
        assert_eq!((FWD_RATE_BURST, FWD_RATE_PER_SEC), (128, 64));
        const { assert!(FWD_RATE_BURST > GUEST_OPEN_BURST && FWD_RATE_PER_SEC > GUEST_OPEN_PER_SEC) };
        const { assert!(FWD_STREAMS_PER_GUEST <= FWD_STREAMS_PER_ROOM) };
        assert_eq!(FWD_REQUEST_TIMEOUT, Duration::from_secs(5));
        assert_eq!(FWD_CONNECT_TIMEOUT, Duration::from_secs(5));
        assert_eq!(FWD_OPEN_WAIT, Duration::from_secs(10));
        assert_eq!(GUEST_OPEN_WAIT, Duration::from_secs(2));
        assert_eq!(FWD_IDLE, Duration::from_secs(30 * 60));
        assert_eq!(FWD_OPEN, 1);
    }
}
