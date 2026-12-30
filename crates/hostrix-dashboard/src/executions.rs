//! What HOSTRIX calls of an application without a visitor: its queues, the
//! events and the hours it asks for, its workflows; what was called, what
//! became of it, tried again or stopped.

use std::collections::BTreeMap;

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::manage::sure;
use crate::model::day_time;
use crate::ui::{accent, amber, loading, muted, red};
use crate::ui_pages::title;
use crate::{Answer, AppTab, Dashboard, Key, Load, Screen, parse, problem};

/// `GET /v1/apps/:id/triggers`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Triggers {
    /// Its queues, by name.
    pub queues: BTreeMap<String, Queue>,
    /// The paths events and hours call.
    pub triggers: Vec<Trigger>,
    /// Its workflows, by name.
    pub workflows: BTreeMap<String, Workflow>,
}

/// A queue.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Queue {
    /// Where its messages go.
    pub path: String,
    /// How many wait.
    pub waiting: u64,
    /// How many are being given.
    pub running: u64,
}

/// What calls a path by itself.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Trigger {
    /// The event.
    pub event: Option<String>,
    /// The hour.
    pub schedule: Option<String>,
    /// What is called.
    pub path: String,
    /// What is run in its place.
    #[serde(default)]
    pub command: Option<String>,
}

/// Steps in an order.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Workflow {
    /// Its steps.
    pub steps: Vec<Step>,
}

/// A step.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Step {
    /// Its name.
    pub name: String,
}

/// An execution.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Execution {
    /// Its id.
    pub id: String,
    /// What started it.
    pub source: String,
    /// The queue, the event, the schedule, the workflow or the path.
    pub name: String,
    /// Which step of its workflow.
    pub step: Option<String>,
    /// Where it is.
    pub state: String,
    /// How many times it was tried.
    pub attempts: u32,
    /// How many times it may be.
    pub max_attempts: u32,
    /// When it was asked.
    pub created_at: String,
    /// When it is tried next.
    pub due_at: Option<String>,
    /// Why the last attempt failed.
    pub error: Option<String>,
}

/// A command run by hand, and one's own execution followed to its end.
#[derive(Debug, Clone, Default)]
pub struct Once {
    /// The command, as typed.
    pub command: String,
    /// Whether it is sent.
    pub sending: bool,
    /// The one followed.
    pub followed: Option<String>,
    /// When it was last asked for, in seconds.
    pub asked: f64,
}

/// Between two looks at the one followed, in seconds.
const AGAIN: f64 = 2.0;

/// One, with what was said.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Whole {
    /// The execution.
    #[serde(flatten)]
    pub execution: Execution,
    /// What was sent.
    pub payload: String,
    /// The last answer.
    pub answer: Option<String>,
    /// The steps of a workflow.
    #[serde(default)]
    pub steps: Vec<Whole>,
}

fn color(state: &str) -> egui::Color32 {
    match state {
        "succeeded" => accent(),
        "failed" => red(),
        "running" => amber(),
        _ => muted(),
    }
}

