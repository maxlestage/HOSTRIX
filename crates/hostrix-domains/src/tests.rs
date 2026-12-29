use hostrix_core::ErrorKind;
use hostrix_core::clock::ManualClock;
use hostrix_database::stores::NewApp;
use hostrix_database::{Database, DatabaseOptions, migrations};

use super::*;

const SERVER: &str = "203.0.113.7";

async fn world(
    addresses: &[&str],
    base: Option<&str>,
) -> (
    tempfile::TempDir,
    Domains,
    Arc<MemoryResolver>,
    AppId,
    AppId,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut o = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
    o.sync = false;
    let db = Database::open(o).unwrap();
    migrations::migrate(&db).await.unwrap();
    let stores = Stores::new(Arc::new(db), Arc::new(ManualClock::default()));
    let shop = stores.apps().create(NewApp::new("shop")).await.unwrap().id;
    let blog = stores.apps().create(NewApp::new("blog")).await.unwrap().id;
    let resolver = MemoryResolver::new();
    let addresses = addresses.iter().map(|a| a.parse().unwrap()).collect();
    let domains = Domains::new(stores, resolver.clone(), addresses, base).unwrap();
    (dir, domains, resolver, shop, blog)
}

#[tokio::test]
async fn a_custom_domain_is_verified_once_it_points_here() {
    let (_dir, domains, dns, shop, blog) = world(&[SERVER, "2001:db8::7"], None).await;

    // Not pointing anywhere yet: kept, not verified, and told what to do.
    let (domain, verification) = domains.add(shop, "Shop.COM").await.unwrap();
    let verification = verification.unwrap();
    assert_eq!(domain.hostname, "shop.com");
    assert!(!domain.verified && !verification.verified);
    let hint = verification.hint.unwrap();
    assert!(hint.contains("does not resolve"), "{hint}");
    assert!(
        hint.contains("A 203.0.113.7 and AAAA 2001:db8::7"),
        "{hint}"
    );

    // Pointing elsewhere too: not verified.
    dns.set("shop.com", &[SERVER, "198.51.100.1"]);
    let (_, verification) = domains.verify(shop, "shop.com").await.unwrap();
    assert!(!verification.verified);
    assert!(
        verification
            .hint
            .unwrap()
            .contains("points to 198.51.100.1, 203.0.113.7")
    );

    // Here only: verified.
    dns.set("shop.com", &[SERVER]);
    let (domain, verification) = domains.verify(shop, "shop.com").await.unwrap();
    assert!(domain.verified && verification.verified && verification.hint.is_none());

    // Moved away: no longer verified, its certificate state dropped.
    domains
        .stores
        .domains()
        .set_status(domain.id, true, TlsStatus::Active, None)
        .await
        .unwrap();
    dns.set("shop.com", &["198.51.100.1"]);
    let (domain, _) = domains.verify(shop, "shop.com").await.unwrap();
    assert!(!domain.verified);
    assert_eq!(domain.tls, TlsStatus::None);

    // Another application's domain is not found through this one.
    assert_eq!(
        domains.verify(blog, "shop.com").await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        domains.remove(blog, "shop.com").await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    // Used once only.
    assert_eq!(
        domains.add(blog, "shop.com").await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    domains.remove(shop, "shop.com").await.unwrap();
    assert!(domains.add(blog, "shop.com").await.is_ok());
    assert_eq!(
        domains.add(blog, "not a domain").await.unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}

#[tokio::test]
async fn an_organisation_proves_that_a_domain_is_its_own() {
    let (_dir, domains, dns, shop, blog) = world(&[SERVER], None).await;
    let organizations = domains.stores.organizations();
    let mut homes = Vec::new();
    for (name, app) in [("acme", shop), ("globex", blog)] {
        let organization = organizations.create(name, "", None).await.unwrap();
        let project = organizations.create_project(organization.id, "web", None);
        let project = project.await.unwrap();
        organizations.put(app, Some(project.id)).await.unwrap();
        homes.push(organization.id);
    }

    // It points here: whoever writes its name first does not have it for that.
    dns.set("www.acme.com", &[SERVER]);
    let (domain, said) = domains.add(blog, "www.acme.com").await.unwrap();
    assert!(!domain.verified);
    let hint = said.unwrap().hint.unwrap();
    let wanted = format!("hostrix-organization={}", homes[1]);
    assert!(hint.contains("TXT _hostrix.www.acme.com"), "{hint}");
    assert!(hint.contains(&wanted), "{hint}");
    // Nor does the one it belongs to lose it: neither proved it yet.
    let taken = domains.add(shop, "www.acme.com").await.unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::Conflict);

    // Proved, on the domain above: it changes hands.
    let own = format!("hostrix-organization={}", homes[0]);
    dns.say("_hostrix.acme.com", &own);
    let (domain, _) = domains.add(shop, "www.acme.com").await.unwrap();
    assert!(domain.verified && domain.app == shop);
    let gone = domains.verify(blog, "www.acme.com").await.unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
    // Once verified, nobody takes it, whatever the DNS says later.
    dns.say("_hostrix.www.acme.com", &wanted);
    let taken = domains.add(blog, "www.acme.com").await.unwrap_err();
    assert_eq!(taken.kind(), ErrorKind::Conflict);
}

#[tokio::test]
async fn applications_get_their_sub_domain() {
    let (_dir, domains, dns, shop, blog) = world(&[], Some("Apps.Example.com")).await;
    assert_eq!(
        domains.subdomain("shop").as_deref(),
        Some("shop.apps.example.com")
    );
    let domain = domains.add_automatic(shop).await.unwrap().unwrap();
    assert_eq!(domain.hostname, "shop.apps.example.com");
    assert!(domain.verified);
    // Again: the same.
    assert_eq!(
        domains.add_automatic(shop).await.unwrap().unwrap().id,
        domain.id
    );
    let (_, verification) = domains.verify(shop, "shop.apps.example.com").await.unwrap();
    assert!(verification.verified);

    // Another environment has its own, checked as easily; not one too long.
    let environments = domains.stores.environments();
    environments.create(shop, "staging").await.unwrap();
    let staging = domains.add_automatic_to(shop, "staging").await.unwrap();
    let staging = staging.unwrap();
    assert_eq!(staging.hostname, "staging-shop.apps.example.com");
    assert!(staging.verified && staging.environment != domain.environment);
    let (_, said) = domains.verify(shop, &staging.hostname).await.unwrap();
    assert!(said.verified);
    let mut long = domains.stores.apps().get(shop).await.unwrap();
    long.name = "a".repeat(40);
    domains.stores.apps().update(long).await.unwrap();
    let name = "b".repeat(32);
    environments.create(shop, &name).await.unwrap();
    assert!(
        domains
            .add_automatic_to(shop, &name)
            .await
            .unwrap()
            .is_none()
    );
    let mut back = domains.stores.apps().get(shop).await.unwrap();
    back.name = "shop".into();
    domains.stores.apps().update(back).await.unwrap();

    // Those that were there before the base domain get theirs too.
    // shop, its two environments, blog.
    assert_eq!(domains.name_all().await.unwrap(), 4);

    // The names under the base are the applications'.
    for taken in [
        "shop.apps.example.com",
        "other.apps.example.com",
        "apps.example.com",
    ] {
        assert_eq!(
            domains.add(blog, taken).await.unwrap_err().kind(),
            ErrorKind::Conflict,
            "{taken}"
        );
    }

    // Without configured addresses, those of the base's wildcard are the
    // server's.
    let (_, verification) = domains.add(blog, "blog.com").await.unwrap();
    assert!(verification.is_none(), "unknown addresses: kept, unchecked");
    dns.set("*.apps.example.com", &[SERVER]);
    dns.set("blog.com", &[SERVER]);
    let (domain, verification) = domains.verify(blog, "blog.com").await.unwrap();
    assert!(domain.verified);
    assert_eq!(verification.expected, [SERVER.parse::<IpAddr>().unwrap()]);
}

#[tokio::test]
async fn without_base_or_addresses_nothing_can_be_checked() {
    let (_dir, domains, _, shop, _) = world(&[], None).await;
    assert!(domains.add_automatic(shop).await.unwrap().is_none());
    assert_eq!(
        domains.check("shop.com").await.unwrap_err().kind(),
        ErrorKind::Config
    );
}

#[tokio::test]
async fn a_new_server_knows_its_addresses_by_itself() {
    let expected = |domains: Domains| async move {
        let seen = domains.check("shop.com").await.unwrap();
        let expected: Vec<String> = seen.expected.iter().map(ToString::to_string).collect();
        (seen.verified, expected.join(" "))
    };
    // Behind a router that translates: from the name HOSTRIX is at.
    let (_dir, domains, dns, ..) = world(&[], None).await;
    dns.set("shop.com", &[SERVER]);
    dns.set("hostrix.shop.com", &[SERVER]);
    let named = domains.clone().with_home(Some("hostrix.shop.com".into()));
    assert_eq!(expected(named).await, (true, SERVER.to_owned()));
    // Or from its address.
    let at = domains.with_home(Some(SERVER.into()));
    assert_eq!(expected(at).await, (true, SERVER.to_owned()));

    // And what its packets leave with, that may be another.
    struct Knows(Arc<MemoryResolver>);
    #[async_trait]
    impl Resolve for Knows {
        async fn addresses(&self, host: &str) -> HostrixResult<Vec<IpAddr>> {
            self.0.addresses(host).await
        }
        async fn texts(&self, host: &str) -> HostrixResult<Vec<String>> {
            self.0.texts(host).await
        }
        fn own(&self) -> Vec<IpAddr> {
            vec!["198.51.100.4".parse().unwrap()]
        }
    }
    let (_dir, domains, dns, ..) = world(&[], None).await;
    dns.set("shop.com", &[SERVER]);
    let knows = Domains {
        resolver: Arc::new(Knows(dns)),
        ..domains.with_home(Some(SERVER.into()))
    };
    let both = format!("198.51.100.4 {SERVER}");
    assert_eq!(expected(knows).await, (true, both));
}

#[tokio::test]
async fn the_system_resolver_knows_localhost() {
    let found = SystemResolver.addresses("localhost").await.unwrap();
    assert!(
        found.iter().all(IpAddr::is_loopback) && !found.is_empty(),
        "{found:?}"
    );
    let none = SystemResolver
        .addresses("does-not-exist.invalid")
        .await
        .unwrap();
    assert!(none.is_empty());
}

#[tokio::test]
async fn a_domain_serves_the_environment_it_is_added_to() {
    let (_dir, domains, dns, shop, _) = world(&[SERVER], None).await;
    let stores = domains.stores.clone();
    let staging = stores.environments().create(shop, "staging").await.unwrap();
    dns.set("staging.shop.com", &[SERVER]);
    let (domain, _) = domains
        .add_to(shop, "staging", "staging.shop.com")
        .await
        .unwrap();
    assert_eq!(domain.environment, staging.id);
    assert!(domain.verified);
    let (production, _) = domains.add(shop, "shop.com").await.unwrap();
    assert_eq!(
        production.environment,
        stores.environments().production(shop).await.unwrap().id
    );
    assert!(domains.add_to(shop, "nowhere", "x.shop.com").await.is_err());
}

#[tokio::test]
async fn the_address_of_hostrix_is_no_application_s() {
    let (_dir, domains, dns, shop, blog) = world(&[SERVER], Some("apps.example.com")).await;
    let domains = domains.with_home(Some("shop.apps.example.com".into()));
    dns.set("shop.apps.example.com", &[SERVER]);
    let error = domains
        .add(shop, "Shop.Apps.example.com")
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    assert!(error.to_string().contains("HOSTRIX itself"), "{error}");
    // Nor given by itself; the others have theirs.
    assert!(domains.add_automatic(shop).await.unwrap().is_none());
    assert!(domains.add_automatic(blog).await.unwrap().is_some());
}

#[tokio::test]
async fn a_domain_is_served_once_proved_whether_it_points_here_or_not() {
    let (_dir, domains, dns, shop, _) = world(&[SERVER], None).await;
    let served = async || {
        let served = domains.stores.domains().served(shop).await.unwrap();
        served.into_iter().map(|d| d.hostname).collect::<Vec<_>>()
    };
    // Of no organisation: this server is of one person.
    domains.add(shop, "alone.com").await.unwrap();
    assert_eq!(served().await, ["alone.com"]);

    let organizations = domains.stores.organizations();
    let acme = organizations.create("acme", "", None).await.unwrap().id;
    let web = organizations.create_project(acme, "web", None).await;
    organizations
        .put(shop, Some(web.unwrap().id))
        .await
        .unwrap();
    assert_eq!(served().await, ["alone.com"], "as it was");

    // Behind another network: its addresses are not those of this server.
    dns.set("www.acme.com", &["198.51.100.7"]);
    let (_, said) = domains.add(shop, "www.acme.com").await.unwrap();
    let hint = said.unwrap().hint.unwrap();
    assert!(
        hint.contains("198.51.100.7") && hint.contains("TXT"),
        "{hint}"
    );
    assert_eq!(served().await, ["alone.com"]);
    dns.say("_hostrix.acme.com", &format!("hostrix-organization={acme}"));
    let (domain, _) = domains.verify(shop, "www.acme.com").await.unwrap();
    assert!(!domain.verified);
    assert_eq!(served().await, ["alone.com", "www.acme.com"]);

    // Proved once: that its text is gone, or its addresses for a moment,
    // changes nothing.
    dns.say("_hostrix.acme.com", "");
    dns.set("www.acme.com", &[SERVER]);
    let (domain, _) = domains.verify(shop, "www.acme.com").await.unwrap();
    assert!(domain.verified);
    dns.set("www.acme.com", &[]);
    assert!(
        !domains
            .verify(shop, "www.acme.com")
            .await
            .unwrap()
            .0
            .verified
    );
    dns.set("www.acme.com", &[SERVER]);
    assert!(
        domains
            .verify(shop, "www.acme.com")
            .await
            .unwrap()
            .0
            .verified
    );

    // Removed, then asked again: to be proved again.
    domains.remove(shop, "www.acme.com").await.unwrap();
    let (domain, _) = domains.add(shop, "www.acme.com").await.unwrap();
    assert!(!domain.verified);
    assert_eq!(served().await, ["alone.com"]);
}
