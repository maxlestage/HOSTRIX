//! What the dashboard reads from the API.

use std::collections::BTreeMap;

use serde::Deserialize;

/// What `/v1/info` says of the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Info {
    /// `HOSTRIX`.
    pub name: String,
    /// The version of HOSTRIX.
    pub version: String,
    /// Seconds since `hostrixd` started.
    pub uptime_secs: i64,
}

/// Who is signed in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct User {
    /// The account.
    pub id: String,
    /// The e-mail address.
    pub email: String,
    /// The name.
    pub name: String,
    /// The role (`owner`, `admin`, `developer`, `viewer`).
    pub role: String,
}

/// The answer to a sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SignedIn {
    /// The session's token.
    pub token: String,
    /// Who.
    pub user: User,
}

/// A check of the server's report.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Check {
    /// What.
    pub subject: String,
    /// `ok`, `warning`, `critical`.
    pub level: String,
    /// What is seen.
    pub message: String,
}

/// The state of the server (`/v1/status`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Status {
    /// The worst level.
    pub level: String,
    /// The checks, the worst first.
    pub checks: Vec<Check>,
}

/// An application, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct App {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its repository.
    pub repository: Option<String>,
    /// Its branch.
    pub branch: String,
    /// `native` or `container`, when chosen.
    pub mode: Option<String>,
}

/// A domain of an application.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Domain {
    /// The name.
    pub hostname: String,
    /// Whether it points here.
    pub verified: bool,
    /// The state of its certificate.
    pub tls: String,
}

/// An application with its domains.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AppDetail {
    /// The application.
    #[serde(flatten)]
    pub app: App,
    /// Its domains.
    pub domains: Vec<Domain>,
}

/// A deployment, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Deployment {
    /// Its id.
    pub id: String,
    /// The commit.
    pub commit: String,
    /// What started it.
    pub trigger: String,
    /// `queued`, `running`, `succeeded`, `failed`, `cancelled`.
    pub status: String,
    /// The step reached.
    pub step: i32,
    /// Why it failed.
    pub error: Option<String>,
    /// When it was asked.
    pub created_at: String,
}

/// A deployment followed live, from its events.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LiveDeployment {
    /// Its application (id).
    pub app: Option<String>,
    /// The commit.
    pub commit: String,
    /// Its steps: number, then name and state.
    pub steps: BTreeMap<u8, (String, String)>,
    /// `Some(true)` once live, `Some(false)` once failed.
    pub done: Option<bool>,
    /// Why it failed.
    pub error: Option<String>,
}

impl LiveDeployment {
    /// The step running or last reached, of 19.
    pub fn reached(&self) -> u8 {
        self.steps.keys().next_back().copied().unwrap_or(0)
    }

    /// The name of that step.
    pub fn current(&self) -> &str {
        self.steps
            .values()
            .next_back()
            .map_or("waiting for its turn", |(name, _)| name.as_str())
    }
}

/// An event of the live stream, the parts the dashboard uses.
#[derive(Debug, Clone, Deserialize)]
pub struct LiveEvent {
    /// Its type (`deployment_step`…).
    #[serde(rename = "type")]
    pub kind: String,
    /// The application.
    #[serde(default)]
    pub app: Option<String>,
    /// The deployment.
    #[serde(default)]
    pub deployment: Option<String>,
    /// The commit (`deployment_queued`).
    #[serde(default)]
    pub commit: Option<String>,
    /// The step (`deployment_step`).
    #[serde(default)]
    pub step: Option<u8>,
    /// Its name.
    #[serde(default)]
    pub name: Option<String>,
    /// Its state.
    #[serde(default)]
    pub status: Option<String>,
    /// Why it failed (`deployment_failed`).
    #[serde(default)]
    pub error: Option<String>,
}

/// The deployments followed live, by id.
pub type LiveDeployments = BTreeMap<String, LiveDeployment>;

/// Takes `event` into `live`; whether it concerned a deployment.
pub fn follow(live: &mut LiveDeployments, event: &LiveEvent) -> bool {
    let Some(id) = &event.deployment else {
        return false;
    };
    let entry = live.entry(id.clone()).or_default();
    if entry.app.is_none() {
        entry.app.clone_from(&event.app);
    }
    match event.kind.as_str() {
        "deployment_queued" => {
            entry.commit = event.commit.clone().unwrap_or_default();
        }
        "deployment_step" => {
            if let (Some(step), Some(name), Some(status)) = (event.step, &event.name, &event.status)
            {
                entry.steps.insert(step, (name.clone(), status.clone()));
            }
        }
        "deployment_succeeded" => entry.done = Some(true),
        "deployment_failed" => {
            entry.done = Some(false);
            entry.error.clone_from(&event.error);
        }
        _ => return false,
    }
    true
}

/// The answer of `/v1/me`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Me {
    /// Who is signed in.
    pub user: User,
}

/// The answer of `POST /v1/events/ticket`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Ticket {
    /// Works once, within 30 seconds.
    pub ticket: String,
}
