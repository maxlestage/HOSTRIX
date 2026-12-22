//! The drawing of the pages: logs, monitoring, domains and certificates,
//! secrets, the server, the users.

use egui::{Color32, RichText};

use crate::model::bytes;
use crate::ui::{AMBER, MUTED, RED, level_color, loading, said};
use crate::{ACCENT, Dashboard, Load};

/// A curve of `values` (the oldest first), `max` at the top.
fn curve(ui: &mut egui::Ui, values: &[f64], max: f64, color: Color32) {
    let height = 60.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, Color32::from_gray(60)),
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

fn title(ui: &mut egui::Ui, text: &str) -> bool {
    let mut refresh = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(text).size(18.0).strong());
        refresh = ui.small_button("Refresh").clicked();
    });
    refresh
}

pub(crate) fn logs(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        let search = ui.add(
            egui::TextEdit::singleline(&mut d.log_query)
                .hint_text("Search the logs")
                .desired_width(180.0),
        );
        if (search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button("Search").clicked()
        {
            d.following = false;
            d.search_logs();
        }
        let mut follow = d.following;
        if ui.checkbox(&mut follow, "Live").changed() {
            d.set_following(follow);
        }
    });
    if loading(ui, &d.logs) {
        return;
    }
    let Load::Loaded(lines) = &d.logs else { return };
    if lines.is_empty() {
        ui.label(RichText::new("Nothing yet.").color(MUTED));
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
                        .color(MUTED),
                );
                ui.label(RichText::new(&line.line).monospace().small());
            });
        }
    });
}

pub(crate) fn app_metrics(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, "Last hour") {
        d.open_tab(crate::AppTab::Metrics);
        return;
    }
    app_resources(d, ui);
    ui.add_space(8.0);
    app_traffic(d, ui);
    ui.add_space(8.0);
    app_usage(d, ui);
}

/// What the application shown used over the last days.
fn app_usage(d: &Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new("Last 7 days").strong());
    let usage = match &d.app_usage {
        Load::Loaded(usage) => usage,
        // A server that does not keep them says why.
        Load::Failed(why) => {
            ui.label(RichText::new(why).color(MUTED));
            return;
        }
        Load::NotAsked | Load::Loading => {
            ui.spinner();
            return;
        }
    };
    let Some(total) = &usage.total else {
        ui.label(RichText::new("Nothing kept yet.").color(MUTED));
        return;
    };
    ui.label(crate::model::used_line(total));
    ui.label(crate::model::asked_line(total));
    let cpu: Vec<f64> = usage.points.iter().map(|p| p.cpu_percent_avg).collect();
    ui.label(RichText::new("CPU, by day").color(MUTED));
    curve(ui, &cpu, cpu.iter().copied().fold(100.0, f64::max), ACCENT);
    #[allow(clippy::cast_precision_loss)]
    let memory: Vec<f64> = usage
        .points
        .iter()
        .map(|p| p.memory_bytes_avg as f64)
        .collect();
    ui.label(RichText::new("Memory, by day").color(MUTED));
    curve(
        ui,
        &memory,
        memory.iter().copied().fold(1.0, f64::max) * 1.2,
        AMBER,
    );
}

