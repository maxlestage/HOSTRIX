//! What answers before the instances of an application: its cache, its
//! limits, and the machines that answer the visitors near them.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::model::bytes;
use crate::ui::{accent, amber, muted, red};
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// What a cache and the limits did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Counts {
    /// Given from the cache.
    pub hits: u64,
    /// The same, past their time.
    pub stale: u64,
    /// Asked of the application.
    pub misses: u64,
    /// Refused.
    pub refused: u64,
    /// The bytes given from the cache.
    pub bytes: u64,
}

impl Counts {
    /// What came from the cache, of what could.
    fn line(&self) -> String {
        let given = self.hits + self.stale;
        let percent = (given * 100).checked_div(given + self.misses);
        let mut said = vec![match percent {
            Some(percent) => fill(
                t("{}% from the cache ({})"),
                &[&percent.to_string(), &bytes(self.bytes)],
            ),
            None => t("Nothing was asked that may be kept.").to_owned(),
        }];
        if self.refused > 0 {
            said.push(fill(
                t("{} request(s) refused"),
                &[&self.refused.to_string()],
            ));
        }
        said.join(" · ")
    }
}

/// What was answered in the last hour.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Hour {
    /// The requests.
    pub requests: u64,
    /// Those answered 5xx.
    pub errors: u64,
    /// 95% were answered within this, in milliseconds.
    pub p95_ms: Option<u64>,
    /// The cache.
    pub cache: Counts,
}

impl Hour {
    fn line(&self) -> String {
        let mut said = vec![fill(
            t("{} request(s) in the last hour"),
            &[&self.requests.to_string()],
        )];
        if let Some(p95) = self.p95_ms {
            said.push(fill(t("95% within {} ms"), &[&p95.to_string()]));
        }
        if self.errors > 0 {
            said.push(fill(t("{} error(s)"), &[&self.errors.to_string()]));
        }
        said.join(" · ")
    }
}

/// What a region answered.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Region {
    /// Its name.
    pub region: String,
    /// The machines that answer there.
    pub edges: Vec<String>,
    /// What they answered.
    pub hour: Hour,
}

/// `GET /v1/apps/:id/edge`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct AppEdge {
    /// What the application asked for.
    pub policy: serde_json::Map<String, serde_json::Value>,
    /// What the cache of this server did.
    pub here: Counts,
    /// What each region answered.
    pub regions: Vec<Region>,
}

/// A machine that answers the visitors near it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Edge {
    /// Its name.
    pub node: String,
    /// Its region.
    pub region: String,
    /// Whether it is connected.
    pub connected: bool,
    /// Whether it answers for what it should.
    pub synchronized: bool,
    /// What is wrong.
    pub problems: Vec<String>,
    /// What it answered.
    pub hour: Hour,
}

/// What a purge answers.
#[derive(Debug, Deserialize)]
struct Purged {
    waiting: Vec<String>,
}

impl Dashboard {
    /// Asks what answers before the instances of `name`.
    pub(crate) fn ask_edge(&mut self, name: &str) {
        self.app_edge = Load::Loading;
        self.ask(
            Key::AppEdge(name.to_owned()),
            "GET",
            format!("/v1/apps/{name}/edge"),
            None,
        );
    }

    /// Asks the application shown again for all that was kept of it.
    pub fn empty_cache(&mut self) {
        let Screen::App(name) = self.screen.clone() else {
            return;
        };
        self.said = None;
        self.ask(
            Key::Purged(name.clone()),
            "POST",
            format!("/v1/apps/{name}/edge/purge"),
            Some(serde_json::json!({ "everything": true }).to_string()),
        );
    }

    pub(crate) fn edge_data(&mut self, key: Key, answer: &Answer) {
        let here = |name: &str| self.screen == Screen::App(name.to_owned());
        match key {
            // One that does not know them shows none.
            Key::Edges => {
                if let Load::Loaded(edges) = parse(answer) {
                    self.edges = edges;
                }
            }
            Key::AppEdge(name) if here(&name) => self.app_edge = parse(answer),
            Key::Purged(name) if here(&name) => match answer {
                Err(failure) => self.said = Some((false, problem(failure))),
                Ok(_) => {
                    let waiting = match parse::<Purged>(answer) {
                        Load::Loaded(purged) => purged.waiting,
                        _ => Vec::new(),
                    };
                    self.said = Some(if waiting.is_empty() {
                        (true, t("The cache is empty.").to_owned())
                    } else {
                        let waiting = waiting.join(", ");
                        (
                            false,
                            fill(t("The cache is not empty yet at {}."), &[&waiting]),
                        )
                    });
                    self.ask_edge(&name);
                }
            },
            _ => {}
        }
    }
}

/// What answers before the instances of the application shown.
pub(crate) fn section(d: &mut Dashboard, ui: &mut egui::Ui) {
    let edge = match &d.app_edge {
        Load::Loaded(edge) => edge.clone(),
        // A server that has none has nothing to say.
        Load::Failed(_) | Load::NotAsked => return,
        Load::Loading => {
            ui.spinner();
            return;
        }
    };
    ui.add_space(8.0);
    ui.label(RichText::new(t("Before the application")).strong());
    if edge.policy.is_empty() {
        let none = t("Its hostrix.toml may give it a cache, limits and answers near its visitors.");
        ui.label(RichText::new(none).color(muted()));
        return;
    }
    let caches = edge.policy.contains_key("cache") || edge.policy.contains_key("rules");
    if caches || edge.here.refused > 0 {
        ui.label(edge.here.line());
    }
    for region in &edge.regions {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&region.region).strong());
            ui.label(RichText::new(region.edges.join(", ")).color(muted()));
        });
        ui.label(region.hour.line());
        ui.label(RichText::new(region.hour.cache.line()).color(muted()));
    }
    if caches && ui.button(t("Empty the cache")).clicked() {
        d.empty_cache();
    }
}

/// What the machine `name` answers to the visitors near it, when it does.
pub(crate) fn of_machine(d: &Dashboard, ui: &mut egui::Ui, name: &str) {
    let Some(edge) = d.edges.iter().find(|e| e.node == name) else {
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(t("Answers the visitors near it"));
        let (how, color) = match (edge.connected, edge.synchronized) {
            (false, _) => (tw("lost"), red()),
            (true, false) => (t("not up to date yet"), amber()),
            (true, true) => (t("up to date"), accent()),
        };
        ui.label(RichText::new(how).color(color));
    });
    ui.label(RichText::new(edge.hour.line()).color(muted()));
    for problem in &edge.problems {
        ui.label(RichText::new(problem).color(amber()));
    }
}
