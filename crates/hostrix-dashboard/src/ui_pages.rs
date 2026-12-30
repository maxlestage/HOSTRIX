//! The drawing of the pages: logs, monitoring, domains and certificates,
//! secrets, the server, the users.

use egui::{Color32, RichText};

use crate::i18n::{fill, n, t, tw};
use crate::manage::sure;
use crate::model::bytes;
use crate::ui::{accent, amber, level_color, loading, muted, red, said};
use crate::{Dashboard, Load};

/// A curve of `values` (the oldest first), `max` at the top.
pub(crate) fn curve(ui: &mut egui::Ui, values: &[f64], max: f64, color: Color32) {
    let height = 60.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    if values.len() < 2 || max <= 0.0 {
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let step = rect.width() / (values.len() - 1) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let y = (v / max).clamp(0.0, 1.0) as f32;
            #[allow(clippy::cast_precision_loss)]
            egui::pos2(
                rect.left() + step * i as f32,
                rect.bottom() - y * (rect.height() - 4.0) - 2.0,
            )
        })
        .collect();
    painter.add(egui::Shape::line(points, egui::Stroke::new(2.0, color)));
}

pub(crate) fn title(ui: &mut egui::Ui, text: &str) -> bool {
    let mut refresh = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(text).size(18.0).strong());
        refresh = ui.button(t("Refresh")).clicked();
    });
    refresh
}

pub(crate) fn logs(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        let search = ui.add(
            crate::ui::field(&mut d.log_query)
                .hint_text(t("Search the logs"))
                .desired_width(180.0),
        );
        if (search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button(t("Search")).clicked()
        {
            d.following = false;
            d.search_logs();
        }
        let mut follow = d.following;
        if ui.checkbox(&mut follow, t("Live")).changed() {
            d.set_following(follow);
        }
    });
    crate::sending::part(d, ui);
    if loading(ui, &d.logs) {
        return;
    }
    let Load::Loaded(lines) = &d.logs else { return };
    if lines.is_empty() {
        ui.label(RichText::new(t("Nothing yet.")).color(muted()));
        return;
    }
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for line in lines {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(line.at.get(11..19).unwrap_or(&line.at))
                        .monospace()
                        .small()
                        .color(muted()),
                );
                ui.label(RichText::new(&line.line).monospace().small());
            });
        }
    });
}

pub(crate) fn app_metrics(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Last hour")) {
        d.open_tab(crate::AppTab::Metrics);
        return;
    }
    app_resources(d, ui);
    ui.add_space(8.0);
    app_traffic(d, ui);
    crate::edge::section(d, ui);
    ui.add_space(8.0);
    app_usage(d, ui);
}

/// What the application shown used over the last days.
fn app_usage(d: &Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Last 7 days")).strong());
    let usage = match &d.app_usage {
        Load::Loaded(usage) => usage,
        // A server that does not keep them says why.
        Load::Failed(why) => {
            ui.label(RichText::new(why).color(muted()));
            return;
        }
        Load::NotAsked | Load::Loading => {
            ui.spinner();
            return;
        }
    };
    let Some(total) = &usage.total else {
        ui.label(RichText::new(t("Nothing kept yet.")).color(muted()));
        return;
    };
    ui.label(crate::model::used_line(total));
    ui.label(crate::model::asked_line(total));
    let cpu: Vec<f64> = usage.points.iter().map(|p| p.cpu_percent_avg).collect();
    ui.label(RichText::new(t("CPU, by day")).color(muted()));
    curve(
        ui,
        &cpu,
        cpu.iter().copied().fold(100.0, f64::max),
        accent(),
    );
    #[allow(clippy::cast_precision_loss)]
    let memory: Vec<f64> = usage
        .points
        .iter()
        .map(|p| p.memory_bytes_avg as f64)
        .collect();
    ui.label(RichText::new(t("Memory, by day")).color(muted()));
    curve(
        ui,
        &memory,
        memory.iter().copied().fold(1.0, f64::max) * 1.2,
        amber(),
    );
}

