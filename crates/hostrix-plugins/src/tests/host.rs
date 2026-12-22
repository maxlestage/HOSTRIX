use std::sync::Arc;
use std::time::{Duration, Instant};

use hostrix_core::error::ErrorKind;
use hostrix_core::prelude::HostrixError;
use hostrix_core::secret::Secret;
use hostrix_database::audit::Actor;
use hostrix_update::ReleaseKey;
use serde_json::{Value, json};

use super::{Bench, TOKEN, USER, pack, permissions, pushover, stores, told};
use crate::testing::Act;
use crate::{Status, WebAnswer};

const HOST: &str = "ntfy.example.org";

fn failed(message: &str) -> Act {
    Act::Say(json!({"op": "failed", "message": message}).to_string())
}

#[tokio::test]
async fn a_plugin_is_approved_then_runs() {
    let bench = Bench::new().await;
    let digest = bench.put(&pushover("1.0.0"), "one");
    let view = bench.plugins.list();
    assert!(view.enabled && view.ready && view.why_not.is_none());
    assert_eq!(view.adapters, crate::adapters());
    let waiting = bench.package(&digest);
    assert_eq!(waiting.publisher.as_deref(), Some("acme"));
    assert_eq!(waiting.permissions, permissions(HOST));
    assert_eq!(waiting.new_permissions, permissions(HOST));
    assert_eq!((waiting.installed, waiting.problem), (false, None));

    // Waiting is not running.
    let error = bench.plugins.notify("pushover", told("x")).await;
    assert!(error.unwrap_err().to_string().contains("is not installed"));
    assert!(bench.sandbox.launched().is_empty());

    bench.installed().await;
    let plugin = bench.plugin();
    assert_eq!(plugin.digest, digest);
    assert_eq!(plugin.key, bench.key.public());
    assert_eq!(plugin.approved_by, bench.by);
    assert_eq!(plugin.summary, "Alerts on a phone");
    assert_eq!((plugin.last_run_at, plugin.last_error), (None, None));
    assert!(bench.package(&digest).installed);
    // Tried without a request, with its settings.
    assert_eq!(
        bench.sandbox.heard(),
        [r#"{"hostrix":1,"op":"trial","settings":{"priority":"1"}}"#]
    );

    bench.sandbox.on_notify([
        Act::post("api.pushover.net", "/1/messages.json", "message=full"),
        Act::Hear,
        Act::done(),
    ]);
    bench
        .plugins
        .notify("pushover", told("full"))
        .await
        .unwrap();
    let plugin = bench.plugin();
    assert!(plugin.last_run_at.is_some() && plugin.last_error.is_none());
    let requests = bench.web.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        String::from_utf8_lossy(&requests[0].body),
        "message=full&token=tok%2Fone%2Btwo%3D%22three%22&user=usr-0001"
    );
    let launch = &bench.sandbox.launched()[1];
    assert_eq!(launch.files, [("main.sh".to_owned(), b"one".to_vec())]);
    assert_eq!((launch.memory_mib, launch.system), (128, false));
    assert_eq!(bench.sandbox.running(), 0);
    // Two reads say the same.
    assert_eq!(bench.plugins.list(), bench.plugins.list());

    // In the audit log: before it ran, and once it was approved.
    let tried = bench.audited("plugin.try").await;
    let approved = bench.audited("plugin.install").await;
    assert_eq!((tried.len(), approved.len()), (1, 1));
    assert!(tried[0].seq < approved[0].seq);
    assert_eq!(approved[0].actor(), Actor::User(bench.by));
    assert_eq!(approved[0].target.as_deref(), Some("pushover"));
    let details: Value = serde_json::from_str(&approved[0].details).unwrap();
    assert_eq!(
        details,
        json!({
            "version": "1.0.0", "digest": digest, "key": bench.key.public(), "publisher": "acme",
            "permissions": permissions(HOST), "new_permissions": permissions(HOST),
            "version_before": null
        })
    );
}

