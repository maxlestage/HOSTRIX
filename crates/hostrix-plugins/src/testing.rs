//! A sandbox and a web simulated: for the tests of the plugins and of who
//! uses them. Nothing is started, nothing is sent.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, DuplexStream};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;

use crate::broker::{Web, WebAnswer, WebRequest};
use crate::sandbox::{Ended, Launch, Pipes, Running, Sandbox};

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// More starts than a test makes.
const OPEN: usize = 1_000_000;

/// What a simulated plugin does, one after the other, once it has read what
/// it is called for. After the last one, it ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    /// Writes this line on its standard output.
    Say(String),
    /// Reads a line: the answer to a request.
    Hear,
    /// Writes this on its standard error.
    Complain(String),
    /// Does nothing more, and does not end.
    Hang,
    /// Ends with this code.
    Exit(i32),
    /// Is stopped by the kernel, for want of memory.
    Starve,
}

impl Act {
    /// Says that it is done.
    pub fn done() -> Self {
        Act::Say(r#"{"op":"done"}"#.to_owned())
    }

    /// Asks for `POST {path}` at `host`, with `body`.
    pub fn post(host: &str, path: &str, body: &str) -> Self {
        Act::Say(
            serde_json::json!({
                "op": "https", "method": "POST", "host": host, "path": path, "body": body
            })
            .to_string(),
        )
    }
}

/// A sandbox whose plugins do what they are told. They say `done` until
/// told otherwise.
#[derive(Debug)]
pub struct Scripted {
    on_trial: Mutex<Vec<Act>>,
    on_notify: Mutex<Vec<Act>>,
    broken: Mutex<Option<String>>,
    heard: Arc<Mutex<Vec<String>>>,
    launched: Mutex<Vec<Launch>>,
    running: Arc<AtomicUsize>,
    /// Taken by each start: none left, it waits.
    gate: Semaphore,
    /// How many were asked to start.
    asked: watch::Sender<usize>,
}

impl Default for Scripted {
    fn default() -> Self {
        Scripted {
            on_trial: Mutex::new(vec![Act::done()]),
            on_notify: Mutex::new(vec![Act::done()]),
            broken: Mutex::default(),
            heard: Arc::default(),
            launched: Mutex::default(),
            running: Arc::default(),
            gate: Semaphore::new(OPEN),
            asked: watch::Sender::new(0),
        }
    }
}

impl Scripted {
    /// What a plugin does when it is tried.
    pub fn on_trial(&self, acts: impl IntoIterator<Item = Act>) {
        *locked(&self.on_trial) = acts.into_iter().collect();
    }

    /// What a plugin does with a notification.
    pub fn on_notify(&self, acts: impl IntoIterator<Item = Act>) {
        *locked(&self.on_notify) = acts.into_iter().collect();
    }

    /// From now on, it does not work, for this reason; or works again.
    pub fn breaks(&self, why: Option<&str>) {
        *locked(&self.broken) = why.map(str::to_owned);
    }

    /// Every line the plugins were given.
    pub fn heard(&self) -> Vec<String> {
        locked(&self.heard).clone()
    }

    /// Every plugin started.
    pub fn launched(&self) -> Vec<Launch> {
        locked(&self.launched).clone()
    }

    /// How many run now.
    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// From now on, a plugin asked to start waits for [`Scripted::open`].
    pub fn close(&self) {
        self.gate.forget_permits(self.gate.available_permits());
    }

    /// Those that wait start.
    pub fn open(&self) {
        self.gate.add_permits(OPEN);
    }

    /// Waits until `count` plugins, all counted, were asked to start.
    pub async fn asked(&self, count: usize) {
        let _ = self
            .asked
            .subscribe()
            .wait_for(|asked| *asked >= count)
            .await;
    }
}

#[async_trait]
impl Sandbox for Scripted {
    async fn ready(&self) -> HostrixResult<()> {
        match &*locked(&self.broken) {
            Some(why) => Err(HostrixError::Unavailable(why.clone())),
            None => Ok(()),
        }
    }