/// The requests the proxy counted for the application shown.
fn app_traffic(d: &Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Requests")).strong());
    let traffic = match &d.app_traffic {
        Load::Loaded(traffic) => traffic,
        // A server that does not count them says why.
        Load::Failed(why) => {
            ui.label(RichText::new(why).color(muted()));
            return;
        }
        Load::NotAsked | Load::Loading => {
            ui.spinner();
            return;
        }
    };
    let Some(window) = &traffic.window else {
        ui.label(RichText::new(t("No request came for it yet.")).color(muted()));
        return;
    };
    ui.label(crate::model::traffic_line(window));
    ui.label(fill(
        t("Answered within: half {} · 95 % {} · 99 % {}"),
        &[
            &crate::model::latency(window.p50_ms),
            &crate::model::latency(window.p95_ms),
            &crate::model::latency(window.p99_ms),
        ],
    ));
    if let Some(now) = &traffic.latest {
        ui.label(fill(
            t("Now: {} under way · {} upgraded connection(s)"),
            &[&now.under_way.to_string(), &now.upgraded.to_string()],
        ));
    }
    let rate: Vec<f64> = traffic.points.iter().map(|p| p.requests_per_sec).collect();
    ui.label(RichText::new(t("Requests per second")).color(muted()));
    curve(
        ui,
        &rate,
        rate.iter().copied().fold(1.0, f64::max) * 1.2,
        accent(),
    );
    let failed: Vec<f64> = traffic
        .points
        .iter()
        .map(|p| p.error_percent.unwrap_or(0.0))
        .collect();
    ui.label(RichText::new(t("Failed, in percent")).color(muted()));
    curve(ui, &failed, 100.0, amber());
}

/// What the instances of the application shown use.
fn app_resources(d: &Dashboard, ui: &mut egui::Ui) {
    if loading(ui, &d.app_metrics) {
        return;
    }
    let Load::Loaded(history) = &d.app_metrics else {
        return;
    };
    let Some(now) = &history.latest else {
        ui.label(RichText::new(t("Nothing runs: nothing to measure.")).color(muted()));
        return;
    };
    ui.label(fill(
        t("{} instance(s) · CPU {} % · memory {} · volumes {}"),
        &[
            &now.instances.to_string(),
            &format!("{:.0}", now.cpu_percent),
            &bytes(now.memory_bytes),
            &bytes(now.disk_bytes),
        ],
    ));
    if let (Some(rx), Some(tx)) = (now.net_rx_per_sec, now.net_tx_per_sec) {
        ui.label(fill(
            t("Network: in {}/s, out {}/s"),
            &[&bytes(rx), &bytes(tx)],
        ));
    }
    let cpu: Vec<f64> = history.points.iter().map(|p| p.cpu_percent).collect();
    ui.label(RichText::new(t("CPU")).color(muted()));
    curve(
        ui,
        &cpu,
        cpu.iter().copied().fold(100.0, f64::max),
        accent(),
    );
    #[allow(clippy::cast_precision_loss)]
    let memory: Vec<f64> = history
        .points
        .iter()
        .map(|p| p.memory_bytes as f64)
        .collect();
    ui.label(RichText::new(t("Memory")).color(muted()));
    curve(
        ui,
        &memory,
        memory.iter().copied().fold(1.0, f64::max) * 1.2,
        amber(),
    );
}