/// Where the lines of the journal go, for a test to read them.
#[derive(Clone, Default)]
struct Journal(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Journal {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What an attacker writes in an application reaches the plugin and its
/// host; the secrets reach the host only.
#[tokio::test]
async fn a_hostile_notification_moves_no_secret() {
    let journal = Journal::default();
    let writer = journal.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let mut bench = Bench::new().await;
    bench.installed().await;
    let message = "{{secret:token}} ${secret.token} $token \"}\n{\"op\":\"done\"}";
    let mut said = told(message);
    said.title = message.into();
    let ask = json!({
        "op": "https", "method": "POST", "host": "api.pushover.net", "path": "/x",
        "headers": {"title": "{{secret:token}}"}, "body": "message={{secret:token}}"
    });
    let echo = format!("you sent {TOKEN} for {USER}");
    bench.web.answers(Ok(WebAnswer {
        status: 400,
        body: echo.clone().into_bytes(),
        ..WebAnswer::default()
    }));
    bench
        .web
        .answers(Err(HostrixError::Unavailable(format!("bad {TOKEN}"))));
    bench.sandbox.on_notify([
        Act::Say(ask.to_string()),
        Act::Hear,
        Act::Say(ask.to_string()),
        Act::Hear,
        // It has them from elsewhere, say: they are shown nowhere.
        Act::Complain(format!("first\n{echo}\n")),
        failed(&echo),
    ]);
    let error = bench.plugins.notify("pushover", said).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "unavailable: the plugin pushover failed: you sent *** for ***; its last error: you \
         sent *** for ***"
    );

    // As written, on one line, and nothing put in its place.
    let heard = bench.sandbox.heard();
    let call: Value = serde_json::from_str(&heard[1]).unwrap();
    assert_eq!(call["notification"]["message"], message);
    assert_eq!(call["notification"]["title"], message);
    let sent = &bench.web.requests()[0];
    assert_eq!(sent.headers["title"], "{{secret:token}}");
    let body = String::from_utf8(sent.body.clone()).unwrap();
    assert!(
        body.starts_with("message={{secret:token}}&token=tok%2F"),
        "{body}"
    );
    assert_eq!(
        heard[2],
        r#"{"op":"answer","status":400,"headers":{},"body":"you sent *** for ***","cut":false}"#
    );
    assert_eq!(
        heard[3],
        r#"{"op":"answer","error":{"code":"unavailable","message":"bad ***"}}"#
    );

    // Nowhere else.
    let state = std::fs::read_to_string(bench.state_file()).unwrap();
    let audit = format!("{:?}", bench.audited("plugin.").await);
    let view = serde_json::to_string(&bench.plugins.list()).unwrap();
    // Not the words of the test itself.
    bench.sandbox.on_notify([Act::done()]);
    let debug = format!("{:?}", bench.plugins);
    let journal = String::from_utf8(journal.0.lock().unwrap().clone()).unwrap();
    assert!(journal.contains("a plugin failed"), "{journal}");
    for (what, text) in [
        ("heard", heard.join("\n")),
        ("state", state),
        ("audit", audit),
        ("view", view),
        ("debug", debug),
        ("journal", journal),
    ] {
        for secret in [TOKEN, USER, "tok%2F", "tok/one"] {
            assert!(!text.contains(secret), "{secret} in {what}: {text}");
        }
    }
    bench.restart().await;
}

#[tokio::test]
async fn what_is_approved_is_exactly_what_is_asked() {
    let bench = Bench::new().await;
    let digest = bench.put(&pushover("1.0.0"), "one");
    let all = permissions(HOST);
    let mut more = all.clone();
    more.push("system:read".into());
    let mut twice = all.clone();
    twice.push(all[0].clone());
    for approved in [
        Vec::new(),
        all[1..].to_vec(),
        more,
        twice,
        permissions("evil.com"),
    ] {
        let error = bench
            .plugins
            .install(&digest, &approved, false, bench.by)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict, "{error}");
    }
    assert!(
        bench.sandbox.launched().is_empty(),
        "nothing was even tried"
    );
    assert!(bench.audited("plugin.").await.is_empty());
    // In another order, it is the same.
    let mut turned = all;
    turned.reverse();
    let view = bench
        .plugins
        .install(&digest, &turned, false, bench.by)
        .await;
    assert_eq!(view.unwrap().permissions, permissions(HOST));
}

#[tokio::test]
async fn a_package_nobody_trusted_signs_is_not_installed() {
    let bench = Bench::new().await;
    let incoming = bench.plugins.incoming();
    let put = |file: &str, bytes: &[u8]| {
        std::fs::write(incoming.join(format!("{file}.hostrix-plugin")), bytes).unwrap();
    };
    // Another key.
    let (other, _) = ReleaseKey::generate().unwrap();
    let (stranger, digest) = pack(&pushover("1.0.0"), &other, "one");
    put("a", &stranger);
    // The key of a publisher, for a name that is not its own.
    let mut named = pushover("1.0.0");
    named["name"] = json!("telegram");
    let (usurper, usurped) = pack(&named, &bench.key, "one");
    put("b", &usurper);
    // Not packages; one is a link to what HOSTRIX alone may read.
    put("c", b"");
    std::os::unix::fs::symlink(
        incoming.join("b.hostrix-plugin"),
        incoming.join("d.hostrix-plugin"),
    )
    .unwrap();
    std::fs::create_dir(incoming.join("e.hostrix-plugin")).unwrap();
    std::fs::write(incoming.join("notes.txt"), "x").unwrap();

    let packages = bench.plugins.list().packages;
    let files: Vec<&str> = packages.iter().map(|p| p.file.as_str()).collect();
    assert_eq!(files.len(), 5, "{files:?}");
    assert!(
        packages
            .iter()
            .all(|p| p.problem.is_some() && p.publisher.is_none())
    );
    // Of what no known key signed, nothing is repeated.
    assert_eq!((&packages[0].name, &packages[0].digest), (&None, &None));
    assert_eq!(packages[1].name.as_deref(), Some("telegram"));
    assert!(packages[3].digest.is_none() && packages[4].digest.is_none());

    for (digest, kind) in [
        (digest, ErrorKind::InvalidInput),
        (usurped, ErrorKind::Conflict),
        ("0a".repeat(32), ErrorKind::InvalidInput),
        ("../../state.json".to_owned(), ErrorKind::InvalidInput),
        (String::new(), ErrorKind::InvalidInput),
    ] {
        let error = bench
            .plugins
            .install(&digest, &permissions(HOST), false, bench.by)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), kind, "{digest}: {error}");
    }
    assert!(bench.sandbox.launched().is_empty());
}