/// The requests the proxy counted for the application shown.
fn app_traffic(d: &Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new("Requests").strong());
    let traffic = match &d.app_traffic {
        Load::Loaded(traffic) => traffic,
        // A server that does not count them says why.
        Load::Failed(why) => {
            ui.label(RichText::new(why).color(MUTED));
            return;
        }
        Load::NotAsked | Load::Loading => {
            ui.spinner();
            return;
        }
    };
    let Some(window) = &traffic.window else {
        ui.label(RichText::new("No request came for it yet.").color(MUTED));
        return;
    };
    ui.label(crate::model::traffic_line(window));
    ui.label(format!(
        "Answered within: half {} · 95 % {} · 99 % {}",
        crate::model::latency(window.p50_ms),
        crate::model::latency(window.p95_ms),
        crate::model::latency(window.p99_ms),
    ));
    if let Some(now) = &traffic.latest {
        ui.label(format!(
            "Now: {} under way · {} upgraded connection(s)",
            now.under_way, now.upgraded
        ));
    }
    let rate: Vec<f64> = traffic.points.iter().map(|p| p.requests_per_sec).collect();
    ui.label(RichText::new("Requests per second").color(MUTED));
    curve(
        ui,
        &rate,
        rate.iter().copied().fold(1.0, f64::max) * 1.2,
        ACCENT,
    );
    let failed: Vec<f64> = traffic
        .points
        .iter()
        .map(|p| p.error_percent.unwrap_or(0.0))
        .collect();
    ui.label(RichText::new("Failed, in percent").color(MUTED));
    curve(ui, &failed, 100.0, AMBER);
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
        ui.label(RichText::new("Nothing runs: nothing to measure.").color(MUTED));
        return;
    };
    ui.label(format!(
        "{} instance(s) · CPU {:.0} % · memory {} · volumes {}",
        now.instances,
        now.cpu_percent,
        bytes(now.memory_bytes),
        bytes(now.disk_bytes)
    ));
    if let (Some(rx), Some(tx)) = (now.net_rx_per_sec, now.net_tx_per_sec) {
        ui.label(format!("Network: in {}/s, out {}/s", bytes(rx), bytes(tx)));
    }
    let cpu: Vec<f64> = history.points.iter().map(|p| p.cpu_percent).collect();
    ui.label(RichText::new("CPU").color(MUTED));
    curve(ui, &cpu, cpu.iter().copied().fold(100.0, f64::max), ACCENT);
    #[allow(clippy::cast_precision_loss)]
    let memory: Vec<f64> = history
        .points
        .iter()
        .map(|p| p.memory_bytes as f64)
        .collect();
    ui.label(RichText::new("Memory").color(MUTED));
    curve(
        ui,
        &memory,
        memory.iter().copied().fold(1.0, f64::max) * 1.2,
        AMBER,
    );
}

pub(crate) fn domains(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        let typed = ui.add(
            egui::TextEdit::singleline(&mut d.new_domain)
                .hint_text("shop.com")
                .desired_width(180.0),
        );
        if (typed.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || ui.button("Add").clicked()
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
        ui.label(RichText::new("No domain yet.").color(MUTED));
    }
    let (mut verify, mut remove) = (None, None);
    for domain in list {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(&domain.hostname).strong());
            ui.horizontal_wrapped(|ui| {
                let (dns, color) = if domain.verified {
                    ("points here", ACCENT)
                } else {
                    ("not pointing here", AMBER)
                };
                ui.label(RichText::new(dns).color(color));
                let (tls, color) = match domain.tls.as_str() {
                    "active" => (
                        format!(
                            "HTTPS until {}",
                            domain
                                .tls_expires_at
                                .as_deref()
                                .and_then(|t| t.get(..10))
                                .unwrap_or("?")
                        ),
                        ACCENT,
                    ),
                    "pending" => ("certificate coming".to_owned(), AMBER),
                    "failed" => ("certificate failed".to_owned(), RED),
                    _ => ("no certificate".to_owned(), MUTED),
                };
                ui.label(RichText::new(tls).color(color));
            });
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Check the DNS").clicked() {
                    verify = Some(domain.hostname.clone());
                }
                if ui.small_button("Remove").clicked() {
                    remove = Some(domain.hostname.clone());
                }
            });
        });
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
        RichText::new(
            "Values never come back: set a new one to change it. A secret goes to the \
             instances; the API gives it to the builds.",
        )
        .color(MUTED),
    );
    let width = ui.available_width();
    ui.add(
        egui::TextEdit::singleline(&mut d.secret_form.0)
            .hint_text("NAME (like API_TOKEN)")
            .desired_width(width),
    );
    ui.add(
        egui::TextEdit::singleline(&mut d.secret_form.1)
            .password(true)
            .hint_text("value")
            .desired_width(width),
    );
    if ui
        .add_enabled(
            !d.secret_form.0.trim().is_empty() && !d.secret_form.1.is_empty(),
            egui::Button::new("Set"),
        )
        .clicked()
    {
        d.set_secret();
    }
    ui.add_space(6.0);
    if loading(ui, &d.secrets) {
        return;
    }
    let Load::Loaded(list) = &d.secrets else {
        return;
    };
    if list.is_empty() {
        ui.label(RichText::new("No secret yet.").color(MUTED));
    }
    let mut delete = None;
    for secret in list {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&secret.name).monospace().strong());
            ui.label(RichText::new(crate::model::secret_line(secret)).color(MUTED));
            if secret.revoked {
                ui.label(RichText::new("revoked: set it again").color(RED));
            }
            if ui.small_button("Delete").clicked() {
                delete = Some(secret.name.clone());
            }
        });
    }
    if let Some(name) = delete {
        d.delete_secret(&name);
    }
}

