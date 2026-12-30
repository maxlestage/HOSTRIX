//! The drawing of the dashboard: one column, phone first, that scrolls
//! down and never sideways.

use egui::{Color32, RichText};

use crate::i18n::{fill, n, t, tw};
use crate::model::{AppDetail, LiveDeployment};
use crate::ui_pages::{server, users};
use crate::{ACCENT, AppTab, Dashboard, LiveState, Load, Screen};

/// The widest the column grows.
const COLUMN: f32 = 760.0;

thread_local! {
    /// Whether the frame being drawn is light.
    static LIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The colors of the frame being drawn: light, or dark.
pub(crate) fn paint_light(light: bool) {
    LIGHT.with(|l| l.set(light));
}

/// `dark` on a dark page, `light` on a light one.
fn either(dark: Color32, light: Color32) -> Color32 {
    if LIGHT.with(std::cell::Cell::get) {
        light
    } else {
        dark
    }
}

/// The page itself: the same colors as `dashboard.css`.
pub(crate) fn background() -> Color32 {
    either(
        Color32::from_rgb(11, 17, 32),
        Color32::from_rgb(248, 250, 252),
    )
}

/// The color of HOSTRIX, readable on the page.
pub(crate) fn accent() -> Color32 {
    either(ACCENT, Color32::from_rgb(4, 120, 87))
}

/// What needs attention soon.
pub(crate) fn amber() -> Color32 {
    either(
        Color32::from_rgb(245, 158, 11),
        Color32::from_rgb(180, 83, 9),
    )
}

/// What is wrong.
pub(crate) fn red() -> Color32 {
    either(
        Color32::from_rgb(239, 68, 68),
        Color32::from_rgb(185, 28, 28),
    )
}

/// What matters less.
pub(crate) fn muted() -> Color32 {
    either(
        Color32::from_rgb(148, 163, 184),
        Color32::from_rgb(71, 85, 105),
    )
}

/// A field of one line, known by where it is written. Without it, a field is
/// known by how many things are drawn before it: a message that comes or goes
/// above, a list that grows, and what is typed goes nowhere. One written in a
/// loop, or in a function called more than once, says which it is
/// (`id_salt`).
#[track_caller]
pub(crate) fn field(value: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(value).id_salt(place())
}

/// The same, of several lines.
#[track_caller]
pub(crate) fn text(value: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::multiline(value).id_salt(place())
}

#[track_caller]
fn place() -> (&'static str, u32, u32) {
    let at = std::panic::Location::caller();
    (at.file(), at.line(), at.column())
}

/// What the last action said.
pub(crate) fn said(d: &Dashboard, ui: &mut egui::Ui) {
    if let Some((fine, text)) = &d.said
        && !text.is_empty()
    {
        let one = ui.colored_label(if *fine { accent() } else { red() }, text);
        if ui.clip_rect().contains_rect(one.rect) {
            ui.data_mut(|data| data.insert_temp(seen(), true));
        }
    }
}

/// Whether what the last action said is on the screen.
fn seen() -> egui::Id {
    egui::Id::unique("said-seen")
}

/// How much of the end of the screen it takes.
fn below() -> egui::Id {
    egui::Id::unique("said-height")
}

/// How long good news stays at the bottom of the screen, in seconds.
const NEWS: f64 = 6.0;

/// What the last action said, at the bottom of the screen while its place, at
/// the top of the page, is out of sight: pages are long on a phone. A touch
/// takes it away, and typing again too: it was read.
fn said_below(d: &mut Dashboard, ui: &mut egui::Ui) {
    let seen = ui.data_mut(|data| data.remove_temp::<bool>(seen()).unwrap_or_default());
    let Some((fine, text)) = d.said.clone().filter(|(_, text)| !text.is_empty()) else {
        d.said_since = None;
        return;
    };
    let now = ui.input(|input| input.time);
    let since = match &d.said_since {
        Some((of, since)) if *of == text => *since,
        _ => {
            d.said_since = Some((text.clone(), now));
            now
        }
    };
    if seen || (fine && now - since > NEWS) {
        return;
    }
    if fine {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(NEWS));
    }
    let width = ui.available_width().min(COLUMN) - 28.0;
    let shown = egui::Area::new(egui::Id::unique("said-below"))
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -14.0))
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style())
                .stroke(egui::Stroke::new(1.0, if fine { accent() } else { red() }))
                .show(ui, |ui| {
                    ui.set_width((width - 14.0).max(100.0));
                    ui.colored_label(if fine { accent() } else { red() }, text);
                });
        });
    let typed = ui.input(|input| {
        let typed = |event: &egui::Event| matches!(event, egui::Event::Text(_));
        input.events.iter().any(typed)
    });
    if typed || shown.response.interact(egui::Sense::click()).clicked() {
        d.said = None;
    }
    // The end of the page can be brought above it.
    let height = shown.response.rect.height() + 28.0;
    ui.data_mut(|data| data.insert_temp(below(), height));
}

