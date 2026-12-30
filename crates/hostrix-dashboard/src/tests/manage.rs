//! The whole cloud from a phone: the first account, one's own account, what
//! waits for an answer, deployments, incidents, organisations, the log, the
//! servers of the regions, and reading without the network.

use super::*;
use crate::deploy::Act;
use crate::i18n::Lang;
use crate::welcome::{For, Link};

/// The body of the last request to `path`.
fn sent(fake: &Fake, method: &str, path: &str) -> serde_json::Value {
    let asked = fake.asked.lock().unwrap();
    let call = asked
        .iter()
        .rev()
        .find(|call| call.path == path && call.method == method)
        .unwrap_or_else(|| panic!("{method} {path} was not asked"));
    call.body
        .as_deref()
        .map_or(serde_json::Value::Null, |body| {
            serde_json::from_str(body).unwrap()
        })
}

fn count(fake: &Fake, method: &str, path: &str) -> usize {
    let asked = fake.asked.lock().unwrap();
    let same = |call: &&Call| call.path == path && call.method == method;
    asked.iter().filter(same).count()
}

/// The page shown holds on a small phone, in every language.
fn narrow(d: &mut Dashboard, ctx: &egui::Context) {
    for lang in Lang::ALL {
        d.set_lang(lang);
        frame_at(ctx, d, 320.0);
        let used = frame_at(ctx, d, 320.0);
        assert!(used.max.x <= 320.5, "{lang:?}, {:?}: {used:?}", d.screen);
    }
    d.set_lang(Lang::En);
}

fn signed_in(fake: &Arc<Fake>) -> (Dashboard, egui::Context) {
    signed(fake);
    let mut d = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    d.sign_in();
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    (d, ctx)
}

#[test]
fn the_first_account_is_made_with_the_link_of_the_installation() {
    assert_eq!(
        Link::read("#setup=hxf_abc"),
        Some(Link {
            what: For::FirstAccount,
            token: "hxf_abc".into()
        })
    );
    for wrong in ["", "#", "#setup=", "#other=a", "#setup=a b", "#setup=<a>"] {
        assert_eq!(Link::read(wrong), None, "{wrong}");
    }
    let fake = server();
    *fake.link.lock().unwrap() = Link::read("#setup=hxf_abc");
    fake.ok(
        "/v1/setup/look",
        serde_json::json!({ "expires_at": "2026-12-27T10:00:00Z" }),
    );
    let mut d = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    frame(&ctx, &mut d);
    assert_eq!(sent(&fake, "POST", "/v1/setup/look")["token"], "hxf_abc");
    narrow(&mut d, &ctx);
    // Nothing is sent before everything is said.
    d.make_account();
    assert_eq!(count(&fake, "POST", "/v1/setup"), 0);
    let welcome = d.welcome.as_mut().unwrap();
    welcome.email = "max@example.com ".into();
    welcome.name = "Max".into();
    welcome.password = "correct horse battery".into();
    welcome.again = "correct horse".into();
    d.make_account();
    assert_eq!(count(&fake, "POST", "/v1/setup"), 0, "the two differ");
    d.welcome.as_mut().unwrap().again = "correct horse battery".into();
    // The server refuses: said, and nothing typed is lost.
    d.make_account();
    d.make_account();
    assert_eq!(count(&fake, "POST", "/v1/setup"), 1, "once");
    frame(&ctx, &mut d);
    assert_eq!(
        d.welcome.as_ref().unwrap().error.as_deref(),
        Some("not found")
    );
    fake.ok(
        "/v1/setup",
        serde_json::json!({
            "token": "hxs_first",
            "user": {"id": "usr_1", "email": "max@example.com", "name": "Max", "role": "owner"}
        }),
    );
    d.make_account();
    assert_eq!(sent(&fake, "POST", "/v1/setup")["email"], "max@example.com");
    frame(&ctx, &mut d);
    assert!(d.signed_in() && d.welcome.is_none());
    assert_eq!(d.screen, Screen::Me, "a second factor is what it lacks");
}

#[test]
fn an_invitation_is_taken_with_a_new_account_or_the_one_had() {
    let look = |has_account: bool| {
        serde_json::json!({
            "organization": "acme", "title": "Acme", "email": "lou@example.com",
            "role": "developer", "expires_at": "2027-01-02T10:00:00Z", "has_account": has_account
        })
    };
    let fake = server();
    *fake.link.lock().unwrap() = Link::read("#invitation=hxi_abc");
    fake.ok("/v1/invitations/look", look(false));
    fake.ok("/v1/invitations/accept", serde_json::json!({}));
    let mut d = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    let welcome = d.welcome.as_mut().unwrap();
    welcome.name = "Lou".into();
    welcome.password = "correct horse battery".into();
    welcome.again = welcome.password.clone();
    d.make_account();
    let body = sent(&fake, "POST", "/v1/invitations/accept");
    assert_eq!(body["name"], "Lou");
    assert!(body.get("email").is_none(), "that of the invitation");
    frame(&ctx, &mut d);
    assert_eq!(
        sent(&fake, "POST", "/v1/auth/sign-in")["email"],
        "lou@example.com"
    );
    // An account already: signed in first, then joined without typing.
    let fake = server();
    *fake.link.lock().unwrap() = Link::read("#invitation=hxi_abc");
    fake.ok("/v1/invitations/look", look(true));
    fake.ok("/v1/invitations/accept", serde_json::json!({}));
    let (mut d, ctx) = signed_in(&fake);
    narrow(&mut d, &ctx);
    d.make_account();
    let body = sent(&fake, "POST", "/v1/invitations/accept");
    assert_eq!(body, serde_json::json!({ "token": "hxi_abc" }));
    frame(&ctx, &mut d);
    assert!(d.welcome.is_none());
}

#[test]
fn ones_own_account_is_kept_safe_from_the_phone() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    let session = |id: &str, current: bool| {
        serde_json::json!({
            "id": id, "current": current, "device": null, "name": "Safari on iPhone",
            "ip": "203.0.113.7", "created_at": "2026-12-20T10:00:00Z",
            "last_seen_at": "2026-12-26T10:00:00Z", "expires_at": "2027-01-20T10:00:00Z"
        })
    };
    let sessions = serde_json::json!([session("ses_1", true), session("ses_2", false)]);
    for _ in 0..4 {
        fake.ok("/v1/me/sessions", sessions.clone());
    }
    let token = serde_json::json!({
        "id": "tok_1", "name": "ci", "prefix": "hxt_abcd", "role": "developer", "on": null,
        "created_at": "2026-12-20T10:00:00Z", "last_used_at": null, "expires_at": null
    });
    for _ in 0..3 {
        fake.ok("/v1/tokens", serde_json::json!([token.clone()]));
    }
    d.open(Screen::Me);
    frame(&ctx, &mut d);
    assert!(matches!(&d.mine.sessions, Load::Loaded(all) if all.len() == 2));
    narrow(&mut d, &ctx);
    // The second factor.
    fake.ok(
        "/v1/me/totp/setup",
        serde_json::json!({
            "secret": "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP",
            "uri": "otpauth://totp/HOSTRIX:max@example.com?secret=JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP&issuer=HOSTRIX"
        }),
    );
    d.begin_factor();
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    d.mine.form.code = "123456".into();
    d.mine.form.password = "correct horse".into();
    fake.ok(
        "/v1/me/totp/enable",
        serde_json::json!({ "recovery_codes": ["aaaa-bbbb", "cccc-dddd"] }),
    );
    d.enable_factor();
    let body = sent(&fake, "POST", "/v1/me/totp/enable");
    assert_eq!(body["secret"], "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP");
    frame(&ctx, &mut d);
    assert_eq!(d.mine.codes.len(), 2, "shown once");
    assert!(d.mine.form.password.is_empty() && d.mine.factor.is_none());
    assert!(matches!(&d.me, Load::Loaded(me) if me.two_factor));
    narrow(&mut d, &ctx);
    // Another phone: new codes, or off, with the password and a code.
    d.mine.form.password = "correct horse".into();
    d.mine.form.code = " aaaa-bbbb ".into();
    fake.ok(
        "/v1/me/recovery-codes",
        serde_json::json!({ "recovery_codes": ["eeee-ffff"] }),
    );
    d.renew_codes();
    let proof = serde_json::json!({ "password": "correct horse", "code": "aaaa-bbbb" });
    assert_eq!(sent(&fake, "POST", "/v1/me/recovery-codes"), proof);
    frame(&ctx, &mut d);
    assert_eq!(d.mine.codes, ["eeee-ffff"]);
    assert!(d.mine.form.password.is_empty());
    d.mine.form.password = "correct horse".into();
    d.mine.form.code = "eeee-ffff".into();
    fake.answer("/v1/me/totp/disable", Ok(String::new()));
    d.disable_factor();
    frame(&ctx, &mut d);
    assert!(matches!(&d.me, Load::Loaded(me) if !me.two_factor));
    assert!(d.mine.codes.is_empty(), "they open nothing any more");
    narrow(&mut d, &ctx);
    // Signed out elsewhere, once.
    fake.answer("/v1/me/sessions/ses_2", Ok(String::new()));
    d.end_session(Some("ses_2"));
    d.end_session(Some("ses_2"));
    assert_eq!(count(&fake, "DELETE", "/v1/me/sessions/ses_2"), 1);
    frame(&ctx, &mut d);
    // A token: shown once, on this page only.
    d.mine.token = ("backup script".into(), "viewer".into(), 30);
    let mut made = token.clone();
    made["token"] = "hxt_whole".into();
    fake.answer("/v1/tokens", Ok(made.to_string()));
    // The list was answered three times: read once at the opening.
    fake.answers
        .lock()
        .unwrap()
        .get_mut("/v1/tokens")
        .unwrap()
        .reverse();
    d.make_token();
    let body = sent(&fake, "POST", "/v1/tokens");
    assert_eq!(
        body,
        serde_json::json!({ "name": "backup script", "role": "viewer", "valid_for_days": 30 })
    );
    frame(&ctx, &mut d);
    assert!(matches!(&d.managing.given, Some((Screen::Me, token)) if token == "hxt_whole"));
    narrow(&mut d, &ctx);
    d.open(Screen::Overview);
    assert!(d.managing.given.is_none(), "gone with the page");
}