/// The beginning of `text`: a page is no place for 256 KiB.
fn beginning(text: &str) -> String {
    let mut short: String = text.chars().take(2000).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

impl Dashboard {
    /// Asks what calls `name`, and what was called.
    pub(crate) fn ask_executions(&mut self, name: &str) {
        self.triggers = Load::Loading;
        self.ask(
            Key::Triggers(name.to_owned()),
            "GET",
            format!("/v1/apps/{name}/triggers"),
            None,
        );
        self.executions = Load::Loading;
        self.execution = Load::NotAsked;
        self.ask(
            Key::Executions(name.to_owned()),
            "GET",
            format!("/v1/apps/{name}/executions?limit=50"),
            None,
        );
    }

    /// Shows the execution `id` of the application shown whole.
    pub fn open_execution(&mut self, id: &str) {
        let Screen::App(name) = self.screen.clone() else {
            return;
        };
        self.execution = Load::Loading;
        self.ask(
            Key::Execution(name.clone()),
            "GET",
            format!("/v1/apps/{name}/executions/{id}"),
            None,
        );
    }

    /// Runs the command typed once, with what is in production.
    pub fn run_once(&mut self) {
        let Some(name) = self.shown_app() else { return };
        let command = self.once.command.trim().to_owned();
        if command.is_empty() || std::mem::replace(&mut self.once.sending, true) {
            return;
        }
        self.said = None;
        self.managing.armed = None;
        self.ask(
            Key::RunOnce(name.clone()),
            "POST",
            format!("/v1/apps/{name}/executions"),
            Some(serde_json::json!({ "command": command }).to_string()),
        );
    }

    /// Looks again at the one followed, until its end.
    pub(crate) fn follow_once(&mut self) {
        let shown = self.app_tab == AppTab::Executions && self.shown_app().is_some();
        let now = self.platform.now();
        if shown
            && let Some(id) = self.once.followed.clone()
            && now - self.once.asked >= AGAIN
        {
            self.once.asked = now;
            if let Some(name) = self.shown_app() {
                let path = format!("/v1/apps/{name}/executions/{id}");
                self.ask(Key::Execution(name), "GET", path, None);
            }
        }
    }

    /// Asks the execution `id` to `retry` or to `cancel`.
    pub fn change_execution(&mut self, id: &str, order: &str) {
        let Screen::App(name) = self.screen.clone() else {
            return;
        };
        self.said = None;
        self.ask(
            Key::ExecutionChanged(name.clone()),
            "POST",
            format!("/v1/apps/{name}/executions/{id}"),
            Some(serde_json::json!({ "do": order }).to_string()),
        );
    }

    pub(crate) fn executions_data(&mut self, key: Key, answer: &Answer) {
        let here = |name: &str| self.screen == Screen::App(name.to_owned());
        match key {
            Key::Triggers(name) if here(&name) => self.triggers = parse(answer),
            Key::Executions(name) if here(&name) => self.executions = parse(answer),
            Key::RunOnce(name) => {
                self.once.sending = false;
                match parse::<Vec<Execution>>(answer) {
                    Load::Loaded(started) if here(&name) => {
                        self.once.command.clear();
                        self.ask_executions(&name);
                        self.once.followed = started.first().map(|one| one.id.clone());
                        self.once.asked = self.platform.now();
                        if let Some(one) = started.first() {
                            self.open_execution(&one.id);
                        }
                    }
                    Load::Failed(why) if here(&name) => self.said = Some((false, why)),
                    _ => {}
                }
            }
            // Looked at again in a moment.
            Key::Execution(_) if answer.is_err() && self.once.followed.is_some() => {}
            Key::Execution(name) if here(&name) => {
                self.execution = parse(answer);
                let Load::Loaded(whole) = &self.execution else {
                    return;
                };
                let now = &whole.execution;
                if let Load::Loaded(all) = &mut self.executions
                    && let Some(one) = all.iter_mut().find(|one| one.id == now.id)
                {
                    *one = now.clone();
                }
                let over = !matches!(now.state.as_str(), "waiting" | "running");
                if over && self.once.followed.as_ref() == Some(&now.id) {
                    self.once.followed = None;
                }
            }
            Key::ExecutionChanged(name) if here(&name) => match answer {
                Err(failure) => self.said = Some((false, problem(failure))),
                Ok(_) => {
                    self.ask_executions(&name);
                    self.said = Some((true, t("Asked: refresh to see how it goes.").into()));
                }
            },
            _ => {}
        }
    }
}

/// The page of the executions.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Executions")) {
        d.open_tab(AppTab::Executions);
        return;
    }
    if let Load::Loaded(triggers) = &d.triggers {
        starts(ui, triggers);
    }
    once(d, ui);
    if loading(ui, &d.executions) {
        return;
    }
    let Load::Loaded(all) = d.executions.clone() else {
        return;
    };
    ui.add_space(8.0);
    if all.is_empty() {
        ui.label(RichText::new(t("Nothing was called yet.")).color(muted()));
        return;
    }
    let shown = match &d.execution {
        Load::Loaded(whole) => Some(whole.clone()),
        _ => None,
    };
    let (mut open, mut order) = (None, None);
    for one in &all {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tw(&one.state))
                        .color(color(&one.state))
                        .strong(),
                );
                ui.label(format!("{} {}", tw(&one.source), one.name));
                ui.label(RichText::new(day_time(&one.created_at)).color(muted()));
                ui.label(
                    RichText::new(fill(
                        t("tried {} of {}"),
                        &[&one.attempts.to_string(), &one.max_attempts.to_string()],
                    ))
                    .color(muted()),
                );
            });
            if let Some(error) = &one.error {
                ui.label(RichText::new(error).color(color(&one.state)));
            }
            if let Some(due) = one.due_at.as_ref().filter(|_| one.attempts > 0) {
                let line = fill(t("Tried again: {} (UTC)"), &[&day_time(due)]);
                ui.label(RichText::new(line).color(muted()));
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("Details")).clicked() {
                    open = Some(one.id.clone());
                }
                match one.state.as_str() {
                    "failed" | "cancelled" if ui.button(t("Try again")).clicked() => {
                        order = Some((one.id.clone(), "retry"));
                    }
                    "waiting" | "running" if ui.button(t("Stop")).clicked() => {
                        order = Some((one.id.clone(), "cancel"));
                    }
                    _ => {}
                }
            });
            if let Some(whole) = shown.as_ref().filter(|w| w.execution.id == one.id) {
                said(ui, whole);
            }
        });
    }
    if let Some(id) = open {
        d.open_execution(&id);
    }
    if let Some((id, order)) = order {
        d.change_execution(&id, order);
    }
}

