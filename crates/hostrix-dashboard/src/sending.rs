//! Where the logs are sent as they are written: those of an application, or
//! of all of them, to a service outside the server.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::manage::sure;
use crate::model::{day_time, encode};
use crate::ui::{accent, amber, field, loading, muted, red};
use crate::{Answer, Dashboard, Failure, Key, Load, parse, problem};

/// Where they go, and how it goes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Place {
    /// Its address.
    pub address: String,
    /// The headers that open it.
    pub headers: Vec<String>,
    /// Lines that went since the server started.
    pub sent: u64,
    /// Lines it never took.
    pub lost: u64,
    /// When some went for the last time.
    pub last_at: Option<String>,
    /// Since when nothing goes.
    pub failing_since: Option<String>,
    /// Why.
    pub error: Option<String>,
}

/// What the server answers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Seen {
    /// Where they go, of their own.
    pub to: Option<Place>,
    /// Where those of all the applications go.
    pub all_to: Option<String>,
}

/// A place, as it is typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form {
    /// Its address.
    pub address: String,
    /// What opens it: the name of a header, and its value.
    pub headers: Vec<(String, String)>,
}

impl Form {
    /// What is sent of it, once there is enough.
    pub fn body(&self) -> Option<serde_json::Value> {
        let address = self.address.trim();
        if address.is_empty() {
            return None;
        }
        let mut headers = serde_json::Map::new();
        for (name, value) in &self.headers {
            match (name.trim(), value.trim()) {
                (_, "") => {}
                ("", _) => return None,
                (name, value) => {
                    headers.insert(name.to_owned(), value.into());
                }
            }
        }
        Some(serde_json::json!({ "address": address, "headers": headers }))
    }
}

/// What the page shows of it.
#[derive(Debug, Clone, Default)]
pub struct Sending {
    /// Whose: the application shown, or all of them.
    pub whose: Option<String>,
    /// Where they go.
    pub seen: Load<Seen>,
    /// The place being typed.
    pub form: Form,
    /// Whether it is being tried.
    pub trying: bool,
    /// Whether the part of an application is unfolded.
    pub open: bool,
}

fn path(whose: Option<&str>) -> String {
    whose.map_or_else(
        || "/v1/server/logs".to_owned(),
        |app| format!("/v1/apps/{}/logs/destination", encode(app)),
    )
}

impl Dashboard {
    /// Asks where the logs of `whose` go; `None`: those of all.
    pub fn ask_sending(&mut self, whose: Option<&str>) {
        self.sending = Sending {
            whose: whose.map(str::to_owned),
            seen: Load::Loading,
            open: self.sending.open && self.sending.whose.as_deref() == whose,
            ..Sending::default()
        };
        self.ask(Key::Sending, "GET", path(whose), None);
    }

    /// Sends them where it is typed, once it took a test.
    pub fn send_logs(&mut self) {
        let Some(body) = self.sending.form.body().filter(|_| !self.sending.trying) else {
            return;
        };
        self.sending.trying = true;
        self.said = None;
        let path = path(self.sending.whose.as_deref());
        self.ask(Key::SendingChosen, "PUT", path, Some(body.to_string()));
    }

    /// Sends them there no longer.
    pub fn keep_logs_here(&mut self) {
        self.said = None;
        self.managing.armed = None;
        let path = path(self.sending.whose.as_deref());
        self.ask(Key::SendingChosen, "DELETE", path, None);
    }

    pub(crate) fn sending_data(&mut self, key: &Key, answer: &Answer) {
        if *key == Key::Sending {
            self.sending.seen = match answer {
                // For who manages the server.
                Err(Failure {
                    status: 403 | 503, ..
                }) => Load::NotAsked,
                _ => parse(answer),
            };
            return;
        }
        self.sending.trying = false;
        match answer {
            Err(failure) => self.said = Some((false, problem(failure))),
            Ok(_) => {
                self.sending.form = Form::default();
                self.sending.seen = parse(answer);
                self.said = Some((true, t("Done.").to_owned()));
            }
        }
    }
}

