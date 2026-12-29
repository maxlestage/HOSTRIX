//! Let's Encrypt, over ACME (RFC 8555), with the HTTP-01 challenge.

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use hostrix_contracts::prelude::{HostrixError, HostrixResult};
use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Identifier, NewAccount,
    NewOrder, OrderStatus, RetryPolicy,
};

use crate::{Challenges, Issued, Issuer};

/// The directory of Let's Encrypt.
pub const LETS_ENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";
/// The directory of the staging Let's Encrypt (untrusted certificates,
/// generous limits).
pub const LETS_ENCRYPT_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";

/// The profile Let's Encrypt has for the certificates of addresses: they are
/// valid for six days.
const FOR_ADDRESSES: &str = "shortlived";

/// Issues certificates from an ACME authority.
#[derive(Debug, Clone)]
pub struct AcmeIssuer {
    directory: String,
    contact: Option<String>,
    account_file: PathBuf,
    timeout: Duration,
}

fn acme_error(error: instant_acme::Error) -> HostrixError {
    HostrixError::Unavailable(format!("the ACME authority: {error}"))
}

impl AcmeIssuer {
    /// An issuer for the authority at `directory`, its account kept in
    /// `account_file` (made at the first certificate), `contact` the
    /// e-mail address given to the authority.
    pub fn new(
        directory: impl Into<String>,
        contact: Option<String>,
        account_file: impl Into<PathBuf>,
    ) -> Self {
        AcmeIssuer {
            directory: directory.into(),
            contact,
            account_file: account_file.into(),
            timeout: Duration::from_secs(120),
        }
    }

    /// The same, waiting at most `timeout` for a certificate.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn account(&self) -> HostrixResult<Account> {
        let builder = Account::builder().map_err(acme_error)?;
        if let Ok(text) = std::fs::read_to_string(&self.account_file) {
            let credentials: AccountCredentials = serde_json::from_str(&text)
                .map_err(|e| HostrixError::Config(format!("the ACME account file: {e}")))?;
            return builder
                .from_credentials(credentials)
                .await
                .map_err(acme_error);
        }
        let contact: Vec<String> = self
            .contact
            .iter()
            .map(|email| format!("mailto:{email}"))
            .collect();
        let contact: Vec<&str> = contact.iter().map(String::as_str).collect();
        let (account, credentials) = builder
            .create(
                &NewAccount {
                    contact: &contact,
                    terms_of_service_agreed: true,
                    only_return_existing: false,
                },
                self.directory.clone(),
                None,
            )
            .await
            .map_err(acme_error)?;
        let text = serde_json::to_string_pretty(&credentials)
            .map_err(|e| HostrixError::other(e.to_string()))?;
        if let Some(parent) = self.account_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&self.account_file, text)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&self.account_file, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(account)
    }
}

#[async_trait]
impl Issuer for AcmeIssuer {
    async fn issue(&self, domain: &str, challenges: &Challenges) -> HostrixResult<Issued> {
        if domain.starts_with("*.") {
            return Err(HostrixError::invalid(
                "a wildcard certificate needs the DNS-01 challenge, not HTTP-01",
            ));
        }
        let account = self.account().await?;
        let address = domain.parse::<Ipv4Addr>().ok();
        let identifiers = [match address {
            Some(address) => Identifier::Ip(address.into()),
            None => Identifier::Dns(domain.to_owned()),
        }];
        let mut wanted = NewOrder::new(&identifiers);
        if address.is_some() {
            wanted = wanted.profile(FOR_ADDRESSES);
        }
        let mut order = account.new_order(&wanted).await.map_err(acme_error)?;
        let mut tokens = Vec::new();
        let mut authorizations = order.authorizations();
        while let Some(authorization) = authorizations.next().await {
            let mut authorization = authorization.map_err(acme_error)?;
            if authorization.status == AuthorizationStatus::Valid {
                continue;
            }
            let mut challenge = authorization
                .challenge(ChallengeType::Http01)
                .ok_or_else(|| HostrixError::Unavailable("no HTTP-01 challenge offered".into()))?;
            let authorization_text = challenge.key_authorization().as_str().to_owned();
            challenges.put(&challenge.token, &authorization_text);
            tokens.push(challenge.token.clone());
            challenge.set_ready().await.map_err(acme_error)?;
        }
        let retry = RetryPolicy::default().timeout(self.timeout);
        let outcome = async {
            let status = order.poll_ready(&retry).await.map_err(acme_error)?;
            if status != OrderStatus::Ready {
                return Err(HostrixError::Unavailable(format!(
                    "the authority did not validate {domain} ({status:?}): is it pointing to this server, port 80 open?"
                )));
            }
            let key_pem = order.finalize().await.map_err(acme_error)?;
            let chain_pem = order.poll_certificate(&retry).await.map_err(acme_error)?;
            Ok(Issued { chain_pem, key_pem })
        }
        .await;
        for token in tokens {
            challenges.remove(&token);
        }
        outcome
    }

    fn name(&self) -> &str {
        "letsencrypt"
    }
}
