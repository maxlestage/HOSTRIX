//! Minimal configuration primitives shared across Hostrix.

use serde::{Deserialize, Serialize};

/// Generic, serializable configuration envelope. Domain crates wrap their own
/// settings inside this or derive from it.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    /// Optional human-readable name for the configuration source.
    #[serde(default)]
    pub name: Option<String>,
}

impl Config {
    /// Build a named configuration envelope.
    pub fn named(name: impl Into<String>) -> Self {
        Config {
            name: Some(name.into()),
        }
    }
}
