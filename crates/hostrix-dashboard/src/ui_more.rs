//! The drawing of what goes beyond one application: the preferences, the
//! search, the list of applications with its favorites and its actions on
//! several, the nodes, the alerts, the runtimes and the database.

use egui::RichText;

use crate::i18n::{Lang, fill, t, tw};
use crate::manage::sure;
use crate::model::day_time;
use crate::ui::{accent, amber, level_color, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Dashboard, Load, Screen};

/// The language and the colors: chosen before signing in too.
pub(crate) fn preferences(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        for lang in Lang::ALL {
            if ui
                .selectable_label(d.lang == lang, lang.code().to_uppercase())
                .on_hover_text(lang.name())
                .clicked()
                && d.lang != lang
            {
                d.set_lang(lang);
            }
        }
        let other = if d.light { t("Dark") } else { t("Light") };
        if ui.button(other).clicked() {
            d.set_light(!d.light);
        }
    });
}

/// The field that searches everything, under Menu on a phone; `true` while it
/// holds something.
pub(crate) fn search(d: &mut Dashboard, ui: &mut egui::Ui) -> bool {
    let folded = ui.available_width() < crate::ui::WIDE && !d.menu_open;
    if folded && d.search.trim().is_empty() {
        return false;
    }
    let width = ui.available_width().min(320.0);
    let typed = ui.add(
        crate::ui::field(&mut d.search)
            .hint_text(t("Search: applications, nodes, pages"))
            .desired_width(width),
    );
    if typed.changed() {
        d.search_changed();
    }
    !d.search.trim().is_empty()
}

/// What the search found, in place of the page.
pub(crate) fn found(d: &mut Dashboard, ui: &mut egui::Ui) {
    let found = d.found();
    if found.is_empty() {
        ui.label(RichText::new(t("Nothing found.")).color(muted()));
    }
    let mut chosen = None;
    for item in &found {
        ui.horizontal_wrapped(|ui| {
            if ui.button(&item.label).clicked() {
                chosen = Some(item.screen.clone());
            }
            ui.label(RichText::new(t(item.kind)).small().color(muted()));
        });
    }
    if ui.button(t("Clear the search")).clicked() {
        d.search.clear();
    }
    if let Some(screen) = chosen {
        d.open(screen);
    }
}

/// The applications: favorites first, each one ticked or not for an
/// action on several.
pub(crate) fn apps(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Applications")) {
        d.open(Screen::Apps);
        return;
    }
    said(d, ui);
    if loading(ui, &d.apps) {
        return;
    }
    let apps: Vec<crate::model::App> = d.apps_in_order().into_iter().cloned().collect();
    if apps.is_empty() {
        ui.label(t("No application yet."));
    }
    if ui.button(t("Deploy a repository")).clicked() {
        d.open(Screen::Github);
        return;
    }
    if apps.is_empty() {
        if ui.button(t("Install a ready-made service")).clicked() {
            d.open(Screen::Services);
        }
        return;
    }
    several(d, ui, apps.len());
    let (mut opened, mut starred, mut ticked) = (None, None, None);
    for app in &apps {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let mut selected = d.selected.contains(&app.name);
                if ui.checkbox(&mut selected, "").changed() {
                    ticked = Some(app.name.clone());
                }
                let favorite = d.is_favorite(&app.name);
                let star = RichText::new(if favorite { "★" } else { "☆" })
                    .size(18.0)
                    .color(if favorite { amber() } else { muted() });
                if ui
                    .add(egui::Button::new(star).frame(false))
                    .on_hover_text(if favorite {
                        t("No longer a favorite")
                    } else {
                        t("Keep first, as a favorite")
                    })
                    .clicked()
                {
                    starred = Some(app.name.clone());
                }
                if ui
                    .button(RichText::new(&app.name).strong().size(16.0))
                    .clicked()
                {
                    opened = Some(app.name.clone());
                }
            });
            if let Some(repository) = &app.repository {
                ui.label(RichText::new(format!("{repository} · {}", app.branch)).color(muted()));
            }
            for live in d
                .live
                .values()
                .filter(|l| l.app.as_deref() == Some(app.id.as_str()) && l.done.is_none())
            {
                ui.label(
                    RichText::new(fill(
                        t("Deploying: step {} of 19, {}"),
                        &[&live.reached().to_string(), live.current()],
                    ))
                    .color(amber()),
                );
            }
        });
    }
    if let Some(name) = ticked {
        d.toggle_selected(&name);
    }
    if let Some(name) = starred {
        d.toggle_favorite(&name);
    }
    if let Some(name) = opened {
        d.open(Screen::App(name));
    }
}

