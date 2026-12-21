//! Frames: a length on four bytes (big-endian), then the JSON of an
//! [`Envelope`], at most [`MAX_FRAME`] bytes.

use hostrix_contracts::prelude::{HostrixError, HostrixResult};

use crate::{Envelope, MAX_FRAME};

/// The frame of `envelope`.
pub fn encode(envelope: &Envelope) -> HostrixResult<Vec<u8>> {
    let json = serde_json::to_vec(envelope)
        .map_err(|e| HostrixError::other(format!("the envelope does not write: {e}")))?;
    if json.len() > MAX_FRAME {
        return Err(HostrixError::LimitExceeded(format!(
            "a frame of {} bytes is over {MAX_FRAME}",
            json.len()
        )));
    }
    let length = u32::try_from(json.len()).map_err(|_| HostrixError::other("too long"))?;
    let mut frame = Vec::with_capacity(4 + json.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&json);
    Ok(frame)
}

/// The first envelope of `bytes` and how many bytes it took; `None` while
/// it is not all there. A frame announcing more than [`MAX_FRAME`] bytes,
/// or that does not read, is refused: the connection should be closed.
pub fn decode(bytes: &[u8]) -> HostrixResult<Option<(Envelope, usize)>> {
    let Some(head) = bytes.get(..4) else {
        return Ok(None);
    };
    let mut length = [0u8; 4];
    length.copy_from_slice(head);
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if length > MAX_FRAME {
        return Err(HostrixError::LimitExceeded(format!(
            "a frame announces {length} bytes, over {MAX_FRAME}"
        )));
    }
    let Some(json) = bytes.get(4..4 + length) else {
        return Ok(None);
    };
    let envelope = serde_json::from_slice(json)
        .map_err(|e| HostrixError::invalid(format!("the frame does not read: {e}")))?;
    Ok(Some((envelope, 4 + length)))
}

/// Writes the frame of `envelope` to `writer`.
pub async fn write<W>(writer: &mut W, envelope: &Envelope) -> HostrixResult<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    use tokio::io::AsyncWriteExt as _;
    writer.write_all(&encode(envelope)?).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads the next envelope from `reader`; `None` once it is closed between
/// two frames.
pub async fn read<R>(reader: &mut R) -> HostrixResult<Option<Envelope>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt as _;
    let mut head = [0u8; 4];
    match reader.read_exact(&mut head).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let length = usize::try_from(u32::from_be_bytes(head)).unwrap_or(usize::MAX);
    if length > MAX_FRAME {
        return Err(HostrixError::LimitExceeded(format!(
            "a frame announces {length} bytes, over {MAX_FRAME}"
        )));
    }
    let mut json = vec![0u8; length];
    reader.read_exact(&mut json).await?;
    serde_json::from_slice(&json)
        .map(Some)
        .map_err(|e| HostrixError::invalid(format!("the frame does not read: {e}")))
}
