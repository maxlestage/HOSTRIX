//! A plugin of HOSTRIX in Rust: it takes the alerts to a pager of one's own,
//! `POST https://$server/pages`.
//!
//! It reads one JSON object per line on its standard input, and answers the
//! same way on its standard output. It has no network, and does not need
//! one: it says what it would send, HOSTRIX sends it and gives the answer.
//! Nor does it know the token of the pager: its description says where the
//! token goes, HOSTRIX puts it there.
//!
//! Its description, `plugin.json`, beside the program in a folder of its own
//! (built with `--release`, without its symbols: 64 MiB at most):
//!
//! ```json
//! {
//!   "format": 1, "protocol": 1, "name": "pager", "version": "1.0.0",
//!   "kind": "channel", "summary": "Alerts on the pager of the house", "run": "pager",
//!   "permissions": {
//!     "alerts": true,
//!     "https": [{"host": "$server", "methods": ["POST"]}],
//!     "secrets": [{"name": "token", "host": "$server", "in": "header",
//!                  "header": "authorization", "prefix": "Bearer "}],
//!     "system": true
//!   },
//!   "settings": [{"name": "who", "about": "Whom to call", "required": true}]
//! }
//! ```
//!
//! `system`: it uses the C library of the server. A program linked
//! statically (`--target x86_64-unknown-linux-musl`) does without.

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines, Stdin};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let last = match page(&mut lines).await {
        Ok(()) => json!({ "op": "done" }),
        // Read by a person, in the history of the alerts.
        Err(why) => json!({ "op": "failed", "message": why }),
    };
    say(&last).await
}

/// Does what it is called for.
async fn page(lines: &mut Lines<BufReader<Stdin>>) -> Result<(), String> {
    let call = hear(lines).await?;
    match call["op"].as_str() {
        // When it is installed: that it runs is all there is to show.
        Some("trial") => return Ok(()),
        Some("notify") => {}
        // Of a HOSTRIX to come.
        _ => return Err(format!("I do not know `{}`", call["op"])),
    }
    let told = &call["notification"];
    let ask = json!({
        "op": "https",
        "method": "POST",
        "host": "$server",
        "path": "/pages",
        "headers": { "content-type": "application/json" },
        "body": json!({
            "to": call["settings"]["who"],
            "urgent": told["severity"] == "critical",
            "text": format!("{}: {}", text(&told["title"]), text(&told["message"])),
        }).to_string(),
    });
    // Once more when the pager does not answer: 5 requests are allowed.
    let mut why = String::new();
    for _ in 0..2 {
        say(&ask).await.map_err(|e| e.to_string())?;
        let answer = hear(lines).await?;
        match answer["status"].as_u64() {
            Some(200..=299) => return Ok(()),
            Some(status) => return Err(format!("the pager answered {status}")),
            None => why = text(&answer["error"]["message"]).to_owned(),
        }
    }
    Err(why)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// The next line HOSTRIX writes.
async fn hear(lines: &mut Lines<BufReader<Stdin>>) -> Result<Value, String> {
    let line = lines.next_line().await.map_err(|e| e.to_string())?;
    let line = line.ok_or("HOSTRIX said nothing more")?;
    serde_json::from_str(&line).map_err(|e| e.to_string())
}

/// Writes a line HOSTRIX reads. What is for a person goes to the standard
/// error, with `eprintln!`.
async fn say(message: &Value) -> std::io::Result<()> {
    let mut output = tokio::io::stdout();
    output.write_all(format!("{message}\n").as_bytes()).await?;
    output.flush().await
}