pub(crate) fn server(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, "The server") {
        d.open(crate::Screen::Server);
        return;
    }
    if !loading(ui, &d.host_metrics)
        && let Load::Loaded(history) = &d.host_metrics
        && let Some(now) = &history.latest
    {
        ui.label(format!(
            "CPU {:.0} % · load {:.2} {:.2} {:.2}",
            now.cpu_percent, now.load[0], now.load[1], now.load[2]
        ));
        ui.label(format!(
            "Memory {} of {}",
            bytes(now.memory_used),
            bytes(now.memory_total)
        ));
        ui.label(format!(
            "Disk {} of {}",
            bytes(now.disk_used),
            bytes(now.disk_total)
        ));
        ui.label(format!(
            "Network: in {}/s, out {}/s",
            bytes(now.net_rx_per_sec),
            bytes(now.net_tx_per_sec)
        ));
        let cpu: Vec<f64> = history.points.iter().map(|p| p.cpu_percent).collect();
        ui.label(RichText::new("CPU, last hour").color(MUTED));
        curve(ui, &cpu, 100.0, ACCENT);
        #[allow(clippy::cast_precision_loss)]
        let memory: Vec<f64> = history
            .points
            .iter()
            .map(|p| p.memory_used as f64)
            .collect();
        ui.label(RichText::new("Memory, last hour").color(MUTED));
        #[allow(clippy::cast_precision_loss)]
        curve(ui, &memory, now.memory_total as f64, AMBER);
    }
    ui.add_space(8.0);
    ui.label(RichText::new("The server").strong());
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

pub(crate) fn users(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, "Users") {
        d.open(crate::Screen::Users);
        return;
    }
    said(d, ui);
    if !loading(ui, &d.users)
        && let Load::Loaded(list) = &d.users
    {
        for user in list {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&user.name).strong());
                ui.label(RichText::new(&user.email).color(MUTED));
                ui.label(RichText::new(&user.role).color(ACCENT));
            });
        }
    }
    ui.add_space(8.0);
    ui.label(RichText::new("A new user").strong());
    let width = ui.available_width();
    let form = &mut d.user_form;
    ui.add(
        egui::TextEdit::singleline(&mut form.email)
            .hint_text("e-mail")
            .desired_width(width),
    );
    ui.add(
        egui::TextEdit::singleline(&mut form.name)
            .hint_text("name")
            .desired_width(width),
    );
    ui.add(
        egui::TextEdit::singleline(&mut form.password)
            .password(true)
            .hint_text("first password (12 characters or more)")
            .desired_width(width),
    );
    ui.horizontal_wrapped(|ui| {
        for role in [
            "guest",
            "viewer",
            "billing",
            "developer",
            "operator",
            "security",
            "admin",
        ] {
            ui.radio_value(&mut form.role, role.to_owned(), role);
        }
    });
    let ready =
        !form.email.trim().is_empty() && !form.name.trim().is_empty() && !form.password.is_empty();
    if ui.add_enabled(ready, egui::Button::new("Create")).clicked() {
        d.create_user();
    }
}