#[test]
fn what_waits_is_answered_in_two_taps_wherever_it_comes_from() {
    let fake = server();
    let one = |kind: &str, id: i64, action: &str, risk: &str| {
        serde_json::json!({
            "kind": kind, "id": id, "action": action, "order": null, "subject": "shop, production",
            "app": "shop", "why": "it crashed 5 times in an hour",
            "evidence": ["exit code 137", "memory at 100 %"], "confidence": 90, "risk": risk,
            "monthly_cost": null, "currency": null, "rollback": null,
            "asked_at": "2026-12-26T10:00:00Z", "expires_at": "2026-12-27T10:00:00Z",
            "answer": format!("/v1/{kind}s/{id}"),
            "conditions": if kind == "recommendation" { serde_json::json!("a > b") } else { serde_json::Value::Null },
        })
    };
    let mut advice = one("recommendation", 2, "scale", "interrupts");
    advice["order"] = serde_json::json!({ "do": "scale", "memory_mib": 256 });
    let repair = one("repair", 1, "roll_back", "discards");
    fake.ok(
        "/v1/approvals",
        serde_json::json!([
            repair,
            advice,
            one("measure", 3, "lock_account", "interrupts")
        ]),
    );
    fake.ok("/v1/approvals", serde_json::json!([repair, advice]));
    fake.ok("/v1/approvals", serde_json::json!([]));
    // What was done meanwhile, by itself or not.
    let done = |state: &str, by: Option<&str>| {
        serde_json::json!({
            "id": 9, "subject": "app shop", "app": "app_1", "fault": "crash_loop",
            "symptom": "it stops", "since": "2026-12-26T03:00:00Z", "confidence": 90,
            "evidence": [], "action": "restart", "risk": "interrupts", "needs": null,
            "state": state, "created_at": "2026-12-26T03:00:00Z", "decided_by": by,
            "started_at": null, "ended_at": null, "outcome": "started again ".repeat(12)
        })
    };
    let states = [
        "asked",
        "running",
        "done",
        "failed",
        "impossible",
        "refused",
    ];
    let mut mended: Vec<_> = states.map(|state| done(state, None)).into();
    mended.push(done("done", Some("usr_1")));
    fake.ok("/v1/repairs?limit=20", serde_json::json!(mended));
    let (mut d, ctx) = signed_in(&fake);
    assert_eq!(count(&fake, "GET", "/v1/approvals"), 1, "at the sign-in");
    d.open(Screen::Approvals);
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    let Load::Loaded(all) = d.approvals.waiting.clone() else {
        panic!("{:?}", d.approvals.waiting);
    };
    assert_eq!(all.len(), 2);
    assert!(matches!(&d.approvals.mended, Load::Loaded(all) if all.len() == 7));
    // Nothing is sent before it is chosen, nor for another one.
    d.answer_approval(&all[0]);
    d.approvals.answering = Some((all[1].answer.clone(), true));
    d.answer_approval(&all[0]);
    assert_eq!(count(&fake, "POST", "/v1/repairs/1"), 0);
    narrow(&mut d, &ctx);
    fake.ok("/v1/recommendations/2", serde_json::json!({}));
    d.answer_approval(&all[1]);
    d.answer_approval(&all[1]);
    assert_eq!(count(&fake, "POST", "/v1/recommendations/2"), 1, "once");
    assert_eq!(
        sent(&fake, "POST", "/v1/recommendations/2"),
        serde_json::json!({ "decision": "approve", "conditions": "a > b" })
    );
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert_eq!(d.approvals.count(), 0, "asked again");
    // Something new waits: known at once.
    fake.say(Live::Message(
        serde_json::json!({ "seq": 4, "type": "repair_changed", "app": null, "deployment": null,
            "at": "2026-12-26T10:00:00Z" })
        .to_string(),
    ));
    let before = count(&fake, "GET", "/v1/approvals");
    frame(&ctx, &mut d);
    assert_eq!(count(&fake, "GET", "/v1/approvals"), before + 1);
}

#[test]
fn an_application_is_deployed_brought_back_and_scaled_from_the_phone() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    let list = "/v1/apps/shop/deployments?limit=10";
    d.about_to(Act::Deploy);
    assert_eq!(
        count(
            &fake,
            "POST",
            "/v1/apps/shop/environments/production/deploy"
        ),
        0
    );
    narrow(&mut d, &ctx);
    fake.ok(
        "/v1/apps/shop/environments/staging/deploy",
        serde_json::json!({}),
    );
    d.acting.environment = "staging".into();
    d.act();
    d.act();
    let path = "/v1/apps/shop/environments/staging/deploy";
    assert_eq!(count(&fake, "POST", path), 1, "once");
    let before = count(&fake, "GET", list);
    frame(&ctx, &mut d);
    assert_eq!(d.acting.act, None);
    assert_eq!(count(&fake, "GET", list), before + 1, "followed below");
    // Back to an earlier version: one that can be, and that was chosen.
    d.acting.environment = "production".into();
    fake.ok(
        "/v1/apps/shop/releases?limit=10",
        serde_json::json!([
            {"version": 9, "created_at": "2026-12-26T10:00:00Z", "current": true, "blocked": null},
            {"version": 8, "created_at": "2026-12-25T10:00:00Z", "current": false, "blocked": null},
            {"version": 7, "created_at": "2026-12-24T10:00:00Z", "current": false,
             "blocked": "its image was cleaned up"}
        ]),
    );
    d.about_to(Act::Back);
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    d.act();
    assert_eq!(count(&fake, "POST", "/v1/apps/shop/rollback"), 0);
    d.acting.version = Some(8);
    d.act();
    assert_eq!(sent(&fake, "POST", "/v1/apps/shop/rollback")["version"], 8);
    frame(&ctx, &mut d);
    assert_eq!(d.said, Some((false, "not found".into())), "refused: said");
    // More of it: what it costs is known before.
    d.about_to(Act::Scale);
    d.acting.scale = ["3".into(), "512".into(), String::new()];
    let path = "/v1/apps/shop/environments/production/estimate?instances=3&memory_mib=512";
    fake.ok(
        path,
        serde_json::json!({
            "given": {"instances": 1, "memory_mib": 512, "cpu_millis": 500},
            "wanted": {"instances": 3, "memory_mib": 512, "cpu_millis": 500},
            "currency": "EUR", "measured": null,
            "now": {"usual": 3_000_000, "most": 4_000_000},
            "then": {"usual": 9_000_000, "most": 12_000_000},
            "room": {"fits": false, "refused": ["paris-1: no memory left"]}
        }),
    );
    d.estimate();
    frame(&ctx, &mut d);
    assert!(matches!(&d.acting.estimate, Load::Loaded(made) if made.wanted.instances == 3));
    narrow(&mut d, &ctx);
    d.act();
    assert_eq!(
        sent(&fake, "POST", "/v1/apps/shop/environments/production/scale"),
        serde_json::json!({ "instances": 3, "memory_mib": 512 })
    );
    // The same for another environment.
    d.acting.environment = "staging".into();
    d.acting.act = Some(crate::deploy::Act::Restart);
    d.acting.sending = false;
    d.act();
    let one = "/v1/apps/shop/restart?environment=staging";
    assert_eq!(count(&fake, "POST", one), 1);
    d.about_to(crate::deploy::Act::Back);
    let one = "/v1/apps/shop/releases?limit=10&environment=staging";
    assert_eq!(count(&fake, "GET", one), 1);
}

#[test]
fn the_menu_leaves_the_phone_to_the_page() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    narrow(&mut d, &ctx);
    assert!(!d.menu_open);
    d.menu_open = true;
    narrow(&mut d, &ctx);
    assert!(d.menu_open, "until a page is chosen");
    d.open(Screen::Overview);
    assert!(!d.menu_open);
}

#[test]
fn an_incident_is_taken_told_and_read_whole() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    let whole = |taken: Option<&str>, notes: serde_json::Value| {
        serde_json::json!({
            "id": 7, "subject": "app shop", "app": "app_1", "node": "local", "fault": "crash",
            "symptom": "crash_loop", "level": "critical", "message": "3 restarts in a minute",
            "confidence": 90, "times": 1, "started_at": "2026-12-26T09:58:00Z", "ended_at": null,
            "lasted_secs": null, "how": null, "outcome": null, "taken_by": taken,
            "taken_by_name": taken.map(|_| "Max"), "taken_at": null, "notes": notes,
            "timeline": [{"at": "2026-12-26T09:58:00Z", "level": "critical", "message": "down"}],
            "logs": ["Error: out of memory while serving the page of the shop, again and again"],
            "repairs": [{"id": 1, "action": "restart", "state": "failed",
                         "created_at": "2026-12-26T09:59:00Z", "outcome": "it crashed again"}]
        })
    };
    fake.ok("/v1/incidents/7", whole(None, serde_json::json!([])));
    let note = serde_json::json!({
        "id": 1, "by": "usr_1", "by_name": "Max", "kind": "take", "text": "more memory",
        "at": "2026-12-26T10:00:00Z"
    });
    d.open(Screen::Incident(7));
    frame(&ctx, &mut d);
    assert!(matches!(&d.incident.whole, Load::Loaded(one) if one.incident.taken_by.is_none()));
    narrow(&mut d, &ctx);
    d.incident.text = " more memory ".into();
    fake.ok(
        "/v1/incidents/7",
        whole(Some("usr_1"), serde_json::json!([note])),
    );
    d.act_on_incident("take");
    d.act_on_incident("take");
    assert_eq!(count(&fake, "POST", "/v1/incidents/7"), 1);
    assert_eq!(
        sent(&fake, "POST", "/v1/incidents/7"),
        serde_json::json!({ "action": "take", "text": "more memory" })
    );
    frame(&ctx, &mut d);
    assert!(d.incident.text.is_empty());
    assert!(matches!(&d.incident.whole, Load::Loaded(one) if one.notes.len() == 1));
    narrow(&mut d, &ctx);
}

