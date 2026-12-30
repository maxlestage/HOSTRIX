//! The last requests an application answered, or did not: the failed ones,
//! the slow ones, and for each what the application wrote about it.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t};
use crate::model::{LogLine, encode};
use crate::ui::{accent, amber, loading, muted, red};
use crate::ui_pages::title;
use crate::{Answer, AppTab, Dashboard, Key, Load, parse};

/// The name of the tab.
pub(crate) const TAB: &str = n("Requests");
/// Slower than this, in milliseconds, one waits.
const SLOW: f64 = 500.0;

/// Which are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Which {
    /// All of them.
    #[default]
    All,
    /// Those that failed.
    Failed,
    /// Those that took half a second or more.
    Slow,
}

/// One of them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Asked {
    /// The trace it is in.
    pub trace_id: String,
    /// `GET`…
    pub method: String,
    /// The name asked.
    pub host: String,
    /// The page.
    pub path: String,
    /// The answer.
    pub status: u16,
    /// Whether the application gave none.
    pub unanswered: bool,
    /// When.
    pub started_at: String,
    /// Until the answer started, in milliseconds.
    pub took_ms: f64,
}

/// One, and what was written about it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Followed {
    /// The requests of the trace.
    pub spans: Vec<Asked>,
    /// The lines that name it.
    pub logs: Vec<LogLine>,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Requests {
    /// Which are shown.
    pub which: Which,
    /// How their address starts, as typed.
    pub path: String,
    /// They.
    pub all: Load<Vec<Asked>>,
    /// The one looked at.
    pub one: Load<Followed>,
}

/// `132 ms`, `2.4 s`.
pub fn took(ms: f64) -> String {
    if ms < 1000.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{:.1} s", ms / 1000.0)
    }
}

impl Dashboard {
    /// Asks for the last requests of the application shown.
    pub fn ask_requests(&mut self) {
        let Some(name) = self.shown_app() else { return };
        let mut path = format!("/v1/apps/{name}/traces?limit=100");
        match self.requests.which {
            Which::All => {}
            Which::Failed => path.push_str("&failed=true"),
            Which::Slow => path.push_str("&min_ms=500"),
        }
        let typed = self.requests.path.trim();
        if !typed.is_empty() {
            path.push_str("&path=");
            path.push_str(&encode(typed));
        }
        self.requests.one = Load::NotAsked;
        self.requests.all = Load::Loading;
        self.ask(Key::Requests(name), "GET", path, None);
    }

    /// Asks what is known of the one in the trace `id`.
    pub fn follow_request(&mut self, id: &str) {
        let Some(name) = self.shown_app() else { return };
        self.requests.one = Load::Loading;
        let path = format!("/v1/apps/{name}/traces/{}", encode(id));
        self.ask(Key::Request(name), "GET", path, None);
    }

    pub(crate) fn requests_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Requests(name) if self.shown_app().as_ref() == Some(name) => {
                self.requests.all = parse(answer);
            }
            Key::Request(name) if self.shown_app().as_ref() == Some(name) => {
                self.requests.one = parse(answer);
            }
            _ => {}
        }
    }
}

/// How one went.
fn line(ui: &mut egui::Ui, one: &Asked) {
    ui.horizontal_wrapped(|ui| {
        let (text, color) = match one.status {
            _ if one.unanswered => (t("no answer").to_owned(), red()),
            500.. => (one.status.to_string(), red()),
            400.. => (one.status.to_string(), amber()),
            status => (status.to_string(), accent()),
        };
        ui.label(RichText::new(text).color(color).strong());
        let slow = one.took_ms >= SLOW;
        let text = RichText::new(took(one.took_ms));
        ui.label(text.color(if slow { amber() } else { muted() }));
        let at = one.started_at.get(11..19).unwrap_or(&one.started_at);
        ui.label(RichText::new(at).color(muted()));
    });
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t(TAB)) {
        d.open_tab(AppTab::Requests);
        return;
    }
    if d.requests.one != Load::NotAsked {
        followed(d, ui);
        return;
    }
    let before = d.requests.which;
    ui.horizontal_wrapped(|ui| {
        for (which, label) in [
            (Which::All, t("All")),
            (Which::Failed, t("Failed")),
            (Which::Slow, t("Slow")),
        ] {
            ui.selectable_value(&mut d.requests.which, which, label);
        }
    });
    let mut asked = d.requests.which != before;
    ui.horizontal_wrapped(|ui| {
        let field = crate::ui::field(&mut d.requests.path).hint_text(t("Address, like /cart"));
        let typed = ui.add(field.desired_width(180.0));
        asked |= typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        asked |= ui.button(t("Search")).clicked();
    });
    if asked {
        d.ask_requests();
        return;
    }
    if loading(ui, &d.requests.all) {
        return;
    }
    let Load::Loaded(all) = d.requests.all.clone() else {
        return;
    };
    if all.is_empty() {
        let text =
            t("None among the last ones: only some are kept, and they go when HOSTRIX stops.");
        ui.label(RichText::new(text).color(muted()));
        return;
    }
    for one in &all {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            line(ui, one);
            let what = format!("{} {}", one.method, one.path);
            let what = egui::Button::new(RichText::new(what).monospace()).wrap();
            if ui.add(what).clicked() {
                d.follow_request(&one.trace_id);
            }
        });
    }
}

/// The one looked at.
fn followed(d: &mut Dashboard, ui: &mut egui::Ui) {
    if ui.button(format!("← {}", t(TAB))).clicked() {
        d.requests.one = Load::NotAsked;
        return;
    }
    if loading(ui, &d.requests.one) {
        return;
    }
    let Load::Loaded(one) = &d.requests.one else {
        return;
    };
    for span in &one.spans {
        ui.add_space(6.0);
        line(ui, span);
        let address = format!("{} {}{}", span.method, span.host, span.path);
        ui.add(egui::Label::new(RichText::new(address).monospace()).wrap());
    }
    ui.add_space(12.0);
    ui.label(RichText::new(t("What the application wrote about it")).strong());
    if one.logs.is_empty() {
        let text = fill(
            t(
                "Nothing: a line is found here when it holds the header X-Request-Id or traceparent of the request. This one is {}.",
            ),
            &[one.spans.first().map_or("", |span| span.trace_id.as_str())],
        );
        ui.label(RichText::new(text).color(muted()));
        return;
    }
    for line in &one.logs {
        let text = RichText::new(&line.line).monospace().small();
        ui.add(egui::Label::new(text).wrap());
    }
}