/// A command run by hand.
fn once(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.label(RichText::new(t("Run a command once")).strong());
    let what = t(
        "In an instance of its own, with the release in production, its variables and its volumes. It has 15 minutes.",
    );
    ui.label(RichText::new(what).small().color(muted()));
    let width = ui.available_width();
    let field = crate::ui::field(&mut d.once.command).hint_text("python manage.py migrate");
    ui.add(field.desired_width(width));
    let ready = !d.once.command.trim().is_empty() && !d.once.sending;
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled_ui(ready, |ui| {
            if sure(ui, &mut d.managing, "run once", t("Run it")) {
                d.run_once();
            }
        });
        if d.once.followed.is_some() {
            ui.spinner();
            let again = std::time::Duration::from_secs(1);
            ui.ctx().request_repaint_after(again);
        }
    });
}

fn starts(ui: &mut egui::Ui, triggers: &Triggers) {
    if *triggers == Triggers::default() {
        ui.label(
            RichText::new(t(
                "Nothing calls it by itself: its hostrix.toml may give it queues, triggers and workflows.",
            ))
            .color(muted()),
        );
        return;
    }
    for (name, queue) in &triggers.queues {
        ui.label(fill(
            t("Queue {} ({}): {} waiting, {} running"),
            &[
                name,
                &queue.path,
                &queue.waiting.to_string(),
                &queue.running.to_string(),
            ],
        ));
    }
    for trigger in &triggers.triggers {
        if let Some(on) = trigger.event.as_ref().or(trigger.schedule.as_ref()) {
            ui.label(fill(
                t("On {}: {}"),
                &[on, trigger.command.as_ref().unwrap_or(&trigger.path)],
            ));
        }
    }
    for (name, workflow) in &triggers.workflows {
        let steps: Vec<&str> = workflow.steps.iter().map(|s| s.name.as_str()).collect();
        ui.label(fill(t("Workflow {}: {}"), &[name, &steps.join(", ")]));
    }
}

/// What was sent and answered.
fn said(ui: &mut egui::Ui, whole: &Whole) {
    let text = |ui: &mut egui::Ui, title: &str, text: &str| {
        if !text.is_empty() {
            ui.label(RichText::new(title).color(muted()).small());
            ui.add(egui::Label::new(RichText::new(beginning(text)).monospace().small()).wrap());
        }
    };
    text(ui, t("Sent"), &whole.payload);
    text(
        ui,
        t("Answered"),
        whole.answer.as_deref().unwrap_or_default(),
    );
    for step in &whole.steps {
        let one = &step.execution;
        ui.horizontal_wrapped(|ui| {
            ui.label(one.step.as_deref().unwrap_or_default());
            ui.label(RichText::new(tw(&one.state)).color(color(&one.state)));
            if let Some(error) = &one.error {
                ui.label(RichText::new(error).color(muted()));
            }
        });
    }
}
