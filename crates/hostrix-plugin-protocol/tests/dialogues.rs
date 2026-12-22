//! Dialogues between `hostrixd` and a plugin, as they were recorded when
//! each version of the protocol came out, played again: a plugin written
//! then must still be understood, and still be told what it was told.
//!
//! The files of `dialogues/v1` are never edited: a change that breaks one
//! breaks the plugins people have, and needs another protocol. Others may
//! be added.
//!
//! Each line is what one side said (`hostrixd`, `plugin`); the last is how
//! the run ended: `null`, or what the plugin did wrong.

#![allow(clippy::unwrap_used)]

use std::path::Path;

use async_trait::async_trait;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use hostrix_plugin_protocol::{Answer, Ask, Broker, Call, talk};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};

/// Answers what was recorded, in turn.
struct Recorded(std::vec::IntoIter<Value>);

#[async_trait]
impl Broker for Recorded {
    async fn https(&mut self, _: Ask) -> HostrixResult<Answer> {
        let answer = self.0.next().unwrap();
        let Some(error) = answer.get("error") else {
            return Ok(serde_json::from_value(answer).unwrap());
        };
        let message = error["message"].as_str().unwrap().to_owned();
        Err(match error["code"].as_str().unwrap() {
            "unavailable" => HostrixError::Unavailable(message),
            "timeout" => HostrixError::Timeout(message),
            code => panic!("no error {code} is told to a plugin in these dialogues"),
        })
    }
}

/// Whether `said` holds all that `recorded` does. A plugin ignores what it
/// does not know: more may be said, never less nor something else.
fn holds(said: &Value, recorded: &Value) -> bool {
    match (said, recorded) {
        (Value::Object(said), Value::Object(recorded)) => recorded
            .iter()
            .all(|(name, value)| said.get(name).is_some_and(|said| holds(said, value))),
        _ => said == recorded,
    }
}

/// The plugin of `lines`: reads, and checks, what it was told; says what it
/// said.
async fn plugin(lines: Vec<Value>, input: DuplexStream, mut output: DuplexStream) {
    let mut input = BufReader::new(input).lines();
    for line in lines {
        if let Some(recorded) = line.get("hostrixd") {
            let told = input.next_line().await.unwrap().unwrap();
            let told: Value = serde_json::from_str(&told).unwrap();
            assert!(holds(&told, recorded), "{told}\ninstead of\n{recorded}");
        } else if let Some(said) = line.get("plugin") {
            let said = format!("{said}\n");
            output.write_all(said.as_bytes()).await.unwrap();
        }
    }
}

async fn play(file: &Path) {
    let text = std::fs::read_to_string(file).unwrap();
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut told = lines
        .iter()
        .filter_map(|line| line.get("hostrixd").cloned())
        .collect::<Vec<_>>()
        .into_iter();
    let call: Call = serde_json::from_value(told.next().unwrap()).unwrap();
    let expected = lines.last().unwrap()["ended"].clone();
    let mut broker = Recorded(told);

    let (mut input, plugin_input) = tokio::io::duplex(1024);
    let (plugin_output, mut output) = tokio::io::duplex(1024);
    let plugin = tokio::spawn(plugin(lines, plugin_input, plugin_output));
    let ended = talk(&mut input, &mut output, &call, &mut broker).await;
    drop(input);
    plugin.await.unwrap();
    assert_eq!(broker.0.len(), 0, "an answer was not asked for");
    match ended {
        Ok(()) => assert_eq!(expected, Value::Null),
        Err(HostrixError::Unavailable(why)) => assert_eq!(expected, Value::String(why)),
        Err(other) => panic!("{other}"),
    }
}

#[tokio::test]
async fn the_dialogues_of_protocol_1_still_hold() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/dialogues/v1");
    let mut played = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let file = entry.unwrap().path();
        println!("{}", file.display());
        play(&file).await;
        played.push(file.file_stem().unwrap().to_str().unwrap().to_owned());
    }
    for name in ["again", "failed", "notify", "trial", "unknown"] {
        assert!(played.iter().any(|p| p == name), "{name} is gone");
    }
}
