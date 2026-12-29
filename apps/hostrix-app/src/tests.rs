//! The application against a real API, without a window.

#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use hostrix_api::ApiState;
use hostrix_contracts::prelude::SharedClock;
use hostrix_dashboard::Load;
use hostrix_database::stores::Stores;
use hostrix_database::{Database, DatabaseOptions, migrations};

use super::*;

const EMAIL: &str = "max@example.com";
const PASSWORD: &str = "correct horse battery staple";

/// The API of a server with one account, and what holds it.
fn served() -> (String, tokio::runtime::Runtime, tempfile::TempDir) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let url = runtime.block_on(async {
        let mut options = DatabaseOptions::new(dir.path().join("db"), dir.path().join("key"));
        options.sync = false;
        let db = Database::open(options).unwrap();
        migrations::migrate(&db).await.unwrap();
        let clock: SharedClock = Arc::new(hostrix_core::clock::SystemClock);
        let mut state = ApiState::new(Stores::new(Arc::new(db), clock));
        state.rate_limit = (10_000, 10_000);
        let owner = state.auth.bootstrap_owner(EMAIL, "Max", PASSWORD);
        owner.await.unwrap();
        let at = "127.0.0.1:0".parse().unwrap();
        let server = hostrix_api::bind(hostrix_api::app(state), at)
            .await
            .unwrap();
        let url = format!("http://{}", server.local_addr());
        tokio::spawn(server.with_graceful_shutdown(std::future::pending::<()>()));
        url
    });
    (url, runtime, dir)
}

fn machine(folder: &Path) -> Machine {
    let given = Some(folder.to_path_buf());
    Machine::new(folder, given, rustls::RootCertStore::empty()).unwrap()
}

/// Draws frames until `done`.
fn until(app: &mut App, ctx: &egui::Context, done: impl Fn(&mut App) -> bool) {
    let since = Instant::now();
    while !done(app) {
        assert!(since.elapsed() < Duration::from_secs(20), "never done");
        let mut drawn = ctx.run_ui(egui::RawInput::default(), |ui| app.show(ui));
        drawn.textures_delta.clear();
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn one_chooses_a_server_signs_in_and_finds_it_again() {
    let (url, _runtime, _dir) = served();
    let folder = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(machine(folder.path()), &ctx);
    assert!(app.dashboard().is_none());

    // Nobody there, then the server.
    app.go_to("http://127.0.0.1:9".into(), &ctx);
    until(&mut app, &ctx, |app| app.connect.wrong.is_some());
    app.go_to(url.clone(), &ctx);
    until(&mut app, &ctx, |app| app.dashboard().is_some());
    let dashboard = app.dashboard().unwrap();
    dashboard.form.email = EMAIL.into();
    dashboard.form.password = PASSWORD.into();
    dashboard.sign_in();
    until(&mut app, &ctx, |app| {
        let dashboard = app.dashboard().unwrap();
        let live = dashboard.live_state == hostrix_dashboard::LiveState::On;
        live && matches!(dashboard.me, Load::Loaded(_))
    });

    // Closed, then opened again: still signed in.
    drop(app);
    let mut app = App::new(machine(folder.path()), &ctx);
    until(&mut app, &ctx, |app| {
        matches!(app.dashboard().unwrap().me, Load::Loaded(_))
    });

    // Another server: nothing of this one stays, but the language.
    let kept = |app: &App, name: &str| app.machine.kept.get(name);
    let lang = native::preference(hostrix_dashboard::LOOKS[0]);
    app.dashboard()
        .unwrap()
        .set_lang(hostrix_dashboard::Lang::Fr);
    app.leave();
    assert!(app.dashboard().is_none());
    assert_eq!(kept(&app, "session"), None);
    assert_eq!(kept(&app, native::SERVER), None);
    assert_eq!(kept(&app, &lang).as_deref(), Some("fr"));
    assert_eq!(app.connect.typed, url);
}

#[test]
fn another_site_is_not_taken_for_a_server() {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for link in listener.incoming() {
            let mut link = link.unwrap();
            let _ = link.read(&mut [0; 1024]);
            let _ = link.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}");
        }
    });
    let folder = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(machine(folder.path()), &ctx);
    app.go_to(url, &ctx);
    until(&mut app, &ctx, |app| app.connect.wrong.is_some());
    assert!(app.dashboard().is_none());
}

#[test]
fn every_symbol_of_the_dashboard_has_its_drawing() {
    let ctx = egui::Context::default();
    ctx.set_fonts(fonts());
    let mut drawn = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.ctx().fonts_mut(|fonts| {
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                let font = egui::FontId::new(16.0, family);
                for symbol in "●★☆↵←→…·×«»éñ¿€".chars() {
                    assert!(fonts.has_glyph(&font, symbol), "{symbol} in {font:?}");
                }
            }
        });
    });
    drawn.textures_delta.clear();
}