#[test]
fn an_organisation_its_people_and_its_limits_are_managed() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    let quotas = serde_json::json!({
        "max_apps": 5, "max_instances": null, "max_members": null, "max_projects": null
    });
    let acme = serde_json::json!({
        "id": "org_1", "name": "acme", "title": "Acme and its friends of the whole world",
        "created_at": "2026-12-01T00:00:00Z", "quotas": quotas
    });
    let mut whole = acme.clone();
    whole["usage"] = serde_json::json!({ "apps": 2, "members": 2, "projects": 1 });
    whole["projects"] = serde_json::json!([{ "id": "prj_1", "name": "main",
        "organization": "org_1", "created_at": "2026-12-01T00:00:00Z" }]);
    let member = serde_json::json!({
        "user": "usr_2", "name": "Lou", "email": "lou@example.com", "role": "developer",
        "given_at": "2026-12-01T00:00:00Z", "given_by": null
    });
    let invitation = serde_json::json!({
        "id": 4, "email": "sam@example.com", "role": "viewer", "created_by": null,
        "created_at": "2026-12-01T00:00:00Z", "expires_at": "2026-12-08T00:00:00Z"
    });
    for _ in 0..8 {
        fake.ok("/v1/organizations", serde_json::json!([acme.clone()]));
        fake.ok("/v1/organizations/acme", whole.clone());
        fake.ok(
            "/v1/organizations/acme/members",
            serde_json::json!([member.clone()]),
        );
    }
    let pages = "/v1/organizations/acme/status-pages";
    let page = serde_json::json!({ "name": "acme", "title": "Acme", "path": "/status/acme",
        "apps": [{ "app": "shop", "title": "" }], "notice": null, "noticed_at": null });
    let pages_now = serde_json::json!({ "pages": [page], "apps": ["blog", "shop"] });
    for _ in 0..8 {
        fake.ok(pages, pages_now.clone());
    }
    let invitations = "/v1/organizations/acme/invitations";
    fake.ok(invitations, serde_json::json!([invitation.clone()]));
    d.open(Screen::Organizations);
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    d.show_organization("acme");
    frame(&ctx, &mut d);
    d.organizations.changing = Some(("usr_2".into(), "admin".into()));
    d.organizations.limits = Some(["5".into(), String::new(), "x".into(), String::new()]);
    narrow(&mut d, &ctx);
    // Invited: the link to send is shown, once.
    let mut made = invitation.clone();
    made["token"] = "hxi_new".into();
    fake.answer(invitations, Ok(made.to_string()));
    fake.ok(invitations, serde_json::json!([invitation]));
    d.organizations.invite = (" sam@example.com ".into(), "viewer".into());
    d.invite();
    assert_eq!(
        sent(&fake, "POST", invitations),
        serde_json::json!({ "email": "sam@example.com", "role": "viewer" })
    );
    frame(&ctx, &mut d);
    let given = d.managing.given.clone();
    assert_eq!(given, Some((Screen::Organizations, "hxi_new".into())));
    narrow(&mut d, &ctx);
    // The page that everybody reads, written; closed once it is there.
    let shown = |app: &str| crate::status_pages::Shown {
        app: app.into(),
        title: String::new(),
    };
    d.organizations.writing = Some(crate::status_pages::Writing {
        page: crate::status_pages::Page {
            name: "acme".into(),
            title: "Acme".into(),
            path: "/status/acme".into(),
            apps: vec![shown("shop")],
            notice: None,
        },
        there: false,
        sent: false,
    });
    narrow(&mut d, &ctx);
    if let Some(typed) = &mut d.organizations.writing {
        typed.page.apps.push(shown("blog"));
    }
    narrow(&mut d, &ctx);
    fake.ok(
        "/v1/organizations/acme/status-pages/acme",
        pages_now.clone(),
    );
    d.write_status_page();
    assert_eq!(
        sent(&fake, "PUT", "/v1/organizations/acme/status-pages/acme"),
        serde_json::json!({ "title": "Acme", "notice": null, "apps": [
            { "app": "shop", "title": "" }, { "app": "blog", "title": "" }
        ] })
    );
    assert!(d.organizations.writing.is_some());
    frame(&ctx, &mut d);
    assert_eq!(d.organizations.writing, None);
    // Answered once one is elsewhere: nothing of it is shown there.
    fake.answer("/v1/organizations/acme/members/usr_2", Ok(String::new()));
    let path = "/v1/organizations/acme/members/usr_2".to_owned();
    d.manage("DELETE", path, None);
    d.open(Screen::Overview);
    d.said = None;
    frame(&ctx, &mut d);
    assert_eq!((d.said.clone(), d.managing.sending), (None, false));
}

#[test]
fn the_log_the_plugins_and_the_updates_are_read() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    let entry = |seq: usize| {
        serde_json::json!({
            "seq": seq, "at": "2026-12-26T10:00:00Z", "actor": {"user": "usr_1"},
            "action": "app.deploy", "target": "shop", "app": "app_1", "details": {},
            "ip": "2001:db8:85a3:8d3:1319:8a2e:370:7348", "hash": "00"
        })
    };
    let read = |from: usize, many: usize| {
        serde_json::Value::from((0..many).map(|i| entry(from - i)).collect::<Vec<_>>())
    };
    fake.ok("/v1/audit?limit=50", read(100, 50));
    fake.ok("/v1/audit?limit=50&before=51", read(50, 10));
    fake.ok(
        "/v1/audit/integrity",
        serde_json::json!({ "intact": false, "entries": 100, "problems": ["entry 12 was changed"],
            "head": {"seq": 100, "hash": "00"}, "copy": null }),
    );
    d.open(Screen::Journal);
    frame(&ctx, &mut d);
    assert!(d.journal.more);
    d.ask_journal(true);
    d.ask(
        Key::JournalChecked,
        "GET",
        "/v1/audit/integrity".into(),
        None,
    );
    frame(&ctx, &mut d);
    assert!(matches!(&d.journal.entries, Load::Loaded(all) if all.len() == 60));
    assert!(!d.journal.more);
    narrow(&mut d, &ctx);
    fake.ok("/v1/audit?limit=50&action=user.lock", serde_json::json!([]));
    d.journal.action = "user.lock".into();
    d.ask_journal(false);
    frame(&ctx, &mut d);
    assert!(matches!(&d.journal.entries, Load::Loaded(all) if all.is_empty()));
    // The plugins, and what one asks for before it is let in.
    fake.ok(
        "/v1/plugins",
        serde_json::json!({
            "enabled": true, "ready": true, "why_not": null, "adapters": [], "revocations": [],
            "plugins": [{
                "name": "matrix", "version": "1.2.0", "publisher": "example.org", "kind": "channel",
                "summary": "Tells a room of Matrix what goes wrong", "status": "changed",
                "permissions": ["net:matrix.example.org:443"], "problem": "its file was changed",
                "digest": "aa", "key": "k", "approved_at": "2026-12-01T00:00:00Z",
                "approved_by": "usr_1", "last_error": null, "last_run_at": null
            }],
            "packages": [{
                "file": "gotify.hxp", "digest": "bb", "installed": false, "name": "gotify",
                "version": "0.3.0", "publisher": "example.org", "key": "k", "summary": null,
                "permissions": ["net:gotify.example.org:443", "secret:gotify_token"],
                "new_permissions": [], "problem": null
            }]
        }),
    );
    fake.ok(
        "/v1/updates",
        serde_json::json!({ "version": "0.2.0", "signed": true, "preparation": {
            "version": "0.3.0", "phase": "failed", "signed": true, "backup": "bkp_1",
            "nodes": [{"node": "paris-1", "from": "0.2.0", "state": "failed", "note": "no space left"}],
            "error": "paris-1 did not come back", "started_at": "2026-12-26T10:00:00Z", "ended_at": null
        }}),
    );
    d.open(Screen::Extensions);
    frame(&ctx, &mut d);
    assert!(matches!(&d.extensions.plugins, Load::Loaded(all) if all.packages.len() == 1));
    assert!(matches!(&d.extensions.updates, Load::Loaded(Some(all)) if all.version == "0.2.0"));
    d.managing.armed = Some("bb".into());
    narrow(&mut d, &ctx);
}

#[test]
fn an_account_is_locked_and_let_in_again() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    let users = serde_json::json!([
        {"id": "usr_1", "name": "Max", "email": "max@example.com", "role": "owner", "disabled": false,
         "two_factor": true, "service": false, "created_at": "2026-12-01T00:00:00Z"},
        {"id": "usr_2", "name": "Lou", "email": "lou.with.a.long.name@example.com", "role": "developer",
         "disabled": true, "two_factor": true, "service": false, "created_at": "2026-12-01T00:00:00Z"}
    ]);
    fake.ok("/v1/users", users.clone());
    d.open(Screen::Users);
    frame(&ctx, &mut d);
    d.user_changed = Some(("usr_2".into(), "admin".into()));
    narrow(&mut d, &ctx);
    fake.ok("/v1/users/usr_2", users[1].clone());
    let body = serde_json::json!({ "disabled": false });
    d.manage("PATCH", "/v1/users/usr_2".into(), Some(body.clone()));
    d.manage("PATCH", "/v1/users/usr_2".into(), Some(body));
    assert_eq!(count(&fake, "PATCH", "/v1/users/usr_2"), 1, "once");
    let before = count(&fake, "GET", "/v1/users");
    frame(&ctx, &mut d);
    assert_eq!(count(&fake, "GET", "/v1/users"), before + 1);
}