pub(crate) fn level_color(level: &str) -> Color32 {
    match level {
        "critical" | "failed" | "cancelled" => red(),
        "warning" | "running" | "queued" => amber(),
        _ => accent(),
    }
}

/// A short commit.
fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

pub(crate) fn draw(d: &mut Dashboard, ui: &mut egui::Ui) {
    if let Some(address) = d.to_open.take() {
        ui.ctx().open_url(egui::OpenUrl::same_tab(address));
    }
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
                            if d.welcome.as_ref().is_some_and(|w| w.shown(d.signed_in())) {
                                crate::welcome::page(d, ui);
                            } else if d.signed_in() || d.offline.reading() {
                                if crate::ui_more::search(d, ui) {
                                    crate::ui_more::found(d, ui);
                                    return;
                                }
                                match d.screen.clone() {
                                    Screen::Overview => overview(d, ui),
                                    Screen::Apps => crate::ui_more::apps(d, ui),
                                    Screen::App(name) => app(d, ui, &name),
                                    Screen::Server => server(d, ui),
                                    Screen::Users => users(d, ui),
                                    Screen::Nodes => crate::ui_more::nodes(d, ui),
                                    Screen::Alerts => crate::ui_more::alerts(d, ui),
                                    Screen::Runtimes => crate::ui_more::runtimes(d, ui),
                                    Screen::Database => crate::ui_more::database(d, ui),
                                    Screen::Machines => crate::machines::page(d, ui),
                                    Screen::Databases => crate::databases::page(d, ui),
                                    Screen::Services => crate::services::page(d, ui),
                                    Screen::Bills => crate::bills::page(d, ui),
                                    Screen::Advice => crate::advice::page(d, ui),
                                    Screen::Buckets => crate::buckets::page(d, ui),
                                    Screen::Backups => {
                                        crate::destination::page(d, ui);
                                        crate::gone::part(d, ui);
                                    }
                                    Screen::Regions => crate::regions::page(d, ui),
                                    Screen::Github => crate::github::page(d, ui),
                                    Screen::Approvals => crate::approvals::page(d, ui),
                                    Screen::Incident(id) => crate::incident::page(d, ui, id),
                                    Screen::Me => crate::me::page(d, ui),
                                    Screen::Organizations => crate::organizations::page(d, ui),
                                    Screen::Journal => crate::journal::page(d, ui),
                                    Screen::Extensions => crate::extensions::page(d, ui),
                                    Screen::Cluster(name) => crate::cluster::page(d, ui, &name),
                                }
                            } else {
                                sign_in(d, ui);
                            }
                            if let Some(height) =
                                ui.data_mut(|data| data.remove_temp::<f32>(below()))
                            {
                                ui.add_space(height);
                            }
                        });
                });
            });
        });
    said_below(d, ui);
}