/// The actions on the applications ticked.
fn several(d: &mut Dashboard, ui: &mut egui::Ui, all: usize) {
    ui.horizontal_wrapped(|ui| {
        let every = d.selected.len() == all;
        if ui
            .button(if every {
                t("Select none")
            } else {
                t("Select all")
            })
            .clicked()
        {
            d.select_all();
        }
        if let Some((_, waiting)) = d.grouped_progress() {
            ui.spinner();
            ui.label(fill(t("{} answer(s) awaited…"), &[&waiting.to_string()]));
            return;
        }
        if d.selected.is_empty() {
            return;
        }
        ui.label(RichText::new(fill(t("{} selected:"), &[&d.selected.len().to_string()])).strong());
        if ui.button(t("Restart")).clicked() {
            d.act_on_selected("restart");
        }
        if ui.button(t("Deploy")).clicked() {
            d.act_on_selected("deploy");
        }
    });
}

/// The nodes of the cluster.
pub(crate) fn nodes(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Nodes")) {
        d.open(Screen::Nodes);
        return;
    }
    said(d, ui);
    if loading(ui, &d.nodes) {
        return;
    }
    if matches!(&d.nodes, Load::Loaded(list) if list.is_empty()) {
        let alone = t(
            "This server runs alone: no node. Others can run the applications with it, and take over what one of them ran when it stops.",
        );
        ui.label(RichText::new(alone).color(muted()));
    }
    crate::joining::part(d, ui);
    let Load::Loaded(list) = &d.nodes else { return };
    let (mut drain, mut back, mut gone) = (None, None, None);
    for node in list {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                let color = match node.state.as_str() {
                    "online" if node.held.is_none() => accent(),
                    "lost" | "revoked" => red(),
                    _ => amber(),
                };
                ui.label(RichText::new("●").color(color));
                ui.label(RichText::new(&node.name).strong());
                ui.label(RichText::new(tw(&node.state)).color(color));
            });
            let seen = node
                .last_seen_at
                .as_deref()
                .map_or_else(|| t("never").to_owned(), day_time);
            let mut line = fill(
                t("{} instance(s) · last heard {}"),
                &[&node.instances.to_string(), &seen],
            );
            if let Some(software) = &node.software {
                line.push_str(" · ");
                line.push_str(software);
            }
            ui.label(RichText::new(line).color(muted()));
            if let Some(why) = &node.held {
                let held = fill(t("Takes no new instance: {}"), &[tw(why)]);
                ui.label(RichText::new(held).color(amber()));
            }
            ui.horizontal_wrapped(|ui| {
                // Held out of placement, it is taken back; revoked, it is
                // gone for good.
                if node.state == "revoked" {
                    return;
                }
                if node.held.is_some() {
                    if ui.button(t("Reintegrate")).clicked() {
                        back = Some(node.name.clone());
                    }
                } else if ui.button(t("Drain")).clicked() {
                    drain = Some(node.name.clone());
                }
                let key = format!("node {}", node.name);
                if sure(ui, &mut d.managing, &key, t("Remove")) {
                    gone = Some(node.name.clone());
                }
            });
        });
    }
    if let Some(name) = drain {
        d.drain_node(&name);
    }
    if let Some(name) = back {
        d.reintegrate_node(&name);
    }
    if let Some(name) = gone {
        d.revoke_node(&name);
    }
}

/// What went wrong, and who was told.
pub(crate) fn alerts(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Alerts")) {
        d.open(Screen::Alerts);
        return;
    }
    said(d, ui);
    ui.label(RichText::new(t("Incidents")).strong());
    let mut whole = None;
    if !loading(ui, &d.incidents)
        && let Load::Loaded(list) = &d.incidents
    {
        if list.is_empty() {
            ui.label(RichText::new(t("No incident.")).color(muted()));
        }
        for incident in list {
            let shown = egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    let open = incident.ended_at.is_none();
                    let color = if open {
                        level_color(&incident.level)
                    } else {
                        muted()
                    };
                    ui.label(RichText::new("●").color(color));
                    ui.label(RichText::new(&incident.subject).strong());
                    let lasted = match incident.lasted_secs {
                        Some(secs) => fill(t("lasted {}"), &[&crate::uptime(secs)]),
                        None => t("going on").to_owned(),
                    };
                    ui.label(RichText::new(lasted).color(color));
                    ui.label(
                        RichText::new(day_time(&incident.started_at))
                            .small()
                            .color(muted()),
                    );
                });
                ui.label(&incident.message);
                if let Some(how) = &incident.how {
                    let mut ended = fill(t("Ended: {}"), &[tw(how)]);
                    if let Some(outcome) = &incident.outcome {
                        ended.push_str(" · ");
                        ended.push_str(outcome);
                    }
                    ui.label(RichText::new(ended).small().color(muted()));
                }
                ui.horizontal_wrapped(|ui| {
                    if incident.ended_at.is_none() {
                        let (who, color) = match &incident.taken_by_name {
                            Some(name) => (fill(t("{} sees to it"), &[name]), accent()),
                            None => (t("Nobody sees to it yet").to_owned(), amber()),
                        };
                        ui.label(RichText::new(who).small().color(color));
                    }
                    ui.button(t("See it whole")).clicked()
                })
                .inner
            });
            if shown.inner {
                whole = Some(incident.id);
            }
        }
    }
    if let Some(id) = whole {
        d.open(Screen::Incident(id));
        return;
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("Notifications")).strong());
    if loading(ui, &d.alerts) {
        return;
    }
    let Load::Loaded(alerts) = d.alerts.clone() else {
        return;
    };
    match &alerts.added {
        None if alerts.channels.is_empty() => {
            ui.label(RichText::new(t("This account may not see who is told.")).color(muted()));
            return;
        }
        _ if alerts.channels.is_empty() => {
            let text = t("Nobody is told when something breaks.");
            ui.label(RichText::new(text).color(amber()));
        }
        _ => {
            ui.label(fill(t("Sent to: {}"), &[&alerts.channels.join(", ")]));
            if ui.button(t("Send a test")).clicked() {
                d.test_alerts();
            }
        }
    }
    if let Some(added) = &alerts.added {
        crate::channels::part(d, ui, added);
    }
    ui.add_space(8.0);
    for delivery in alerts.deliveries.iter().take(20) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(day_time(&delivery.at)).small().color(muted()));
            ui.label(&delivery.channel);
            match &delivery.error {
                Some(error) => ui.label(RichText::new(error).color(red())),
                None => ui.label(RichText::new(t("sent")).color(accent())),
            };
        });
    }
}

