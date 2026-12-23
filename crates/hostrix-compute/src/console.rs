//! What the machines say on their console, and what is typed there: for the
//! one SSH does not open.
//!
//! The console of a machine is a socket of QEMU, where one reads at a time:
//! hostrixd does, from its start on, and keeps the end of it for everyone.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use hostrix_contracts::prelude::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::OwnedWriteHalf;

/// How much of each is kept.
const KEPT: usize = 64 * 1024;
/// The longest sequence of a terminal waited for.
const SEQUENCE: usize = 256;

#[derive(Debug, Default)]
struct Said {
    kept: VecDeque<u8>,
    /// The number of its last byte.
    end: u64,
}

#[derive(Debug, Default)]
struct Console {
    said: Mutex<Said>,
    /// Where one types, and which connection it is; none: nobody reads it.
    to: tokio::sync::Mutex<(u64, Option<OwnedWriteHalf>)>,
}

/// The consoles of the machines of a host.
#[derive(Debug, Default)]
pub(crate) struct Consoles(Mutex<HashMap<InstanceId, Arc<Console>>>);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Consoles {
    fn of(&self, id: InstanceId) -> Arc<Console> {
        Arc::clone(lock(&self.0).entry(id).or_default())
    }

    /// Reads the console at `socket` from now on, unless it is read already;
    /// `new`: the machine has just started, what was read ended.
    pub(crate) async fn read(&self, id: InstanceId, socket: &Path, new: bool) {
        let console = self.of(id);
        let mut to = console.to.lock().await;
        if to.1.is_some() && !new {
            return;
        }
        let stream = match crate::qmp::connect(socket).await {
            Ok(stream) => stream,
            Err(error) => {
                tracing::debug!(machine = %id, %error, "its console is not read");
                return;
            }
        };
        let (mut from, write) = stream.into_split();
        to.0 += 1;
        to.1 = Some(write);
        let this = to.0;
        drop(to);
        tokio::spawn(async move {
            let mut buffer = vec![0; 4096];
            while let Ok(n @ 1..) = from.read(&mut buffer).await {
                let mut said = lock(&console.said);
                said.kept.extend(&buffer[..n]);
                let over = said.kept.len().saturating_sub(KEPT);
                said.kept.drain(..over);
                said.end += n as u64;
            }
            let mut to = console.to.lock().await;
            if to.0 == this {
                to.1 = None;
            }
        });
    }

    /// What was said after the byte `after`, and the number of the last one.
    pub(crate) fn said(&self, id: InstanceId, after: u64) -> (Vec<u8>, u64) {
        let console = self.of(id);
        let said = lock(&console.said);
        let since = match said.end.checked_sub(after) {
            Some(since) => usize::try_from(since).unwrap_or(usize::MAX),
            // It is another one: hostrixd started again.
            None => usize::MAX,
        };
        let skipped = said.kept.len().saturating_sub(since);
        (said.kept.iter().skip(skipped).copied().collect(), said.end)
    }

    pub(crate) async fn type_in(&self, id: InstanceId, text: &[u8]) -> HostrixResult<()> {
        let console = self.of(id);
        let mut to = console.to.lock().await;
        let Some(write) = &mut to.1 else {
            return Err(HostrixError::Conflict(
                "it does not run: nobody would read what is typed".into(),
            ));
        };
        write.write_all(text).await?;
        Ok(())
    }

    pub(crate) fn forget(&self, id: InstanceId) {
        lock(&self.0).remove(&id);
    }
}

/// What a console said, as text: what commands a terminal (colors, titles,
/// the place of the cursor) is taken out, for a machine to have no hand on
/// the terminal of who reads it. And how many bytes were read: the end may
/// be that of a letter, or of a command, still to come.
pub(crate) fn plain(said: &[u8]) -> (String, usize) {
    let mut text = Vec::with_capacity(said.len());
    let whole = said.len() - unfinished_letter(said);
    let mut at = 0;
    while at < whole {
        match said[at] {
            0x1b => match sequence(&said[at..whole]) {
                Some(length) => {
                    at += length;
                    continue;
                }
                None if whole - at < SEQUENCE => {
                    return (String::from_utf8_lossy(&text).into_owned(), at);
                }
                None => {}
            },
            byte @ (b'\n' | b'\t' | 0x20..=0x7e | 0x80..) => text.push(byte),
            _ => {}
        }
        at += 1;
    }
    let text = String::from_utf8_lossy(&text);
    // U+0080 to U+009F command some terminals too.
    let text = text
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control());
    (text.collect(), whole)
}

