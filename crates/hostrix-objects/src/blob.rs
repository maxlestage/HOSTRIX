//! The files that hold the objects: XChaCha20-Poly1305, by chunks of
//! 128 KiB, so that any part of one is read without the rest.
//!
//! A file is `HXO1`, 16 random bytes, then its chunks. The nonce of a chunk
//! is these bytes and its number; what is sealed with it names the file, the
//! number and whether it is the last. A chunk altered, moved, taken from
//! another file, or a file cut short, does not open.

use std::io;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};

const MAGIC: &[u8; 4] = b"HXO1";
const BASE: usize = 16;
const HEADER: usize = MAGIC.len() + BASE;
const CHUNK: usize = 128 * 1024;
const TAG: usize = 16;

/// Letters and digits nobody can guess.
pub(crate) fn random<const N: usize>() -> HostrixResult<[u8; N]> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| HostrixError::other(format!("no randomness: {e}")))?;
    Ok(bytes)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Seals and opens the chunks of one file.
struct Sealer {
    cipher: XChaCha20Poly1305,
    base: [u8; BASE],
    name: String,
}

impl Sealer {
    fn new(key: &[u8; 32], base: [u8; BASE], name: &str) -> Self {
        Self {
            cipher: XChaCha20Poly1305::new(key.into()),
            base,
            name: name.to_owned(),
        }
    }

    fn with(&self, number: u64, last: bool) -> (XNonce, String) {
        let mut nonce = [0u8; 24];
        nonce[..BASE].copy_from_slice(&self.base);
        nonce[BASE..].copy_from_slice(&number.to_be_bytes());
        let about = format!("hostrix-object\0{}\0{number}\0{last}", self.name);
        (nonce.into(), about)
    }

    fn seal(&self, number: u64, last: bool, chunk: &[u8]) -> io::Result<Vec<u8>> {
        let (nonce, about) = self.with(number, last);
        let payload = Payload {
            msg: chunk,
            aad: about.as_bytes(),
        };
        self.cipher
            .encrypt(&nonce, payload)
            .map_err(|_| io::Error::other("a chunk could not be sealed"))
    }

    fn open(&self, number: u64, last: bool, sealed: &[u8]) -> io::Result<Vec<u8>> {
        let (nonce, about) = self.with(number, last);
        let payload = Payload {
            msg: sealed,
            aad: about.as_bytes(),
        };
        self.cipher.decrypt(&nonce, payload).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("chunk {number} was altered, or the file was cut"),
            )
        })
    }
}

/// Where the file `name` is, in the folder of its bucket.
pub(crate) fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join("files")
        .join(name.get(..2).unwrap_or("00"))
        .join(name)
}

/// A file being written: gone if it is not finished.
pub(crate) struct Writer {
    file: tokio::fs::File,
    sealer: Sealer,
    waiting: Vec<u8>,
    number: u64,
    size: u64,
    path: PathBuf,
    done: bool,
}

impl Writer {
    /// A new file, in the folder of a bucket.
    pub(crate) async fn new(dir: &Path, key: &[u8; 32]) -> HostrixResult<Self> {
        let name = hex(&random::<16>()?);
        let base = random()?;
        let path = path(dir, &name);
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut file = tokio::fs::File::create_new(&path).await?;
        file.write_all(MAGIC).await?;
        file.write_all(&base).await?;
        Ok(Self {
            file,
            sealer: Sealer::new(key, base, &name),
            waiting: Vec::with_capacity(CHUNK),
            number: 0,
            size: 0,
            path,
            done: false,
        })
    }