#[test]
fn an_application_is_set_and_deleted_once_its_name_is_typed() {
    let fake = server();
    let (mut d, ctx) = on_shop(&fake);
    fake.ok(
        "/v1/apps/shop/autoscaling",
        serde_json::json!({
            "enabled": true, "cpu_high_percent": 75, "cpu_low_percent": 25, "out_after_secs": 60,
            "in_after_secs": 600, "cooldown_secs": 120, "last_change_at": null, "note": "",
            "bounds": {"min_instances": 1, "max_instances": 4}
        }),
    );
    fake.ok(
        "/v1/apps/shop/canary",
        serde_json::json!({ "canary": {"version": 9, "percent": 10, "requests": 1200, "errors": 3,
            "p95_ms": 80} }),
    );
    let need = |key: &str, value: &str, required: bool, decision: serde_json::Value| {
        serde_json::json!({ "key": key, "area": "env", "reason": "read by src/main.rs",
            "value": value, "required": required, "decision": decision })
    };
    let decided = serde_json::json!({ "choice": "accepted", "value": null, "decided_by": null,
        "decided_at": "2026-12-26T10:00:00Z" });
    fake.ok(
        "/v1/apps/shop/needs",
        serde_json::json!({ "commit": "abc", "proposed_at": null, "unused": [], "items": [
            need("env.PAYMENT_WEBHOOK_SECRET_OF_THE_SHOP", "", true, serde_json::Value::Null),
            need("env.LOG_LEVEL", "info", false, serde_json::Value::Null),
            need("env.PORT", "8080", true, decided),
            { "key": "secret.API_KEY", "area": "secret", "reason": "read by src/pay.rs",
              "value": "", "required": true, "decision": null, "own": true },
            { "key": "hours.clean", "area": "hour", "reason": "clean in render.yaml",
              "value": "0 3 * * * python manage.py clean --everything --of-the-last-month",
              "required": false, "decision": { "choice": "modified",
                "value": "0 4 * * * python manage.py clean" } },
            { "key": "app.root", "area": "folder", "value": "applications/shop-frontend",
              "reason": "the repository holds several applications", "required": false,
              "choices": ["applications/shop-backend", "applications/shop-frontend", "workers"],
              "decision": null }
        ]}),
    );
    fake.ok(
        "/v1/apps/shop/previews",
        serde_json::json!([{
            "number": 12, "head_branch": "a-new-page-for-the-shop", "head_commit": "abc",
            "environment": "pr-12", "health": "live", "url": "https://pr-12.shop.example.com",
            "error": null, "updated_at": "2026-12-26T10:00:00Z", "expires_at": "2027-01-02T10:00:00Z"
        }]),
    );
    fake.ok(
        "/v1/apps/shop/volumes",
        serde_json::json!({ "quota": {"level": "near", "quota": 1_073_741_824, "used": 966_367_641},
            "volumes": [{"name": "uploads", "bytes": 966_367_641, "files": 12, "path": "/data"}] }),
    );
    let on_nodes = "/v1/apps/shop/nodes";
    let there = |chosen: serde_json::Value| serde_json::json!({ "override": chosen, "running": false, "mode": "native", "online": 2 });
    fake.ok(on_nodes, there(serde_json::Value::Null));
    fake.ok(
        "/v1/apps/shop/environments",
        serde_json::json!([
            { "id": "env_1", "name": "production", "current_release": "rel_1", "settings": {} },
            { "id": "env_2", "name": "staging", "current_release": null, "settings": {
                "branch": "a-branch-with-a-long-name", "auto_deploy": false, "memory_mib": 256,
                "env": { "LOG_LEVEL": "debug" } } }]),
    );
    fake.ok(
        "/v1/apps/shop/access",
        serde_json::json!([{ "user": "usr_2", "email": "a-very-long-name@example.com",
            "name": "Someone with a long name", "role": "developer", "environment": "staging",
            "given_at": "2026-12-26T10:00:00Z", "given_by": null }]),
    );
    let link = |name: &str| serde_json::json!({ "app": "app_2", "name": name, "since": "2026-12-26T10:00:00Z" });
    fake.ok(
        "/v1/apps/shop/network",
        serde_json::json!({ "app": "app_1", "between_apps": "restricted", "enforced": true,
            "service_port": 24600, "variable": "HOSTRIX_SERVICE_SHOP", "pending": null,
            "reaches": [link("the-long-name-of-an-api")], "reached_by": [link("blog")] }),
    );
    let how = serde_json::json!({ "override": null, "current": { "release": "rel_1",
        "version": 8, "mode": "native", "decided_by": "hostrix",
        "reasons": ["the stack node runs natively, without any container of its own"] } });
    fake.ok("/v1/apps/shop/mode", how.clone());
    let replaced = |chosen: serde_json::Value| serde_json::json!({ "override": chosen, "running": "zero_downtime" });
    fake.ok("/v1/apps/shop/strategy", replaced(serde_json::Value::Null));
    d.open_tab(AppTab::Settings);
    frame(&ctx, &mut d);
    assert!(matches!(&d.settings.on_nodes, Load::Loaded(at) if at.online == 2));
    assert!(matches!(&d.settings.canary, Load::Loaded(Some(canary)) if canary.version == 9));
    assert!(matches!(&d.settings.volumes, Load::Loaded(kept) if kept.volumes.len() == 1));
    let Load::Loaded(now) = d.settings.autoscale.clone() else {
        panic!("{:?}", d.settings.autoscale);
    };
    let scaled = now.clone();
    d.settings.changed = Some(crate::settings::Autoscale {
        cpu_high_percent: 60,
        ..now
    });
    let port = "env.PAYMENT_WEBHOOK_SECRET_OF_THE_SHOP";
    d.settings.typed = Some((port.into(), "a value".into()));
    narrow(&mut d, &ctx);
    // All a volume holds: a file, at an address of its own.
    let link = "/v1/apps/shop/volumes/uploads/link";
    fake.ok(
        link,
        serde_json::json!({
            "path": "/v1/downloads/hxf_2", "url": null, "name": "shop-uploads.tar.gz",
            "until": "2026-12-30T06:00:00Z",
        }),
    );
    d.take_volume("shop", "uploads");
    d.receive();
    let at = d.to_open.take().unwrap();
    assert!(at.ends_with("/v1/downloads/hxf_2"), "{at}");
    assert_eq!(count(&fake, "POST", link), 1);
    assert!(d.settings.typed.is_some(), "what is typed stays");
    let Load::Loaded(needs) = &d.settings.needs else {
        panic!("{:?}", d.settings.needs);
    };
    let titles: Vec<String> = needs.items.iter().map(|need| need.title()).collect();
    assert_eq!(titles[1], "Variable LOG_LEVEL");
    assert_eq!(titles[4], "At fixed hours (UTC): clean");
    assert_eq!(titles[5], "Folder of the application in its repository");
    assert_eq!(needs.items[5].choices.len(), 3);
    let Load::Loaded(all) = d.settings.places.all.clone() else {
        panic!("{:?}", d.settings.places.all);
    };
    let staging = all[1].clone();
    // Someone else works on it, on one environment; another gets a role.
    let (access, network) = ("/v1/apps/shop/access", "/v1/apps/shop/network");
    assert!(matches!(&d.settings.access, Load::Loaded(all) if all.len() == 1));
    let Load::Loaded(all) = d.settings.access.clone() else {
        panic!("{:?}", d.settings.access);
    };
    d.take_access("shop", &all[0]);
    let one = format!("{access}/usr_2?environment=staging");
    assert_eq!(count(&fake, "DELETE", &one), 1);
    frame(&ctx, &mut d);
    d.settings.person.email = " ana@example.com ".into();
    narrow(&mut d, &ctx);
    d.give_access("shop");
    assert_eq!(
        sent(&fake, "PUT", &format!("{access}/ana%40example.com")),
        serde_json::json!({ "role": "developer" })
    );
    frame(&ctx, &mut d);
    assert!(d.settings.person.email.is_empty());
    d.link_apps("shop", "api", true);
    assert_eq!(count(&fake, "PUT", &format!("{network}/reaches/api")), 1);
    frame(&ctx, &mut d);
    // How many there may be, alone, then with when they come and go.
    let now = scaled;
    let mut next = now.clone();
    next.bounds.max_instances = 2;
    let bounds = "/v1/apps/shop/environments/production/bounds";
    d.keep_autoscale("shop", &now, &next);
    assert_eq!(
        sent(&fake, "PUT", bounds),
        serde_json::json!({ "min_instances": 1, "max_instances": 2 })
    );
    frame(&ctx, &mut d);
    assert_eq!(count(&fake, "PUT", "/v1/apps/shop/autoscaling"), 0);
    next.cpu_high_percent = 60;
    d.keep_autoscale("shop", &now, &next);
    let kept = sent(&fake, "PUT", "/v1/apps/shop/autoscaling");
    assert_eq!(
        (&kept["cpu_high_percent"], kept.get("bounds")),
        (&60.into(), None)
    );
    assert_eq!(count(&fake, "PUT", bounds), 2);
    frame(&ctx, &mut d);
    // Another branch, another repository.
    let Load::Loaded(detail) = d.app.clone() else {
        panic!("{:?}", d.app);
    };
    let typed = |what: &str, branch: &str, auto: bool| crate::places::Typed {
        what: what.into(),
        branch: branch.into(),
        auto,
        bare: false,
    };
    let app = "/v1/apps/shop";
    let had = detail.app.repository.clone().unwrap_or_default();
    d.settings.places.source = Some(typed(&had, "next", true));
    narrow(&mut d, &ctx);
    d.follow_source("shop");
    assert_eq!(
        sent(&fake, "PATCH", app),
        serde_json::json!({ "auto_deploy": true, "branch": "next" })
    );
    frame(&ctx, &mut d);
    d.settings.places.source = Some(typed(" max/other ", &detail.app.branch, false));
    d.follow_source("shop");
    assert_eq!(
        sent(&fake, "PUT", &format!("{app}/repository")),
        serde_json::json!({ "repository": "max/other" }),
        "its own branch"
    );
    frame(&ctx, &mut d);
    // Its other environments: what is not shown is kept.
    let places = format!("{app}/environments");
    d.settings.places.new = typed(" qa ", "", true);
    d.add_place("shop");
    assert_eq!(
        sent(&fake, "POST", &places),
        serde_json::json!({ "name": "qa", "auto_deploy": true, "from": "production" })
    );
    frame(&ctx, &mut d);
    d.settings.places.changed = Some(typed("staging", "develop", true));
    narrow(&mut d, &ctx);
    d.change_place("shop", &staging);
    assert_eq!(
        sent(&fake, "PUT", &format!("{places}/staging")),
        serde_json::json!({ "branch": "develop", "auto_deploy": true,
            "memory_mib": 256, "env": { "LOG_LEVEL": "debug" } })
    );
    frame(&ctx, &mut d);
    // Closed for works, then opened again.
    let door = format!("{places}/production/closed");
    let since = "2026-12-24T07:00:00Z";
    let shut = serde_json::json!({ "message": "Back at noon.", "since": since });
    fake.ok(&door, shut.clone());
    let mut detail = detail;
    detail.environments = vec![crate::model::Environment {
        id: "env_1".into(),
        name: "production".into(),
        closed: serde_json::from_value(shut).unwrap(),
        locked_since: Some(since.into()),
    }];
    d.app = Load::Loaded(detail);
    narrow(&mut d, &ctx);
    d.close_site("shop", "production", " Back at noon. ");
    assert_eq!(
        sent(&fake, "PUT", &door),
        serde_json::json!({ "message": "Back at noon." })
    );
    frame(&ctx, &mut d);
    fake.answer(&door, Ok(String::new()));
    d.open_site("shop", "production");
    assert_eq!(count(&fake, "DELETE", &door), 1);
    frame(&ctx, &mut d);
    // Its visitors asked for a password, then for none.
    let lock = format!("{places}/production/password");
    fake.ok(&lock, serde_json::json!({ "locked_since": since }));
    d.lock_site("shop", "production", " open sesame ");
    assert_eq!(
        sent(&fake, "PUT", &lock),
        serde_json::json!({ "password": "open sesame" })
    );
    frame(&ctx, &mut d);
    fake.answer(&lock, Ok(String::new()));
    d.unlock_site("shop", "production");
    assert_eq!(count(&fake, "DELETE", &lock), 1);
    frame(&ctx, &mut d);
    // The address that deploys it, shown once, then taken back.
    let hook = format!("{places}/production/hook");
    let token = "hxd_0123";
    let made = serde_json::json!({ "token": token, "url": null, "since": since });
    fake.ok(&hook, made);
    d.hang("shop", "production");
    assert_eq!(count(&fake, "PUT", &hook), 1);
    frame(&ctx, &mut d);
    assert_eq!(d.managing.given.as_ref().unwrap().1, token);
    d.settings.places.all = Load::Loaded(vec![crate::places::Place {
        name: "production".into(),
        current_release: None,
        settings: Default::default(),
        hook: Some(crate::places::Hook {
            since: since.into(),
            used_at: None,
        }),
    }]);
    narrow(&mut d, &ctx);
    fake.answer(&hook, Ok(String::new()));
    d.unhang("shop", "production");
    assert_eq!(count(&fake, "DELETE", &hook), 1);
    frame(&ctx, &mut d);
    // In a container: confirmed first. Little by little, at the next version.
    let (mode, strategy) = ("/v1/apps/shop/mode", "/v1/apps/shop/strategy");
    d.settings.mode_wanted = Some(Some("container".into()));
    narrow(&mut d, &ctx);
    assert_eq!(count(&fake, "POST", mode), 0);
    fake.ok(mode, how.clone());
    d.choose_mode("shop", Some("container"));
    assert_eq!(
        sent(&fake, "POST", mode),
        serde_json::json!({ "mode": "container" })
    );
    fake.ok(mode, how);
    frame(&ctx, &mut d);
    assert_eq!(d.settings.mode_wanted, None);
    fake.ok(strategy, replaced("canary".into()));
    d.choose_strategy("shop", Some("canary"));
    assert_eq!(
        sent(&fake, "PUT", strategy),
        serde_json::json!({ "strategy": "canary" })
    );
    fake.ok(strategy, replaced("canary".into()));
    narrow(&mut d, &ctx);
    assert!(
        matches!(&d.settings.strategy, Load::Loaded(s) if s.chosen.as_deref() == Some("canary"))
    );
    // On the nodes too, whatever its repository says.
    fake.ok(on_nodes, there(true.into()));
    d.choose_nodes("shop", Some(true));
    assert_eq!(
        sent(&fake, "PUT", on_nodes),
        serde_json::json!({ "nodes": true })
    );
    fake.ok(on_nodes, there(true.into()));
    narrow(&mut d, &ctx);
    // Another value than the one proposed, then the first question again.
    let path = "/v1/apps/shop/needs/env.LOG_LEVEL";
    fake.ok(path, serde_json::json!({}));
    let debug = serde_json::json!({ "choice": "modified", "value": "debug" });
    d.decide_need("shop", "env.LOG_LEVEL", Some(debug.clone()));
    assert_eq!(sent(&fake, "PUT", path), debug);
    frame(&ctx, &mut d);
    assert!(d.settings.decided && d.settings.typed.is_none());
    // Its database, made from here, then followed until it is ready.
    let made = "/v1/apps/shop/needs/database";
    fake.ok(made, serde_json::json!({ "variable": "DATABASE_URL" }));
    d.make_database("shop", "service.postgresql", Some("acme"));
    assert_eq!(count(&fake, "POST", made), 1);
    frame(&ctx, &mut d);
    let before = count(&fake, "GET", "/v1/apps/shop/needs");
    let own = |ready: bool| {
        serde_json::json!({ "commit": null, "proposed_at": null, "unused": [], "items": [
            { "key": "service.postgresql", "area": "service", "reason": "pg is a dependency",
              "value": "DATABASE_URL", "required": false, "decision": null, "database":
                { "engine": "postgresql", "name": "shop-db", "ready": ready } }] })
    };
    fake.ok("/v1/apps/shop/needs", own(false));
    d.ask_settings("shop");
    for _ in 0..4 {
        d.settings.asked_at = -10.0;
        frame(&ctx, &mut d);
    }
    assert!(count(&fake, "GET", "/v1/apps/shop/needs") > before + 1);
    fake.ok("/v1/apps/shop/needs", own(true));
    d.settings.asked_at = -10.0;
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    let settled = count(&fake, "GET", "/v1/apps/shop/needs");
    d.settings.asked_at = -10.0;
    frame(&ctx, &mut d);
    assert_eq!(count(&fake, "GET", "/v1/apps/shop/needs"), settled);
    assert!(d.settings.decided, "it may be deployed");
    let keys = "/v1/apps/shop/needs/keys";
    fake.ok(keys, serde_json::json!({ "made": ["API_KEY"] }));
    d.make_keys("shop");
    assert_eq!(count(&fake, "POST", keys), 1);
    frame(&ctx, &mut d);
    assert!(d.settings.decided);
    d.decide_need("shop", "env.LOG_LEVEL", None);
    assert_eq!(count(&fake, "DELETE", path), 1);
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    d.delete_app();
    d.settings.name = "sho".into();
    d.delete_app();
    assert_eq!(count(&fake, "DELETE", "/v1/apps/shop?confirm=shop"), 0);
    d.settings.name = "shop".into();
    fake.answer("/v1/apps/shop?confirm=shop", Ok(String::new()));
    d.delete_app();
    assert_eq!(count(&fake, "DELETE", "/v1/apps/shop?confirm=shop"), 1);
    frame(&ctx, &mut d);
    assert_eq!(d.screen, Screen::Apps);
}