/// What is above every page. On a phone, one line: the rest is a touch away,
/// under Menu.
fn header(d: &mut Dashboard, ui: &mut egui::Ui) {
    let inside = d.signed_in() || d.offline.reading();
    let folded = inside && ui.available_width() < WIDE;
    ui.horizontal_wrapped(|ui| {
        ui.heading(RichText::new("HOSTRIX").color(accent()).strong());
        if let Load::Loaded(info) = &d.info {
            ui.label(RichText::new(&info.version).small().color(muted()));
        }
        if d.signed_in() {
            let (dot, text) = match d.live_state {
                LiveState::On => (accent(), t("live")),
                LiveState::Connecting => (amber(), t("connecting")),
                LiveState::Off | LiveState::Closed(_) => (muted(), t("offline")),
            };
            ui.label(RichText::new(format!("● {text}")).small().color(dot));
        }
        if folded {
            let button = egui::Button::new(t("Menu")).selected(d.menu_open);
            if ui.add(button).clicked() {
                d.menu_open = !d.menu_open;
            }
        }
    });
    let open = !folded || d.menu_open;
    if open {
        crate::ui_more::preferences(d, ui);
    }
    if !inside {
        return;
    }
    crate::offline::banner(d, ui);
    let waiting = d.approvals.count();
    if !open && waiting > 0 && d.screen != Screen::Approvals {
        let text = format!("{} ({waiting})", t("To approve"));
        if ui.button(RichText::new(text).color(amber())).clicked() {
            d.open(Screen::Approvals);
        }
    }
    if !open {
        return;
    }
    menu(d, ui);
    ui.horizontal_wrapped(|ui| {
        if let Load::Loaded(me) = &d.me {
            ui.label(RichText::new(format!("{} · {}", me.name, tw(&me.role))).color(muted()));
        }
        if d.offline.reading() {
            if ui.button(t("Sign in")).clicked() {
                d.leave_copies();
            }
        } else if ui.button(t("Sign out")).clicked() {
            d.sign_out();
        }
    });
}

/// How wide the page must be for all of that to stay open.
pub(crate) const WIDE: f32 = 600.0;

/// Whether `screen` is a page of the menu, or one under it.
fn within(page: &Screen, screen: &Screen) -> bool {
    page == screen
        || matches!(
            (page, screen),
            (Screen::Apps, Screen::App(_))
                | (Screen::Regions, Screen::Cluster(_))
                | (Screen::Alerts, Screen::Incident(_))
        )
}

/// The pages.
fn menu(d: &mut Dashboard, ui: &mut egui::Ui) {
    let waiting = d.approvals.count();
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        for (page, title) in crate::more::PAGES {
            let on = within(&page, &d.screen);
            let mut title = RichText::new(t(title));
            if page == Screen::Approvals && waiting > 0 {
                title = RichText::new(format!("{} ({waiting})", title.text()))
                    .color(amber())
                    .strong();
            }
            if ui.selectable_label(on, title).clicked() {
                chosen = Some(page);
            }
        }
    });
    if let Some(page) = chosen {
        d.open(page);
    }
}

