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
