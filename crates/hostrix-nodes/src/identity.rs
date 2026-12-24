//! What a node, or the server of a region, proves itself with: the
//! certificate of its enrollment, then the last one it was given over its
//! channel, with the authorities it trusts. What replaces it is kept on the
//! disk before it is used, and never when its parts do not go together: that
//! would leave this server out.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_agent_protocol::tls::{self, Identity};
use hostrix_contracts::prelude::*;
use serde::{Deserialize, Serialize};
use tokio_rustls::rustls::ClientConfig;

use crate::journal;

/// The last certificate given, and the enrollment it comes after.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Given {
    /// The certificate of the enrollment: with another enrollment, this one
    /// is no longer used.
    enrolled: String,
    cert_pem: String,
    key_pem: String,
    /// The authorities to trust; `None`: those of the enrollment.
    ca_pem: Option<String>,
}

/// What this server proves itself with, now.
pub struct Credentials {
    /// Where the next one is kept; `None`: only in memory.
    file: Option<PathBuf>,
    enrolled: Identity,
    ca_pem: String,
    given: Mutex<Option<Given>>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("name", &self.enrolled.name)
            .finish_non_exhaustive()
    }
}

impl Credentials {
    /// Those of an enrollment (`identity`, trusting `ca_pem`), or the last
    /// given since, kept in `dir`.
    pub fn open(dir: &Path, identity: Identity, ca_pem: &str) -> HostrixResult<Self> {
        let file = dir.join("identity.json");
        let given: Given = journal::read(&file)?;
        Ok(Self {
            given: Mutex::new((given.enrolled == identity.cert_pem).then_some(given)),
            file: Some(file),
            ..Self::fixed(identity, ca_pem)
        })
    }

    /// Those of an enrollment; the next ones are not kept.
    pub fn fixed(identity: Identity, ca_pem: &str) -> Self {
        Self {
            file: None,
            enrolled: identity,
            ca_pem: ca_pem.to_owned(),
            given: Mutex::new(None),
        }
    }

    fn now(&self) -> (String, Identity) {
        let given = self.given.lock().unwrap_or_else(PoisonError::into_inner);
        let mut identity = self.enrolled.clone();
        let mut ca_pem = self.ca_pem.clone();
        if let Some(given) = given.as_ref() {
            identity.cert_pem.clone_from(&given.cert_pem);
            identity.key_pem.clone_from(&given.key_pem);
            if let Some(given) = &given.ca_pem {
                ca_pem.clone_from(given);
            }
        }
        (ca_pem, identity)
    }

    /// For the channel.
    pub fn client(&self) -> HostrixResult<Arc<ClientConfig>> {
        let (ca_pem, identity) = self.now();
        tls::client_config(&ca_pem, &identity)
    }

    /// For the streams.
    pub fn stream(&self) -> HostrixResult<Arc<ClientConfig>> {
        let (ca_pem, identity) = self.now();
        tls::stream_config(&ca_pem, &identity)
    }

    /// Takes the next certificate, and the authorities to trust from now on
    /// (`None`: the same as before).
    pub fn take(
        &self,
        ca_pem: Option<String>,
        cert_pem: String,
        key_pem: String,
    ) -> HostrixResult<()> {
        let next = Given {
            enrolled: self.enrolled.cert_pem.clone(),
            ca_pem: Some(ca_pem.unwrap_or_else(|| self.now().0)),
            cert_pem,
            key_pem,
        };
        let identity = Identity {
            cert_pem: next.cert_pem.clone(),
            key_pem: next.key_pem.clone(),
            ..self.enrolled.clone()
        };
        tls::client_config(next.ca_pem.as_deref().unwrap_or_default(), &identity)?;
        if let Some(file) = &self.file {
            journal::write(file, &next)?;
        }
        *self.given.lock().unwrap_or_else(PoisonError::into_inner) = Some(next);
        tracing::info!("the certificate of this server was renewed by the Control Plane");
        Ok(())
    }
}