fn sign_in(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.add_space(8.0);
    ui.label(RichText::new(t("Sign in")).size(20.0).strong());
    if let Some(why) = d.sent_by() {
        ui.colored_label(amber(), why);
    }
    if let Some(notice) = &d.notice {
        ui.colored_label(amber(), notice);
    }
    match &d.info {
        Load::Failed(why) => {
            ui.colored_label(red(), fill(t("The server cannot be reached: {}"), &[why]));
            if ui.button(t("Try again")).clicked() {
                d.ask_info();
            }
            crate::offline::door(d, ui);
        }
        Load::Loaded(info) => {
            ui.label(
                RichText::new(fill(t("Up for {}"), &[&crate::uptime(info.uptime_secs)]))
                    .color(muted()),
            );
        }
        _ => {}
    }
    ui.add_space(8.0);
    // Signed in at the provider: only the code is missing.
    let with_provider = d.form.ticket.is_some();
    let mut submit = false;
    let width = ui.available_width();
    if !with_provider {
        ui.label(t("E-mail"));
        ui.add(
            crate::ui::field(&mut d.form.email)
                .hint_text("you@example.com")
                .desired_width(width),
        );
        ui.label(t("Password"));
        let password = ui.add(
            crate::ui::field(&mut d.form.password)
                .password(true)
                .desired_width(width),
        );
        submit = password.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    }
    if d.form.needs_code {
        ui.label(t("Code (two-factor authentication)"));
        let code = ui.add(
            crate::ui::field(&mut d.form.code)
                .hint_text("123456")
                .desired_width(width),
        );
        submit |= code.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    }
    ui.add_space(6.0);
    let filled = if with_provider {
        !d.form.code.trim().is_empty()
    } else {
        !d.form.email.trim().is_empty() && !d.form.password.is_empty()
    };
    let ready = !d.form.sending && filled;
    let button = ui.add_enabled(
        ready,
        egui::Button::new(if d.form.sending {
            t("Signing in…")
        } else {
            t("Sign in")
        })
        .min_size(egui::vec2(width, 36.0)),
    );
    if ready && (button.clicked() || submit) {
        if with_provider {
            d.finish_with_code();
        } else {
            d.sign_in();
        }
    }
    if let Load::Loaded(info) = &d.info
        && let Some(provider) = &info.sign_in_with
        && !with_provider
    {
        let label = fill(t("Sign in with {}"), &[provider]);
        ui.add_space(6.0);
        let button = egui::Button::new(label).min_size(egui::vec2(width, 36.0));
        if ui.add_enabled(!d.form.sending, button).clicked() {
            d.sign_in_with_provider();
        }
    }
    if let Some(error) = &d.form.error {
        ui.colored_label(red(), error);
    }
}

pub(crate) fn loading<T>(ui: &mut egui::Ui, load: &Load<T>) -> bool {
    match load {
        Load::NotAsked | Load::Loading => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t("Loading…"));
            });
            true
        }
        Load::Failed(why) => {
            ui.colored_label(red(), why);
            true
        }
        Load::Loaded(_) => false,
    }
}

