//! The name of HOSTRIX itself, chosen from the dashboard: it is taken once it
//! leads here and has its certificate, so that nobody is sent where nothing
//! answers.

use std::net::IpAddr;
use std::time::Duration;

use hostrix_api::address::Address;
use hostrix_config::{Chosen, HostrixConfig};
use hostrix_contracts::prelude::*;
use hostrix_ssl::{Certificates, Challenges};

use crate::services::Decided;

/// The variable that decides of it.
const VARIABLE: &str = "HOSTRIX_API__PUBLIC_URL";
const NO_CERTIFICATES: &str = "this server has no certificates yet: run the installer again on it, with HOSTRIX_DOMAIN=ip and HOSTRIX_EMAIL=you@example.com";
/// The domain of the applications at the last start, in the folder of the data.
const LAST_DOMAIN: &str = "applications.domain";

/// Whether what `name` leads to, on its port `port`, is this server: it alone
/// has the answer put in `challenges`. `shown`: what a person calls it; `own`:
/// the addresses of this server.
async fn leads_here(
    name: &str,
    shown: &str,
    port: u16,
    challenges: &Challenges,
    own: &[IpAddr],
) -> HostrixResult<()> {
    let to = own
        .first()
        .map_or_else(|| "this server".to_owned(), ToString::to_string);
    let found: Vec<IpAddr> = match tokio::net::lookup_host((name, port)).await {
        Ok(found) => found.map(|at| at.ip()).collect(),
        Err(_) => Vec::new(),
    };
    if found.is_empty() {
        return Err(HostrixError::InvalidInput(format!(
            "{shown} leads nowhere yet: where you bought the domain, make it lead to {to}, then wait a few minutes"
        )));
    }
    let token = format!("hostrix-{}", crate::home::proof()?.expose());
    let said = crate::home::proof()?;
    challenges.put(&token, said.expose());
    let answer = async {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()?;
        let at = format!("http://{name}:{port}/.well-known/acme-challenge/{token}");
        let mut answer = client.get(at).send().await?;
        let mut text = Vec::new();
        // No more of it than what is looked for.
        while text.len() <= said.expose().len()
            && let Some(part) = answer.chunk().await?
        {
            text.extend_from_slice(&part);
        }
        Ok::<_, reqwest::Error>(text)
    }
    .await;
    challenges.remove(&token);
    match answer {
        Ok(text) if text == said.expose().as_bytes() => Ok(()),
        // Some networks do not let a server reach itself from outside.
        Err(_) if found.iter().any(|ip| own.contains(ip)) => Ok(()),
        _ => {
            let found: Vec<String> = found.iter().map(ToString::to_string).collect();
            Err(HostrixError::InvalidInput(format!(
                "{shown} leads elsewhere ({}): make it lead to {to}, its port 80 open, then wait a few minutes",
                found.join(", ")
            )))
        }
    }
}

/// The address of `config`, as a browser opens it.
fn url(config: &HostrixConfig) -> Option<String> {
    config.home().map(|host| format!("https://{host}"))
}

impl Decided {
    /// The addresses of this server on the Internet.
    fn own(&self) -> Vec<IpAddr> {
        let mut own: Vec<IpAddr> = self
            .config
            .domains
            .server_addresses
            .iter()
            .filter_map(|address| address.parse().ok())
            .collect();
        if own.is_empty() {
            own = hostrix_core::net::own();
        }
        own.extend(self.file.home_address().map(IpAddr::from));
        own.dedup();
        own
    }

    pub(crate) fn placed(&self) -> Address {
        let at = url(&self.config).or_else(|| self.config.api.public_url.clone());
        let why_not = if self.vars.contains_key(VARIABLE) {
            Some(format!("decided by the variable {VARIABLE} of this server"))
        } else if self.config.api.trust_proxy {
            Some("another proxy publishes it: [api] trust_proxy is on".to_owned())
        } else if self.certificates.is_none() {
            Some(NO_CERTIFICATES.to_owned())
        } else {
            None
        };
        Address {
            also: url(&self.file).filter(|also| Some(also) != at.as_ref()),
            at,
            ip: self.own().first().map(ToString::to_string),
            why_not,
            applications: self.config.domains.base.clone(),
            applications_why_not: self.no_domain(),
        }
    }

    /// Why the domain of the applications is not decided here.
    fn no_domain(&self) -> Option<String> {
        if hostrix_config::fixed(&self.vars, "applications") {
            let variable = hostrix_config::variable("applications");
            return Some(format!("decided by the variable {variable} of this server"));
        }
        if self.file.domains.base.is_some() {
            return Some("decided in the configuration file of this server, in [domains]".into());
        }
        self.certificates.is_none().then(|| NO_CERTIFICATES.into())
    }

