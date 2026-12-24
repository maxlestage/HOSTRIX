#![allow(clippy::unwrap_used)]

use chrono::DateTime;
use hostrix_permissions::Place;

use super::*;

fn at(text: &str) -> Timestamp {
    DateTime::parse_from_rfc3339(text).unwrap().to_utc()
}

fn rule(what: serde_json::Value) -> AccessRule {
    let mut rule = serde_json::json!({ "name": "r" });
    for (key, value) in what.as_object().unwrap() {
        rule[key] = value.clone();
    }
    serde_json::from_value(rule).unwrap()
}

fn user(role: Role) -> User {
    User {
        id: UserId::new(),
        email: "ana@example.com".into(),
        name: "Ana".into(),
        role,
        password_hash: String::new(),
        totp_secret: None,
        disabled: false,
        created_at: Timestamp::UNIX_EPOCH,
        updated_at: Timestamp::UNIX_EPOCH,
    }
}

#[test]
fn hours_follow_the_zone_its_summer_and_midnight() {
    let hours = |from: &str, to: &str, days: Vec<Day>| Hours {
        days,
        from: from.into(),
        to: to.into(),
        zone: "Europe/Paris".into(),
    };
    let week = vec![Day::Mon, Day::Tue, Day::Wed, Day::Thu, Day::Fri];
    let office = hours("08:00", "19:00", week);
    // Winter, an hour ahead of UTC; summer, two.
    assert!(!office.hold(at("2026-12-24T06:59:00Z")).unwrap());
    assert!(office.hold(at("2026-12-24T07:00:00Z")).unwrap());
    assert!(office.hold(at("2026-07-01T06:00:00Z")).unwrap());
    assert!(!office.hold(at("2026-07-01T17:00:00Z")).unwrap());
    assert!(
        !office.hold(at("2026-12-26T10:00:00Z")).unwrap(),
        "Saturday"
    );
    // The night of Friday goes on on Saturday, and no other does.
    let night = hours("22:00", "06:00", vec![Day::Fri]);
    assert!(night.hold(at("2026-12-25T22:00:00Z")).unwrap());
    assert!(night.hold(at("2026-12-26T04:59:00Z")).unwrap());
    assert!(!night.hold(at("2026-12-26T05:00:00Z")).unwrap());
    assert!(!night.hold(at("2026-12-25T04:00:00Z")).unwrap());

    for (from, to, zone) in [
        ("8:00", "19:00", "UTC"),
        ("08:00", "24:00", "UTC"),
        ("08:00", "19h00", "UTC"),
        ("08:00", "19:00", "Mars/Olympus"),
    ] {
        let wrong = Hours {
            days: Vec::new(),
            from: from.into(),
            to: to.into(),
            zone: zone.into(),
        };
        assert!(
            wrong.hold(Timestamp::UNIX_EPOCH).is_err(),
            "{from} {to} {zone}"
        );
    }
}

#[test]
fn a_rule_refuses_what_it_concerns_and_is_not_met() {
    let admin = user(Role::Admin);
    let now = at("2026-12-24T10:00:00Z");
    let context = |from: Option<&str>| Context {
        user: &admin,
        kind: Kind::Session,
        since: Some(at("2026-12-24T09:40:00Z")),
        from: from.map(|ip| ip.parse().unwrap()),
        now,
    };
    let office = rule(serde_json::json!({
        "permissions": ["deploy", "delete_apps"], "networks": ["203.0.113.0/24"],
    }));
    office.check().unwrap();
    assert_eq!(office.barrier(&context(Some("203.0.113.9"))), None);
    // As a server that listens on both kinds of address writes it.
    assert_eq!(office.barrier(&context(Some("::ffff:203.0.113.9"))), None);
    let refused = office.barrier(&context(Some("198.51.100.7"))).unwrap();
    assert_eq!(
        refused.permissions,
        [Permission::Deploy, Permission::DeleteApps]
    );
    assert!(
        refused.why.contains("`r`: not from 198.51.100.7"),
        "{}",
        refused.why
    );
    assert!(
        office.barrier(&context(None)).is_some(),
        "not known: not let in"
    );

    // Each condition alone.
    let here = context(Some("203.0.113.9"));
    let met = |what| rule(what).barrier(&here).is_none();
    assert!(met(serde_json::json!({ "session_minutes": 21 })));
    assert!(!met(serde_json::json!({ "session_minutes": 20 })));
    assert!(!met(serde_json::json!({ "two_factor": true })));
    assert!(!met(serde_json::json!({ "never": true })));
    assert!(met(
        serde_json::json!({ "hours": { "from": "09:00", "to": "11:00" } })
    ));
    assert!(!met(
        serde_json::json!({ "hours": { "from": "11:00", "to": "12:00" } })
    ));

    // Not concerned: nothing is asked.
    assert!(met(
        serde_json::json!({ "never": true, "roles": ["developer"] })
    ));
    assert!(met(
        serde_json::json!({ "never": true, "kinds": ["token", "service"] })
    ));
    assert!(met(
        serde_json::json!({ "never": true, "users": [UserId::new()] })
    ));
    assert!(met(serde_json::json!({ "never": true, "enabled": false })));

    // On one thing alone.
    let (shop, blog) = (AppId::new(), AppId::new());
    let mut kept = rule(serde_json::json!({ "never": true, "permissions": ["deploy"] }));
    kept.on = Some(On::of(Scope::App(shop)));
    let access = hostrix_permissions::Access::new(Role::Admin, Vec::new())
        .less(kept.barrier(&here).into_iter().collect());
    assert!(!access.allows(Permission::Deploy, &Place::app(shop)));
    assert!(access.allows(Permission::Deploy, &Place::app(blog)));
}

#[test]
fn a_rule_that_says_nothing_or_both_is_refused() {
    for (what, said) in [
        (serde_json::json!({}), "one of the two"),
        (
            serde_json::json!({ "never": true, "two_factor": true }),
            "one of the two",
        ),
        (serde_json::json!({ "session_minutes": 0 }), "at least 1"),
        (
            serde_json::json!({ "hours": { "from": "9", "to": "11:00" } }),
            "is not an hour",
        ),
        (
            serde_json::json!({ "never": true, "on": { "kind": "galaxy", "id": "x" } }),
            "is on",
        ),
    ] {
        let error = rule(what).check().unwrap_err().to_string();
        assert!(error.contains(said), "{error}");
    }
}
