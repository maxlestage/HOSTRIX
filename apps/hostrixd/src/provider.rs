//! The provider people sign in with, chosen from the dashboard: tried first,
//! then used at once. What `[oidc]` says goes before.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use hostrix_api::provider::{NewProvider, Provided, Provider, Providers};
use hostrix_config::{HostrixConfig, OidcSettings};
use hostrix_core::clock::SharedClock;
use hostrix_core::prelude::*;
use hostrix_oidc::{Current, Settings, SignOn};

/// Keeps it in the data of the server.
pub struct Kept {
    config: HostrixConfig,
    clock: SharedClock,
    current: Current,
    chosen: Mutex<Option<OidcSettings>>,
}

/// The sign-in with `oidc`, for the HOSTRIX of `config`.
fn made(
    config: &HostrixConfig,
    oidc: &OidcSettings,
    clock: &SharedClock,
) -> HostrixResult<Option<SignOn>> {
    let (Some(issuer), Some(back)) = (&oidc.issuer, callback(config)) else {
        return Ok(None);
    };
    let settings = Settings {
        issuer: issuer.clone(),
        name: oidc.name.trim().to_owned(),
        client_id: oidc.client_id.trim().to_owned(),
        client_secret: oidc.client_secret.clone(),
        redirect_uri: back,
        trust_email: oidc.trust_unverified_email,
    };
    SignOn::new(settings, Arc::clone(clock)).map(Some)
}

/// Where a provider sends people back.
fn callback(config: &HostrixConfig) -> Option<String> {
    let public = config.api.public_url.as_ref()?;
    Some(format!("{}/", public.trim_end_matches('/')))
}

impl Kept {
    /// The one of `config`, or else the one chosen, used through `current`.
    pub fn read(
        config: HostrixConfig,
        clock: SharedClock,
        current: Current,
    ) -> HostrixResult<Self> {
        let chosen = match config.oidc.issuer {
            Some(_) => None,
            None => OidcSettings::chosen(&config.paths.data_dir)?,
        };
        let used = chosen.as_ref().unwrap_or(&config.oidc);
        // What was chosen never keeps HOSTRIX from starting: the passwords
        // are there.
        let used = match made(&config, used, &clock) {
            Err(error) if chosen.is_some() => {
                tracing::warn!(%error, "nobody signs in with the provider chosen");
                None
            }
            made => made?,
        };
        current.set(used);
        Ok(Self {
            config,
            clock,
            current,
            chosen: Mutex::new(chosen),
        })
    }

    fn chosen(&self) -> std::sync::MutexGuard<'_, Option<OidcSettings>> {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn why_not(&self) -> Option<String> {
        if self.config.oidc.issuer.is_some() {
            return Some("decided in the configuration of this server, in [oidc]".to_owned());
        }
        let public = self.config.api.public_url.as_deref();
        let secure = public.is_some_and(|url| url.starts_with("https://"));
        (!secure).then(|| {
            "HOSTRIX needs its own https:// address first: a provider sends people back there"
                .to_owned()
        })
    }
}

#[async_trait]
impl Providers for Kept {
    fn provided(&self) -> Provided {
        let chosen = self.chosen();
        let used = chosen.as_ref().unwrap_or(&self.config.oidc);
        Provided {
            provider: used.issuer.as_ref().map(|issuer| Provider {
                name: used.name.clone(),
                issuer: issuer.clone(),
                client_id: used.client_id.clone(),
                secret: used.client_secret.is_some(),
                trust_unverified_email: used.trust_unverified_email,
            }),
            callback: callback(&self.config),
            why_not: self.why_not(),
        }
    }

    async fn choose(&self, new: NewProvider) -> HostrixResult<Provided> {
        if let Some(why) = self.why_not() {
            return Err(HostrixError::Conflict(why));
        }
        let full = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let typed = new.client_secret.and_then(|s| full(s.expose()));
        let before = self.chosen().clone();
        let mut one = OidcSettings {
            issuer: full(&new.issuer),
            name: new.name.trim().to_owned(),
            client_id: new.client_id.trim().to_owned(),
            client_secret: typed.map(Secret::new),
            trust_unverified_email: new.trust_unverified_email,
        };
        let Some(issuer) = &one.issuer else {
            return Err(HostrixError::invalid(
                "the address of the provider is missing",
            ));
        };
        let here = ["http://127.0.0.1:", "http://localhost:"];
        if !issuer.starts_with("https://") && !here.iter().any(|url| issuer.starts_with(url)) {
            return Err(HostrixError::invalid(format!(
                "the address of the provider starts with https:// (it is `{issuer}`)"
            )));
        }
        if one.client_id.is_empty() || !(1..=40).contains(&one.name.chars().count()) {
            return Err(HostrixError::invalid(
                "its name (1 to 40 characters) and the identifier it gave are needed",
            ));
        }
        if one.client_secret.is_none() {
            // Never sent to another one.
            one.client_secret = before
                .filter(|old| old.issuer == one.issuer && old.client_id == one.client_id)
                .and_then(|old| old.client_secret);
        }
        let mut whole = self.config.clone();
        whole.oidc = one.clone();
        whole
            .validate()
            .map_err(|error| HostrixError::InvalidInput(error.to_string()))?;
        let made = made(&self.config, &one, &self.clock)?;
        if let Some(sign_on) = &made {
            sign_on.reach().await.map_err(|error| {
                HostrixError::InvalidInput(format!("it does not answer as it should: {error}"))
            })?;
        }
        {
            let mut chosen = self.chosen();
            OidcSettings::choose(&self.config.paths.data_dir, Some(&one))?;
            self.current.set(made);
            *chosen = Some(one);
        }
        Ok(self.provided())
    }

