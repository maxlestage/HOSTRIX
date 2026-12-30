//! `hostrix call`, `hostrix executions` and `hostrix triggers`: what HOSTRIX
//! calls of an application without a visitor.

use std::io::Read as _;

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{Execution, ExecutionQuery, StartExecution, Triggers, WholeExecution};

use crate::{Done, Failure, Out, day_time, or_dash, table};

/// Has HOSTRIX call an application, without waiting for what it answers.
#[derive(Debug, Args)]
#[command(group(clap::ArgGroup::new("what").required(true)))]
pub struct Call {
    /// The application.
    app: String,
    /// The path called, as /emails.
    #[arg(group = "what")]
    path: Option<String>,
    /// Puts a message in this queue instead.
    #[arg(long, group = "what")]
    queue: Option<String>,
    /// Starts this workflow instead.
    #[arg(long, group = "what")]
    workflow: Option<String>,
    /// Says that this event happened, as order.paid: the applications of
    /// the project that ask for it are called.
    #[arg(long, group = "what")]
    event: Option<String>,
    /// What is sent: JSON, or a text; `-` reads it from the input.
    #[arg(long, value_name = "JSON", default_value = "")]
    data: String,
    /// How long it waits first, in seconds.
    #[arg(long, value_name = "SECONDS")]
    delay: Option<u32>,
    /// Asked twice with the same key, it is made once.
    #[arg(long)]
    key: Option<String>,
}

/// Runs a command once, and waits for its end.
#[derive(Debug, Args)]
pub struct Run {
    /// The application.
    app: String,
    /// The time it has, in seconds (900; an hour at most).
    #[arg(long, value_name = "SECONDS")]
    timeout: Option<u32>,
    /// Does not wait for its end.
    #[arg(long)]
    detach: bool,
    /// The command: one text as a shell takes it, or its words.
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<String>,
}

/// The calls HOSTRIX made to an application, or will.
#[derive(Debug, Args)]
pub struct Executions {
    /// The application.
    app: String,
    /// Those in this state: waiting, running, succeeded, failed, cancelled.
    #[arg(long)]
    state: Option<String>,
    /// Those started by this: asked, queue, event, schedule, workflow.
    #[arg(long)]
    source: Option<String>,
    /// Those of this queue, event, schedule or workflow.
    #[arg(long)]
    name: Option<String>,
    /// How many.
    #[arg(long, default_value_t = 20)]
    limit: u32,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// One, with what was sent and answered.
    Show {
        /// Its id.
        id: String,
    },
    /// Tries again one that failed or was cancelled.
    Retry {
        /// Its id.
        id: String,
    },
    /// Stops one that waits or runs.
    Cancel {
        /// Its id.
        id: String,
    },
}

/// `hostrix call`.
pub async fn call(hostrix: &Client, out: &Out, asked: Call) -> Done {
    let data = match asked.data.as_str() {
        "-" => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| Failure::usage(format!("the input is not a text: {e}")))?;
            text
        }
        data => data.to_owned(),
    };
    let payload = match data.trim() {
        "" => None,
        text => Some(serde_json::from_str(text)),
    };
    let (payload, content_type) = match payload {
        None => (None, None),
        Some(Ok(json)) => (Some(json), None),
        Some(Err(_)) => (Some(data.into()), Some("text/plain".to_owned())),
    };
    let start = StartExecution {
        path: asked.path,
        queue: asked.queue,
        workflow: asked.workflow,
        event: asked.event,
        payload,
        content_type,
        delay_secs: asked.delay,
        key: asked.key,
        ..StartExecution::default()
    };
    let started = hostrix.start_execution(&asked.app, &start).await?;
    out.show(&started, |started| match started.as_slice() {
        [] => format!("{} has nothing for this event\n", asked.app),
        all => all
            .iter()
            .map(|one| format!("{} {}\n", one.id, one.state))
            .collect(),
    })
}

