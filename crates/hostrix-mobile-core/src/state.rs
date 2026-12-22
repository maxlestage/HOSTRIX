//! What the screens show: one value, the same on every client.
//!
//! It is written as JSON for a client that is not in Rust. No secret is ever
//! in it: a token stays in the safe of the device.

use std::time::Duration;

use chrono::{DateTime, Utc};
use hostrix_sdk::models::{
    App, AppDetail, Deployment, Incident, Info, LogLine, Me, Node, Release, Status,
};
use serde::{Deserialize, Serialize};

/// How often a server that answers is asked again.
const CALM: Duration = Duration::from_secs(60);
/// How often, while something is being deployed.
const BUSY: Duration = Duration::from_secs(5);
/// The longest wait before a server that does not answer is tried again.
const LONGEST: Duration = Duration::from_secs(300);

/// A server the device was signed in to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Server {
    /// The account and the address: what tells two servers apart.
    pub id: String,
    /// Its address.
    pub url: String,
    /// The name it is shown under.
    pub name: String,
    /// The account.
    pub email: String,
    /// The number of the token of this device on the server (not its value).
    pub token_id: String,
    /// When that token ends.
    pub expires_at: Option<DateTime<Utc>>,
    /// Whether it is reached without TLS, on purpose, on a private network.
    #[serde(default)]
    pub insecure: bool,
}

/// How far a sign-in is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum SignIn {
    /// None is under way.
    #[default]
    Idle,
    /// The server was asked.
    Sending,
    /// The account has two-factor authentication: the same again, with the
    /// code.
    NeedsCode,
    /// The server refused, or was not reached.
    Refused {
        /// Why.
        why: String,
    },
}

/// Whether the server shown answers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum Link {
    /// Not asked yet.
    #[default]
    Unknown,
    /// It answered the last time.
    Online,
    /// It did not. What is shown is what it last said.
    Offline {
        /// Since when.
        since: DateTime<Utc>,
        /// How many times it was tried.
        tries: u32,
        /// Why.
        why: String,
    },
}

/// Something the server was asked for, kept while it is asked again.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loaded<T> {
    /// The last answer.
    pub value: Option<T>,
    /// When it came.
    pub at: Option<DateTime<Utc>>,
    /// Why the last question was refused.
    pub error: Option<String>,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Loaded {
            value: None,
            at: None,
            error: None,
        }
    }
}

/// The application on the screen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Opened {
    /// Its id or its name, as it was opened.
    pub app: String,
    /// What it is.
    pub detail: Loaded<AppDetail>,
    /// Its last deployments, the newest first.
    pub deployments: Loaded<Vec<Deployment>>,
    /// Its last releases, the newest first.
    pub releases: Loaded<Vec<Release>>,
    /// The end of its logs, the oldest line first.
    pub logs: Loaded<Vec<LogLine>>,
}

/// Something to tell, once. Its kind is what a client translates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Notice {
    /// A deployment was asked for.
    DeployAsked {
        /// The application.
        app: String,
    },
    /// Its instances start again.
    RestartAsked {
        /// The application.
        app: String,
    },
    /// It goes back to a release.
    RollbackAsked {
        /// The application.
        app: String,
        /// The version it goes back to.
        version: u32,
    },
    /// The server refused what was asked.
    Refused {
        /// What it said, in English.
        why: String,
    },
    /// The token was revoked or has ended: sign in again.
    SignedOut {
        /// The server.
        server: String,
    },
    /// Signed out here, but the server was not told: the token of the device
    /// is to be revoked from another one.
    NotRevoked {
        /// The server.
        server: String,
    },
    /// The device did not keep or give what it was asked.
    Device {
        /// Why.
        why: String,
    },
}

/// Everything the screens show.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// The servers known, in the order they were added.
    pub servers: Vec<Server>,
    /// The one shown, by its id.
    pub current: Option<String>,
    /// The sign-in under way.
    pub sign_in: SignIn,
    /// Whether the server shown answers.
    pub link: Link,
    /// Whether it is being asked again now.
    pub refreshing: bool,
    /// Its version.
    pub info: Loaded<Info>,
    /// Who is signed in, and what they may do.
    pub me: Loaded<Me>,
    /// How everything is.
    pub status: Loaded<Status>,
    /// The applications.
    pub apps: Loaded<Vec<App>>,
    /// What is going wrong now.
    pub incidents: Loaded<Vec<Incident>>,
    /// The nodes of its cluster, for whoever may manage them.
    pub nodes: Loaded<Vec<Node>>,
    /// The application on the screen.
    pub open: Option<Opened>,
    /// Something to tell.
    pub notice: Option<Notice>,
}

impl State {
    /// The server shown.
    pub fn server(&self) -> Option<&Server> {
        let current = self.current.as_deref()?;
        self.servers.iter().find(|server| server.id == current)
    }

    /// Whether the person may do this (`deploy`, `manage_apps`…) on the
    /// whole installation: a button to show or not. The server decides in
    /// the end, and knows the roles given on one application alone.
    pub fn can(&self, permission: &str) -> bool {
        self.me
            .value
            .as_ref()
            .is_some_and(|me| me.permissions.iter().any(|p| p == permission))
    }

    /// Whether the person may do this on the application of that id, by
    /// what they may do everywhere or by a role given on a part of the
    /// installation: then the server is asked, and answers.
    pub fn may_try(&self, permission: &str) -> bool {
        self.can(permission)
            || self
                .me
                .value
                .as_ref()
                .is_some_and(|me| !me.access.is_empty())
    }

    /// How many things need attention: the number on the icon.
    pub fn troubles(&self) -> usize {
        self.status
            .value
            .as_ref()
            .map_or(0, |status| status.troubles().count())
    }

    /// Whether the application on the screen is being deployed.
    pub fn deploying(&self) -> bool {
        self.open
            .as_ref()
            .and_then(|open| open.deployments.value.as_ref())
            .is_some_and(|list| list.iter().any(|deployment| !deployment.is_over()))
    }

    /// In how long to ask the server again, while the client is on the
    /// screen: soon during a deployment, less and less often when it does
    /// not answer, to spare the battery. `None` without a server.
    pub fn refresh_in(&self) -> Option<Duration> {
        self.server()?;
        Some(match &self.link {
            Link::Offline { tries, .. } => {
                let doubled = BUSY.saturating_mul(1 << tries.saturating_sub(1).min(10));
                doubled.min(LONGEST)
            }
            _ if self.deploying() => BUSY,
            _ => CALM,
        })
    }

    /// Forgets what was read from a server: another one is shown.
    pub(crate) fn forget_answers(&mut self) {
        *self = State {
            servers: std::mem::take(&mut self.servers),
            current: self.current.take(),
            sign_in: std::mem::take(&mut self.sign_in),
            notice: self.notice.take(),
            ..State::default()
        };
    }
}