fn overview(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(t("The server")).size(18.0).strong());
        if ui.button(t("Refresh")).clicked() {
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
        "critical" => t("Something needs attention now"),
        "warning" => t("Something needs attention soon"),
        _ => t("Everything is fine"),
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

/// Where it is opened; whether a domain is wanted for it.
fn domains(ui: &mut egui::Ui, detail: &AppDetail) -> bool {
    let mut wanted = false;
    ui.label(RichText::new(t("Its addresses")).strong());
    if detail.domains.is_empty() {
        let text = t(
            "None yet. To open it from the Internet, add a domain, or give one to every application from the page Server.",
        );
        ui.label(RichText::new(text).color(muted()));
        wanted = ui.button(t("Add a domain")).clicked();
    }
    for domain in &detail.domains {
        ui.horizontal_wrapped(|ui| {
            if domain.verified {
                let secure = domain.tls == "active";
                let at = if secure { "https" } else { "http" };
                let at = format!("{at}://{}", domain.hostname);
                ui.hyperlink_to(RichText::new(&domain.hostname).color(accent()), at);
            } else {
                ui.label(&domain.hostname);
            }
            let places = &detail.environments;
            let place = places.iter().find(|place| place.id == domain.environment);
            if let Some(place) = place.filter(|place| place.name != "production") {
                ui.label(&place.name);
            }
            let (text, color) = if domain.verified {
                (t("verified"), accent())
            } else {
                (t("not pointing here"), amber())
            };
            ui.label(RichText::new(text).small().color(color));
            if domain.tls == "active" {
                ui.label(RichText::new("HTTPS").small().color(accent()));
            }
        });
    }
    wanted
}

fn app(d: &mut Dashboard, ui: &mut egui::Ui, name: &str) {
    if ui.button(format!("← {}", t("Applications"))).clicked() {
        d.open(Screen::Apps);
        return;
    }
    ui.label(RichText::new(name).size(20.0).strong());
    ui.horizontal_wrapped(|ui| {
        for (tab, label) in [
            (AppTab::Overview, n("Overview")),
            (AppTab::Logs, n("Logs")),
            (AppTab::Requests, crate::requests::TAB),
            (AppTab::Metrics, n("Monitoring")),
            (AppTab::Domains, n("Domains & SSL")),
            (AppTab::Variables, n("Variables")),
            (AppTab::Secrets, n("Secrets")),
            (AppTab::Backups, n("Backups")),
            (AppTab::Executions, n("Executions")),
            (AppTab::Security, crate::security::TAB),
            (AppTab::Settings, n("Settings")),
        ] {
            if ui.selectable_label(d.app_tab == tab, t(label)).clicked() && d.app_tab != tab {
                d.open_tab(tab);
            }
        }
    });
    ui.separator();
    said(d, ui);
    match d.app_tab {
        AppTab::Overview => {}
        AppTab::Logs => return crate::ui_pages::logs(d, ui),
        AppTab::Requests => return crate::requests::page(d, ui),
        AppTab::Metrics => return crate::ui_pages::app_metrics(d, ui),
        AppTab::Domains => return crate::ui_pages::domains(d, ui),
        AppTab::Variables => return crate::variables::page(d, ui),
        AppTab::Secrets => return crate::ui_pages::secrets(d, ui),
        AppTab::Backups => return crate::backups::page(d, ui),
        AppTab::Executions => return crate::executions::page(d, ui),
        AppTab::Security => return crate::security::page(d, ui),
        AppTab::Settings => return crate::settings::page(d, ui),
    }
    if loading(ui, &d.app) {
        return;
    }
    let Load::Loaded(detail) = &d.app else { return };
    if let Some(repository) = &detail.app.repository {
        ui.label(RichText::new(format!("{repository} · {}", detail.app.branch)).color(muted()));
    }
    let environments: Vec<String> = detail.environments.iter().map(|e| e.name.clone()).collect();
    ui.add_space(8.0);
    crate::closed::those_locked(d, ui);
    crate::closed::those_closed(d, ui);
    crate::deploy::section(d, ui, &environments);
    ui.add_space(8.0);
    let Load::Loaded(detail) = &d.app else { return };
    if domains(ui, detail) {
        d.open_tab(AppTab::Domains);
        return;
    }
    ui.add_space(8.0);

    ui.label(RichText::new(t("Deployments")).strong());
    let app_id = detail.app.id.clone();
    let running: Vec<_> = running_for(d, &app_id).collect();
    let none_runs = running.is_empty();
    for live in running {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(fill(t("{} — deploying"), &[short(&live.commit)])).color(amber()),
            );
            ui.add(
                egui::ProgressBar::new(f32::from(live.reached()) / 19.0).text(fill(
                    t("{} of 19: {}"),
                    &[&live.reached().to_string(), live.current()],
                )),
            );
        });
    }
    match &d.deployments {
        Load::Loaded(list) if list.is_empty() => {
            // The first one is on its way: it is shown above.
            if none_runs {
                ui.label(
                    RichText::new(t("None yet: touch Deploy, or push to its branch."))
                        .color(muted()),
                );
            }
        }
        Load::Loaded(list) => {
            for deployment in list {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tw(&deployment.status))
                                .color(level_color(&deployment.status))
                                .strong(),
                        );
                        let place = deployment.environment.as_deref();
                        if let Some(place) = place.filter(|place| *place != "production") {
                            ui.label(place);
                        }
                        ui.label(RichText::new(short(&deployment.commit)).monospace());
                        ui.label(RichText::new(tw(&deployment.trigger)).color(muted()));
                        ui.label(
                            RichText::new(
                                deployment
                                    .created_at
                                    .get(..16)
                                    .unwrap_or(&deployment.created_at)
                                    .replace('T', " "),
                            )
                            .small()
                            .color(muted()),
                        );
                    });
                    if let Some(error) = &deployment.error {
                        ui.label(RichText::new(error).color(red()));
                    }
                });
            }
        }
        other => {
            loading(ui, other);
        }
    }
}