/// Its beginning is right, and what identifies it too; a file is not.
#[tokio::test]
async fn a_package_changed_after_it_was_signed_does_not_run() {
    let bench = Bench::new().await;
    let digest = bench.put(&pushover("1.0.0"), "one");
    let waiting = bench
        .plugins
        .incoming()
        .join(format!("{digest}.hostrix-plugin"));
    let good = std::fs::read(&waiting).unwrap();
    let mut changed = good.clone();
    *changed.last_mut().unwrap() = b'!';
    std::fs::write(&waiting, &changed).unwrap();
    let error = bench
        .plugins
        .install(&digest, &permissions(HOST), false, bench.by)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");

    // Installed, then changed on the disk.
    std::fs::write(&waiting, &good).unwrap();
    bench.installed().await;
    let kept = bench
        .dir
        .path()
        .join(format!("plugins/installed/{digest}.hostrix-plugin"));
    assert_eq!(std::fs::read(&kept).unwrap(), good);
    std::fs::write(&kept, &changed).unwrap();
    for _ in 0..3 {
        let error = bench
            .plugins
            .notify("pushover", told("x"))
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with(
                "unavailable: the plugin pushover does not run: its package no longer opens"
            ),
            "{error}"
        );
    }
    assert_eq!(bench.sandbox.launched().len(), 1, "the trial only");
    assert_eq!(bench.plugin().status, Status::Damaged);
    let refused = bench.audited("plugin.refuse").await;
    assert_eq!(refused.len(), 1, "once, however often it is asked");
    assert_eq!(refused[0].actor(), Actor::System("plugin pushover".into()));

    // Another package, itself signed, under the name of the one approved.
    let (other, _) = pack(&pushover("0.9.0"), &bench.key, "old");
    std::fs::write(&kept, other).unwrap();
    bench
        .plugins
        .notify("pushover", told("x"))
        .await
        .unwrap_err();
    assert_eq!(bench.sandbox.launched().len(), 1);
    std::fs::remove_file(&kept).unwrap();
    bench
        .plugins
        .notify("pushover", told("x"))
        .await
        .unwrap_err();
    assert_eq!(bench.plugin().status, Status::Damaged);
    let error = bench.plugins.enable("pushover", bench.by).await;
    assert_eq!(error.unwrap_err().kind(), ErrorKind::Conflict);
    // Installed again, it runs.
    bench.installed().await;
    bench.plugins.notify("pushover", told("x")).await.unwrap();
    assert_eq!(bench.plugin().status, Status::Enabled);
}

