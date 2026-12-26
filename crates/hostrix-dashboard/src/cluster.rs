//! The server of a region, seen from the global one: how it is, what runs
//! there, and what is asked of it.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t, tw};
use crate::manage::{renew, sure};
use crate::model::{day_time, encode};
use crate::regions::{Cluster, state};
use crate::ui::{amber, loading, muted, red, said};
use crate::{Answer, Dashboard, Key, Load, Screen};

/// An application there, in one environment.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Runs {
    /// Its name.
    pub name: String,
    /// The environment.
    pub environment: String,
    /// The version that serves.
    pub version: Option<i64>,
    /// Its commit.
    pub commit: Option<String>,
}

/// What was asked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Work {
    /// `deploy`, `restart` or `scale`.
    #[serde(rename = "do")]
    pub what: String,
    /// The application.
    pub app: String,
    /// The environment.
    pub environment: Option<String>,
    /// How many, for a scale.
    pub instances: Option<u32>,
}

/// Something asked of it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Order {
    /// Its number.
    pub id: String,
    /// What.
    pub work: Work,
    /// Where it is.
    pub state: String,
    /// What it answered.
    pub said: Option<String>,
    /// When it was asked.
    pub asked_at: String,
}

/// Something that happened there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Happened {
    /// When.
    pub at: String,
    /// What (`deployment_failed`).
    pub kind: String,
    /// To which application, when it is still there.
    pub app: Option<String>,
}

/// What of it is worth being told here.
const TOLD: [&str; 6] = [
    "alert",
    "crash_loop",
    "deployment_failed",
    "deployment_succeeded",
    "incident_changed",
    "node_changed",
];

/// `GET /v1/clusters/:cluster`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Whole {
    /// The server.
    pub cluster: Cluster,
    /// What it runs.
    pub apps: Vec<Runs>,
    /// What was asked of it.
    pub orders: Vec<Order>,
    /// What happened there, the newest first.
    pub events: Vec<Happened>,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    /// The server.
    pub whole: Load<Whole>,
    /// The application being scaled, its environment, and how many.
    pub scaling: Option<(String, String, u32)>,
}

impl Dashboard {
    pub(crate) fn ask_cluster(&mut self, name: &str) {
        if !matches!(&self.cluster.whole, Load::Loaded(whole) if whole.cluster.name == name) {
            self.cluster = Shown {
                whole: Load::Loading,
                scaling: None,
            };
        }
        let path = format!("/v1/clusters/{}", encode(name));
        self.ask(Key::Cluster(name.to_owned()), "GET", path, None);
    }

    pub(crate) fn cluster_data(&mut self, name: &str, answer: &Answer) {
        if self.screen == Screen::Cluster(name.to_owned()) {
            renew(&mut self.cluster.whole, answer);
        }
    }

    /// Asks `what` of the server shown, for `app` as it was read.
    pub fn order(&mut self, app: &Runs, what: &str, instances: Option<u32>) {
        let Screen::Cluster(name) = &self.screen else {
            return;
        };
        let mut body = serde_json::json!({
            "do": what, "app": app.name, "environment": app.environment,
        });
        match (what, instances) {
            ("scale", Some(instances)) => body["instances"] = instances.into(),
            // Not over something deployed there since.
            ("deploy", _) => body["expect"] = app.commit.clone().into(),
            _ => {}
        }
        let path = format!("/v1/clusters/{}/orders", encode(name));
        self.manage("POST", path, Some(body));
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui, name: &str) {
    ui.horizontal_wrapped(|ui| {
        if ui.button(format!("← {}", t("Regions"))).clicked() {
            d.open(Screen::Regions);
        } else if ui.button(t("Refresh")).clicked() {
            d.ask_cluster(name);
        }
    });
    if d.screen == Screen::Regions {
        return;
    }
    said(d, ui);
    if loading(ui, &d.cluster.whole) {
        return;
    }
    let Load::Loaded(whole) = d.cluster.whole.clone() else {
        return;
    };
    let one = &whole.cluster;
    ui.label(RichText::new(&one.name).size(20.0).strong());
    ui.horizontal_wrapped(|ui| {
        state(ui, &one.state);
        ui.label(fill(t("Region {}"), &[&one.region]));
        if let Some(software) = &one.software {
            ui.label(RichText::new(format!("HOSTRIX {software}")).color(muted()));
        }
    });
    if let Some(at) = &one.reported_at {
        let text = fill(t("As it said on {} (UTC)"), &[&day_time(at)]);
        ui.label(RichText::new(text).small().color(muted()));
    }
    if one.state != "online" {
        let text = t("What is asked now is done when it comes back.");
        ui.label(RichText::new(text).color(amber()));
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("Applications")).strong());
    for app in &whole.apps {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            application(d, ui, app, one.orders);
        });
    }
    let told = whole.events.iter();
    let told = told.filter(|one| TOLD.contains(&one.kind.as_str()));
    let told: Vec<&Happened> = told.take(10).collect();
    if !told.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new(t("What happened there")).strong());
    }
    for one in told {
        ui.horizontal_wrapped(|ui| {
            ui.label(tw(&one.kind));
            if let Some(app) = &one.app {
                ui.label(app);
            }
            ui.label(RichText::new(day_time(&one.at)).small().color(muted()));
        });
    }
    if whole.orders.is_empty() {
        return;
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("What was asked of it")).strong());
    for order in whole.orders.iter().take(20) {
        let work = &order.work;
        let line = format!("{} · {} · {}", tw(&work.what), work.app, tw(&order.state));
        ui.horizontal_wrapped(|ui| {
            ui.label(line);
            ui.label(
                RichText::new(day_time(&order.asked_at))
                    .small()
                    .color(muted()),
            );
            if order.state == "waiting" && ui.small_button(t("Cancel")).clicked() {
                let path = format!("/v1/clusters/{}/orders/{}", encode(&one.name), order.id);
                d.manage("DELETE", path, None);
            }
        });
        if let Some(said) = &order.said {
            let failed = matches!(order.state.as_str(), "failed" | "conflict");
            let color = if failed { red() } else { muted() };
            ui.label(RichText::new(said).small().color(color));
        }
    }
}

fn application(d: &mut Dashboard, ui: &mut egui::Ui, app: &Runs, orders: bool) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&app.name).strong());
        ui.label(&app.environment);
        let version = match app.version {
            Some(version) => format!("v{version}"),
            None => t("nothing deployed").to_owned(),
        };
        ui.label(RichText::new(version).color(muted()));
    });
    if !orders {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (what, text) in [("deploy", n("Deploy")), ("restart", n("Start again"))] {
            let id = format!("{what} {} {}", app.name, app.environment);
            if sure(ui, &mut d.managing, &id, t(text)) {
                d.order(app, what, None);
            }
        }
        let mine = |(name, environment, _): &(String, String, u32)| {
            *name == app.name && *environment == app.environment
        };
        let Some((_, _, wanted)) = d.cluster.scaling.as_mut().filter(|one| mine(one)) else {
            if ui.button(t("Scale")).clicked() {
                d.cluster.scaling = Some((app.name.clone(), app.environment.clone(), 1));
            }
            return;
        };
        ui.label(t("Instances"));
        ui.add(egui::DragValue::new(wanted).range(1..=64));
        let wanted = *wanted;
        let ready = !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Do it")))
            .clicked()
        {
            d.order(app, "scale", Some(wanted));
            d.cluster.scaling = None;
        }
        if ui.button(t("Cancel")).clicked() {
            d.cluster.scaling = None;
        }
    });
}