pub(crate) fn domains(d: &mut Dashboard, ui: &mut egui::Ui) {
    let places = match &d.app {
        Load::Loaded(app) => app.environments.clone(),
        _ => Vec::new(),
    };
    if places.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            for place in &places {
                let here = d.domain_env == place.name;
                if ui.selectable_label(here, &place.name).clicked() {
                    d.domain_env.clone_from(&place.name);
                }
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        let typed = ui.add(
            crate::ui::field(&mut d.new_domain)
                .hint_text("shop.com")
                .desired_width(180.0),
        );
        if (typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button(t("Add")).clicked()
        {
            d.add_domain();
        }
    });
    if loading(ui, &d.domains) {
        return;
    }
    let Load::Loaded(list) = &d.domains else {
        return;
    };
    if list.is_empty() {
        ui.label(RichText::new(t("No domain yet.")).color(muted()));
    }
    let (mut verify, mut remove) = (None, None);
    let (mut forward, mut www) = (None, None);
    for domain in list {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(&domain.hostname).strong());
            ui.horizontal_wrapped(|ui| {
                let place = places.iter().find(|place| place.id == domain.environment);
                if let Some(place) = place.filter(|place| place.name != "production") {
                    ui.label(&place.name);
                }
                let (dns, color) = if domain.verified {
                    (t("points here"), accent())
                } else {
                    (t("not pointing here"), amber())
                };
                ui.label(RichText::new(dns).color(color));
                let (tls, color) = match domain.tls.as_str() {
                    "active" => (
                        fill(
                            t("HTTPS until {}"),
                            &[domain
                                .tls_expires_at
                                .as_deref()
                                .and_then(|at| at.get(..10))
                                .unwrap_or("?")],
                        ),
                        accent(),
                    ),
                    "pending" => (t("certificate coming").to_owned(), amber()),
                    "failed" => (t("certificate failed").to_owned(), red()),
                    _ => (t("no certificate").to_owned(), muted()),
                };
                ui.label(RichText::new(tls).color(color));
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("Check the DNS")).clicked() {
                    verify = Some(domain.hostname.clone());
                }
                if ui.button(t("Remove")).clicked() {
                    remove = Some(domain.hostname.clone());
                }
            });
            if let Some(to) = &domain.forwards_to {
                let text = fill(t("Sends its visitors to {}"), &[to]);
                ui.label(RichText::new(text).color(muted()));
                if ui.button(t("Show the site here too")).clicked() {
                    forward = Some((domain.hostname.clone(), None));
                }
                return;
            }
            // The one the others lead to stays where it is.
            let target = list
                .iter()
                .any(|one| one.forwards_to.as_ref() == Some(&domain.hostname));
            let others = list.iter().filter(|one| {
                one.environment == domain.environment
                    && one.hostname != domain.hostname
                    && one.forwards_to.is_none()
                    && (one.verified || !domain.verified)
                    && !one.hostname.starts_with('*')
            });
            for other in others.filter(|_| !target).take(3) {
                let text = fill(t("Send its visitors to {}"), &[&other.hostname]);
                if ui.add(egui::Button::new(text).wrap()).clicked() {
                    forward = Some((domain.hostname.clone(), Some(other.hostname.clone())));
                }
            }
            let full = domain.with_www();
            let missing = |name: &String| !list.iter().any(|one| one.hostname == *name);
            if let Some(name) = full.filter(missing) {
                let text = fill(t("Add {}, that leads here"), &[&name]);
                if ui.add(egui::Button::new(text).wrap()).clicked() {
                    www = Some((name, domain.clone()));
                }
            }
        });
    }
    if let Some((name, domain)) = www {
        d.add_www(&name, &domain);
        return;
    }
    if let Some((hostname, to)) = forward {
        d.forward_domain(&hostname, to.as_deref());
        return;
    }
    if let Some(hostname) = verify {
        d.verify_domain(&hostname);
    }
    if let Some(hostname) = remove {
        d.remove_domain(&hostname);
    }
}