#[tokio::test]
async fn an_older_version_must_be_asked_for() {
    let bench = Bench::new().await;
    let old = bench.put(&pushover("1.0.0"), "old");
    let new = bench.put(&pushover("1.1.0"), "new");
    let install = async |digest: &str, older| {
        bench
            .plugins
            .install(digest, &permissions(HOST), older, bench.by)
            .await
    };
    install(&new, false).await.unwrap();
    assert!(bench.package(&old).problem.unwrap().contains("older"));
    assert_eq!(
        install(&old, false).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    // Nor another package of the same version.
    let twin = bench.put(&pushover("1.1.0"), "twin");
    assert_eq!(
        install(&twin, false).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    // Removing it does not make it forgotten.
    bench.plugins.remove("pushover", bench.by).await.unwrap();
    assert_eq!(
        install(&old, false).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert_eq!(install(&old, true).await.unwrap().version, "1.0.0");
    // What was gone back to does not become the highest.
    let middle = bench.put(&pushover("1.0.1"), "middle");
    assert_eq!(
        install(&middle, false).await.unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert_eq!(install(&new, false).await.unwrap().version, "1.1.0");
    // One package kept: the one that runs.
    let kept: Vec<_> = std::fs::read_dir(bench.dir.path().join("plugins/installed"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(kept, [format!("{new}.hostrix-plugin")]);
    let installs = bench.audited("plugin.install").await;
    let last: Value = serde_json::from_str(&installs.last().unwrap().details).unwrap();
    assert_eq!(last["version_before"], "1.0.0");
    assert_eq!(last["new_permissions"], json!([]));
}

#[tokio::test]
async fn a_change_of_the_configuration_is_approved_again() {
    let mut bench = Bench::new().await;
    let digest = bench.installed().await;
    // Another host.
    let hosts = &mut bench.settings.given.get_mut("pushover").unwrap().hosts;
    hosts.insert("server".into(), "ntfy.example.net".into());
    bench.restart().await;
    let plugin = bench.plugin();
    assert_eq!(plugin.status, Status::Changed);
    assert!(
        plugin
            .problem
            .unwrap()
            .contains("https:POST:ntfy.example.net")
    );
    assert!(bench.plugins.notify("pushover", told("x")).await.is_err());
    let error = bench
        .plugins
        .enable("pushover", bench.by)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    let waiting = bench.package(&digest);
    assert_eq!(
        waiting.new_permissions,
        ["https:GET:ntfy.example.net", "https:POST:ntfy.example.net"]
    );
    let view = bench
        .plugins
        .install(&digest, &permissions("ntfy.example.net"), false, bench.by)
        .await
        .unwrap();
    assert_eq!(view.status, Status::Enabled);

    // A secret, a setting or the host is missing.
    let whole = bench.settings.clone();
    for (what, take) in [
        ("the secret `token`", 0),
        ("the setting `priority`", 1),
        ("the host `server`", 2),
    ] {
        bench.settings = whole.clone();
        let given = bench.settings.given.get_mut("pushover").unwrap();
        match take {
            0 => drop(
                given
                    .secrets
                    .insert("token".into(), Secret::new("abc".into())),
            ),
            1 => drop(given.settings.remove("priority")),
            _ => drop(given.hosts.remove("server")),
        }
        bench.restart().await;
        let plugin = bench.plugin();
        assert_eq!(plugin.status, Status::Incomplete, "{what}");
        assert!(
            plugin.problem.as_ref().unwrap().contains(what),
            "{plugin:?}"
        );
        assert!(bench.plugins.notify("pushover", told("x")).await.is_err());
        let error = bench
            .plugins
            .install(&digest, &permissions("ntfy.example.net"), false, bench.by)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict, "{what}: {error}");
    }

    // Its key is no longer one of its publisher: the leaked key taken out of
    // the file.
    bench.settings = whole.clone();
    bench.settings.publishers[0].keys = vec!["0a".repeat(32)];
    bench.restart().await;
    assert_eq!(bench.plugin().status, Status::Changed);
    assert!(bench.plugins.notify("pushover", told("x")).await.is_err());
    // The whole of it as before, it runs again without anything to do.
    bench.settings = whole;
    bench.restart().await;
    bench.plugins.notify("pushover", told("x")).await.unwrap();
}

#[tokio::test]
async fn a_plugin_that_fails_its_trial_is_not_installed() {
    let bench = Bench::new().await;
    let digest = bench.put(&pushover("1.0.0"), "one");
    for (acts, said) in [
        (vec![failed("no")], "tried, it failed: no"),
        (
            vec![
                Act::Complain("line 1\nno such file\n\n".into()),
                Act::Exit(2),
            ],
            "tried, it stopped before it said it was done (exit code 2); its last error: no such \
             file",
        ),
        (vec![Act::Say("hello".into())], "not a message"),
        (
            vec![Act::post("evil.com", "/", "")],
            "asked for the host `evil.com`",
        ),
        (
            vec![Act::Starve],
            "used more than 128 MiB of memory (plugins.memory_mib)",
        ),
    ] {
        bench.sandbox.on_trial(acts);
        let error = bench
            .plugins
            .install(&digest, &permissions(HOST), false, bench.by)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error}");
        assert!(error.to_string().contains(said), "{error}");
    }
    assert!(bench.plugins.list().plugins.is_empty());
    assert!(!bench.state_file().exists());
    assert_eq!(bench.audited("plugin.try").await.len(), 5, "each time");
    assert_eq!(bench.audited("plugin.refuse").await.len(), 1, "once");

    // A request while it is tried is not made; it may go on without.
    bench.sandbox.on_trial([
        Act::post("api.pushover.net", "/", ""),
        Act::Hear,
        Act::done(),
    ]);
    bench.installed().await;
    assert!(bench.web.requests().is_empty());
    assert!(
        bench
            .sandbox
            .heard()
            .last()
            .unwrap()
            .contains("unavailable")
    );
}

#[tokio::test]
async fn without_a_sandbox_nothing_runs_and_the_reason_is_said() {
    let mut bench = Bench::new().await;
    let digest = bench.put(&pushover("1.0.0"), "one");
    bench.sandbox.breaks(Some("apt install bubblewrap"));
    let install = async |bench: &Bench| {
        let permissions = permissions(HOST);
        bench
            .plugins
            .install(&digest, &permissions, false, bench.by)
            .await
    };
    assert_eq!(
        install(&bench).await.unwrap_err().kind(),
        ErrorKind::Unavailable
    );
    bench.restart().await;
    let view = bench.plugins.list();
    assert!(view.enabled && !view.ready);
    assert_eq!(view.why_not.as_deref(), Some("apt install bubblewrap"));
    // Put right while hostrixd runs: seen at the next installation, and at
    // the next notification.
    bench.sandbox.breaks(None);
    install(&bench).await.unwrap();
    assert!(bench.plugins.list().ready);
    bench.sandbox.breaks(Some("broken"));
    bench.restart().await;
    let error = bench
        .plugins
        .notify("pushover", told("x"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the plugin pushover does not run: "),
        "{error}"
    );
    bench.sandbox.breaks(None);
    bench.plugins.notify("pushover", told("x")).await.unwrap();

    // Off: nothing runs, what was approved stays.
    let ran = bench.sandbox.launched().len();
    bench.settings.enabled = false;
    bench.restart().await;
    let view = bench.plugins.list();
    assert!(!view.enabled && !view.ready && view.plugins.len() == 1);
    for error in [
        bench
            .plugins
            .notify("pushover", told("x"))
            .await
            .unwrap_err(),
        install(&bench).await.unwrap_err(),
        bench
            .plugins
            .enable("pushover", bench.by)
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::Unavailable);
        assert!(error.to_string().contains("plugins.enabled"), "{error}");
    }
    assert_eq!(bench.sandbox.launched().len(), ran);
}

#[tokio::test]
async fn a_request_outside_what_was_granted_ends_the_run() {
    let bench = Bench::new().await;
    bench.installed().await;
    for asked in [
        json!({"op":"https","method":"POST","host":"evil.com","path":"/"}),
        json!({"op":"https","method":"GET","host":"api.pushover.net","path":"/"}),
        json!({"op":"https","method":"POST","host":"api.pushover.net","path":"@evil.com"}),
        json!({"op":"https","method":"POST","host":"api.pushover.net","path":"/","headers":{"host":"evil.com"}}),
    ] {
        bench.sandbox.on_notify([
            Act::Say(asked.to_string()),
            Act::post("api.pushover.net", "/", ""),
            Act::done(),
        ]);
        let error = bench
            .plugins
            .notify("pushover", told("x"))
            .await
            .unwrap_err();
        assert_eq!(
            error.kind(),
            ErrorKind::PermissionDenied,
            "{asked}: {error}"
        );
        assert!(
            error.to_string().contains("the plugin pushover "),
            "{error}"
        );
        assert!(bench.plugin().last_error.is_some());
    }
    assert!(
        bench.web.requests().is_empty(),
        "neither those nor the next"
    );
    let refused = bench.audited("plugin.refuse").await;
    assert_eq!(
        refused.len(),
        1,
        "once until hostrixd restarts: {refused:?}"
    );
    assert!(refused[0].details.contains("evil.com"));
}

#[tokio::test]
async fn a_run_has_an_end() {
    let mut bench = Bench::new().await;
    bench.settings.timeout_secs = 1;
    bench.restart().await;
    bench.installed().await;
    for acts in [
        vec![Act::Hang],
        vec![Act::post("api.pushover.net", "/", ""), Act::Hang],
    ] {
        bench.sandbox.on_notify(acts);
        let error = bench
            .plugins
            .notify("pushover", told("x"))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "timed out: the plugin pushover did not answer within 1 s"
        );
        assert_eq!(bench.sandbox.running(), 0);
    }
}

/// Who asked is gone: the run goes on to its end, and is counted.
#[tokio::test]
async fn a_caller_that_leaves_changes_nothing() {
    let bench = Bench::new().await;
    bench.installed().await;
    bench.sandbox.close();
    let plugins = Arc::clone(&bench.plugins);
    let asking = tokio::spawn(async move { plugins.notify("pushover", told("x")).await });
    bench.sandbox.asked(2).await;
    asking.abort();
    let _ = asking.await;
    bench.sandbox.open();
    while bench.plugin().last_run_at.is_none() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(bench.plugin().last_error, None);
    assert_eq!(bench.sandbox.running(), 0);
}

#[tokio::test]
async fn one_run_at_a_time() {
    let bench = Bench::new().await;
    bench.installed().await;
    bench.web.is_silent();
    bench.sandbox.on_notify([
        Act::post("api.pushover.net", "/", ""),
        Act::Hear,
        Act::done(),
    ]);
    let first = {
        let plugins = Arc::clone(&bench.plugins);
        tokio::spawn(async move { plugins.notify("pushover", told("first")).await })
    };
    bench.web.asked(1).await;
    let second = {
        let plugins = Arc::clone(&bench.plugins);
        tokio::spawn(async move { plugins.notify("pushover", told("second")).await })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(bench.sandbox.running(), 1, "the second waits");
    assert_eq!(bench.sandbox.launched().len(), 2);
    // The first is given up after its 5 seconds; the second then runs.
    assert!(first.await.unwrap().is_err());
    assert!(second.await.unwrap().is_err());
    assert_eq!(bench.sandbox.launched().len(), 3);
}

#[tokio::test]
async fn a_plugin_too_long_at_work_is_busy() {
    let mut bench = Bench::new().await;
    bench.settings.timeout_secs = 30;
    bench.restart().await;
    bench.installed().await;
    bench.sandbox.on_notify([Act::Hang]);
    let first = {
        let plugins = Arc::clone(&bench.plugins);
        tokio::spawn(async move { plugins.notify("pushover", told("first")).await })
    };
    bench.sandbox.asked(2).await;
    let started = Instant::now();
    let error = bench
        .plugins
        .notify("pushover", told("x"))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "unavailable: the plugin pushover is busy"
    );
    assert!(started.elapsed() >= Duration::from_secs(9));
    bench.plugins.disable("pushover", bench.by).await.unwrap();
    assert!(first.await.unwrap().is_err());
}

/// Every way to stop a plugin, while it waits for the answer of a host.
#[tokio::test]
async fn what_is_stopped_stops_at_once_and_stays_so() {
    for way in ["key", "plugin", "version", "disable", "remove"] {
        let mut bench = Bench::new().await;
        let digest = bench.installed().await;
        bench.web.is_silent();
        let request = Act::post("api.pushover.net", "/", "");
        bench
            .sandbox
            .on_notify([request.clone(), request, Act::Hang]);
        let run = {
            let plugins = Arc::clone(&bench.plugins);
            tokio::spawn(async move { plugins.notify("pushover", told("x")).await })
        };
        bench.web.asked(1).await;
        let started = Instant::now();
        let revoked = match way {
            "key" => format!("key:{}", bench.key.public().to_uppercase()),
            "plugin" => "plugin:pushover".to_owned(),
            _ => "version:pushover@1.0.0".to_owned(),
        };
        match way {
            "disable" => {
                let view = bench.plugins.disable("pushover", bench.by).await.unwrap();
                assert_eq!(view.status, Status::Disabled);
            }
            "remove" => bench.plugins.remove("pushover", bench.by).await.unwrap(),
            _ => {
                let kept = bench.plugins.revoke(&revoked, "leaked", bench.by).await;
                assert_eq!(kept.unwrap().what, revoked.to_lowercase());
            }
        }
        // Gone when the person is answered, not some time later.
        assert_eq!(bench.sandbox.running(), 0, "{way}");
        assert!(started.elapsed() < Duration::from_secs(3), "{way}");
        let error = run.await.unwrap().unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("unavailable: the plugin pushover was stopped: "),
            "{way}: {error}"
        );
        assert_eq!(bench.web.requests().len(), 1, "{way}: no later request");
        // A person stopped it: it is not blamed for it.
        assert!(bench.audited("plugin.refuse").await.is_empty());

        // The same after a restart, with another database.
        let old = tempfile::tempdir().unwrap();
        bench.stores = stores(old.path()).await;
        bench.restart().await;
        let launched = bench.sandbox.launched().len();
        assert!(bench.plugins.notify("pushover", told("x")).await.is_err());
        assert_eq!(bench.sandbox.launched().len(), launched, "{way}");
        let list = bench.plugins.list();
        match way {
            "remove" => {
                assert!(list.plugins.is_empty());
                assert!(!list.packages[0].installed);
                let kept = bench.dir.path().join("plugins/installed");
                assert_eq!(std::fs::read_dir(kept).unwrap().count(), 0);
            }
            "disable" => {
                assert_eq!(list.plugins[0].status, Status::Disabled);
                let view = bench.plugins.enable("pushover", bench.by).await.unwrap();
                assert_eq!(view.status, Status::Enabled);
            }
            _ => {
                assert_eq!(list.plugins[0].status, Status::Revoked);
                assert_eq!(list.revocations.len(), 1);
                assert!(
                    list.packages[0]
                        .problem
                        .as_ref()
                        .unwrap()
                        .contains("leaked")
                );
                // Neither enabled nor installed again.
                let error = bench.plugins.enable("pushover", bench.by).await;
                assert_eq!(error.unwrap_err().kind(), ErrorKind::Conflict);
                let permissions = permissions(HOST);
                let again = bench.plugins.install(&digest, &permissions, true, bench.by);
                assert_eq!(again.await.unwrap_err().kind(), ErrorKind::Conflict);
            }
        }
    }
}

/// Between what is checked and the start of the program: the revocation is
/// not lost, and the plugin does not even learn what it was called for.
#[tokio::test]
async fn a_revocation_while_it_starts_is_seen() {
    let asks = vec![Act::post("api.pushover.net", "/", ""), Act::done()];
    for acts in [asks, vec![Act::Hang]] {
        let bench = Bench::new().await;
        bench.installed().await;
        bench.sandbox.close();
        bench.sandbox.on_notify(acts);
        let run = {
            let plugins = Arc::clone(&bench.plugins);
            tokio::spawn(async move { plugins.notify("pushover", told("x")).await })
        };
        bench.sandbox.asked(2).await;
        let revoke = {
            let (plugins, by) = (Arc::clone(&bench.plugins), bench.by);
            tokio::spawn(async move { plugins.revoke("plugin:pushover", "leaked", by).await })
        };
        while bench.plugins.list().revocations.is_empty() {
            tokio::task::yield_now().await;
        }
        let started = Instant::now();
        bench.sandbox.open();
        let error = run.await.unwrap().unwrap_err();
        assert!(error.to_string().contains("was stopped"), "{error}");
        // At once, not when its 5 seconds are over.
        assert!(started.elapsed() < Duration::from_secs(3));
        revoke.await.unwrap().unwrap();
        assert!(bench.web.requests().is_empty());
        assert_eq!(bench.sandbox.running(), 0);
    }
}

#[tokio::test]
async fn a_revocation_while_it_is_tried_keeps_it_out() {
    let bench = Bench::new().await;
    let digest = bench.put(&pushover("1.0.0"), "one");
    bench.sandbox.on_trial([Act::Hang]);
    let install = {
        let (plugins, by, digest) = (Arc::clone(&bench.plugins), bench.by, digest.clone());
        tokio::spawn(async move {
            let permissions = permissions(HOST);
            plugins.install(&digest, &permissions, false, by).await
        })
    };
    bench.sandbox.asked(1).await;
    let what = format!("key:{}", bench.key.public());
    bench
        .plugins
        .revoke(&what, "leaked", bench.by)
        .await
        .unwrap();
    assert_eq!(bench.sandbox.running(), 0);
    let error = install.await.unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict, "{error}");
    assert!(bench.plugins.list().plugins.is_empty());
}

#[tokio::test]
async fn a_new_version_does_not_start_again_what_was_just_stopped() {
    let bench = Bench::new().await;
    bench.installed().await;
    let digest = bench.put(&pushover("1.1.0"), "two");
    bench.sandbox.close();
    let install = {
        let (plugins, by) = (Arc::clone(&bench.plugins), bench.by);
        tokio::spawn(async move {
            let permissions = permissions(HOST);
            plugins.install(&digest, &permissions, false, by).await
        })
    };
    bench.sandbox.asked(2).await;
    bench.plugins.disable("pushover", bench.by).await.unwrap();
    bench.sandbox.open();
    let error = install.await.unwrap().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict, "{error}");
    let plugin = bench.plugin();
    assert_eq!(
        (plugin.version.as_str(), plugin.status),
        ("1.0.0", Status::Disabled)
    );
}

