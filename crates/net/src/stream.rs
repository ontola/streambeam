use streambeam_proto::frame;

use crate::error::Result;
use crate::transport::{RecvStream, SendStream};

pub async fn write_msg<S: serde::Serialize>(send: &mut SendStream, msg: &S) -> Result<()> {
    let bytes = frame::encode_frame(msg)?;
    send.write_all(&bytes).await
}

pub async fn read_msg<R: serde::de::DeserializeOwned>(
    recv: &mut RecvStream,
    buf: &mut Vec<u8>,
) -> Result<R> {
    buf.resize(2, 0);
    recv.read_exact(&mut buf[..2]).await?;
    let len = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    buf.resize(2 + len, 0);
    recv.read_exact(&mut buf[2..]).await?;
    let (msg, _) = frame::decode_frame(buf)?;
    Ok(msg)
}
