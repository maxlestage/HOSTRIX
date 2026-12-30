//! The pages that say to everybody, without an account, how the applications
//! of an organisation go.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::t;
use crate::manage::sure;
use crate::ui::{field, loading, muted};
use crate::{Dashboard, Load};

/// An application of a page.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Shown {
    /// Its name.
    pub app: String,
    /// How it is called there; empty: its name.
    pub title: String,
}

/// A page.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Page {
    /// Its name, in its address.
    pub name: String,
    /// What it is called.
    pub title: String,
    /// Where it is, at the address of HOSTRIX.
    pub path: String,
    /// The applications on it.
    pub apps: Vec<Shown>,
    /// What is said to everybody.
    pub notice: Option<String>,
}

/// `GET /v1/organizations/:org/status-pages`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Pages {
    /// The pages.
    pub pages: Vec<Page>,
    /// The applications that may be on one.
    pub apps: Vec<String>,
}

/// The page being written.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Writing {
    /// What is typed.
    pub page: Page,
    /// Whether it is there already: its address stays.
    pub there: bool,
    /// Whether it was sent, and its answer is awaited.
    pub sent: bool,
}

impl Dashboard {
    /// Writes the page typed.
    pub fn write_status_page(&mut self) {
        let Some(mut typed) = self.organizations.writing.clone() else {
            return;
        };
        let page = &typed.page;
        let name = crate::model::encode(page.name.trim());
        let Some(path) = self.in_organization(&format!("/status-pages/{name}")) else {
            return;
        };
        let apps = page.apps.iter();
        let apps: Vec<_> = apps
            .map(|one| serde_json::json!({ "app": one.app, "title": one.title.trim() }))
            .collect();
        let body = serde_json::json!({
            "title": page.title.trim(), "apps": apps, "notice": page.notice,
        });
        typed.sent = true;
        self.organizations.writing = Some(typed);
        self.manage("PUT", path, Some(body));
    }
}

pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(all) = d.organizations.pages.clone() else {
        loading(ui, &d.organizations.pages);
        return;
    };
    ui.label(RichText::new(t("Status pages")).strong());
    let text = t(
        "A page that everybody reads, without an account: how the applications go, and their incidents of the last 30 days. It is on this server: if the whole server is down, so is the page.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let address = d.platform.address().unwrap_or_default();
    if d.organizations.writing.is_some() {
        write(d, ui, &all.apps);
        return;
    }
    for page in &all.pages {
        ui.label(RichText::new(&page.title).strong());
        ui.hyperlink(format!("{address}{}", page.path));
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Change")).clicked() {
                d.organizations.writing = Some(Writing {
                    page: page.clone(),
                    there: true,
                    sent: false,
                });
            }
            let id = format!("status page {}", page.name);
            if sure(ui, &mut d.managing, &id, t("Delete"))
                && let Some(path) = d.in_organization(&format!("/status-pages/{}", page.name))
            {
                d.manage("DELETE", path, None);
            }
        });
    }
    if !all.apps.is_empty() && ui.button(t("A new page")).clicked() {
        d.organizations.writing = Some(Writing::default());
    }
}

fn write(d: &mut Dashboard, ui: &mut egui::Ui, apps: &[String]) {
    let sending = d.managing.sending;
    let Some(typed) = &mut d.organizations.writing else {
        return;
    };
    let width = ui.available_width().min(320.0);
    let page = &mut typed.page;
    if !typed.there {
        let hint = t("its name in the address: shop");
        ui.add(field(&mut page.name).hint_text(hint).desired_width(width));
        page.path = format!("/status/{}", page.name.trim());
    }
    ui.add(
        field(&mut page.title)
            .hint_text(t("its title"))
            .desired_width(width),
    );
    for app in apps {
        let at = page.apps.iter().position(|one| one.app == *app);
        let mut shown = at.is_some();
        if ui.checkbox(&mut shown, app).changed() {
            match at {
                Some(at) => {
                    page.apps.remove(at);
                }
                None => page.apps.push(Shown {
                    app: app.clone(),
                    title: String::new(),
                }),
            }
        }
        if let Some(one) = page.apps.iter_mut().find(|one| one.app == *app) {
            ui.add(
                field(&mut one.title)
                    .id_salt(("status title", app))
                    .hint_text(t("how it is called on the page"))
                    .desired_width(width),
            );
        }
    }
    let mut notice = page.notice.clone().unwrap_or_default();
    ui.add(
        field(&mut notice)
            .hint_text(t("said to everybody now (or nothing)"))
            .desired_width(width),
    );
    page.notice = Some(notice).filter(|notice| !notice.is_empty());
    let ready = !sending && !page.name.trim().is_empty() && !page.apps.is_empty();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(ready, egui::Button::new(t("Save")))
            .clicked()
        {
            d.write_status_page();
        } else if ui.button(t("Cancel")).clicked() {
            d.organizations.writing = None;
        }
    });
}