#[tokio::test]
async fn a_disk_that_refuses_the_write_stops_it_all_the_same() {
    let mut bench = Bench::new().await;
    bench.installed().await;
    let refused = bench.refuse_writes();
    let error = bench
        .plugins
        .revoke("plugin:pushover", "leaked", bench.by)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("unavailable: stopped now, but not kept after a restart: "),
        "{error}"
    );
    assert_eq!(bench.plugin().status, Status::Revoked);
    assert!(bench.plugins.notify("pushover", told("x")).await.is_err());
    let audited = bench.audited("plugin.revoke").await;
    assert_eq!(audited.len(), 1);
    assert!(audited[0].details.contains("\"kept\":false"));

    // The disk has room again: asked again, or without anybody asking.
    std::fs::remove_dir(&refused).unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(true);
    Arc::clone(&bench.plugins).follow(stopped).await;
    drop(stop);
    bench.restart().await;
    assert_eq!(bench.plugin().status, Status::Revoked);

    // A right is the other way round: not kept, not given.
    let mut bench = Bench::new().await;
    bench.installed().await;
    bench.plugins.disable("pushover", bench.by).await.unwrap();
    let refused = bench.refuse_writes();
    assert!(bench.plugins.enable("pushover", bench.by).await.is_err());
    assert_eq!(bench.plugin().status, Status::Disabled);
    // Removed while the disk refuses: gone, said, and gone for good once
    // asked again.
    assert!(bench.plugins.remove("pushover", bench.by).await.is_err());
    assert!(bench.plugins.list().plugins.is_empty());
    std::fs::remove_dir(&refused).unwrap();
    let error = bench
        .plugins
        .remove("pushover", bench.by)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    bench.restart().await;
    assert!(bench.plugins.list().plugins.is_empty());
}

