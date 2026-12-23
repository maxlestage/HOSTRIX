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
    UnixStream::connect(socket).await.is_ok()
}

/// Asks `command` of the QEMU of `socket`, and gives what it returns.
pub(crate) async fn ask(socket: &Path, command: &str, arguments: Value) -> HostrixResult<Value> {
    let asked = async {
        let stream = UnixStream::connect(socket)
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
