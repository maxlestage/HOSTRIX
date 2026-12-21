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
