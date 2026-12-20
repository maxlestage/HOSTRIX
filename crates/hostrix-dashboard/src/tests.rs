use super::*;

/// Answers from a list, at once or when told.
#[derive(Default)]
struct Told {
    answers: Mutex<Vec<Answer>>,
    asked: Mutex<Vec<String>>,
    held: Mutex<Vec<Done>>,
    hold: bool,
}

impl Fetch for Told {
    fn get(&self, path: &str, done: Done) {
        self.asked.lock().unwrap().push(path.to_owned());
        if self.hold {
            self.held.lock().unwrap().push(done);
        } else {
            done(self.answers.lock().unwrap().remove(0));
        }
    }
}

/// Draws one frame of `dashboard`.
fn frame(ctx: &egui::Context, dashboard: &mut Dashboard) {
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| dashboard.show(ui));
    // No renderer here to take the textures.
    output.textures_delta.clear();
}

#[test]
fn the_server_is_asked_once_and_shown() {
    let told = Arc::new(Told {
        hold: true,
        ..Told::default()
    });
    let mut dashboard = Dashboard::new(told.clone());
    let ctx = egui::Context::default();
    Dashboard::style(&ctx);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.info(), &Load::Loading);
    frame(&ctx, &mut dashboard);
    assert_eq!(
        told.asked.lock().unwrap().as_slice(),
        ["/v1/info"],
        "asked once"
    );

    // The answer arrives between two frames.
    let done = told.held.lock().unwrap().pop().unwrap();
    done(Ok(
        r#"{"name":"HOSTRIX","version":"0.8.0","uptime_secs":3700,"api":{}}"#.into(),
    ));
    frame(&ctx, &mut dashboard);
    assert_eq!(
        dashboard.info(),
        &Load::Loaded(Info {
            name: "HOSTRIX".into(),
            version: "0.8.0".into(),
            uptime_secs: 3700,
        })
    );
}

#[test]
fn a_server_that_fails_can_be_asked_again() {
    let told = Arc::new(Told::default());
    told.answers
        .lock()
        .unwrap()
        .extend([Err("502 Bad Gateway".to_owned()), Ok("not json".to_owned())]);
    let mut dashboard = Dashboard::new(told.clone());
    let ctx = egui::Context::default();
    frame(&ctx, &mut dashboard);
    frame(&ctx, &mut dashboard);
    assert_eq!(dashboard.info(), &Load::Failed("502 Bad Gateway".into()));
    // The button asks again (here, directly).
    dashboard.ask_info();
    frame(&ctx, &mut dashboard);
    assert!(matches!(dashboard.info(), Load::Failed(why) if why.contains("oddly")));
    assert_eq!(told.asked.lock().unwrap().len(), 2);
}

#[test]
fn uptimes_read_well() {
    assert_eq!(uptime(42), "42 s");
    assert_eq!(uptime(125), "2 min");
    assert_eq!(uptime(3 * 3600 + 120), "3 h 2 min");
    assert_eq!(uptime(2 * 86_400 + 5 * 3600), "2 d 5 h");
    assert_eq!(uptime(-5), "0 s");
}
