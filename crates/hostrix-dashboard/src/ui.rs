//! The drawing of the dashboard: one column, phone first, that scrolls
//! down and never sideways.

use egui::{Color32, RichText};

use crate::model::{AppDetail, LiveDeployment};
use crate::ui_pages::{server, users};
use crate::{ACCENT, AppTab, Dashboard, LiveState, Load, Screen};

/// The widest the column grows.
const COLUMN: f32 = 760.0;
pub(crate) const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub(crate) const RED: Color32 = Color32::from_rgb(239, 68, 68);
pub(crate) const MUTED: Color32 = Color32::from_rgb(148, 163, 184);

/// What the last action said.
pub(crate) fn said(d: &Dashboard, ui: &mut egui::Ui) {
    if let Some((fine, text)) = &d.said
        && !text.is_empty()
    {
        ui.colored_label(if *fine { AMBER } else { RED }, text);
    }
}

pub(crate) fn level_color(level: &str) -> Color32 {
    match level {
        "critical" | "failed" | "cancelled" => RED,
        "warning" | "running" | "queued" => AMBER,
        _ => ACCENT,
    }
}

/// A short commit.
fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

pub(crate) fn draw(d: &mut Dashboard, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let width = ui.available_width().min(COLUMN);
            let side = ((ui.available_width() - width) / 2.0).max(0.0);
            ui.horizontal(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_max_width(width);
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::same(14))
                        .show(ui, |ui| {
                            header(d, ui);
                            ui.separator();
                            if d.signed_in() {
                                match d.screen.clone() {
                                    Screen::Overview => overview(d, ui),
                                    Screen::Apps => apps(d, ui),
                                    Screen::App(name) => app(d, ui, &name),
                                    Screen::Server => server(d, ui),
                                    Screen::Users => users(d, ui),
                                }
                            } else {
                                sign_in(d, ui);
                            }
                        });
                });
            });
        });
}

fn header(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.heading(RichText::new("HOSTRIX").color(ACCENT).strong());
        if let Load::Loaded(info) = &d.info {
            ui.label(RichText::new(&info.version).small().color(MUTED));
        }
        if d.signed_in() {
            let (dot, text) = match d.live_state {
                LiveState::On => (ACCENT, "live"),
                LiveState::Connecting => (AMBER, "connecting"),
                LiveState::Off | LiveState::Closed(_) => (MUTED, "offline"),
            };
            ui.label(RichText::new(format!("● {text}")).small().color(dot));
        }
    });
    if !d.signed_in() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        let on_overview = d.screen == Screen::Overview;
        if ui.selectable_label(on_overview, "Overview").clicked() {
            d.open(Screen::Overview);
        }
        let on_apps = matches!(d.screen, Screen::Apps | Screen::App(_));
        if ui.selectable_label(on_apps, "Applications").clicked() {
            d.open(Screen::Apps);
        }
        if ui
            .selectable_label(d.screen == Screen::Server, "Server")
            .clicked()
        {
            d.open(Screen::Server);
        }
        if ui
            .selectable_label(d.screen == Screen::Users, "Users")
            .clicked()
        {
            d.open(Screen::Users);
        }
    });
    ui.horizontal_wrapped(|ui| {
        if let Load::Loaded(me) = &d.me {
            ui.label(RichText::new(format!("{} · {}", me.name, me.role)).color(MUTED));
        }
        if ui.button("Sign out").clicked() {
            d.sign_out();
        }
    });
}

fn sign_in(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.label(RichText::new("Sign in").size(20.0).strong());
    if let Some(notice) = &d.notice {
        ui.colored_label(AMBER, notice);
    }
    match &d.info {
        Load::Failed(why) => {
            ui.colored_label(RED, format!("The server cannot be reached: {why}"));
            if ui.button("Try again").clicked() {
                d.ask_info();
            }
        }
        Load::Loaded(info) => {
            ui.label(
                RichText::new(format!("Up for {}", crate::uptime(info.uptime_secs))).color(MUTED),
            );
        }
        _ => {}
    }
    ui.add_space(8.0);
    let width = ui.available_width();
    ui.label("E-mail");
    ui.add(
        egui::TextEdit::singleline(&mut d.form.email)
            .hint_text("you@example.com")
            .desired_width(width),
    );
    ui.label("Password");
    let password = ui.add(
        egui::TextEdit::singleline(&mut d.form.password)
            .password(true)
            .desired_width(width),
    );
    let mut submit = password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if d.form.needs_code {
        ui.label("Code (two-factor authentication)");
        let code = ui.add(
            egui::TextEdit::singleline(&mut d.form.code)
                .hint_text("123456")
                .desired_width(width),
        );
        submit |= code.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    }
    ui.add_space(6.0);
    let ready = !d.form.sending && !d.form.email.trim().is_empty() && !d.form.password.is_empty();
    let button = ui.add_enabled(
        ready,
        egui::Button::new(if d.form.sending {
            "Signing in…"
        } else {
            "Sign in"
        })
        .min_size(egui::vec2(width, 36.0)),
    );
    if ready && (button.clicked() || submit) {
        d.sign_in();
    }
    if let Some(error) = &d.form.error {
        ui.colored_label(RED, error);
    }
}

pub(crate) fn loading<T>(ui: &mut egui::Ui, load: &Load<T>) -> bool {
    match load {
        Load::NotAsked | Load::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading…");
            });
            true
        }
        Load::Failed(why) => {
            ui.colored_label(RED, why);
            true
        }
        Load::Loaded(_) => false,
    }
}

