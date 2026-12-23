//! The words of QEMU: JSON, a line each way, on a socket of the machine.

use std::path::Path;
use std::time::Duration;

use hostrix_contracts::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;

const WITHIN: Duration = Duration::from_secs(10);

/// Whether QEMU runs there: something listens on its socket.
pub(crate) async fn listens(socket: &Path) -> bool {
    match UnixStream::connect(socket).await {
        Ok(_) => true,
        // Others wait for it already: it is there, and busy.
        Err(error) => error.kind() == std::io::ErrorKind::WouldBlock,
    }
}

/// Connects to a socket of QEMU, in turn when it is busy.
pub(crate) async fn connect(socket: &Path) -> std::io::Result<UnixStream> {
    let end = tokio::time::Instant::now() + WITHIN;
    loop {
        match UnixStream::connect(socket).await {
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    && tokio::time::Instant::now() < end =>
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            done => return done,
        }
    }
}

/// Asks `command` of the QEMU of `socket`, and gives what it returns.
pub(crate) async fn ask(socket: &Path, command: &str, arguments: Value) -> HostrixResult<Value> {
    let asked = async {
        let stream = connect(socket)
            .await
            .map_err(|e| HostrixError::Unavailable(format!("QEMU does not run: {e}")))?;
        let mut stream = BufReader::new(stream);
        // It greets first.
        answer(&mut stream).await?;
        say(&mut stream, "qmp_capabilities", json!({})).await?;
        say(&mut stream, command, arguments).await
    };
    tokio::time::timeout(WITHIN, asked)
        .await
        .map_err(|_| HostrixError::Timeout(format!("QEMU did not answer {command}")))?
}

async fn say(
    stream: &mut BufReader<UnixStream>,
    command: &str,
    arguments: Value,
) -> HostrixResult<Value> {
    let mut line = json!({ "execute": command, "arguments": arguments }).to_string();
    line.push('\n');
    stream.write_all(line.as_bytes()).await?;
    answer(stream).await
}

/// The next message that is not about something that happened.
async fn answer(stream: &mut BufReader<UnixStream>) -> HostrixResult<Value> {
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 {
            return Err(HostrixError::Unavailable("QEMU ended".into()));
        }
        let mut message: Value = serde_json::from_str(&line)
            .map_err(|e| HostrixError::other(format!("QEMU said {line:?}: {e}")))?;
        if let Some(error) = message.pointer("/error/desc").and_then(Value::as_str) {
            return Err(HostrixError::other(format!("QEMU: {error}")));
        }
        if message.get("event").is_none() {
            let returned = message.get_mut("return").map(Value::take);
            return Ok(returned.unwrap_or(message));
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[tokio::test]
    async fn a_qemu_too_busy_to_answer_is_not_said_to_be_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qmp.sock");
        assert!(!listens(&path).await);
        let socket = tokio::net::UnixSocket::new_stream().unwrap();
        socket.bind(&path).unwrap();
        let listener = socket.listen(1).unwrap();
        let mut waiting = Vec::new();
        while let Ok(stream) = UnixStream::connect(&path).await {
            waiting.push(stream);
        }
        assert!(listens(&path).await);
        // Its turn comes.
        let connecting = tokio::spawn(async move { connect(&path).await });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!connecting.is_finished());
        listener.accept().await.unwrap();
        connecting.await.unwrap().unwrap();
        drop(listener);
        assert!(!listens(&dir.path().join("qmp.sock")).await);
    }
}