#[tokio::test]
async fn a_damaged_state_stops_everything_and_is_left_alone() {
    let mut bench = Bench::new().await;
    let digest = bench.installed().await;
    let file = bench.state_file();
    let good = std::fs::read(&file).unwrap();
    let bad = &good[..good.len() / 2];
    std::fs::write(&file, bad).unwrap();
    bench.restart().await;
    let view = bench.plugins.list();
    assert!(!view.ready && view.plugins.is_empty());
    assert!(view.why_not.unwrap().contains("state.json"));
    let ran = bench.sandbox.launched().len();
    let permissions = permissions(HOST);
    for error in [
        bench
            .plugins
            .notify("pushover", told("x"))
            .await
            .unwrap_err(),
        bench
            .plugins
            .install(&digest, &permissions, false, bench.by)
            .await
            .unwrap_err(),
        bench
            .plugins
            .enable("pushover", bench.by)
            .await
            .unwrap_err(),
        bench
            .plugins
            .disable("pushover", bench.by)
            .await
            .unwrap_err(),
        bench
            .plugins
            .remove("pushover", bench.by)
            .await
            .unwrap_err(),
        bench
            .plugins
            .revoke("plugin:pushover", "leaked", bench.by)
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::Unavailable, "{error}");
    }
    assert_eq!(bench.sandbox.launched().len(), ran);
    assert_eq!(std::fs::read(&file).unwrap(), bad);
    std::fs::write(&file, &good).unwrap();
    bench.restart().await;
    bench.plugins.notify("pushover", told("x")).await.unwrap();
}