/// The words of a command as a shell gives them back; one alone is a whole
/// command already.
fn line_of(words: &[String]) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c);
    match words {
        [whole] => whole.clone(),
        words => words
            .iter()
            .map(|word| match word.as_str() {
                word if !word.is_empty() && word.chars().all(plain) => word.to_owned(),
                word => format!("'{}'", word.replace('\'', r"'\''")),
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

/// `hostrix run`.
pub async fn run_once(hostrix: &Client, out: &Out, asked: Run) -> Done {
    let start = StartExecution {
        command: Some(line_of(&asked.command)),
        timeout_secs: asked.timeout,
        ..StartExecution::default()
    };
    let started = hostrix.start_execution(&asked.app, &start).await?;
    let Some(one) = started.first().filter(|_| !asked.detach) else {
        return out.show(&started, |all| {
            let line = |one: &Execution| format!("{} {}\n", one.id, one.state);
            all.iter().map(line).collect()
        });
    };
    let over = loop {
        let now = hostrix.execution(&asked.app, &one.id).await?;
        if !matches!(now.execution.state.as_str(), "waiting" | "running") {
            break now;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    };
    out.show(&over, |over| match over.answer.as_deref() {
        None | Some("") => String::new(),
        Some(said) => format!("{said}\n"),
    })?;
    match over.execution.state.as_str() {
        "succeeded" => Ok(()),
        state => Err(Failure::from_run(
            over.execution.error.unwrap_or_else(|| state.to_owned()),
        )),
    }
}

/// `hostrix executions`.
pub async fn run(hostrix: &Client, out: &Out, asked: Executions) -> Done {
    let app = &asked.app;
    let (id, order) = match asked.action {
        None => {
            let which = ExecutionQuery {
                state: asked.state,
                source: asked.source,
                name: asked.name,
                before: None,
                limit: Some(asked.limit),
            };
            return out.show(&hostrix.executions(app, &which).await?, |all| list(all));
        }
        Some(Action::Show { id }) => {
            return out.show(&hostrix.execution(app, &id).await?, whole);
        }
        Some(Action::Retry { id }) => (id, "retry"),
        Some(Action::Cancel { id }) => (id, "cancel"),
    };
    out.show(&hostrix.change_execution(app, &id, order).await?, |one| {
        format!("{} {}\n", one.id, one.state)
    })
}

/// `hostrix triggers`.
pub async fn triggers(hostrix: &Client, out: &Out, app: &str) -> Done {
    out.show(&hostrix.triggers(app).await?, |all| starts(app, all))
}

fn list(all: &[Execution]) -> String {
    if all.is_empty() {
        return "No execution.\n".into();
    }
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|one| {
            vec![
                one.id.clone(),
                day_time(one.created_at),
                format!("{} {}", one.source, one.name),
                one.state.clone(),
                format!("{}/{}", one.attempts, one.max_attempts),
                or_dash(one.error.as_deref()),
            ]
        })
        .collect();
    table(&["ID", "ASKED", "WHAT", "STATE", "TRIED", "NOTE"], &rows)
}

fn whole(one: &WholeExecution) -> String {
    let mut text = list(std::slice::from_ref(&one.execution));
    text.push_str(&format!(
        "\nSent ({}):\n{}\n",
        one.content_type, one.payload
    ));
    if let Some(answer) = &one.answer {
        text.push_str(&format!("\nAnswered:\n{answer}\n"));
    }
    if !one.steps.is_empty() {
        let rows: Vec<Vec<String>> = one
            .steps
            .iter()
            .map(|step| {
                let step = &step.execution;
                vec![
                    or_dash(step.step.as_deref()),
                    step.id.clone(),
                    step.state.clone(),
                    format!("{}/{}", step.attempts, step.max_attempts),
                    or_dash(step.error.as_deref()),
                ]
            })
            .collect();
        text.push('\n');
        text.push_str(&table(&["STEP", "ID", "STATE", "TRIED", "NOTE"], &rows));
    }
    text
}

fn starts(app: &str, all: &Triggers) -> String {
    let mut rows = Vec::new();
    for (name, queue) in &all.queues {
        let waits = format!("{} waiting, {} running", queue.waiting, queue.running);
        rows.push(vec![
            "queue".into(),
            name.clone(),
            queue.path.clone(),
            waits,
        ]);
    }
    for trigger in &all.triggers {
        let (kind, name) = match (&trigger.event, &trigger.schedule) {
            (Some(event), _) => ("event", event),
            (_, Some(schedule)) => ("schedule", schedule),
            _ => continue,
        };
        rows.push(vec![
            kind.into(),
            name.clone(),
            trigger.command.as_ref().unwrap_or(&trigger.path).clone(),
            "-".into(),
        ]);
    }
    for (name, workflow) in &all.workflows {
        let steps: Vec<&str> = workflow.steps.iter().map(|s| s.name.as_str()).collect();
        rows.push(vec![
            "workflow".into(),
            name.clone(),
            "-".into(),
            steps.join(", "),
        ]);
    }
    if rows.is_empty() {
        return format!(
            "Nothing calls {app} by itself: see [queues], [[triggers]] and [workflows] of hostrix.toml.\n"
        );
    }
    table(&["KIND", "NAME", "PATH", "NOTE"], &rows)
}