/// Where they go, and choosing it.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    if matches!(d.sending.seen, Load::NotAsked) {
        return;
    }
    let of_app = d.sending.whose.is_some();
    if of_app {
        let to = match &d.sending.seen {
            Load::Loaded(seen) => seen.to.as_ref(),
            _ => None,
        };
        // What is wrong is said even folded.
        if let Some(Place {
            failing_since: Some(_),
            address,
            ..
        }) = to
        {
            let text = fill(t("No longer reaching {}"), &[address]);
            ui.label(RichText::new(text).color(red()));
        }
        ui.checkbox(&mut d.sending.open, t("Send them elsewhere"));
        if !d.sending.open {
            return;
        }
    } else {
        ui.add_space(8.0);
        ui.label(RichText::new(t("The logs of all the applications")).strong());
    }
    let about = t(
        "As they are written, to a service of logs (Grafana, Datadog, a collector of OpenTelemetry…): kept as long as you want, and still there if this server is lost.",
    );
    ui.label(RichText::new(about).small().color(muted()));
    if loading(ui, &d.sending.seen) {
        return;
    }
    let Load::Loaded(seen) = d.sending.seen.clone() else {
        return;
    };
    if of_app && let Some(all) = &seen.all_to {
        let text = fill(t("Those of all the applications go to {}"), &[all]);
        ui.label(RichText::new(text).color(muted()));
    }
    if let Some(place) = &seen.to {
        going(d, ui, place);
    }
    form(d, ui, seen.to.is_some());
    ui.add_space(8.0);
}

fn going(d: &mut Dashboard, ui: &mut egui::Ui, place: &Place) {
    ui.label(RichText::new(fill(t("They go to {}"), &[&place.address])).strong());
    let sent = fill(
        t("{} lines since the server started"),
        &[&place.sent.to_string()],
    );
    ui.label(RichText::new(sent).color(accent()));
    if place.lost > 0 {
        let lost = fill(t("{} lines never taken"), &[&place.lost.to_string()]);
        ui.label(RichText::new(lost).color(amber()));
    }
    if let Some(error) = &place.error {
        let text = match &place.failing_since {
            Some(at) => fill(t("Nothing goes since {}: {}"), &[&day_time(at), error]),
            None => error.clone(),
        };
        ui.label(RichText::new(text).color(red()));
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(t("Refresh")).clicked() {
            let whose = d.sending.whose.clone();
            d.ask_sending(whose.as_deref());
        }
        if sure(
            ui,
            &mut d.managing,
            "logs-here",
            t("Send them there no longer"),
        ) {
            d.keep_logs_here();
        }
    });
}

fn form(d: &mut Dashboard, ui: &mut egui::Ui, replaces: bool) {
    let form = &mut d.sending.form;
    let width = ui.available_width();
    ui.label(t("The address it gives for OpenTelemetry (OTLP) over HTTP"));
    ui.add(
        field(&mut form.address)
            .hint_text("https://otlp.example.com")
            .desired_width(width),
    );
    if form.headers.is_empty() {
        form.headers.push(("Authorization".into(), String::new()));
    }
    ui.label(t("The header that opens it, as it gives it"));
    for (at, (name, value)) in form.headers.iter_mut().enumerate() {
        ui.add(
            field(name)
                .id_salt(("header", at))
                .hint_text(t("its name"))
                .desired_width(width.min(200.0)),
        );
        ui.add(
            field(value)
                .id_salt(("header value", at))
                .hint_text(t("its value"))
                .password(true)
                .desired_width(width),
        );
    }
    if form.headers.len() < 8 && ui.button(t("Another header")).clicked() {
        form.headers.push(Default::default());
    }
    let ready = form.body().is_some() && !d.sending.trying;
    let label = match replaces {
        true => t("Send a test there and replace it"),
        false => t("Send a test and keep it"),
    };
    let button = egui::Button::new(label).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.send_logs();
    }
}