#[test]
fn the_server_of_a_region_is_read_and_given_orders() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    let cluster = serde_json::json!({
        "name": "paris", "region": "france", "state": "lost", "connected": false, "orders": true,
        "software": "0.2.0", "protocol": 1, "apps": 1,
        "nodes": [{"name": "p-1", "state": "online"}, {"name": "p-2", "state": "lost"}],
        "capacity": {"cpu_millis": 3000, "memory_mib": 4096, "disk_mib": 10240, "ports": 10},
        "registered_at": "2026-12-01T00:00:00Z", "last_seen_at": "2026-12-26T10:00:00Z",
        "reported_at": "2026-12-26T10:00:00Z"
    });
    // Everywhere, at a glance.
    fake.ok("/v1/regions", serde_json::json!([]));
    fake.ok("/v1/clusters", serde_json::json!([cluster.clone()]));
    d.open(Screen::Regions);
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    let whole = serde_json::json!({
        "cluster": cluster,
        "apps": [{"id": "app_1", "name": "shop", "environment": "production", "version": 3,
                  "commit": "0123456789abcdef0123456789abcdef01234567"}],
        "orders": [{"id": "ord_1", "work": {"do": "restart", "app": "shop"}, "state": "failed",
                    "said": "no healthy instance", "asked_at": "2026-12-26T10:00:00Z",
                    "asked_by": "usr_1", "sent_at": null, "ended_at": null, "expect": null,
                    "until": "2026-12-27T10:00:00Z"}],
        "events": [{"seq": 2, "at": "2026-12-26T10:00:00Z", "kind": "crash_loop", "app": "shop",
                    "event": {}},
                   {"seq": 1, "at": "2026-12-26T10:00:00Z", "kind": "build_step", "app": "shop",
                    "event": {}}]
    });
    fake.ok("/v1/clusters/paris", whole.clone());
    d.open(Screen::Cluster("paris".into()));
    frame(&ctx, &mut d);
    let Load::Loaded(read) = d.cluster.whole.clone() else {
        panic!("{:?}", d.cluster.whole);
    };
    d.cluster.scaling = Some(("shop".into(), "production".into(), 3));
    narrow(&mut d, &ctx);
    let orders = "/v1/clusters/paris/orders";
    fake.ok(orders, serde_json::json!({}));
    d.order(&read.apps[0], "deploy", None);
    assert_eq!(
        sent(&fake, "POST", orders),
        serde_json::json!({
            "do": "deploy", "app": "shop", "environment": "production",
            "expect": "0123456789abcdef0123456789abcdef01234567"
        }),
        "not over what was deployed there since"
    );
    frame(&ctx, &mut d);
    d.order(&read.apps[0], "scale", Some(3));
    assert_eq!(sent(&fake, "POST", orders)["instances"], 3);
}

#[test]
fn what_the_network_lost_is_asked_again_when_it_is_back() {
    let fake = server();
    let (mut d, ctx) = signed_in(&fake);
    *fake.cut.lock().unwrap() = true;
    d.open(Screen::Overview);
    frame(&ctx, &mut d);
    assert!(matches!(d.status, Load::Failed(_)));
    assert_eq!(fake.kept(COPIES), None, "nothing is kept unless asked");
    *fake.cut.lock().unwrap() = false;
    let status = serde_json::json!({ "at": "2026-12-26T10:00:00Z", "level": "ok", "checks": [] });
    fake.ok("/v1/status", status);
    fake.ok("/v1/events/ticket", serde_json::json!({"ticket": "hxk_2"}));
    fake.say(Live::Closed);
    frame(&ctx, &mut d);
    *fake.now.lock().unwrap() += 60.0;
    for _ in 0..3 {
        frame(&ctx, &mut d);
    }
    assert!(matches!(&d.status, Load::Loaded(status) if status.level == "ok"));
}

const COPIES: &str = "hostrix.copies";

#[test]
fn without_the_network_one_reads_what_was_kept_and_does_nothing() {
    let fake = server();
    *fake.clock.lock().unwrap() = 1_000_000;
    let (mut d, ctx) = signed_in(&fake);
    d.open(Screen::Overview);
    frame(&ctx, &mut d);
    assert_eq!(fake.kept(COPIES), None, "nothing is kept unless asked");
    // Asked: something to read at once, without any value.
    fake.ok(
        "/v1/me",
        serde_json::json!({ "user": {"id": "usr_1", "email": "max@example.com", "name": "Max",
            "role": "owner"} }),
    );
    let status = serde_json::json!({ "at": "2026-12-26T10:00:00Z", "level": "ok", "checks": [] });
    fake.ok("/v1/status", status.clone());
    fake.ok("/v1/apps", serde_json::json!([]));
    d.set_offline(true);
    frame(&ctx, &mut d);
    let shop = serde_json::json!({
        "id": "app_1", "name": "shop", "repository": null, "branch": "main", "mode": null,
        "environments": [{ "name": "production", "settings": {"env": {"STRIPE": "sk_live"}} }],
        "domains": []
    });
    fake.ok("/v1/apps/shop", shop);
    fake.ok(
        "/v1/apps/shop/secrets",
        serde_json::json!([{ "name": "HIDDEN" }]),
    );
    d.open(Screen::App("shop".into()));
    d.open_tab(AppTab::Secrets);
    frame(&ctx, &mut d);
    let kept = fake.kept(COPIES).unwrap();
    assert!(kept.contains("app_1"));
    for never in ["sk_live", "HIDDEN", "hxs_secret"] {
        assert!(!kept.contains(never), "{never}");
    }
    // Cut: what was read is shown, with its age.
    *fake.cut.lock().unwrap() = true;
    *fake.clock.lock().unwrap() += 7_200;
    d.open(Screen::App("shop".into()));
    frame(&ctx, &mut d);
    assert!(matches!(&d.app, Load::Loaded(app) if app.app.name == "shop"));
    assert!(d.offline.away());
    narrow(&mut d, &ctx);
    // Nothing is sent, nor kept for later.
    let asked = fake.asked.lock().unwrap().len();
    d.act_on_selected("deploy");
    d.about_to(Act::Restart);
    d.act();
    assert_eq!(fake.asked.lock().unwrap().len(), asked);
    frame(&ctx, &mut d);
    assert!(matches!(&d.said, Some((false, why)) if why.contains("only read")));
    // What was never read is not made up.
    d.open(Screen::Bills);
    frame(&ctx, &mut d);
    d.open(Screen::Overview);
    frame(&ctx, &mut d);
    // Back: what is shown is asked again.
    *fake.cut.lock().unwrap() = false;
    let before = count(&fake, "GET", "/v1/status");
    fake.ok("/v1/events/ticket", serde_json::json!({"ticket": "hxk_2"}));
    fake.say(Live::Closed);
    frame(&ctx, &mut d);
    *fake.now.lock().unwrap() += 60.0;
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(!d.offline.away());
    assert_eq!(count(&fake, "GET", "/v1/status"), before + 1);
    // Signed out: erased, but the choice.
    d.sign_out();
    let kept = fake.kept(COPIES).unwrap();
    assert!(!kept.contains("app_1") && !kept.contains("usr_1"));
    assert!(d.offline.on() && !d.can_read_copies());
}

