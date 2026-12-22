//! Framing: `u32` big-endian length prefix + postcard body.
//!
//! Sync helpers ([`encode`], [`decode`]) for buffers, async helpers
//! ([`read_frame`], [`write_frame`]) for any tokio stream (iroh `RecvStream` /
//! `SendStream`, `tokio::io::duplex` in tests).

use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::MAX_FRAME;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("frame of {0} bytes exceeds MAX_FRAME")]
    TooLarge(usize),
    #[error("postcard: {0}")]
    Postcard(#[from] postcard::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Encode one message as a complete frame (prefix + body).
pub fn encode<T: Serialize>(msg: &T) -> Result<Vec<u8>, CodecError> {
    let body = postcard::to_stdvec(msg)?;
    if body.len() > MAX_FRAME {
        return Err(CodecError::TooLarge(body.len()));
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Try to decode one frame from the front of `buf`.
/// `Ok(None)` = need more bytes; `Ok(Some((msg, consumed)))` otherwise.
pub fn decode<T: DeserializeOwned>(buf: &[u8]) -> Result<Option<(T, usize)>, CodecError> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if len > MAX_FRAME {
        return Err(CodecError::TooLarge(len));
    }
    if buf.len() < 4 + len {
        return Ok(None);
    }
    let msg = postcard::from_bytes(&buf[4..4 + len])?;
    Ok(Some((msg, 4 + len)))
}

/// Read one frame. `Ok(None)` on clean EOF at a frame boundary.
pub async fn read_frame<T, R>(r: &mut R) -> Result<Option<T>, CodecError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    read_frame_max(r, MAX_FRAME).await
}

/// Like [`read_frame`] but rejects frames longer than `max` (≤ `MAX_FRAME`)
/// before reading the body. The body buffer grows as bytes actually arrive,
/// so a peer announcing a large frame and then stalling pins only what it
/// sent, not the announced length.
pub async fn read_frame_max<T, R>(r: &mut R, max: usize) -> Result<Option<T>, CodecError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    read_frame_within(r, || max).await
}

/// Like [`read_frame_max`], with `max` asked for only once the frame's
/// length has arrived: what a peer may send can change while a read waits.
pub async fn read_frame_within<T, R>(r: &mut R, max: impl FnOnce() -> usize) -> Result<Option<T>, CodecError>
where
    T: DeserializeOwned,
    R: AsyncRead + Unpin,
{
    let mut len = [0u8; 4];
    match r.read_exact(&mut len).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > max().min(MAX_FRAME) {
        return Err(CodecError::TooLarge(len));
    }
    const STEP: usize = 64 * 1024;
    let mut body = Vec::with_capacity(len.min(STEP));
    while body.len() < len {
        let want = (len - body.len()).min(STEP);
        let start = body.len();
        body.resize(start + want, 0);
        r.read_exact(&mut body[start..]).await?;
    }
    Ok(Some(postcard::from_bytes(&body)?))
}

/// Write one frame (does not flush beyond what `write_all` does).
pub async fn write_frame<T, W>(w: &mut W, msg: &T) -> Result<(), CodecError>
where
    T: Serialize,
    W: AsyncWrite + Unpin,
{
    let frame = encode(msg)?;
    w.write_all(&frame).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GuestMsg, HostMsg};

    #[tokio::test]
    async fn async_roundtrip_over_duplex() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let writer = tokio::spawn(async move {
            write_frame(&mut a, &HostMsg::Notice("x".repeat(1000))).await.unwrap();
            write_frame(&mut a, &GuestMsg::Bye).await.unwrap();
        });
        let m: HostMsg = read_frame(&mut b).await.unwrap().unwrap();
        assert_eq!(m, HostMsg::Notice("x".repeat(1000)));
        let g: GuestMsg = read_frame(&mut b).await.unwrap().unwrap();
        assert_eq!(g, GuestMsg::Bye);
        writer.await.unwrap();
        assert!(read_frame::<GuestMsg, _>(&mut b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn max_rejects_before_reading_body() {
        let (mut a, mut b) = tokio::io::duplex(1 << 16);
        write_frame(&mut a, &HostMsg::Notice("y".repeat(5000))).await.unwrap();
        let err = read_frame_max::<HostMsg, _>(&mut b, 4096).await.unwrap_err();
        assert!(matches!(err, CodecError::TooLarge(_)));
    }
}