/// The language runtimes of the server.
pub(crate) fn runtimes(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Runtimes")) {
        d.open(Screen::Runtimes);
        return;
    }
    if loading(ui, &d.runtimes) {
        return;
    }
    let Load::Loaded(list) = &d.runtimes else {
        return;
    };
    let mut elsewhere = Vec::new();
    for runtime in list {
        if runtime.versions.is_empty() && !runtime.installs {
            elsewhere.push(runtime.runtime.as_str());
            continue;
        }
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&runtime.runtime).strong());
                ui.label(
                    RichText::new(runtime.tools.join(", "))
                        .monospace()
                        .small()
                        .color(muted()),
                );
            });
            if runtime.versions.is_empty() {
                ui.label(
                    RichText::new(t(
                        "None installed yet: the first build that asks for it installs it.",
                    ))
                    .color(muted()),
                );
            } else {
                ui.label(fill(t("Ready: {}"), &[&runtime.versions.join(", ")]));
            }
            if !runtime.installs {
                ui.label(RichText::new(t("Not installed by HOSTRIX any more.")).color(amber()));
            }
        });
    }
    if !elsewhere.is_empty() {
        ui.add_space(6.0);
        ui.label(
            RichText::new(fill(
                t("Taken from the server or from a container: {}"),
                &[&elsewhere.join(", ")],
            ))
            .color(muted()),
        );
    }
}

/// The embedded database.
pub(crate) fn database(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, "NUAGE") {
        d.open(Screen::Database);
        return;
    }
    ui.label(
        RichText::new(t(
            "The database of HOSTRIX, inside hostrixd: nothing else to run.",
        ))
        .color(muted()),
    );
    if loading(ui, &d.database) {
        return;
    }
    let Load::Loaded(db) = &d.database else {
        return;
    };
    ui.label(format!("NUAGE {} · MEMOIRE {}", db.nuage, db.memoire));
    ui.label(fill(
        t("{} table(s) · {} MiB"),
        &[&db.tables.to_string(), &db.size_mib.to_string()],
    ));
    ui.label(
        RichText::new(if db.encrypted {
            t("Encrypted at rest")
        } else {
            t("Not encrypted")
        })
        .color(if db.encrypted { accent() } else { red() }),
    );
    ui.add_space(6.0);
    ui.label(RichText::new(t("Checked at start")).strong());
    if db.capabilities.is_empty() {
        ui.label(RichText::new(t("Nothing was checked.")).color(muted()));
    }
    for capability in &db.capabilities {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("●").color(accent()));
            ui.label(tw(capability));
        });
    }
    ui.add_space(6.0);
    ui.label(RichText::new(t("Backup")).strong());
    let backup = &db.backup;
    if !backup.configured {
        ui.label(
            RichText::new(t("The backups go nowhere: the page Backups says where.")).color(amber()),
        );
        if ui.button(t("Backups")).clicked() {
            d.open(Screen::Backups);
        }
        return;
    }
    match &backup.last_at {
        Some(at) => ui.label(fill(t("Everything reached it at {}"), &[&day_time(at)])),
        None => ui.label(RichText::new(t("Nothing reached it yet.")).color(amber())),
    };
    if let Some(error) = &backup.last_error {
        ui.label(RichText::new(error).color(red()));
    }
    if backup.restored {
        ui.label(RichText::new(t("Restored from it at this start.")).color(amber()));
    }
}