#[test]
fn the_copies_open_without_a_session_until_the_server_answers() {
    let fake = server();
    let copy = |path: &str, body: serde_json::Value| serde_json::json!({ path: { "at": 1_000_000, "body": body.to_string() } });
    let mut copies = copy(
        "/v1/status",
        serde_json::json!({ "at": "2026-12-26T10:00:00Z", "level": "ok", "checks": [] }),
    );
    let me = copy(
        "/v1/me",
        serde_json::json!({ "user": {"id": "usr_1", "email": "max@example.com", "name": "Max",
            "role": "owner"} }),
    );
    copies["/v1/me"] = me["/v1/me"].clone();
    let kept = serde_json::json!({ "on": true, "who": "usr_1", "copies": copies }).to_string();
    fake.keep(COPIES, Some(&kept));
    *fake.cut.lock().unwrap() = true;
    // Too old: a week is the most.
    *fake.clock.lock().unwrap() = 1_000_000 + 8 * 86_400;
    let mut d = Dashboard::new(fake.clone());
    d.read_copies();
    assert!(!d.offline.reading());
    *fake.clock.lock().unwrap() = 1_000_000 + 3_600;
    let ctx = egui::Context::default();
    frame(&ctx, &mut d);
    narrow(&mut d, &ctx);
    d.read_copies();
    frame(&ctx, &mut d);
    assert!(d.offline.reading() && !d.signed_in());
    assert!(matches!(&d.me, Load::Loaded(me) if me.name == "Max"));
    assert!(matches!(&d.status, Load::Loaded(status) if status.level == "ok"));
    narrow(&mut d, &ctx);
    // The server answers: one signs in, and the copies wait for that.
    *fake.cut.lock().unwrap() = false;
    fake.ok(
        "/v1/info",
        serde_json::json!({"name": "HOSTRIX", "version": "0.9.0", "uptime_secs": 60}),
    );
    *fake.now.lock().unwrap() += 60.0;
    frame(&ctx, &mut d);
    frame(&ctx, &mut d);
    assert!(!d.offline.reading() && d.notice.is_some());
    assert!(d.can_read_copies());
    // Someone else signs in: they are not theirs.
    fake.ok(
        "/v1/auth/sign-in",
        serde_json::json!({"token": "hxs_2",
            "user": {"id": "usr_2", "email": "lou@example.com", "name": "Lou", "role": "viewer"}}),
    );
    d.sign_in();
    frame(&ctx, &mut d);
    assert!(!fake.kept(COPIES).unwrap().contains("Max"));
}

#[test]
fn the_databases_of_a_server_are_turned_on_from_its_page() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let all = "/v1/server/services";
    let services = |on: bool, why: Option<&str>| {
        serde_json::json!([
            { "name": "databases", "enabled": on, "why_not": why, "room": {
                "memory_mib": 2048, "disk_mib": 5731,
                "server_memory_mib": 3900, "free_disk_mib": 11462 } },
            { "name": "objects", "enabled": false, "why_not": null, "room": null }
        ])
    };
    let off = Failure {
        status: 503,
        message: "this server runs no databases".into(),
    };
    let databases = "/v1/organizations/acme/databases";
    fake.ok(
        "/v1/organizations",
        serde_json::json!([{ "id": "org_1", "name": "acme", "title": "Acme",
            "created_at": "2026-12-23T18:00:00Z", "quotas": {} }]),
    );
    fake.answer(databases, Err(off.clone()));
    fake.answer("/v1/database-engines", Err(off));
    fake.ok(all, services(false, Some("Docker does not answer")));
    d.open(Screen::Databases);
    for _ in 0..8 {
        narrow(&mut d, &ctx);
    }
    assert!(d.databases.off, "{:?}", d.databases.all);
    assert!(d.goes_without("databases") && d.goes_without("objects"));
    assert!(d.supply.typed.is_none(), "it cannot: nothing to type");

    fake.ok(all, services(false, None));
    d.supply = crate::supply::Supply::default();
    for _ in 0..8 {
        narrow(&mut d, &ctx);
    }
    let typed = d.supply.typed.clone().unwrap();
    assert_eq!(typed, ("2".to_owned(), "5.5".to_owned()));

    // Refused: said, and asked again.
    let one = "/v1/server/services/databases";
    let busy = Failure {
        status: 409,
        message: "something is being deployed".into(),
    };
    fake.answer(one, Err(busy));
    d.turn_service("databases", true);
    narrow(&mut d, &ctx);
    assert!(d.supply.coming.is_none() && matches!(d.said, Some((false, _))));

    // Taken: hostrixd starts again, then is there with them.
    fake.ok(one, serde_json::json!({ "restarts": true }));
    d.turn_service("databases", true);
    let body = serde_json::json!({ "enabled": true, "memory_mib": 2048, "disk_mib": 5632 });
    assert_eq!(sent(&fake, "PUT", one), body);
    let away = Failure {
        status: 0,
        message: "nothing answers".into(),
    };
    fake.answer(all, Err(away));
    for _ in 0..8 {
        narrow(&mut d, &ctx);
    }
    assert!(d.supply.coming.is_some(), "waited for");
    fake.ok(all, services(true, None));
    fake.ok(databases, serde_json::json!([]));
    fake.ok("/v1/database-engines", serde_json::json!([]));
    for _ in 0..200 {
        narrow(&mut d, &ctx);
        if d.supply.coming.is_none() {
            break;
        }
    }
    assert!(d.supply.coming.is_none() && !d.goes_without("databases"));
    assert!(matches!(d.said, Some((true, _))), "{:?}", d.said);
}

#[test]
fn what_is_typed_goes_on_while_the_page_changes_above() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    d.open(Screen::Users);
    narrow(&mut d, &ctx);
    let typing = |d: &mut Dashboard, text: &str, at: Option<egui::Pos2>| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at.unwrap_or_default(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut events = vec![egui::Event::Text(text.into())];
        if let Some(at) = at {
            events = vec![egui::Event::PointerMoved(at), button(true), button(false)];
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(320.0, 2000.0),
            )),
            events,
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| d.show(ui));
        output.textures_delta.clear();
        output.shapes
    };
    let shapes = typing(&mut d, "", None);
    let field = shapes.iter().find_map(|one| match &one.shape {
        egui::Shape::Text(text) if text.galley.text() == "e-mail" => Some(text.pos),
        _ => None,
    });
    let field = field.unwrap() + egui::vec2(20.0, 8.0);
    typing(&mut d, "", Some(field));
    typing(&mut d, "a", None);
    // A message, then none; a list that is there, then asked again.
    d.said = Some((false, "no".into()));
    typing(&mut d, "b", None);
    d.said = None;
    typing(&mut d, "c", None);
    d.users = Load::Loading;
    typing(&mut d, "d", None);
    typing(&mut d, "e", None);
    assert_eq!(d.user_form.email, "abcde");
}

#[test]
fn nothing_typed_in_a_field_follows_in_the_next_one() {
    let fake = server();
    let mut d = Dashboard::new(fake.clone());
    let ctx = egui::Context::default();
    // A page drawn twice before it is shown, as egui does to place things.
    let height = std::cell::Cell::new(844.0);
    let twice = |d: &mut Dashboard, at: Option<egui::Pos2>| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at.unwrap_or_default(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let events = at.map(|at| vec![egui::Event::PointerMoved(at), button(true), button(false)]);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(390.0, height.get()),
            )),
            events: events.unwrap_or_default(),
            ..egui::RawInput::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            d.show(ui);
            if ui.ctx().current_pass_index() == 0 {
                ui.ctx().request_discard("to be placed");
            }
        });
        output.textures_delta.clear();
        output
    };
    twice(&mut d, None);
    let page = twice(&mut d, None);
    let under = |label: &str| {
        let place = page.shapes.iter().find_map(|one| match &one.shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos),
            _ => None,
        });
        place.unwrap() + egui::vec2(20.0, 38.0)
    };
    // What the browser keeps of a field is forgotten when another is
    // touched, and only then: it hides the keyboard of a phone.
    let forgets = |output: egui::FullOutput| {
        let ime = output.platform_output.ime;
        ime.map(|ime| (ime.purpose, ime.should_interrupt_composition))
    };
    let (email, password) = (under("E-mail"), under("Password"));
    use egui::IMEPurpose::{Normal, Password};
    assert_eq!(forgets(twice(&mut d, Some(email))), Some((Normal, true)));
    assert_eq!(forgets(twice(&mut d, None)), Some((Normal, false)));
    assert_eq!(
        forgets(twice(&mut d, Some(password))),
        Some((Password, true))
    );
    assert_eq!(forgets(twice(&mut d, None)), Some((Password, false)));
    // Still to be done when the field touched was not on the screen yet.
    let now = ctx.memory(egui::Memory::focused).unwrap();
    twice(&mut d, Some(email));
    let other = ctx.memory(egui::Memory::focused).unwrap();
    ctx.memory_mut(|memory| memory.request_focus(now));
    twice(&mut d, None);
    height.set(1.0);
    ctx.memory_mut(|memory| memory.request_focus(other));
    assert_eq!(forgets(twice(&mut d, None)), None);
    height.set(844.0);
    assert_eq!(forgets(twice(&mut d, None)), Some((Normal, true)));
    assert_eq!(forgets(twice(&mut d, None)), Some((Normal, false)));
}

