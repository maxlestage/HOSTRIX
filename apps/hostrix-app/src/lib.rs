//! HOSTRIX in a window of its own, without a browser: the screens of the
//! dashboard ([`hostrix_dashboard`]), on a machine that asks the API itself.
//!
//! - it first asks where the server is, in HTTPS unless it is on the same
//!   network ([`hostrix_dashboard::connect`]);
//! - the session, the preferences and that address are kept in one file that
//!   the person alone reads ([`Kept`]); another server is another session;
//! - what needs a browser is done there: signing in with a provider, making
//!   the GitHub App. Notifications stay those of the installed dashboard.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use hostrix_dashboard::Dashboard;
use hostrix_dashboard::connect::Connect;
use hostrix_dashboard::i18n::t;

mod kept;
mod native;

pub use kept::Kept;
pub use native::{Machine, Native};

/// The language the machine speaks (`fr_FR.UTF-8`), when it says.
pub(crate) fn language() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|said| !said.is_empty()))
}

/// Where the application keeps its things: `HOSTRIX_APP_DIR`, else the folder
/// of the system for them.
pub fn folder() -> Option<PathBuf> {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if let Some(chosen) = var("HOSTRIX_APP_DIR") {
        return Some(chosen.into());
    }
    let home = || var("HOME").map(PathBuf::from);
    let system = if cfg!(windows) {
        var("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|home| home.join("Library/Application Support"))
    } else {
        var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home().map(|home| home.join(".config")))
    };
    system.map(|folder| folder.join("hostrix-app"))
}

/// Where files are given, when there is such a folder.
pub fn downloads() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    ["Downloads", "Téléchargements", "Descargas"]
        .iter()
        .map(|name| Path::new(&home).join(name))
        .find(|folder| folder.is_dir())
}

/// The authorities this machine trusts.
///
/// # Errors
/// When it has none.
pub fn roots() -> Result<rustls::RootCertStore, String> {
    let mut roots = rustls::RootCertStore::empty();
    let found = rustls_native_certs::load_native_certs();
    let (added, _) = roots.add_parsable_certificates(found.certs);
    match (added, found.errors.first()) {
        (0, Some(error)) => Err(error.to_string()),
        (0, None) => Err("this machine trusts no authority".to_owned()),
        _ => Ok(roots),
    }
}

/// What a server tried answered: its address, and whether it is one.
type Tried = Arc<Mutex<Option<(String, Result<(), String>)>>>;

/// The fonts of egui: the dots and the arrows, that a browser draws by itself,
/// are in the one of fixed width.
fn fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let fixed = fonts.families.get(&egui::FontFamily::Monospace).cloned();
    let usual = fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default();
    for name in fixed.unwrap_or_default() {
        if !usual.contains(&name) {
            usual.push(name);
        }
    }
    fonts
}

/// The application.
pub struct App {
    machine: Arc<Machine>,
    connect: Connect,
    tried: Tried,
    dashboard: Option<(String, Dashboard)>,
}

impl App {
    /// The application on `machine`, drawn in `ctx`: back at the server it
    /// had, if any.
    pub fn new(machine: Machine, ctx: &egui::Context) -> Self {
        Dashboard::style(ctx);
        ctx.set_fonts(fonts());
        let mut app = App {
            machine: Arc::new(machine),
            connect: Connect::default(),
            tried: Tried::default(),
            dashboard: None,
        };
        if let Some(server) = app.machine.kept.get(native::SERVER) {
            app.open(server, ctx);
        }
        app
    }

    fn open(&mut self, server: String, ctx: &egui::Context) {
        let native = Native::new(Arc::clone(&self.machine), server.clone(), ctx.clone());
        self.dashboard = Some((server, Dashboard::new(Arc::new(native))));
    }

    /// Goes to `server` once it answers as HOSTRIX does.
    pub fn go_to(&mut self, server: String, ctx: &egui::Context) {
        let (tried, ctx) = (Arc::clone(&self.tried), ctx.clone());
        let asked = server.clone();
        self.machine.knock(&asked, move |answer| {
            *tried.lock().unwrap_or_else(PoisonError::into_inner) = Some((server, answer));
            ctx.request_repaint();
        });
    }

    /// Forgets the server, and all that came from it.
    pub fn leave(&mut self) {
        let looks = hostrix_dashboard::LOOKS.map(native::preference);
        let looks: Vec<&str> = looks.iter().map(String::as_str).collect();
        self.machine.kept.forget_but(&looks);
        self.connect = Connect::default();
        if let Some((server, _)) = self.dashboard.take() {
            self.connect.typed = server;
        }
    }

    /// The dashboard, once a server is chosen.
    pub fn dashboard(&mut self) -> Option<&mut Dashboard> {
        self.dashboard.as_mut().map(|(_, dashboard)| dashboard)
    }

    /// Draws one frame.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        self.arrived(ui.ctx());
        let mut other = false;
        let Some((server, dashboard)) = &mut self.dashboard else {
            let kept = |key: &str| self.machine.kept.get(&native::preference(key));
            hostrix_dashboard::connect::speak(&kept, language().as_deref(), ui.ctx());
            let mut asked = None;
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Frame::new().inner_margin(20.0).show(ui, |ui| {
                    asked = self.connect.show(ui);
                });
            });
            if let Some(server) = asked {
                let ctx = ui.ctx().clone();
                self.go_to(server, &ctx);
            }
            return;
        };
        if dashboard.signed_in() {
            dashboard.show(ui);
        } else {
            // The dashboard clears the whole screen: this is drawn after it.
            let whole = ui.available_rect_before_wrap();
            let (above, below) = whole.split_top_bottom_at_y(whole.top() + 56.0);
            let at = |rect: egui::Rect| egui::UiBuilder::new().max_rect(rect);
            ui.scope_builder(at(below), |ui| dashboard.show(ui));
            ui.scope_builder(at(above.shrink2(egui::vec2(14.0, 10.0))), |ui| {
                ui.horizontal(|ui| {
                    other = ui.button(t("Another server")).clicked();
                    let name = egui::RichText::new(server.as_str()).monospace();
                    ui.add(egui::Label::new(name).truncate());
                });
            });
        }
        self.say(ui.ctx());
        if other {
            self.leave();
        }
    }

    /// The server tried, if it answered.
    fn arrived(&mut self, ctx: &egui::Context) {
        let tried = self
            .tried
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match tried {
            Some((server, Ok(()))) => {
                self.connect = Connect::default();
                self.machine.kept.set(native::SERVER, Some(&server));
                self.open(server, ctx);
            }
            Some((_, Err(why))) => self.connect.failed(&why),
            None => {}
        }
    }

    /// What the machine has to say, until it is read.
    fn say(&self, ctx: &egui::Context) {
        let mut said = self
            .machine
            .said
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(text) = said.clone() else { return };
        let read = egui::Modal::new(egui::Id::unique("said")).show(ctx, |ui| {
            ui.set_max_width(ui.available_width().min(340.0));
            ui.label(text);
            ui.add_space(8.0);
            let button = egui::Button::new(t("Close")).min_size(egui::vec2(96.0, 40.0));
            ui.add(button).clicked()
        });
        if read.inner || read.should_close() {
            *said = None;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}

#[cfg(test)]
mod tests;