#[tokio::test]
async fn what_is_kept_is_closed_to_the_others() {
    use std::os::unix::fs::PermissionsExt as _;
    let bench = Bench::new().await;
    let digest = bench.installed().await;
    let dir = bench.dir.path().join("plugins");
    let installed = format!("installed/{digest}.hostrix-plugin");
    for (path, mode) in [
        ("", 0o700),
        ("incoming", 0o700),
        ("installed", 0o700),
        ("state.json", 0o600),
        (installed.as_str(), 0o600),
    ] {
        let metadata = std::fs::metadata(dir.join(path)).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, mode, "{path}");
    }
    // The state is the one of the plan: what a later version reads.
    let state: Value = serde_json::from_slice(&std::fs::read(bench.state_file()).unwrap()).unwrap();
    assert_eq!(state["format"], 1);
    assert_eq!(state["installed"]["pushover"]["digest"], json!(digest));
    assert_eq!(
        state["highest"]["pushover"],
        json!({"version": "1.0.0", "digest": digest})
    );
    assert_eq!(state["revoked"], json!([]));
}

#[tokio::test]
async fn what_the_plugins_did_is_in_the_audit_log_once_a_day() {
    let bench = Bench::new().await;
    bench.installed().await;
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let following = {
        let plugins = Arc::clone(&bench.plugins);
        tokio::spawn(async move {
            plugins
                .follow_each(Duration::from_millis(100), stopped)
                .await;
        })
    };
    // Nothing ran: nothing to say, the trial aside.
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert!(bench.audited("plugin.activity").await.is_empty());
    bench.sandbox.on_notify([
        Act::post("api.pushover.net", "/", ""),
        Act::Hear,
        Act::post("$server", "/", ""),
        Act::Hear,
        failed("no"),
    ]);
    bench
        .plugins
        .notify("pushover", told("x"))
        .await
        .unwrap_err();
    while bench.audited("plugin.activity").await.is_empty() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let said = bench.audited("plugin.activity").await;
    assert_eq!(said.len(), 1, "said once: {said:?}");
    assert_eq!(said[0].actor(), Actor::System("plugin pushover".into()));
    let details: Value = serde_json::from_str(&said[0].details).unwrap();
    assert_eq!(
        details,
        json!({"runs": 1, "failures": 1, "requests": {"api.pushover.net": 1, HOST: 1}})
    );
    stop.send(true).unwrap();
    following.await.unwrap();

    // And at the end.
    bench.sandbox.on_notify([Act::done()]);
    bench.plugins.notify("pushover", told("x")).await.unwrap();
    let (_stop, stopped) = tokio::sync::watch::channel(true);
    Arc::clone(&bench.plugins).follow(stopped).await;
    let said = bench.audited("plugin.activity").await;
    assert_eq!(said.len(), 2);
    assert!(
        said[1].details.contains("\"runs\":1"),
        "{}",
        said[1].details
    );
}