#[test]
fn what_an_action_said_is_seen_wherever_the_page_is() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let below = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("said-below"));
    let shown = |ctx: &egui::Context| ctx.memory(|m| m.areas().visible_last_frame(&below));
    // Its place is at the top of this page, on the screen.
    d.open(Screen::Users);
    d.said = Some((false, "it does not answer".into()));
    narrow(&mut d, &ctx);
    assert!(!shown(&ctx));
    // Out of sight there.
    d.open(Screen::Overview);
    d.said = Some((
        false,
        "it does not answer, and says so with many words".into(),
    ));
    narrow(&mut d, &ctx);
    assert!(shown(&ctx));
    d.said = None;
    narrow(&mut d, &ctx);
    assert!(!shown(&ctx));
}

#[test]
fn the_owner_chooses_who_people_sign_in_with() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let path = "/v1/server/sign-in";
    let provided = |one: serde_json::Value| {
        serde_json::json!({ "provider": one, "why_not": null,
            "callback": "https://hostrix.example.com/" })
    };
    let refused = Failure {
        status: 403,
        message: "for the owners".into(),
    };
    fake.answer(path, Err(refused));
    d.open(Screen::Users);
    narrow(&mut d, &ctx);
    assert_eq!(d.provider.seen, Load::NotAsked, "nothing for the others");

    fake.ok(path, provided(serde_json::Value::Null));
    d.open(Screen::Users);
    for kind in ["", "Google", "GitLab", "Microsoft", "Another one"] {
        d.provider.kind = kind.into();
        narrow(&mut d, &ctx);
        assert_eq!(d.provider.body(), None, "{kind}: not enough");
    }
    d.provider.client_id = " hostrix ".into();
    d.provider.trust = true;
    d.provider.kind = "Google".into();
    let google = d.provider.body().unwrap();
    assert_eq!(google["issuer"], "https://accounts.google.com");
    assert_eq!(google["trust_unverified_email"], false, "it says it");
    d.provider.kind = "Microsoft".into();
    assert_eq!(d.provider.body(), None, "its tenant");
    d.provider.place = "0f1e".into();
    d.provider.secret = "s3cr3t".into();
    let body = serde_json::json!({ "name": "Microsoft", "client_id": "hostrix",
        "issuer": "https://login.microsoftonline.com/0f1e/v2.0",
        "client_secret": "s3cr3t", "trust_unverified_email": true });

    // Refused: what is typed stays.
    let silent = Failure {
        status: 400,
        message: "it does not answer".into(),
    };
    fake.answer(path, Err(silent));
    d.choose_provider();
    assert_eq!(sent(&fake, "PUT", path), body);
    narrow(&mut d, &ctx);
    assert!(matches!(d.said, Some((false, _))) && !d.provider.secret.is_empty());
    let one = serde_json::json!({ "name": "Microsoft", "client_id": "hostrix", "secret": true,
        "issuer": "https://login.microsoftonline.com/0f1e/v2.0", "trust_unverified_email": true });
    fake.ok(path, provided(one.clone()));
    d.choose_provider();
    fake.ok(path, provided(one));
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    assert!(d.provider.secret.is_empty(), "no longer here");
    assert!(matches!(&d.provider.seen, Load::Loaded(now) if now.provider.is_some()));
    fake.answer(path, Ok(String::new()));
    d.forget_provider();
    assert_eq!(count(&fake, "DELETE", path), 1);
}

#[test]
fn a_machine_is_added_to_the_nodes_with_one_line() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let (all, nodes) = ("/v1/server/services", "/v1/nodes");
    let services = |on: bool| {
        serde_json::json!([
            { "name": "cluster", "enabled": on, "why_not": null, "room": null }
        ])
    };
    let node = |name: &str| {
        serde_json::json!({ "name": name, "state": "online", "instances": 0,
            "held": null, "software": "0.9.0", "last_seen_at": "2026-12-20T18:00:00Z",
            "labels": {}, "capacity": {}, "protocol": 1,
            "registered_at": "2026-12-01T00:00:00Z" })
    };
    let alone = Failure {
        status: 503,
        message: "this server takes no node yet".into(),
    };
    fake.answer(nodes, Err(alone));
    fake.ok(all, services(false));
    d.open(Screen::Nodes);
    for _ in 0..4 {
        narrow(&mut d, &ctx);
    }
    assert!(!d.has("cluster"));

    // Turned on: hostrixd starts again with it.
    let one = "/v1/server/services/cluster";
    fake.ok(one, serde_json::json!({ "restarts": true }));
    d.turn_service("cluster", true);
    assert_eq!(
        sent(&fake, "PUT", one),
        serde_json::json!({ "enabled": true })
    );
    fake.ok(all, services(true));
    fake.ok(nodes, serde_json::json!([]));
    for _ in 0..200 {
        narrow(&mut d, &ctx);
        if d.supply.coming.is_none() {
            break;
        }
    }
    fake.ok(all, services(true));
    fake.ok(nodes, serde_json::json!([]));
    for _ in 0..4 {
        narrow(&mut d, &ctx);
    }
    assert!(d.has("cluster"), "{:?}", d.supply);

    // A name first; then the line, that waits for the machine.
    let asked = "/v1/nodes/invitations";
    d.joining.name = "Not A Name".into();
    d.invite_node();
    assert_eq!(count(&fake, "POST", asked), 0);
    d.joining.name = "paris-1".into();
    d.joining.databases = true;
    let line = format!(
        "curl -fsSL https://raw.example.com/install.sh | HOSTRIX_DOCKER=1 HOSTRIX_JOIN=hostrix.example.com/hxn_{} bash",
        "a".repeat(43)
    );
    fake.ok(
        asked,
        serde_json::json!({ "command": line, "until": "2026-12-29T19:00:00Z" }),
    );
    d.invite_node();
    let body = serde_json::json!({ "name": "paris-1", "databases": true });
    assert_eq!(sent(&fake, "POST", asked), body);
    fake.ok(nodes, serde_json::json!([]));
    narrow(&mut d, &ctx);
    assert_eq!(d.joining.line, Some(("paris-1".to_owned(), line)));
    fake.ok(nodes, serde_json::json!([node("paris-1")]));
    for _ in 0..200 {
        narrow(&mut d, &ctx);
        if d.joining.line.is_none() {
            break;
        }
    }
    assert!(d.joining.line.is_none(), "it is there");
    assert!(matches!(&d.said, Some((true, said)) if said.contains("paris-1")));

    // No longer a node, for good.
    fake.ok("/v1/nodes/paris-1", serde_json::json!({}));
    d.revoke_node("paris-1");
    assert_eq!(count(&fake, "DELETE", "/v1/nodes/paris-1"), 1);
}

#[test]
fn the_backups_of_the_server_are_sent_to_a_bucket_from_their_page() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let path = "/v1/server/backups";
    let sent_to = |bucket: bool, running: bool| {
        let place = serde_json::json!({ "name": "bucket", "at": "bucket kept at s3.example.com",
            "kept": 2, "newest_at": "2026-12-29T03:00:00Z", "error": null });
        let chosen = serde_json::json!({ "endpoint": "https://s3.example.com", "bucket": "kept",
            "prefix": "", "region": "auto", "access_key_id": "AKIA" });
        serde_json::json!({
            "why_not": null, "every_hours": 24, "sealed": bucket, "running": running,
            "last_error": null,
            "bucket": if bucket { chosen } else { serde_json::Value::Null },
            "places": if bucket { vec![place] } else { vec![] },
        })
    };
    // An application says there is nowhere for them.
    let none = Failure {
        status: 503,
        message: "no backup destination is configured".into(),
    };
    fake.answer("/v1/apps/shop/backups", Err(none));
    d.open(Screen::App("shop".into()));
    d.open_tab(AppTab::Backups);
    narrow(&mut d, &ctx);
    assert!(d.backups_off);

    fake.ok(path, sent_to(false, false));
    d.open(Screen::Backups);
    for _ in 0..4 {
        narrow(&mut d, &ctx);
    }
    d.destination.form = crate::destination::Form {
        endpoint: " s3.example.com ".into(),
        bucket: "kept".into(),
        id: "AKIA".into(),
        key: "s3cr3t-key".into(),
        ..Default::default()
    };
    fake.ok(
        path,
        serde_json::json!({ "restarts": true, "passphrase": "abcdef-ghjkmn-pqrstu-vwxyz2" }),
    );
    d.send_backups();
    let body = sent(&fake, "PUT", path);
    assert_eq!(body["endpoint"], "s3.example.com");
    assert!(body.get("passphrase").is_none());
    narrow(&mut d, &ctx);
    assert_eq!(d.destination.form, Default::default(), "no key stays here");
    for _ in 0..200 {
        fake.ok(path, sent_to(true, true));
        narrow(&mut d, &ctx);
        if d.supply.coming.is_none() {
            break;
        }
    }
    assert!(d.supply.coming.is_none(), "{:?}", d.supply);
    assert!(matches!(d.said, Some((true, _))), "{:?}", d.said);
    // Until it is put away, whatever starts again.
    assert!(d.destination.passphrase.is_some());
    for _ in 0..4 {
        fake.ok(path, sent_to(true, true));
        narrow(&mut d, &ctx);
    }
    let seen = &d.destination.seen;
    assert!(
        matches!(seen, Load::Loaded(seen) if seen.places.len() == 1),
        "{seen:?}"
    );
    d.back_server_up();
    narrow(&mut d, &ctx);
    d.stop_backups();
    assert_eq!(sent(&fake, "DELETE", path), serde_json::Value::Null);
}

#[test]
fn a_channel_of_the_alerts_is_added_from_their_page() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let alerts = |names: &[&str]| {
        let added: Vec<_> = names
            .iter()
            .map(|name| serde_json::json!({ "name": name, "kind": "ntfy", "to": "ntfy.sh" }))
            .collect();
        serde_json::json!({ "channels": names, "added": added, "deliveries": [] })
    };
    fake.ok("/v1/incidents?limit=50", serde_json::json!([]));
    fake.ok("/v1/alerts", alerts(&[]));
    d.open(Screen::Alerts);
    // Every kind, on a phone.
    for (kind, _) in crate::channels::KINDS {
        d.channel.kind = kind.into();
        narrow(&mut d, &ctx);
        assert_eq!(d.channel.body(), None, "{kind}: nothing typed");
    }

    d.channel.kind = "email".into();
    d.channel.to = "a@example.com, b@example.com".into();
    d.channel.host = "smtp.example.com".into();
    d.channel.account = "me@example.com".into();
    d.channel.password = "pa55".into();
    let body = d.channel.body().unwrap();
    assert_eq!(body["to"][1], "b@example.com");
    assert_eq!(
        (&body["smtp"]["port"], &body["smtp"]["from"]),
        (&587.into(), &"me@example.com".into())
    );
    d.channel.port = "mail".into();
    assert_eq!(d.channel.body(), None);

    d.channel = crate::channels::Form {
        kind: "ntfy".into(),
        url: " https://ntfy.sh/kj3h4 ".into(),
        ..Default::default()
    };
    let path = "/v1/alerts/channels/ntfy";
    let refused = Failure {
        status: 400,
        message: "the test did not reach it".into(),
    };
    fake.answer(path, Err(refused));
    d.add_channel();
    narrow(&mut d, &ctx);
    assert!(matches!(d.said, Some((false, _))) && !d.channel.url.is_empty());
    fake.ok(
        path,
        serde_json::json!({ "name": "ntfy", "kind": "ntfy", "to": "ntfy.sh" }),
    );
    fake.ok("/v1/alerts", alerts(&["ntfy"]));
    d.add_channel();
    let body = serde_json::json!({ "kind": "ntfy", "url": "https://ntfy.sh/kj3h4" });
    assert_eq!(sent(&fake, "PUT", path), body);
    for _ in 0..4 {
        narrow(&mut d, &ctx);
    }
    assert!(matches!(d.said, Some((true, _))) && d.channel.url.is_empty());
    assert!(matches!(&d.alerts, Load::Loaded(alerts) if alerts.channels == ["ntfy"]));
    d.remove_channel("ntfy");
    assert_eq!(count(&fake, "DELETE", path), 1);
}