    /// Its size so far.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    async fn seal(&mut self, last: bool) -> io::Result<()> {
        let sealed = self.sealer.seal(self.number, last, &self.waiting)?;
        self.file.write_all(&sealed).await?;
        self.waiting.clear();
        self.number += 1;
        Ok(())
    }

    /// Adds `bytes`.
    pub(crate) async fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        self.size += bytes.len() as u64;
        while !bytes.is_empty() {
            // Only once there is more: the last one is said to be.
            if self.waiting.len() == CHUNK {
                self.seal(false).await?;
            }
            let (now, rest) = bytes.split_at(bytes.len().min(CHUNK - self.waiting.len()));
            self.waiting.extend_from_slice(now);
            bytes = rest;
        }
        Ok(())
    }

    /// Its name, once it is on the disk for good.
    pub(crate) async fn finish(mut self) -> io::Result<String> {
        self.seal(true).await?;
        self.file.flush().await?;
        self.file.sync_all().await?;
        if let Some(parent) = self.path.parent() {
            tokio::fs::File::open(parent).await?.sync_all().await?;
        }
        self.done = true;
        Ok(self.sealer.name.clone())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// A file being read, from one byte to another.
pub(crate) struct Reader {
    file: tokio::fs::File,
    sealer: Sealer,
    /// The next chunk, and the last of the file.
    number: u64,
    last: u64,
    /// What is still to give, from its first byte.
    from: u64,
    to: u64,
    size: u64,
}

impl Reader {
    /// The bytes `from` to `to` (that one not included) of the file `name`,
    /// which has `size` of them.
    pub(crate) async fn open(
        dir: &Path,
        key: &[u8; 32],
        name: &str,
        size: u64,
        from: u64,
        to: u64,
    ) -> io::Result<Self> {
        let mut file = tokio::fs::File::open(path(dir, name)).await?;
        let last = size.saturating_sub(1) / CHUNK as u64;
        let whole = HEADER as u64 + size + (last + 1) * TAG as u64;
        let there = file.metadata().await?.len();
        if there != whole {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the file has {there} bytes instead of {whole}"),
            ));
        }
        let mut header = [0u8; HEADER];
        file.read_exact(&mut header).await?;
        let (magic, base) = header.split_at(MAGIC.len());
        if magic != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not the file of an object",
            ));
        }
        let mut bytes = [0u8; BASE];
        bytes.copy_from_slice(base);
        let number = from / CHUNK as u64;
        let start = HEADER as u64 + number * (CHUNK + TAG) as u64;
        file.seek(io::SeekFrom::Start(start)).await?;
        Ok(Self {
            file,
            sealer: Sealer::new(key, bytes, name),
            number,
            last,
            from,
            to: to.min(size),
            size,
        })
    }

    /// The next bytes; none at the end.
    pub(crate) async fn next(&mut self) -> io::Result<Option<Bytes>> {
        // An empty file has one chunk, which says that it is empty.
        let empty = self.size == 0 && self.number == 0;
        if self.from >= self.to && !empty {
            return Ok(None);
        }
        let start = self.number * CHUNK as u64;
        let length = (self.size - start).min(CHUNK as u64) as usize;
        let mut sealed = vec![0u8; length + TAG];
        self.file.read_exact(&mut sealed).await?;
        let last = self.number == self.last;
        let plain = self.sealer.open(self.number, last, &sealed)?;
        self.number += 1;
        if empty {
            return Ok(None);
        }
        let first = (self.from - start) as usize;
        let end = (self.to - start).min(length as u64) as usize;
        self.from = start + end as u64;
        Ok(Some(Bytes::from(plain).slice(first..end)))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const KEY: [u8; 32] = [7; 32];

    async fn all(dir: &Path, name: &str, size: u64, from: u64, to: u64) -> io::Result<Vec<u8>> {
        let mut reader = Reader::open(dir, &KEY, name, size, from, to).await?;
        let mut read = Vec::new();
        while let Some(bytes) = reader.next().await? {
            read.extend_from_slice(&bytes);
        }
        Ok(read)
    }

    #[tokio::test]
    async fn any_part_of_a_file_is_read_and_nothing_altered_is() {
        let dir = tempfile::tempdir().unwrap();
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 5] {
            let data: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            let mut writer = Writer::new(dir.path(), &KEY).await.unwrap();
            for part in data.chunks(100_003) {
                writer.write(part).await.unwrap();
            }
            assert_eq!(writer.size(), size as u64);
            let name = writer.finish().await.unwrap();
            let long = size as u64;
            assert_eq!(all(dir.path(), &name, long, 0, long).await.unwrap(), data);
            for (from, to) in [
                (1, 2),
                (CHUNK - 1, CHUNK + 1),
                (CHUNK, size),
                (size / 2, size),
            ] {
                if from < to && to <= size {
                    let part = all(dir.path(), &name, long, from as u64, to as u64).await;
                    assert_eq!(part.unwrap(), data[from..to], "{size}: {from}..{to}");
                }
            }
            // One bit, anywhere.
            let file = path(dir.path(), &name);
            let good = std::fs::read(&file).unwrap();
            for at in [0, 5, HEADER, good.len() - 1] {
                let mut bad = good.clone();
                bad[at] ^= 1;
                std::fs::write(&file, bad).unwrap();
                assert!(all(dir.path(), &name, long, 0, long).await.is_err(), "{at}");
            }
            // Cut, even where a chunk ends.
            std::fs::write(&file, &good[..good.len() - 1]).unwrap();
            assert!(all(dir.path(), &name, long, 0, long).await.is_err());
            if size > 2 * CHUNK {
                std::fs::write(&file, &good[..HEADER + 2 * (CHUNK + TAG)]).unwrap();
                let short = 2 * CHUNK as u64;
                assert!(all(dir.path(), &name, short, 0, short).await.is_err());
            }
            // Under the name of another one.
            let other = "ff".repeat(16);
            let there = path(dir.path(), &other);
            std::fs::create_dir_all(there.parent().unwrap()).unwrap();
            std::fs::write(there, &good).unwrap();
            assert!(all(dir.path(), &other, long, 0, long).await.is_err());
        }
    }

    #[tokio::test]
    async fn a_file_not_finished_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = Writer::new(dir.path(), &KEY).await.unwrap();
        writer.write(&[1; 300_000]).await.unwrap();
        let path = writer.path.clone();
        assert!(path.exists());
        drop(writer);
        assert!(!path.exists());
    }
}