    fn forget(&self) -> HostrixResult<Provided> {
        if let Some(why) = self.why_not().filter(|_| self.config.oidc.issuer.is_some()) {
            return Err(HostrixError::Conflict(why));
        }
        {
            let mut chosen = self.chosen();
            OidcSettings::choose(&self.config.paths.data_dir, None)?;
            self.current.set(None);
            *chosen = None;
        }
        Ok(self.provided())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hostrix_core::clock::SystemClock;
    use hostrix_oidc::testing;

    use super::*;

    fn kept(dir: &std::path::Path, text: &str) -> (Kept, Current) {
        let mut config = HostrixConfig::from_toml_str(text).unwrap();
        config.paths.data_dir = dir.to_owned();
        let current = Current::default();
        let kept = Kept::read(config, Arc::new(SystemClock), current.clone()).unwrap();
        (kept, current)
    }

    fn new(issuer: &str, secret: Option<&str>) -> NewProvider {
        NewProvider {
            issuer: issuer.into(),
            name: "Acme".into(),
            client_id: "hostrix".into(),
            client_secret: secret.map(|s| Secret::new(s.to_owned())),
            trust_unverified_email: false,
        }
    }

    #[tokio::test]
    async fn a_provider_is_used_at_once_when_it_answers_and_after_a_start() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("secrets")).unwrap();
        let provider = testing::Provider::start().await;
        let issuer = provider.issuer.as_str();

        // Nowhere to send people back to.
        let (nameless, _) = kept(dir.path(), "");
        assert!(nameless.provided().why_not.unwrap().contains("https://"));
        assert!(nameless.choose(new(issuer, None)).await.is_err());

        let at = "[api]\npublic_url = \"https://hostrix.example.com\"\n";
        let (one, current) = kept(dir.path(), at);
        let shown = one.provided();
        assert_eq!(
            shown.callback.as_deref(),
            Some("https://hostrix.example.com/")
        );
        assert_eq!((shown.provider, shown.why_not), (None, None));
        for (asked, said) in [
            (new("", None), "missing"),
            (new("http://sso.example.com", None), "https://"),
            (new("https://nobody.invalid", None), "does not answer"),
        ] {
            let error = one.choose(asked).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
            assert!(error.to_string().contains(said), "{error}");
        }
        assert!(current.get().is_none());

        let shown = one.choose(new(issuer, Some(" s3cr3t "))).await.unwrap();
        assert!(shown.provider.unwrap().secret);
        assert_eq!(current.get().unwrap().name(), "Acme");
        // The same, its secret not typed again: kept. Another one: never given it.
        let again = one.choose(new(issuer, None)).await.unwrap();
        assert!(again.provider.unwrap().secret);
        let mut other = new(issuer, None);
        other.client_id = "another".into();
        assert!(!one.choose(other).await.unwrap().provider.unwrap().secret);

        let (after, current) = kept(dir.path(), at);
        assert_eq!(after.provided().provider.unwrap().client_id, "another");
        assert!(current.get().is_some());
        after.forget().unwrap();
        assert!(current.get().is_none());
        assert_eq!(kept(dir.path(), at).0.provided().provider, None);

        // What the configuration says goes before.
        let said =
            format!("{at}[oidc]\nissuer = \"{issuer}\"\nname = \"Ours\"\nclient_id = \"h\"\n");
        let (fixed, current) = kept(dir.path(), &said);
        assert_eq!(current.get().unwrap().name(), "Ours");
        assert!(fixed.provided().why_not.unwrap().contains("[oidc]"));
        assert!(fixed.choose(new(issuer, None)).await.is_err() && fixed.forget().is_err());
    }
}