pub(crate) fn secrets(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(
        RichText::new(t(
            "Values never come back: set a new one to change it. A secret goes to the instances; tick the builds for one they need (the token of a private registry).",
        ))
        .color(muted()),
    );
    let project = match &d.app {
        Load::Loaded(app) => app
            .project
            .clone()
            .map(|project| (app.app.name.clone(), project)),
        _ => None,
    };
    if let Some((app, project)) = project {
        ui.horizontal_wrapped(|ui| {
            for (whole, label) in [
                (false, app),
                (true, fill(t("the whole project {}"), &[&project])),
            ] {
                let here = d.secrets_of_project == whole;
                if ui.selectable_label(here, label).clicked() && !here {
                    d.show_secrets_of(whole);
                }
            }
        });
    }
    let width = ui.available_width();
    ui.add(
        crate::ui::field(&mut d.secret_form.0)
            .hint_text(t("NAME (like API_TOKEN)"))
            .desired_width(width),
    );
    ui.add(
        crate::ui::field(&mut d.secret_form.1)
            .password(true)
            .hint_text(t("value"))
            .desired_width(width),
    );
    if ui
        .add_enabled(
            !d.secret_form.0.trim().is_empty() && !d.secret_form.1.is_empty(),
            egui::Button::new(t("Set")),
        )
        .clicked()
    {
        d.set_secret();
    }
    ui.add_space(6.0);
    if loading(ui, &d.secrets) {
        return;
    }
    let Load::Loaded(list) = d.secrets.clone() else {
        return;
    };
    if list.is_empty() {
        ui.label(RichText::new(t("No secret yet.")).color(muted()));
    }
    for secret in &list {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&secret.name).monospace().strong());
            ui.label(RichText::new(crate::model::secret_line(secret)).color(muted()));
            if secret.revoked {
                ui.label(RichText::new(t("revoked: set it again")).color(red()));
            }
            for (stage, label) in [("build", t("the builds")), ("run", t("the instances"))] {
                let mut given = secret.at.iter().any(|at| at == stage);
                // It is given to one of them at least.
                let free = !(secret.at.is_empty() || given && secret.at.len() == 1);
                let tick = egui::Checkbox::new(&mut given, label);
                if ui.add_enabled(free, tick).changed() {
                    d.give_secret(secret, stage, given);
                }
            }
            let id = format!("revoke {}", secret.name);
            // A new one is there: the old ones go, it stays.
            let replaced = secret.replaced > 0;
            let label = if replaced {
                t("Revoke the old ones")
            } else {
                t("Revoke")
            };
            if (replaced || !secret.revoked) && sure(ui, &mut d.managing, &id, label) {
                d.managing.armed = None;
                d.revoke_secret(&secret.name, replaced);
            }
            let id = format!("value before {}", secret.name);
            if replaced && sure(ui, &mut d.managing, &id, t("Back to its value before")) {
                d.managing.armed = None;
                d.bring_secret_back(&secret.name);
            }
            let id = format!("delete {}", secret.name);
            if sure(ui, &mut d.managing, &id, t("Delete")) {
                d.managing.armed = None;
                d.delete_secret(&secret.name);
            }
        });
    }
    if !list.is_empty() {
        let text = t(
            "One leaked? Set its new value, start the application again, then revoke the old ones: erased for good. Revoke it where it was made too.",
        );
        ui.label(RichText::new(text).small().color(muted()));
    }
}

pub(crate) fn server(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("The server")) {
        d.open(crate::Screen::Server);
        return;
    }
    said(d, ui);
    crate::address::part(d, ui);
    if !loading(ui, &d.host_metrics)
        && let Load::Loaded(history) = &d.host_metrics
        && let Some(now) = &history.latest
    {
        ui.label(fill(
            t("CPU {} % · load {} {} {}"),
            &[
                &format!("{:.0}", now.cpu_percent),
                &format!("{:.2}", now.load[0]),
                &format!("{:.2}", now.load[1]),
                &format!("{:.2}", now.load[2]),
            ],
        ));
        ui.label(fill(
            t("Memory {} of {}"),
            &[&bytes(now.memory_used), &bytes(now.memory_total)],
        ));
        ui.label(fill(
            t("Disk {} of {}"),
            &[&bytes(now.disk_used), &bytes(now.disk_total)],
        ));
        ui.label(fill(
            t("Network: in {}/s, out {}/s"),
            &[&bytes(now.net_rx_per_sec), &bytes(now.net_tx_per_sec)],
        ));
        let cpu: Vec<f64> = history.points.iter().map(|p| p.cpu_percent).collect();
        ui.label(RichText::new(t("CPU, last hour")).color(muted()));
        curve(ui, &cpu, 100.0, accent());
        #[allow(clippy::cast_precision_loss)]
        let memory: Vec<f64> = history
            .points
            .iter()
            .map(|p| p.memory_used as f64)
            .collect();
        ui.label(RichText::new(t("Memory, last hour")).color(muted()));
        #[allow(clippy::cast_precision_loss)]
        curve(ui, &memory, now.memory_total as f64, amber());
    }
    crate::sending::part(d, ui);
    ui.add_space(8.0);
    ui.label(RichText::new(t("The server")).strong());
    if loading(ui, &d.status) {
        return;
    }
    let Load::Loaded(status) = &d.status else {
        return;
    };
    // The applications have their own page.
    for check in status
        .checks
        .iter()
        .filter(|c| !c.subject.starts_with("app "))
    {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("●").color(level_color(&check.level)));
            ui.label(RichText::new(&check.subject).strong());
            ui.label(&check.message);
        });
    }
}

