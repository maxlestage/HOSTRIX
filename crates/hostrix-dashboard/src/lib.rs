//! # Hostrix hostrix-dashboard
//!
//! The dashboard of HOSTRIX: an Egui application, compiled to WebAssembly
//! and served by `hostrixd` at the root of its address (`/`), next to the
//! API (`/v1/…`) it talks to.
//!
//! - [`Dashboard`] is the whole interface, written once for egui: it is
//!   tested natively, without a browser;
//! - what it asks the API goes through the [`Fetch`] port: the browser's
//!   `fetch` in the page ([`web`], WebAssembly only), anything in the tests;
//! - answers arrive later: they are kept in an inbox and taken at the next
//!   frame, the interface never waits.
//!
//! Built by `scripts/build-dashboard.sh` into `dist/dashboard/`
//! (`index.html`, the JavaScript glue and the `.wasm`), which `hostrixd`
//! serves from `api.dashboard_dir`.

use std::sync::{Arc, Mutex, PoisonError};

use serde::Deserialize;

#[cfg(target_arch = "wasm32")]
pub mod web;

/// The color of HOSTRIX (emerald).
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(16, 185, 129);

/// What a request answered: the body, or why it failed.
pub type Answer = Result<String, String>;

/// What is called with the answer.
pub type Done = Box<dyn FnOnce(Answer) + Send>;

/// Asks the API.
pub trait Fetch: Send + Sync {
    /// Gets `path` (`/v1/info`) and calls `done` with the answer, now or
    /// later.
    fn get(&self, path: &str, done: Done);
}

/// Something loaded from the API.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Load<T> {
    /// Not asked yet.
    #[default]
    NotAsked,
    /// Asked, no answer yet.
    Loading,
    /// Answered.
    Loaded(T),
    /// Failed, and why.
    Failed(String),
}

/// What `/v1/info` says of the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Info {
    /// `HOSTRIX`.
    pub name: String,
    /// The version of HOSTRIX.
    pub version: String,
    /// Seconds since `hostrixd` started.
    pub uptime_secs: i64,
}

enum Message {
    Info(Answer),
}

/// The dashboard.
pub struct Dashboard {
    fetch: Arc<dyn Fetch>,
    inbox: Arc<Mutex<Vec<Message>>>,
    info: Load<Info>,
}

impl std::fmt::Debug for Dashboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dashboard")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// `3 d 4 h`, `5 h 2 min`, `42 s`.
pub fn uptime(secs: i64) -> String {
    let secs = secs.max(0);
    let (days, hours, minutes) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    if days > 0 {
        format!("{days} d {hours} h")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min")
    } else {
        format!("{secs} s")
    }
}

impl Dashboard {
    /// The dashboard, asking the API through `fetch`.
    pub fn new(fetch: Arc<dyn Fetch>) -> Self {
        Dashboard {
            fetch,
            inbox: Arc::default(),
            info: Load::NotAsked,
        }
    }

    /// What it knows of the server.
    pub fn info(&self) -> &Load<Info> {
        &self.info
    }

    fn ask_info(&mut self) {
        self.info = Load::Loading;
        let inbox = Arc::clone(&self.inbox);
        self.fetch.get(
            "/v1/info",
            Box::new(move |answer| {
                inbox
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(Message::Info(answer));
            }),
        );
    }

    /// Takes the answers arrived since the last frame.
    fn receive(&mut self) {
        let messages: Vec<Message> =
            std::mem::take(&mut *self.inbox.lock().unwrap_or_else(PoisonError::into_inner));
        for message in messages {
            match message {
                Message::Info(Ok(body)) => {
                    self.info = match serde_json::from_str(&body) {
                        Ok(info) => Load::Loaded(info),
                        Err(e) => Load::Failed(format!("the server answered oddly: {e}")),
                    };
                }
                Message::Info(Err(why)) => self.info = Load::Failed(why),
            }
        }
    }

    /// The colors of HOSTRIX on `ctx`.
    pub fn style(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.selection.bg_fill = ACCENT;
        visuals.hyperlink_color = ACCENT;
        visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, ACCENT);
        ctx.set_visuals(visuals);
    }

    /// Draws one frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.receive();
        if self.info == Load::NotAsked {
            self.ask_info();
        }
        egui::Frame::NONE
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.heading(egui::RichText::new("HOSTRIX").color(ACCENT).strong());
                    ui.label("Dashboard");
                });
                ui.separator();
                match &self.info {
                    Load::NotAsked | Load::Loading => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Reaching the server…");
                        });
                        // The answer comes outside of a frame.
                        ui.ctx()
                            .request_repaint_after(std::time::Duration::from_millis(100));
                    }
                    Load::Loaded(info) => {
                        ui.label(format!("{} {}", info.name, info.version));
                        ui.label(format!("Up for {}", uptime(info.uptime_secs)));
                    }
                    Load::Failed(why) => {
                        ui.colored_label(
                            egui::Color32::LIGHT_RED,
                            format!("The server cannot be reached: {why}"),
                        );
                        if ui.button("Try again").clicked() {
                            self.ask_info();
                        }
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests;
