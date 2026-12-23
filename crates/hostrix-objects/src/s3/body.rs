//! The body of a request: as it is, or by signed chunks (`aws-chunked`),
//! its hash or its checksum compared with what was said.

use bytes::{Buf as _, Bytes, BytesMut};
use futures_util::StreamExt as _;
use hostrix_contracts::prelude::*;
use sha2::{Digest as _, Sha256};

use super::sign::Chunks;
use crate::blob::hex;
use crate::{Bytestream, DIGEST};

/// The longest line between two chunks.
const LINE: usize = 1024;

/// What a body must be.
pub(crate) enum Proof {
    /// Nothing is said of it.
    Unsigned,
    /// This SHA-256.
    Hash(String),
}

struct Plain {
    body: Bytestream,
    hash: Sha256,
    said: Option<String>,
}

/// `body`, refused at its end when it is not what was said.
pub(crate) fn plain(body: Bytestream, proof: Proof) -> Bytestream {
    let said = match proof {
        Proof::Unsigned => return body,
        Proof::Hash(hash) => hash,
    };
    let state = Plain {
        body,
        hash: Sha256::new(),
        said: Some(said),
    };
    Box::pin(futures_util::stream::try_unfold(
        state,
        |mut state| async move {
            match state.body.next().await {
                Some(bytes) => {
                    let bytes = bytes?;
                    state.hash.update(&bytes);
                    Ok(Some((bytes, state)))
                }
                None => {
                    let found = hex(&state.hash.clone().finalize());
                    match state.said.take() {
                        Some(said) if !said.eq_ignore_ascii_case(&found) => {
                            Err(HostrixError::invalid(DIGEST))
                        }
                        _ => Ok(None),
                    }
                }
            }
        },
    ))
}

struct Chunked {
    body: Bytestream,
    waiting: BytesMut,
    /// None: the chunks are not signed.
    signer: Option<Chunks>,
    /// What the chunk under way still has, and how it is signed.
    left: u64,
    signature: String,
    hash: Sha256,
    /// Of all the content.
    crc32: crc32fast::Hasher,
    sha256: Sha256,
}

fn broken(what: &str) -> HostrixError {
    HostrixError::invalid(format!("the chunks of the body: {what}"))
}

/// The content of a body sent by chunks.
pub(crate) fn chunked(body: Bytestream, signer: Option<Chunks>) -> Bytestream {
    let state = Chunked {
        body,
        waiting: BytesMut::new(),
        signer,
        left: 0,
        signature: String::new(),
        hash: Sha256::new(),
        crc32: crc32fast::Hasher::new(),
        sha256: Sha256::new(),
    };
    Box::pin(futures_util::stream::try_unfold(
        Some(state),
        |state| async move {
            let Some(mut state) = state else {
                return Ok(None);
            };
            Ok(state.next().await?.map(|bytes| (bytes, Some(state))))
        },
    ))
}

impl Chunked {
    /// Waits for more; an error at the end.
    async fn more(&mut self) -> HostrixResult<()> {
        let bytes = self.body.next().await;
        let bytes = bytes.ok_or_else(|| broken("cut before the last one"))??;
        self.waiting.extend_from_slice(&bytes);
        Ok(())
    }

    async fn line(&mut self) -> HostrixResult<String> {
        loop {
            if let Some(at) = self.waiting.windows(2).position(|w| w == b"\r\n") {
                let line = self.waiting.split_to(at);
                self.waiting.advance(2);
                return String::from_utf8(line.to_vec()).map_err(|_| broken("not text"));
            }
            if self.waiting.len() > LINE {
                return Err(broken("a line is too long"));
            }
            self.more().await?;
        }
    }

    /// The next bytes of the content; none after the last chunk.
    async fn next(&mut self) -> HostrixResult<Option<Bytes>> {
        loop {
            if self.left > 0 {
                if self.waiting.is_empty() {
                    self.more().await?;
                    continue;
                }
                let here = usize::try_from(self.left).unwrap_or(usize::MAX);
                let bytes = self.waiting.split_to(here.min(self.waiting.len())).freeze();
                self.left -= bytes.len() as u64;
                if self.signer.is_some() {
                    self.hash.update(&bytes);
                }
                self.crc32.update(&bytes);
                self.sha256.update(&bytes);
                if self.left == 0 {
                    self.signed()?;
                    if !self.line().await?.is_empty() {
                        return Err(broken("one is longer than it says"));
                    }
                }
                return Ok(Some(bytes));
            }
            let line = self.line().await?;
            let (size, rest) = line.split_once(';').unwrap_or((&line, ""));
            let digits = size.len() <= 12 && size.bytes().all(|b| b.is_ascii_hexdigit());
            self.left = u64::from_str_radix(size, 16)
                .ok()
                .filter(|_| digits)
                .ok_or_else(|| broken("not a size"))?;
            rest.strip_prefix("chunk-signature=")
                .unwrap_or("")
                .clone_into(&mut self.signature);
            if self.left == 0 {
                self.signed()?;
                self.trailer().await?;
                return Ok(None);
            }
        }
    }

    /// The chunk that ends is the one that was signed.
    fn signed(&mut self) -> HostrixResult<()> {
        let Some(signer) = &mut self.signer else {
            return Ok(());
        };
        let hash = hex(&std::mem::take(&mut self.hash).finalize());
        if signer.next(&hash, &self.signature) {
            return Ok(());
        }
        Err(HostrixError::Permission(
            "a chunk of the body is not the one that was signed".into(),
        ))
    }

    /// What comes after the last chunk: a checksum of the content.
    async fn trailer(&mut self) -> HostrixResult<()> {
        let mut signed = String::new();
        loop {
            // Some end there, without an empty line.
            let line = match self.line().await {
                Ok(line) => line,
                Err(_) if self.waiting.is_empty() => return Ok(()),
                Err(error) => return Err(error),
            };
            let Some((name, value)) = line.split_once(':') else {
                return match line.is_empty() {
                    true => Ok(()),
                    false => Err(broken("not a header after the last one")),
                };
            };
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
            if name == "x-amz-trailer-signature" {
                let hash = hex(&Sha256::digest(signed.as_bytes()));
                let right = self.signer.as_mut().is_none_or(|s| s.trailer(&hash, value));
                if !right {
                    return Err(HostrixError::Permission(
                        "what comes after the body is not what was signed".into(),
                    ));
                }
                continue;
            }
            signed.push_str(&format!("{name}:{value}\n"));
            use base64::Engine as _;
            let base64 = base64::engine::general_purpose::STANDARD;
            let found = match name.as_str() {
                "x-amz-checksum-crc32" => {
                    base64.encode(self.crc32.clone().finalize().to_be_bytes())
                }
                "x-amz-checksum-sha256" => base64.encode(self.sha256.clone().finalize()),
                // The other ones are not made here.
                _ => continue,
            };
            if found != value {
                return Err(HostrixError::invalid(DIGEST));
            }
        }
    }
}