fn overview(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("The server").size(18.0).strong());
        if ui.small_button("Refresh").clicked() {
            d.open(Screen::Overview);
        }
    });
    if loading(ui, &d.status) {
        return;
    }
    let Load::Loaded(status) = &d.status else {
        return;
    };
    let summary = match status.level.as_str() {
        "critical" => "Something needs attention now",
        "warning" => "Something needs attention soon",
        _ => "Everything is fine",
    };
    ui.label(
        RichText::new(summary)
            .color(level_color(&status.level))
            .strong(),
    );
    ui.add_space(6.0);
    for check in &status.checks {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("●").color(level_color(&check.level)));
                ui.label(RichText::new(&check.subject).strong());
            });
            ui.label(&check.message);
        });
    }
}

fn running_for<'a>(d: &'a Dashboard, app_id: &str) -> impl Iterator<Item = &'a LiveDeployment> {
    d.live
        .values()
        .filter(move |l| l.app.as_deref() == Some(app_id) && l.done.is_none())
}

fn apps(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Applications").size(18.0).strong());
        if ui.small_button("Refresh").clicked() {
            d.open(Screen::Apps);
        }
    });
    if loading(ui, &d.apps) {
        return;
    }
    let Load::Loaded(list) = &d.apps else { return };
    if list.is_empty() {
        ui.label("No application yet: create one with the API or the CLI.");
        return;
    }
    let mut chosen = None;
    for app in list {
        let response = egui::Frame::group(ui.style())
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(&app.name).strong().size(16.0));
                if let Some(repository) = &app.repository {
                    ui.label(RichText::new(format!("{repository} · {}", app.branch)).color(MUTED));
                }
                for live in running_for(d, &app.id) {
                    ui.label(
                        RichText::new(format!(
                            "Deploying: step {} of 19, {}",
                            live.reached(),
                            live.current()
                        ))
                        .color(AMBER),
                    );
                }
            })
            .response
            .interact(egui::Sense::click());
        if response.clicked() {
            chosen = Some(app.name.clone());
        }
    }
    if let Some(name) = chosen {
        d.open(Screen::App(name));
    }
}

fn domains(ui: &mut egui::Ui, detail: &AppDetail) {
    ui.label(RichText::new("Domains").strong());
    if detail.domains.is_empty() {
        ui.label(RichText::new("None yet.").color(MUTED));
    }
    for domain in &detail.domains {
        ui.horizontal_wrapped(|ui| {
            ui.label(&domain.hostname);
            let (text, color) = if domain.verified {
                ("verified", ACCENT)
            } else {
                ("not pointing here", AMBER)
            };
            ui.label(RichText::new(text).small().color(color));
            if domain.tls == "active" {
                ui.label(RichText::new("HTTPS").small().color(ACCENT));
            }
        });
    }
}

fn app(d: &mut Dashboard, ui: &mut egui::Ui, name: &str) {
    if ui.button("← Applications").clicked() {
        d.open(Screen::Apps);
        return;
    }
    ui.label(RichText::new(name).size(20.0).strong());
    ui.horizontal_wrapped(|ui| {
        for (tab, label) in [
            (AppTab::Overview, "Overview"),
            (AppTab::Logs, "Logs"),
            (AppTab::Metrics, "Monitoring"),
            (AppTab::Domains, "Domains & SSL"),
            (AppTab::Secrets, "Secrets"),
        ] {
            if ui.selectable_label(d.app_tab == tab, label).clicked() && d.app_tab != tab {
                d.open_tab(tab);
            }
        }
    });
    ui.separator();
    said(d, ui);
    match d.app_tab {
        AppTab::Overview => {}
        AppTab::Logs => return crate::ui_pages::logs(d, ui),
        AppTab::Metrics => return crate::ui_pages::app_metrics(d, ui),
        AppTab::Domains => return crate::ui_pages::domains(d, ui),
        AppTab::Secrets => return crate::ui_pages::secrets(d, ui),
    }
    if loading(ui, &d.app) {
        return;
    }
    let Load::Loaded(detail) = &d.app else { return };
    if let Some(repository) = &detail.app.repository {
        ui.label(RichText::new(format!("{repository} · {}", detail.app.branch)).color(MUTED));
    }
    ui.add_space(8.0);
    domains(ui, detail);
    ui.add_space(8.0);

    ui.label(RichText::new("Deployments").strong());
    let app_id = detail.app.id.clone();
    for live in running_for(d, &app_id) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("{} — deploying", short(&live.commit))).color(AMBER));
            ui.add(
                egui::ProgressBar::new(f32::from(live.reached()) / 19.0).text(format!(
                    "{} of 19: {}",
                    live.reached(),
                    live.current()
                )),
            );
        });
    }
    match &d.deployments {
        Load::Loaded(list) if list.is_empty() => {
            ui.label(RichText::new("None yet: push to its branch.").color(MUTED));
        }
        Load::Loaded(list) => {
            for deployment in list {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&deployment.status)
                                .color(level_color(&deployment.status))
                                .strong(),
                        );
                        ui.label(RichText::new(short(&deployment.commit)).monospace());
                        ui.label(RichText::new(&deployment.trigger).color(MUTED));
                        ui.label(
                            RichText::new(
                                deployment
                                    .created_at
                                    .get(..16)
                                    .unwrap_or(&deployment.created_at)
                                    .replace('T', " "),
                            )
                            .small()
                            .color(MUTED),
                        );
                    });
                    if let Some(error) = &deployment.error {
                        ui.label(RichText::new(error).color(RED));
                    }
                });
            }
        }
        other => {
            loading(ui, other);
        }
    }
}
