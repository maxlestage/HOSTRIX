//! The certificates of the domains, from the deployments: once an
//! application is live (or a domain of it verified), each of its verified
//! domains gets a certificate, its state
//! is recorded (pending, active until…, failed), and its route switches to
//! HTTPS; every day the certificates due are renewed.

use std::sync::Arc;
use std::time::Duration;

use hostrix_contracts::events::{Event, EventKind, EventSink, Severity};
use hostrix_contracts::ports::Proxy as _;
use hostrix_contracts::prelude::HostrixResult;
use hostrix_core::clock::Clock;
use hostrix_core::id::AppId;
use hostrix_database::models::{Domain, TlsStatus};
use hostrix_database::stores::Stores;
use hostrix_events::{EventBus, Filter};
use hostrix_proxy::HttpProxy;
use hostrix_ssl::Certificates;

/// What issues the certificates of the domains.
#[derive(Clone)]
pub struct Certifier {
    /// The certificates.
    pub certificates: Certificates,
    /// The database.
    pub stores: Stores,
    /// The proxy, whose routes switch to HTTPS.
    pub proxy: HttpProxy,
    /// Where events go.
    pub events: Arc<dyn EventSink>,
    /// The clock.
    pub clock: Arc<dyn Clock>,
}

impl Certifier {
    fn publish(&self, app: AppId, kind: EventKind) {
        self.events
            .publish(Event::new(self.clock.as_ref(), Some(app), kind));
    }

    /// Whether `domain` needs a certificate: verified (it points here, so
    /// the authority can check it), and with none (none recorded, or its
    /// files missing: a server restored), a failed one, or one due.
    fn needs(&self, domain: &Domain) -> bool {
        let soon = self.clock.now() + chrono::Duration::days(30);
        domain.verified
            && !(domain.tls == TlsStatus::Active
                && domain.tls_expires_at.is_some_and(|t| t > soon)
                && self.certificates.holds(&domain.hostname))
    }

    /// A certificate for each domain of `app` that needs one; answers how
    /// many were issued.
    pub async fn certify_app(&self, app: AppId) -> HostrixResult<usize> {
        let mut issued = 0;
        for domain in self.stores.domains().of_app(app).await? {
            if !self.needs(&domain) {
                continue;
            }
            self.stores
                .domains()
                .set_status(
                    domain.id,
                    domain.verified,
                    TlsStatus::Pending,
                    domain.tls_expires_at,
                )
                .await?;
            match self.certificates.ensure(&domain.hostname).await {
                Ok(info) => {
                    self.stores
                        .domains()
                        .set_status(
                            domain.id,
                            domain.verified,
                            TlsStatus::Active,
                            Some(info.not_after),
                        )
                        .await?;
                    self.secure_route(&domain.hostname).await;
                    self.publish(
                        app,
                        EventKind::CertificateIssued {
                            domain: domain.hostname.clone(),
                        },
                    );
                    issued += 1;
                }
                Err(error) => {
                    tracing::warn!(domain = %domain.hostname, %error, "no certificate");
                    self.stores
                        .domains()
                        .set_status(domain.id, domain.verified, TlsStatus::Failed, None)
                        .await?;
                    self.publish(
                        app,
                        EventKind::Alert {
                            severity: Severity::Warning,
                            message: format!("no certificate for {}: {error}", domain.hostname),
                        },
                    );
                }
            }
        }
        Ok(issued)
    }

    /// The route of `domain`, if any, now redirects HTTP to HTTPS.
    async fn secure_route(&self, domain: &str) {
        let Ok(routes) = self.proxy.routes().await else {
            return;
        };
        if let Some(mut route) = routes
            .into_iter()
            .find(|r| r.domain == domain && !r.force_https)
        {
            route.force_https = true;
            if let Err(error) = self.proxy.set_route(route).await {
                tracing::warn!(%domain, %error, "route not switched to HTTPS");
            }
        }
    }

    /// Renews the certificates due, and records their new end.
    pub async fn renew(&self) -> HostrixResult<usize> {
        let renewal = self.certificates.renew_due().await?;
        for hostname in &renewal.renewed {
            let Ok(domain) = self.stores.domains().by_hostname(hostname).await else {
                continue;
            };
            let until = self
                .certificates
                .store()
                .load(hostname)
                .ok()
                .flatten()
                .map(|(info, _)| info.not_after);
            self.stores
                .domains()
                .set_status(domain.id, domain.verified, TlsStatus::Active, until)
                .await?;
            self.publish(
                domain.app,
                EventKind::CertificateIssued {
                    domain: hostname.clone(),
                },
            );
        }
        for (hostname, error) in &renewal.failed {
            if let Ok(domain) = self.stores.domains().by_hostname(hostname).await {
                self.publish(
                    domain.app,
                    EventKind::Alert {
                        severity: Severity::Warning,
                        message: format!("the certificate of {hostname} was not renewed: {error}"),
                    },
                );
            }
        }
        Ok(renewal.renewed.len())
    }