/// Someone, and what may be done to their account.
fn one_user(d: &mut Dashboard, ui: &mut egui::Ui, user: &crate::model::User) {
    let me = matches!(&d.me, Load::Loaded(me) if me.id == user.id);
    let changed = d.user_changed.as_ref().filter(|(id, _)| *id == user.id);
    let mut role = changed.map(|(_, role)| role.clone());
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&user.name).strong());
        ui.label(RichText::new(&user.email).color(muted()));
        ui.label(RichText::new(tw(&user.role)).color(accent()));
        if user.disabled {
            ui.label(RichText::new(t("locked out")).color(red()));
        } else if !user.two_factor {
            ui.label(RichText::new(t("no second factor")).small().color(amber()));
        }
        // One's own account is on its own page.
        if !me && role.is_none() && ui.button(t("Change")).clicked() {
            d.user_changed = Some((user.id.clone(), user.role.clone()));
        }
    });
    let Some(role) = &mut role else { return };
    let path = format!("/v1/users/{}", crate::model::encode(&user.id));
    crate::manage::roles(ui, &["viewer", "developer", "admin", "owner"], role);
    let before = d.managing.sending;
    ui.horizontal_wrapped(|ui| {
        let ready = *role != user.role && !d.managing.sending;
        let give = egui::Button::new(t("Give this role"));
        if ui.add_enabled(ready, give).clicked() {
            let body = serde_json::json!({ "role": role });
            d.manage("PATCH", path.clone(), Some(body));
        }
        if user.disabled {
            if ui.button(t("Let in again")).clicked() {
                let body = serde_json::json!({ "disabled": false });
                d.manage("PATCH", path.clone(), Some(body));
            }
        } else {
            let id = format!("lock {}", user.id);
            if crate::manage::sure(ui, &mut d.managing, &id, t("Lock out")) {
                d.manage("POST", format!("{path}/lock"), None);
            }
        }
        if user.two_factor {
            let id = format!("factor {}", user.id);
            let text = t("Take the second factor off");
            if crate::manage::sure(ui, &mut d.managing, &id, text) {
                d.manage("POST", format!("{path}/totp/reset"), None);
            }
        }
        let linked = matches!(&d.info, Load::Loaded(info) if info.sign_in_with.is_some());
        if linked {
            let id = format!("identity {}", user.id);
            if crate::manage::sure(ui, &mut d.managing, &id, t("Unlink from the provider")) {
                d.manage("DELETE", format!("{path}/identity"), None);
            }
        }
        let close = ui.button(t("Close")).clicked();
        // Sent: the list comes back as it is now.
        d.user_changed = if close || (d.managing.sending && !before) {
            None
        } else {
            Some((user.id.clone(), role.clone()))
        };
    });
}

pub(crate) fn users(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Users")) {
        d.open(crate::Screen::Users);
        return;
    }
    said(d, ui);
    if !loading(ui, &d.users)
        && let Load::Loaded(list) = d.users.clone()
    {
        // The programs are below.
        for user in list.iter().filter(|user| !user.service) {
            one_user(d, ui, user);
        }
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("A new user")).strong());
    let width = ui.available_width();
    let form = &mut d.user_form;
    ui.add(
        crate::ui::field(&mut form.email)
            .hint_text(t("e-mail"))
            .desired_width(width),
    );
    ui.add(
        crate::ui::field(&mut form.name)
            .hint_text(t("name"))
            .desired_width(width),
    );
    ui.add(
        crate::ui::field(&mut form.password)
            .password(true)
            .hint_text(t("first password (12 characters or more)"))
            .desired_width(width),
    );
    ui.horizontal_wrapped(|ui| {
        for role in [
            n("guest"),
            n("viewer"),
            n("billing"),
            n("developer"),
            n("operator"),
            n("security"),
            n("admin"),
        ] {
            ui.radio_value(&mut form.role, role.to_owned(), t(role));
        }
    });
    let ready =
        !form.email.trim().is_empty() && !form.name.trim().is_empty() && !form.password.is_empty();
    if ui
        .add_enabled(ready, egui::Button::new(t("Create")))
        .clicked()
    {
        d.create_user();
    }
    crate::identities::section(d, ui);
    crate::provider::part(d, ui);
}