    /// Gives the applications names under `domain`, all of them leading here;
    /// `None`: no longer. `true`: hostrixd starts again with it.
    pub(crate) async fn name_under(&self, domain: Option<String>) -> HostrixResult<bool> {
        if let Some(why) = self.no_domain() {
            return Err(HostrixError::Conflict(why));
        }
        let data = &self.config.paths.data_dir;
        let mut chosen = Chosen::read(data)?;
        chosen.applications.clone_from(&domain);
        self.file.with(&chosen, &self.vars).validate()?;
        if let (Some(domain), Some(certificates)) = (domain, &self.certificates)
            && self.config.proxy.certificates != "local"
        {
            // Any name under it, as that of an application to come.
            let (any, shown) = (format!("hostrix-check.{domain}"), format!("*.{domain}"));
            leads_here(&any, &shown, 80, certificates.challenges(), &self.own()).await?;
        }
        chosen.keep(data)?;
        Ok(self.start_again())
    }

    /// Puts HOSTRIX at `name`, its certificate there first; `None`: back to
    /// the address of its configuration. `true`: it starts again with it.
    pub(crate) async fn put_at(&self, name: Option<String>) -> HostrixResult<bool> {
        if let Some(why) = self.placed().why_not {
            return Err(HostrixError::Conflict(why));
        }
        let data = &self.config.paths.data_dir;
        let mut chosen = Chosen::read(data)?;
        chosen.address.clone_from(&name);
        let next = self.file.with(&chosen, &self.vars);
        next.validate()?;
        if let (Some(name), Some(certificates)) = (name, self.certificates.clone()) {
            if next.home().as_ref() != Some(&name) {
                return Err(HostrixError::InvalidInput(format!(
                    "HOSTRIX cannot be at {name}"
                )));
            }
            // The authority of this server certifies names of a private network.
            if self.config.proxy.certificates != "local" {
                leads_here(&name, &name, 80, certificates.challenges(), &self.own()).await?;
            }
            certified(certificates, name).await?;
        }
        chosen.keep(data)?;
        Ok(self.start_again())
    }
}

/// At a start under another domain than the last one, gives the applications
/// that are there their names under it. Not at each start: a name that was
/// removed stays so.
pub(crate) async fn under_a_new_domain(
    data: &std::path::Path,
    domain: Option<&str>,
    domains: &hostrix_domains::Domains,
) -> HostrixResult<()> {
    let (file, now) = (data.join(LAST_DOMAIN), domain.unwrap_or_default());
    let last = std::fs::read_to_string(&file).ok();
    if last.as_deref() == Some(now) {
        return Ok(());
    }
    // Never written: they were named as they were made.
    if last.is_some() && !now.is_empty() {
        let named = domains.name_all().await?;
        tracing::info!(domain = now, named, "the applications have their names");
    }
    std::fs::write(&file, now)?;
    Ok(())
}

/// Has the certificate of `name`, even when who asked did not wait.
async fn certified(certificates: Certificates, name: String) -> HostrixResult<()> {
    let asked = tokio::spawn(async move { certificates.ensure(&name).await });
    asked
        .await
        .map_err(|error| HostrixError::other(format!("asking for the certificate: {error}")))?
        .map(drop)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    use super::*;

    /// A web server that answers the challenges of `challenges`.
    async fn web(challenges: Challenges) -> u16 {
        let port = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let number = port.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut asked, _)) = port.accept().await {
                let mut request = vec![0; 2048];
                let read = asked.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or_default();
                let token = path.rsplit('/').next().unwrap_or_default();
                let answer = challenges.answer(token).unwrap_or_else(|| "hello".into());
                let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length:";
                let all = format!("{head} {}\r\n\r\n{answer}", answer.len());
                asked.write_all(all.as_bytes()).await.unwrap();
            }
        });
        number
    }

    #[tokio::test]
    async fn a_name_is_taken_once_it_leads_to_this_very_server() {
        let ours = Challenges::default();
        let port = web(ours.clone()).await;
        let elsewhere: [IpAddr; 1] = ["198.51.100.4".parse().unwrap()];
        leads_here("localhost", "*.shown", port, &ours, &elsewhere)
            .await
            .unwrap();

        // Another server answers there.
        let other = web(Challenges::default()).await;
        let error = leads_here("localhost", "*.shown", other, &ours, &elsewhere).await;
        let error = error.unwrap_err().to_string();
        assert!(
            error.contains("leads elsewhere (") && error.contains("198.51.100.4"),
            "{error}"
        );

        // Nobody answers: this server may not reach itself from outside.
        let held = tokio::net::TcpSocket::new_v4().unwrap();
        held.bind(([127, 0, 0, 1], 0).into()).unwrap();
        let silent = held.local_addr().unwrap().port();
        let here: [IpAddr; 1] = ["127.0.0.1".parse().unwrap()];
        leads_here("localhost", "*.shown", silent, &ours, &here)
            .await
            .unwrap();
        assert!(
            leads_here("localhost", "*.shown", silent, &ours, &elsewhere)
                .await
                .is_err()
        );

        let error = leads_here("nobody.invalid", "*.invalid", port, &ours, &elsewhere).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("*.invalid leads nowhere yet"), "{error}");
    }
}