    /// Certifies the applications that go live, and renews every `every`,
    /// until `stop` turns true.
    pub fn run(
        self,
        bus: &Arc<EventBus>,
        every: Duration,
        mut stop: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let mut live = bus.subscribe(
            Filter::all()
                .kind("deployment_succeeded")
                .kind("domain_changed"),
        );
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            enum Next {
                Live(Option<AppId>),
                Renew,
                Stop,
            }
            loop {
                let next = tokio::select! {
                    event = live.next() => event.map_or(Next::Stop, |e| Next::Live(e.app)),
                    _ = tick.tick() => Next::Renew,
                    _ = stop.wait_for(|s| *s) => Next::Stop,
                };
                match next {
                    Next::Stop => break,
                    Next::Live(None) => {}
                    Next::Live(Some(app)) => {
                        if let Err(error) = self.certify_app(app).await {
                            tracing::warn!(%app, %error, "certificates not issued");
                        }
                    }
                    Next::Renew => {
                        if let Err(error) = self.renew().await {
                            tracing::warn!(%error, "certificates not renewed");
                        }
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use hostrix_contracts::model::Route;
    use hostrix_core::clock::SystemClock;
    use hostrix_database::stores::NewApp;
    use hostrix_database::{Database, DatabaseOptions, migrations};
    use hostrix_ssl::{CertificateStore, Issuer, LocalIssuer};

    use super::*;

    async fn world(
        issuer: Arc<dyn Issuer>,
    ) -> (tempfile::TempDir, Certifier, AppId, Arc<EventBus>) {
        let dir = tempfile::tempdir().unwrap();
        let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        o.sync = false;
        let db = Database::open(o).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let stores = Stores::new(Arc::new(db), Arc::clone(&clock));
        let app = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
        let environment = stores.environments().production(app).await.unwrap().id;
        let domain = stores
            .domains()
            .add(environment, "shop.example.com")
            .await
            .unwrap();
        stores
            .domains()
            .set_status(domain.id, true, TlsStatus::None, None)
            .await
            .unwrap();
        // Not verified: never asked a certificate.
        stores
            .domains()
            .add(environment, "elsewhere.example.com")
            .await
            .unwrap();
        let bus = EventBus::new(64, 100);
        let certifier = Certifier {
            certificates: Certificates::new(CertificateStore::new(dir.path().join("ssl")), issuer),
            stores,
            proxy: HttpProxy::new(),
            events: bus.clone(),
            clock,
        };
        (dir, certifier, app, bus)
    }

    #[tokio::test]
    async fn a_live_application_gets_its_certificates_and_https() {
        let (_dir, certifier, app, bus) = world(Arc::new(LocalIssuer::new().unwrap())).await;
        certifier
            .proxy
            .set_route(Route {
                domain: "shop.example.com".into(),
                app,
                upstreams: vec!["127.0.0.1:41001".into()],
                force_https: false,
                weights: Vec::new(),
                paths: Vec::new(),
                balance: Default::default(),
                sticky: false,
            })
            .await
            .unwrap();
        assert_eq!(certifier.certify_app(app).await.unwrap(), 1);
        let domain = certifier
            .stores
            .domains()
            .by_hostname("shop.example.com")
            .await
            .unwrap();
        assert_eq!(domain.tls, TlsStatus::Active);
        assert!(
            domain.tls_expires_at.unwrap() > certifier.clock.now() + chrono::Duration::days(80)
        );
        assert!(certifier.proxy.routes().await.unwrap()[0].force_https);
        assert!(
            certifier
                .certificates
                .resolver()
                .find("shop.example.com")
                .is_some()
        );
        assert_eq!(
            bus.history(&Filter::all().kind("certificate_issued")).len(),
            1
        );
        // Valid for long: nothing to do the next time.
        assert_eq!(certifier.certify_app(app).await.unwrap(), 0);
        assert_eq!(certifier.renew().await.unwrap(), 0);
    }

    #[tokio::test]
    async fn short_certificates_are_renewed_and_failures_said() {
        let short = LocalIssuer::new()
            .unwrap()
            .valid_for(Duration::from_secs(5 * 24 * 3600));
        let (_dir, certifier, app, bus) = world(Arc::new(short)).await;
        certifier.certify_app(app).await.unwrap();
        assert_eq!(certifier.renew().await.unwrap(), 1, "due: renewed");
        assert_eq!(
            bus.history(&Filter::all().kind("certificate_issued")).len(),
            2
        );

        // An authority that cannot be reached: failed, and an alert.
        let unreachable = hostrix_ssl::AcmeIssuer::new(
            "http://127.0.0.1:9/directory",
            None,
            _dir.path().join("account.json"),
        );
        let (_d, certifier, app, bus) = world(Arc::new(unreachable)).await;
        assert_eq!(certifier.certify_app(app).await.unwrap(), 0);
        let domain = certifier
            .stores
            .domains()
            .by_hostname("shop.example.com")
            .await
            .unwrap();
        assert_eq!(domain.tls, TlsStatus::Failed);
        assert_eq!(bus.history(&Filter::all().kind("alert")).len(), 1);
    }

    #[tokio::test]
    async fn a_certificate_recorded_but_not_on_disk_is_issued_again() {
        let (dir, certifier, app, _bus) = world(Arc::new(LocalIssuer::new().unwrap())).await;
        assert_eq!(certifier.certify_app(app).await.unwrap(), 1);
        // Up to date: nothing to do.
        assert_eq!(certifier.certify_app(app).await.unwrap(), 0);
        // A server restored from a backup: the database says it is there,
        // its files are not.
        std::fs::remove_dir_all(dir.path().join("ssl")).unwrap();
        assert!(!certifier.certificates.holds("shop.example.com"));
        assert_eq!(certifier.certify_app(app).await.unwrap(), 1);
        assert!(certifier.certificates.holds("shop.example.com"));
    }
}