/// How many bytes at the end begin a letter that is not whole.
fn unfinished_letter(said: &[u8]) -> usize {
    for back in 1..=said.len().min(3) {
        let length = match said[said.len() - back] {
            0x80..=0xbf => continue,
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => 1,
        };
        return if length > back { back } else { 0 };
    }
    0
}

/// The length of the command that begins there; none: it is not whole.
fn sequence(said: &[u8]) -> Option<usize> {
    let ends = |from: usize, end: &dyn Fn(u8) -> bool| {
        let rest = said.get(from..)?;
        rest.iter().position(|b| end(*b)).map(|n| from + n + 1)
    };
    match said.get(1)? {
        b'[' => ends(2, &|b| (0x40..=0x7e).contains(&b)),
        // A title, or a text for the terminal: until BEL, or ESC \.
        b']' | b'P' | b'_' | b'^' | b'X' => {
            let bell = ends(2, &|b| b == 7);
            let rest = said.get(2..)?;
            let slash = rest.windows(2).position(|w| w == b"\x1b\\");
            [bell, slash.map(|n| n + 4)].into_iter().flatten().min()
        }
        0x20..=0x2f => ends(2, &|b| (0x30..=0x7e).contains(&b)),
        _ => Some(2),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_machine_has_no_hand_on_the_terminal_of_who_reads_it() {
        let read = |said: &str| plain(said.as_bytes());
        let whole = |said: &str, text: &str| assert_eq!(read(said), (text.into(), said.len()));
        whole("\x1b[1;32m OK \x1b[0m Démarré\r\n", " OK  Démarré\n");
        whole("\x1b]0;a title\x07login: ", "login: ");
        whole("\x1b]52;c;ZXZpbA==\x1b\\$ \x1b(B", "$ ");
        whole("a\u{9b}31mb\x08\x00", "a31mb");
        // What is not whole is left for the next time.
        assert_eq!(read("ok \x1b[1;3"), ("ok ".into(), 3));
        assert_eq!(plain(b"caf\xc3"), ("caf".into(), 3));
        assert_eq!(plain("☃".as_bytes()), ("☃".into(), 3));
        assert_eq!(plain(&"☃".as_bytes()[..2]), (String::new(), 0));
        // Not for ever.
        let endless = format!("\x1b]{}", "x".repeat(SEQUENCE));
        assert_eq!(read(&endless).1, endless.len());
    }

    #[tokio::test]
    async fn the_end_of_a_console_is_kept_and_typed_in() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("console.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let consoles = Consoles::default();
        let id = InstanceId::new();
        let nobody = consoles.type_in(id, b"x").await.unwrap_err();
        assert_eq!(nobody.kind(), ErrorKind::Conflict);
        consoles.read(id, &socket, true).await;
        consoles.read(id, &socket, false).await;
        let (mut machine, _) = listener.accept().await.unwrap();
        let long = vec![b'a'; KEPT];
        machine.write_all(&long).await.unwrap();
        machine.write_all(b"login: ").await.unwrap();
        let until = async |end: u64| {
            while consoles.said(id, 0).1 < end {
                tokio::task::yield_now().await;
            }
        };
        let end = KEPT as u64 + 7;
        until(end).await;
        assert_eq!(consoles.said(id, 0).0.len(), KEPT);
        assert_eq!(consoles.said(id, end - 7), (b"login: ".to_vec(), end));
        assert_eq!(consoles.said(id, end).0, b"");
        assert_eq!(consoles.said(id, end + 9).0.len(), KEPT);
        consoles.type_in(id, b"root\n").await.unwrap();
        let mut typed = [0; 5];
        machine.read_exact(&mut typed).await.unwrap();
        assert_eq!(&typed, b"root\n");
        // It ended, then started again: read anew, after what it said.
        drop(machine);
        consoles.read(id, &socket, true).await;
        let (mut machine, _) = listener.accept().await.unwrap();
        machine.write_all(b"again").await.unwrap();
        until(end + 5).await;
        consoles.type_in(id, b"x").await.unwrap();
        consoles.forget(id);
        assert_eq!(consoles.said(id, 0), (Vec::new(), 0));
    }
}