    async fn start(&self, launch: Launch) -> HostrixResult<Box<dyn Running>> {
        self.ready().await?;
        self.asked.send_modify(|asked| *asked += 1);
        self.gate
            .acquire()
            .await
            .map_err(|e| HostrixError::other(e.to_string()))?
            .forget();
        locked(&self.launched).push(launch);
        let (ours, theirs) = (
            tokio::io::duplex(1024 * 1024),
            tokio::io::duplex(1024 * 1024),
        );
        self.running.fetch_add(1, Ordering::SeqCst);
        let ended = Arc::<Mutex<Ended>>::default();
        let play = play(
            theirs.0,
            ours.1,
            locked(&self.on_trial).clone(),
            locked(&self.on_notify).clone(),
            Arc::clone(&self.heard),
            Arc::clone(&ended),
        );
        Ok(Box::new(Played {
            pipes: Some(Pipes {
                input: Box::new(ours.0),
                output: Box::new(theirs.1),
            }),
            playing: tokio::spawn(play),
            running: Arc::clone(&self.running),
            ended,
        }))
    }
}

/// Plays a plugin: reads what it is called for, then does what is said.
async fn play(
    mut output: DuplexStream,
    input: DuplexStream,
    on_trial: Vec<Act>,
    on_notify: Vec<Act>,
    heard: Arc<Mutex<Vec<String>>>,
    ended: Arc<Mutex<Ended>>,
) {
    let mut lines = BufReader::new(input).lines();
    let mut hear = async || {
        let line = lines.next_line().await.ok().flatten().unwrap_or_default();
        locked(&heard).push(line.clone());
        line
    };
    let called = hear().await;
    let acts = if called.contains(r#""op":"trial""#) {
        on_trial
    } else {
        on_notify
    };
    for act in acts {
        match act {
            Act::Say(line) => {
                let _ = output.write_all(format!("{line}\n").as_bytes()).await;
            }
            Act::Hear => {
                hear().await;
            }
            Act::Complain(text) => locked(&ended).said.push_str(&text),
            Act::Hang => std::future::pending().await,
            Act::Exit(code) => {
                locked(&ended).code = Some(code);
                return;
            }
            Act::Starve => {
                locked(&ended).out_of_memory = true;
                return;
            }
        }
    }
}

struct Played {
    pipes: Option<Pipes>,
    playing: JoinHandle<()>,
    running: Arc<AtomicUsize>,
    ended: Arc<Mutex<Ended>>,
}

#[async_trait]
impl Running for Played {
    fn pipes(&mut self) -> Option<Pipes> {
        self.pipes.take()
    }

    async fn end(self: Box<Self>, grace: Duration) -> Ended {
        let _ = tokio::time::timeout(grace, async {
            while !self.playing.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        locked(&self.ended).clone()
    }
}

impl Drop for Played {
    fn drop(&mut self) {
        self.playing.abort();
        self.running.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A web that keeps what is sent to it, and answers what it is told: `200`
/// and `{}` when it is told nothing.
#[derive(Debug)]
pub struct RecordedWeb {
    requests: watch::Sender<Vec<WebRequest>>,
    answers: Mutex<VecDeque<HostrixResult<WebAnswer>>>,
    silent: Mutex<bool>,
}

impl Default for RecordedWeb {
    fn default() -> Self {
        RecordedWeb {
            requests: watch::Sender::new(Vec::new()),
            answers: Mutex::default(),
            silent: Mutex::default(),
        }
    }
}

impl RecordedWeb {
    /// The next answer, after those already said.
    pub fn answers(&self, answer: HostrixResult<WebAnswer>) {
        locked(&self.answers).push_back(answer);
    }

    /// From now on, it does not answer.
    pub fn is_silent(&self) {
        *locked(&self.silent) = true;
    }

    /// What was sent.
    pub fn requests(&self) -> Vec<WebRequest> {
        self.requests.borrow().clone()
    }

    /// Waits until `count` requests, all counted, were sent.
    pub async fn asked(&self, count: usize) {
        let _ = self
            .requests
            .subscribe()
            .wait_for(|requests| requests.len() >= count)
            .await;
    }
}

#[async_trait]
impl Web for RecordedWeb {
    async fn send(&self, request: WebRequest) -> HostrixResult<WebAnswer> {
        self.requests.send_modify(|all| all.push(request));
        if *locked(&self.silent) {
            std::future::pending::<()>().await;
        }
        locked(&self.answers).pop_front().unwrap_or_else(|| {
            Ok(WebAnswer {
                status: 200,
                body: b"{}".to_vec(),
                ..WebAnswer::default()
            })
        })
    }
}
