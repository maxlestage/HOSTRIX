//! Typed identifiers: an [`AppId`] cannot be passed where a [`DeploymentId`] is expected.
//!
//! Each one is a UUID v7 (ordered by creation time), written with a prefix that
//! says what it names: `app_0193…`, `dep_0193…`.
//!
//! ```
//! use hostrix_core::id::AppId;
//!
//! let id = AppId::new();
//! assert!(id.to_string().starts_with("app_"));
//! assert_eq!(id.to_string().parse::<AppId>().unwrap(), id);
//! ```

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;

use crate::error::HostrixError;

macro_rules! ids {
    ($($(#[$doc:meta])* $name:ident => $prefix:literal,)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// The prefix written before the UUID.
            pub const PREFIX: &'static str = $prefix;

            /// A new identifier, ordered after the ones made before it.
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// The identifier of a given UUID.
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// The UUID inside.
            pub const fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}_{}", $prefix, self.0.simple())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(self, f)
            }
        }

        impl FromStr for $name {
            type Err = HostrixError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                let rest = s
                    .strip_prefix($prefix)
                    .and_then(|r| r.strip_prefix('_'))
                    .ok_or_else(|| {
                        HostrixError::invalid(format!(
                            "`{s}` is not a {} identifier (expected `{}_…`)",
                            stringify!($name),
                            $prefix
                        ))
                    })?;
                Uuid::parse_str(rest).map(Self).map_err(|e| {
                    HostrixError::invalid(format!("`{s}` is not a valid identifier: {e}"))
                })
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                s.parse().map_err(serde::de::Error::custom)
            }
        }
    )*};
}

ids! {
    /// An application.
    AppId => "app",
    /// An environment of an application (production, staging, a preview…).
    EnvironmentId => "env",
    /// A deployment.
    DeploymentId => "dep",
    /// A build.
    BuildId => "bld",
    /// A release: a build with its configuration, ready to run.
    ReleaseId => "rel",
    /// A running instance of a release.
    InstanceId => "ins",
    /// An execution: a call HOSTRIX makes to an application until it succeeds.
    ExecutionId => "exe",
    /// Something installed from the catalogue.
    InstallationId => "inl",
    /// A background task.
    TaskId => "tsk",
    /// An event of the event bus.
    EventId => "evt",
    /// A user.
    UserId => "usr",
    /// A domain name attached to an application.
    DomainId => "dom",
    /// A snapshot or a backup.
    SnapshotId => "snp",
    /// A secret.
    SecretId => "sec",
    /// An organisation: people and their projects.
    OrganizationId => "org",
    /// A project: applications that go together.
    ProjectId => "prj",
    /// A device someone signs in from.
    DeviceId => "dev",
    /// A signed-in session.
    SessionId => "ses",
    /// An API token.
    ApiTokenId => "tok",
}

impl ProjectId {
    /// What the secrets that a project gives to all its applications are kept
    /// under: an application that is none.
    pub const fn vault(&self) -> AppId {
        AppId::from_uuid(*self.as_uuid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_text_and_json() {
        let id = DeploymentId::new();
        let text = id.to_string();
        assert!(text.starts_with("dep_"));
        assert_eq!(text.len(), 4 + 32);
        assert_eq!(text.parse::<DeploymentId>().unwrap(), id);

        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{text}\""));
        assert_eq!(serde_json::from_str::<DeploymentId>(&json).unwrap(), id);
    }

    #[test]
    fn refuses_another_kind_of_identifier() {
        let app = AppId::new().to_string();
        let err = app.parse::<DeploymentId>().unwrap_err();
        assert_eq!(err.kind(), crate::error::ErrorKind::InvalidInput);
        assert!("dep_nothex".parse::<DeploymentId>().is_err());
        assert!(serde_json::from_str::<AppId>("\"usr_0\"").is_err());
    }

    #[test]
    fn newer_identifiers_sort_after() {
        let a = TaskId::new();
        let b = TaskId::new();
        assert!(a < b);
    }
}