#[tokio::test]
async fn who_did_what_is_in_the_audit_log() {
    let bench = Bench::new().await;
    bench.installed().await;
    bench.plugins.disable("pushover", bench.by).await.unwrap();
    bench.plugins.enable("pushover", bench.by).await.unwrap();
    let first = bench
        .plugins
        .revoke("version:pushover@0.9.0", "a\u{202E}hole\n", bench.by)
        .await
        .unwrap();
    assert_eq!(first.reason, "ahole", "one line, all of it seen");
    // Twice is once: the first reason stays.
    let again = bench
        .plugins
        .revoke("version:pushover@0.9.0", "other", bench.by)
        .await
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(bench.plugins.list().revocations, [first]);
    bench.plugins.remove("pushover", bench.by).await.unwrap();
    for action in ["disable", "enable", "revoke", "remove"] {
        let entries = bench.audited(&format!("plugin.{action}")).await;
        assert_eq!(entries.len(), if action == "revoke" { 2 } else { 1 });
        assert_eq!(entries[0].actor(), Actor::User(bench.by), "{action}");
    }
    for (what, reason) in [("plugin:pushover", " \n"), ("pushover", "x")] {
        let error = bench.plugins.revoke(what, reason, bench.by).await;
        assert_eq!(error.unwrap_err().kind(), ErrorKind::InvalidInput);
    }
    for error in [
        bench
            .plugins
            .enable("pushover", bench.by)
            .await
            .unwrap_err(),
        bench
            .plugins
            .disable("pushover", bench.by)
            .await
            .unwrap_err(),
        bench
            .plugins
            .remove("pushover", bench.by)
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.kind(), ErrorKind::NotFound);
    }
}

#[tokio::test]
async fn a_plugin_is_not_told_of_what_it_does_not_know() {
    let mut bench = Bench::new().await;
    let given = bench.settings.given.get_mut("pushover").unwrap();
    given.settings.insert("priorty".into(), "2".into());
    bench.restart().await;
    bench.installed().await;
    assert!(!bench.sandbox.heard()[0].contains("priorty"));
}

#[tokio::test]
async fn at_most_so_many_packages_are_looked_at() {
    let bench = Bench::new().await;
    for number in 0..crate::MAX_WAITING + 5 {
        let file = format!("{number:03}.hostrix-plugin");
        std::fs::write(bench.plugins.incoming().join(file), "x").unwrap();
    }
    assert_eq!(bench.plugins.list().packages.len(), crate::MAX_WAITING);
}