#[test]
fn hostrix_goes_to_a_name_from_the_page_of_the_server() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let path = "/v1/server/address";
    let at = |at: &str, also: Option<&str>| serde_json::json!({ "at": at, "also": also, "ip": "203.0.113.5", "why_not": null });
    let ip = "https://203.0.113.5";
    fake.ok(path, at(ip, None));
    d.open(Screen::Server);
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    assert!(matches!(&d.address.seen, Load::Loaded(seen) if seen.at.as_deref() == Some(ip)));

    d.address.name = " https://Hostrix.example.com/ ".into();
    let refused = Failure {
        status: 400,
        message: "hostrix.example.com leads nowhere yet".into(),
    };
    fake.answer(path, Err(refused));
    d.take_name();
    let body = serde_json::json!({ "name": "hostrix.example.com" });
    assert_eq!(sent(&fake, "PUT", path), body);
    narrow(&mut d, &ctx);
    assert!(matches!(&d.said, Some((false, why)) if why.contains("leads nowhere")));
    assert!(!d.address.name.is_empty() && d.supply.coming.is_none());

    // It starts again, and is there once it says so.
    fake.ok(path, serde_json::json!({ "restarts": true }));
    d.take_name();
    narrow(&mut d, &ctx);
    assert!(d.supply.coming.is_some());
    narrow(&mut d, &ctx);
    fake.ok(path, at("https://hostrix.example.com", Some(ip)));
    let answer = Ok(at(ip, None).to_string());
    d.supply_data(&Key::Supply, &answer);
    assert!(d.supply.coming.is_some(), "the one before still answers");
    let answer = Ok(at("https://hostrix.example.com", Some(ip)).to_string());
    d.supply_data(&Key::Supply, &answer);
    assert!(d.supply.coming.is_none());
    assert!(matches!(d.said, Some((true, _))));
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);

    fake.ok(path, serde_json::json!({ "restarts": false }));
    d.leave_name();
    narrow(&mut d, &ctx);
    assert_eq!(count(&fake, "DELETE", path), 1);

    // The domain of the applications, typed as its record is.
    let domain = "/v1/server/domain";
    d.address.domain = " *.Example.com ".into();
    fake.ok(domain, serde_json::json!({ "restarts": true }));
    d.take_domain();
    let body = serde_json::json!({ "name": "example.com" });
    assert_eq!(sent(&fake, "PUT", domain), body);
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    d.supply_data(&Key::Supply, &Ok(at(ip, None).to_string()));
    assert!(d.supply.coming.is_some(), "the one before still answers");
    let mut there = at(ip, None);
    there["applications"] = "example.com".into();
    fake.ok(path, there.clone());
    d.supply_data(&Key::Supply, &Ok(there.to_string()));
    assert!(d.supply.coming.is_none());
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    assert!(
        matches!(&d.address.seen, Load::Loaded(seen) if seen.applications.as_deref() == Some("example.com"))
    );
}

#[test]
fn the_data_of_an_application_is_brought_back_from_its_page() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    d.open(Screen::App("shop".into()));
    narrow(&mut d, &ctx);
    let path = "/v1/apps/shop/backups";
    let seen = |running: bool, restores: serde_json::Value| {
        serde_json::json!({
            "health": "fine", "next_at": null, "running": running, "error": null,
            "policy": { "enabled": false, "every_hours": 24, "keep_last": 7, "keep_daily": 7,
                "keep_weekly": 4, "keep_monthly": 3, "destinations": [] },
            "destinations": ["folder", "bucket"], "backups": [], "restores": restores, "checks": []
        })
    };
    let none = || serde_json::json!([]);
    fake.ok(path, seen(false, none()));
    d.open_tab(AppTab::Backups);
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);

    let from = format!("{path}/restorable");
    let one = serde_json::json!([{ "name": "hostrix-1.hxb", "taken_at": "2026-12-20T03:00:00Z",
        "bytes": 5_242_880, "server": true, "destinations": ["bucket"] }]);
    fake.ok(&from, one);
    d.ask_restorable();
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    let Load::Loaded(all) = d.restoring.from.clone() else {
        panic!("{:?}", d.restoring.from)
    };
    d.restoring.chosen = all.first().cloned();
    d.restoring.name = "shop".into();
    narrow(&mut d, &ctx);

    // Refused: nothing typed is lost.
    let asked = format!("{path}/restore");
    let refused = Failure {
        status: 409,
        message: "shop is already being backed up or restored".into(),
    };
    fake.answer(&asked, Err(refused));
    d.restore_app();
    narrow(&mut d, &ctx);
    assert!(matches!(&d.said, Some((false, why)) if why.contains("already being")));
    assert!(d.restoring.chosen.is_some() && !d.restoring.sending);

    fake.ok(&asked, seen(true, none()));
    d.restore_app();
    let body = serde_json::json!({ "backup": "hostrix-1.hxb", "confirm": "shop" });
    assert_eq!(sent(&fake, "POST", &asked), body);
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    assert!(matches!(&d.backups, Load::Loaded(known) if known.running));
    assert!(d.restoring.chosen.is_none());
    for error in [None, Some("the disk is full")] {
        let back = serde_json::json!([{ "backup": "hostrix-1.hxb", "volumes": ["data"],
            "before": "app_1.hxb", "started_at": "2026-12-20T15:00:00Z", "took_secs": 65,
            "error": error }]);
        fake.ok(path, seen(false, back));
        d.ask_backups("shop");
        narrow(&mut d, &ctx);
        narrow(&mut d, &ctx);
        assert!(matches!(&d.backups, Load::Loaded(known) if known.restores.len() == 1));
    }

    // How often, and what is kept.
    let policy = d.restoring.policy.get_or_insert_default();
    policy.enabled = true;
    policy.every_hours = 6;
    policy.keep = ["8", "7", "x", "12"].map(Into::into);
    let before = fake.asked.lock().unwrap().len();
    d.decide_backups();
    assert_eq!(fake.asked.lock().unwrap().len(), before, "not a number");
    let policy = d.restoring.policy.get_or_insert_default();
    policy.keep[2] = " 4 ".into();
    policy.destinations = vec!["bucket".into()];
    fake.ok(path, seen(false, none()));
    d.decide_backups();
    let body = serde_json::json!({ "enabled": true, "every_hours": 6, "keep_last": 8,
        "keep_daily": 7, "keep_weekly": 4, "keep_monthly": 12, "destinations": ["bucket"] });
    assert_eq!(sent(&fake, "PUT", path), body);
    narrow(&mut d, &ctx);
    assert!(matches!(d.said, Some((true, _))));
}

#[test]
fn logs_are_sent_elsewhere_from_a_phone() {
    let fake = server();
    let (mut d, ctx) = with_apps(&fake);
    let own = "/v1/apps/shop/logs/destination";
    let to = |to: serde_json::Value| serde_json::json!({ "to": to, "all_to": "all.example.com" });
    let place = |error: Option<&str>| {
        serde_json::json!({
            "address": "https://otlp.example.com/v1/logs", "headers": ["authorization"],
            "sent": 1204, "lost": 3, "last_at": "2026-12-30T05:00:00Z",
            "failing_since": error.map(|_| "2026-12-30T05:10:00Z"), "error": error,
        })
    };
    fake.ok(own, to(serde_json::Value::Null));
    d.open(Screen::App("shop".into()));
    d.open_tab(AppTab::Logs);
    d.sending.open = true;
    narrow(&mut d, &ctx);
    assert_eq!(count(&fake, "GET", own), 1);
    assert!(matches!(&d.sending.seen, Load::Loaded(seen) if seen.to.is_none()));
    assert_eq!(d.sending.form.headers[0].0, "Authorization");
    assert_eq!(d.sending.form.body(), None);

    d.sending.form.address = " https://otlp.example.com ".into();
    d.sending.form.headers[0].1 = "Bearer hidden".into();
    d.sending.form.headers.push(Default::default());
    let refused = Failure {
        status: 400,
        message: "the test was not taken: it answers 401".into(),
    };
    fake.answer(own, Err(refused));
    d.send_logs();
    let body = serde_json::json!({
        "address": "https://otlp.example.com",
        "headers": { "Authorization": "Bearer hidden" },
    });
    assert_eq!(sent(&fake, "PUT", own), body);
    narrow(&mut d, &ctx);
    assert!(matches!(d.said, Some((false, _))) && !d.sending.form.address.is_empty());

    // It goes, then no longer: said even when it is folded.
    fake.ok(own, to(place(None)));
    d.send_logs();
    narrow(&mut d, &ctx);
    assert!(matches!(d.said, Some((true, _))) && d.sending.form.address.is_empty());
    fake.ok(own, to(place(Some("it cannot be reached"))));
    d.ask_sending(Some("shop"));
    d.sending.open = false;
    narrow(&mut d, &ctx);
    d.sending.open = true;
    narrow(&mut d, &ctx);
    d.keep_logs_here();
    assert_eq!(count(&fake, "DELETE", own), 1);

    // Those of all, on the page of the server.
    let all = "/v1/server/logs";
    fake.ok(all, to(place(None)));
    d.open(Screen::Server);
    narrow(&mut d, &ctx);
    narrow(&mut d, &ctx);
    assert!(matches!(&d.sending.seen, Load::Loaded(seen) if seen.to.is_some()));
    d.keep_logs_here();
    assert_eq!(count(&fake, "DELETE", all), 1);
}
