//! One run of a plugin, as an exchange of lines.

use std::time::Duration;

use async_trait::async_trait;
use hostrix_core::prelude::{HostrixError, HostrixResult};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::messages::{answered, unanswered};
use crate::{
    Answer, Ask, Call, MAX_BODY, MAX_LINE, MAX_OUTPUT, MAX_REQUESTS, REQUEST_TIME, Said, clean,
};

/// Who makes the requests of a plugin, and says which it may make.
#[async_trait]
pub trait Broker: Send {
    /// Makes the request `ask`. A `Permission` error ends the run; any other
    /// is told to the plugin, in its own words: it must hold no secret.
    async fn https(&mut self, ask: Ask) -> HostrixResult<Answer>;
}

/// Gives `call` to a plugin through `input`, its standard input, and follows
/// what it says on `output`, its standard output, until it is done.
///
/// What the plugin did wrong is `Unavailable`, with a text that goes after
/// its name (`stopped before it said it was done`). How long the whole run
/// may take, and ending the program, are the caller's.
pub async fn talk(
    input: &mut (dyn AsyncWrite + Send + Unpin),
    output: &mut (dyn AsyncRead + Send + Unpin),
    call: &Call,
    broker: &mut dyn Broker,
) -> HostrixResult<()> {
    talk_within(REQUEST_TIME, input, output, call, broker).await
}

/// [`talk`], each request taking `wait` at most.
pub(crate) async fn talk_within(
    wait: Duration,
    input: &mut (dyn AsyncWrite + Send + Unpin),
    output: &mut (dyn AsyncRead + Send + Unpin),
    call: &Call,
    broker: &mut dyn Broker,
) -> HostrixResult<()> {
    let at_fault = |text: String| Err(HostrixError::Unavailable(text));
    tell(input, &call.line()?).await;
    let mut lines = Lines::new(output);
    let mut requests = 0;
    loop {
        let Some(line) = lines.next().await? else {
            return at_fault("stopped before it said it was done".into());
        };
        let ask = match Said::read(&line)? {
            Said::Done {} => return Ok(()),
            Said::Failed { message } => {
                return at_fault(format!("failed: {}", clean(&message, 500)));
            }
            Said::Https(ask) => ask,
        };
        requests += 1;
        if requests > MAX_REQUESTS {
            return at_fault(format!("asked for more than {MAX_REQUESTS} requests"));
        }
        let host = clean(&ask.host, 253);
        let answer = if ask.body.len() > MAX_BODY {
            Err(HostrixError::LimitExceeded(format!(
                "the body of a request is {MAX_BODY} bytes at most"
            )))
        } else {
            tokio::time::timeout(wait, broker.https(ask))
                .await
                .unwrap_or_else(|_| {
                    Err(HostrixError::Timeout(format!(
                        "{host} did not answer within {} s",
                        wait.as_secs()
                    )))
                })
        };
        let line = match answer {
            Ok(mut answer) => {
                if answer.body.len() > MAX_BODY {
                    let end = answer.body.floor_char_boundary(MAX_BODY);
                    answer.body.truncate(end);
                    answer.cut = true;
                }
                answered(&answer)?
            }
            Err(error) if matches!(error.root(), HostrixError::Permission(_)) => {
                return Err(error);
            }
            Err(error) => unanswered(&error)?,
        };
        tell(input, &line).await;
    }
}

/// Writes `line` to the plugin. One that reads nothing, or is gone, is no
/// error here: what it said, or that it said nothing, is what counts.
async fn tell(input: &mut (dyn AsyncWrite + Send + Unpin), line: &[u8]) {
    if input.write_all(line).await.is_ok() {
        let _ = input.flush().await;
    }
}

/// The lines of a plugin, bounded while they are read.
struct Lines<'a> {
    from: &'a mut (dyn AsyncRead + Send + Unpin),
    /// Read, and not given yet.
    held: Vec<u8>,
    /// All that was read.
    total: usize,
}

impl<'a> Lines<'a> {
    fn new(from: &'a mut (dyn AsyncRead + Send + Unpin)) -> Self {
        Lines {
            from,
            held: Vec::new(),
            total: 0,
        }
    }

    /// The next line, without its end; `None` when there is none left. The
    /// last one may have no end: `printf` writes none.
    async fn next(&mut self) -> HostrixResult<Option<Vec<u8>>> {
        let mut looked = 0;
        loop {
            let end = self.held[looked..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|at| looked + at);
            if end.unwrap_or(self.held.len()) > MAX_LINE {
                return Err(HostrixError::Unavailable(format!(
                    "wrote a line of more than {} MiB",
                    MAX_LINE / (1024 * 1024)
                )));
            }
            if let Some(end) = end {
                let rest = self.held.split_off(end + 1);
                let mut line = std::mem::replace(&mut self.held, rest);
                line.truncate(end);
                return Ok(Some(line));
            }
            looked = self.held.len();
            let mut piece = [0; 8 * 1024];
            let read = self.from.read(&mut piece).await?;
            if read == 0 {
                let last = std::mem::take(&mut self.held);
                return Ok((!last.is_empty()).then_some(last));
            }
            self.total += read;
            if self.total > MAX_OUTPUT {
                return Err(HostrixError::Unavailable(format!(
                    "wrote more than {} MiB",
                    MAX_OUTPUT / (1024 * 1024)
                )));
            }
            self.held.extend_from_slice(&piece[..read]);
        }
    }
}
