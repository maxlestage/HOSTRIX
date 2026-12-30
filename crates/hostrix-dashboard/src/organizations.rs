//! The organisations: who is in them, who is invited, their projects and
//! what they may use at most.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t, tw};
use crate::manage::{renew, roles, sure};
use crate::model::{day_time, encode};
use crate::ui::{accent, loading, muted, red, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen};

/// What an organisation may use at most; nothing: as much as it wants.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
pub struct Quotas {
    /// Applications.
    pub max_apps: Option<u32>,
    /// Instances.
    pub max_instances: Option<u32>,
    /// Members.
    pub max_members: Option<u32>,
    /// Projects.
    pub max_projects: Option<u32>,
}

/// An organisation, as listed.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Organization {
    /// Its name.
    pub name: String,
    /// What it is called.
    pub title: String,
}

/// A project.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Project {
    /// Its name.
    pub name: String,
}

/// What it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Used {
    /// Applications.
    pub apps: u32,
    /// Members.
    pub members: u32,
    /// Projects.
    pub projects: u32,
}

/// An organisation, whole.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Whole {
    /// Its name.
    pub name: String,
    /// What it may use.
    pub quotas: Quotas,
    /// What it uses.
    pub usage: Used,
    /// Its projects.
    pub projects: Vec<Project>,
}

/// Someone who is in it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Member {
    /// Their account.
    pub user: String,
    /// Their name.
    pub name: String,
    /// Their address.
    pub email: String,
    /// What they may do in it.
    pub role: String,
}

/// Someone invited.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Invitation {
    /// Its number.
    pub id: i64,
    /// The address.
    pub email: String,
    /// What they will be able to do.
    pub role: String,
    /// Until when they may come.
    pub expires_at: String,
}

/// The roles one has in an organisation.
const ROLES: [&str; 6] = [
    "viewer",
    "developer",
    "operator",
    "billing",
    "security",
    "admin",
];

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Organizations {
    /// Those shown to the person.
    pub all: Load<Vec<Organization>>,
    /// The one shown.
    pub shown: Option<String>,
    /// The same, whole.
    pub whole: Load<Whole>,
    /// Who is in it.
    pub members: Load<Vec<Member>>,
    /// Who is invited.
    pub invited: Load<Vec<Invitation>>,
    /// Its status pages.
    pub pages: Load<crate::status_pages::Pages>,
    /// The one being written.
    pub writing: Option<crate::status_pages::Writing>,
    /// The name of a new one.
    pub name: String,
    /// The name of a new project.
    pub project: String,
    /// The address invited, and its role.
    pub invite: (String, String),
    /// What it may use at most, being changed: applications, instances,
    /// members, projects; nothing typed is no limit.
    pub limits: Option<[String; 4]>,
    /// The member whose role is being changed, and the role.
    pub changing: Option<(String, String)>,
}

impl Organizations {
    pub(crate) fn waiting(&self) -> bool {
        matches!(self.all, Load::Loading) || matches!(self.whole, Load::Loading)
    }
}

impl Dashboard {
    /// Makes the organisation whose name was typed.
    pub fn make_organization(&mut self) {
        let name = std::mem::take(&mut self.organizations.name);
        let body = serde_json::json!({ "name": name.trim() });
        self.manage("POST", "/v1/organizations".into(), Some(body));
    }

    /// Asks for the organisations, and for the one shown.
    pub(crate) fn ask_organizations(&mut self) {
        if !matches!(self.organizations.all, Load::Loaded(_)) {
            self.organizations.all = Load::Loading;
        }
        self.ask(
            Key::OrganizationList,
            "GET",
            "/v1/organizations".into(),
            None,
        );
        let Some(name) = self.organizations.shown.clone() else {
            return;
        };
        if !matches!(self.organizations.whole, Load::Loaded(_)) {
            self.organizations.whole = Load::Loading;
        }
        let path = format!("/v1/organizations/{}", encode(&name));
        for (part, what) in [
            (Part::Whole, ""),
            (Part::Members, "/members"),
            (Part::Invited, "/invitations"),
            (Part::Pages, "/status-pages"),
        ] {
            let key = Key::Organization(name.clone(), part);
            self.ask(key, "GET", format!("{path}{what}"), None);
        }
    }

    /// Shows `name`, whole.
    pub fn show_organization(&mut self, name: &str) {
        self.organizations = Organizations {
            all: std::mem::take(&mut self.organizations.all),
            shown: Some(name.to_owned()),
            invite: (String::new(), "developer".into()),
            ..Organizations::default()
        };
        self.said = None;
        self.ask_organizations();
    }

    pub(crate) fn in_organization(&self, what: &str) -> Option<String> {
        let name = self.organizations.shown.as_ref()?;
        Some(format!("/v1/organizations/{}{what}", encode(name)))
    }

    /// Invites the address typed: the link to send is shown once.
    pub fn invite(&mut self) {
        let Some(path) = self.in_organization("/invitations") else {
            return;
        };
        let (email, role) = &self.organizations.invite;
        let body = serde_json::json!({ "email": email.trim(), "role": role });
        self.manage("POST", path, Some(body));
        self.organizations.invite.0.clear();
    }

    /// The answers of this page.
    pub(crate) fn organizations_data(&mut self, key: &Key, answer: &Answer) {
        let page = &mut self.organizations;
        match key {
            Key::OrganizationList => renew(&mut page.all, answer),
            Key::Organization(name, part) if page.shown.as_ref() == Some(name) => match part {
                Part::Whole => renew(&mut page.whole, answer),
                Part::Members => renew(&mut page.members, answer),
                Part::Invited => renew(&mut page.invited, answer),
                Part::Pages => renew(&mut page.pages, answer),
            },
            _ => {}
        }
    }
}

/// What is asked of an organisation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Whole,
    Members,
    Invited,
    Pages,
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("Organisations")) {
        d.open(Screen::Organizations);
        return;
    }
    said(d, ui);
    if d.organizations.shown.is_some() {
        one(d, ui);
        return;
    }
    if loading(ui, &d.organizations.all) {
        return;
    }
    let Load::Loaded(all) = d.organizations.all.clone() else {
        return;
    };
    for organization in &all {
        ui.horizontal_wrapped(|ui| {
            if ui.button(&organization.title).clicked() {
                d.show_organization(&organization.name);
            }
            ui.label(RichText::new(&organization.name).color(muted()));
        });
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("A new organisation")).strong());
    ui.horizontal_wrapped(|ui| {
        let name = crate::ui::field(&mut d.organizations.name);
        ui.add(name.hint_text(t("name")).desired_width(180.0));
        let ready = !d.organizations.name.trim().is_empty() && !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Create")))
            .clicked()
        {
            d.make_organization();
        }
    });
}

/// The first organisation, made from the page that needs one: `why` says so.
pub(crate) fn first(d: &mut Dashboard, ui: &mut egui::Ui, why: &str) {
    let width = ui.available_width();
    ui.label(why);
    ui.label(t("Name, in lowercase letters"));
    ui.add(crate::ui::field(&mut d.organizations.name).desired_width(width));
    ui.add_space(6.0);
    let ready = !d.organizations.name.trim().is_empty() && !d.managing.sending;
    let button = egui::Button::new(t("Create the organisation")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.make_organization();
    }
}

fn one(d: &mut Dashboard, ui: &mut egui::Ui) {
    if ui.button(format!("← {}", t("Organisations"))).clicked() {
        d.organizations.shown = None;
        return;
    }
    if loading(ui, &d.organizations.whole) {
        return;
    }
    let Load::Loaded(whole) = d.organizations.whole.clone() else {
        return;
    };
    ui.label(RichText::new(&whole.name).size(20.0).strong());
    let of = |used: u32, most: Option<u32>| match most {
        Some(most) => format!("{used} / {most}"),
        None => used.to_string(),
    };
    let used = fill(
        t("Applications: {} · members: {} · projects: {}"),
        &[
            &of(whole.usage.apps, whole.quotas.max_apps),
            &of(whole.usage.members, whole.quotas.max_members),
            &of(whole.usage.projects, whole.quotas.max_projects),
        ],
    );
    ui.label(RichText::new(used).color(muted()));
    limits(d, ui, &whole.quotas);
    ui.add_space(8.0);
    projects(d, ui, &whole);
    ui.add_space(8.0);
    crate::status_pages::part(d, ui);
    ui.add_space(8.0);
    members(d, ui);
    ui.add_space(8.0);
    invited(d, ui);
}

/// What it may use at most: changed as a whole.
fn limits(d: &mut Dashboard, ui: &mut egui::Ui, now: &Quotas) {
    let Some(typed) = &mut d.organizations.limits else {
        if ui.button(t("Change its limits")).clicked() {
            let written =
                |most: Option<u32>| most.map_or_else(String::new, |most| most.to_string());
            d.organizations.limits = Some([
                written(now.max_apps),
                written(now.max_instances),
                written(now.max_members),
                written(now.max_projects),
            ]);
        }
        return;
    };
    let names = [
        n("Applications"),
        n("Instances"),
        n("Members"),
        n("Projects"),
    ];
    for (name, typed) in names.into_iter().zip(typed.iter_mut()) {
        ui.horizontal_wrapped(|ui| {
            ui.add(
                crate::ui::field(typed)
                    .id_salt(("limit", name))
                    .desired_width(60.0),
            );
            ui.label(t(name));
        });
    }
    let read: Vec<Option<Option<u32>>> = typed
        .iter()
        .map(|typed| match typed.trim() {
            "" => Some(None),
            typed => typed.parse().ok().map(Some),
        })
        .collect();
    ui.label(RichText::new(t("Nothing typed: no limit")).color(muted()));
    ui.horizontal_wrapped(|ui| {
        let ready = read.iter().all(Option::is_some) && !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Save")))
            .clicked()
            && let Some(path) = d.in_organization("/quotas")
        {
            let most = |i: usize| read.get(i).copied().flatten().flatten();
            let body = serde_json::json!({
                "max_apps": most(0), "max_instances": most(1),
                "max_members": most(2), "max_projects": most(3),
            });
            d.manage("PUT", path, Some(body));
            d.organizations.limits = None;
        } else if ui.button(t("Cancel")).clicked() {
            d.organizations.limits = None;
        }
    });
}

fn projects(d: &mut Dashboard, ui: &mut egui::Ui, whole: &Whole) {
    ui.label(RichText::new(t("Projects")).strong());
    for project in &whole.projects {
        ui.horizontal_wrapped(|ui| {
            ui.label(&project.name);
            let id = format!("project {}", project.name);
            if sure(ui, &mut d.managing, &id, t("Delete"))
                && let Some(path) =
                    d.in_organization(&format!("/projects/{}", encode(&project.name)))
            {
                d.manage("DELETE", path, None);
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        let name = crate::ui::field(&mut d.organizations.project);
        ui.add(name.hint_text(t("A new project")).desired_width(180.0));
        let name = d.organizations.project.trim().to_owned();
        let ready = !name.is_empty() && !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Create")))
            .clicked()
            && let Some(path) = d.in_organization("/projects")
        {
            let body = serde_json::json!({ "name": name });
            d.manage("POST", path, Some(body));
            d.organizations.project.clear();
        }
    });
}

fn members(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Members")).strong());
    if loading(ui, &d.organizations.members) {
        return;
    }
    let Load::Loaded(members) = d.organizations.members.clone() else {
        return;
    };
    for member in &members {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&member.name).strong());
            ui.label(RichText::new(&member.email).color(muted()));
            ui.label(RichText::new(tw(&member.role)).color(accent()));
            if ui.button(t("Change")).clicked() {
                d.organizations.changing = Some((member.user.clone(), member.role.clone()));
            }
        });
        let path = d.in_organization(&format!("/members/{}", encode(&member.user)));
        let changing = d.organizations.changing.as_mut();
        let Some((_, role)) = changing.filter(|(user, _)| *user == member.user) else {
            continue;
        };
        roles(ui, &ROLES, role);
        let (role, mut over) = (role.clone(), false);
        ui.horizontal_wrapped(|ui| {
            let ready = role != member.role && !d.managing.sending;
            if ui
                .add_enabled(ready, egui::Button::new(t("Give this role")))
                .clicked()
                && let Some(path) = path.clone()
            {
                d.manage("PUT", path, Some(serde_json::json!({ "role": role })));
                over = true;
            }
            let id = format!("member {}", member.user);
            if sure(ui, &mut d.managing, &id, t("Take out"))
                && let Some(path) = path.clone()
            {
                d.manage("DELETE", path, None);
                over = true;
            }
            over |= ui.button(t("Close")).clicked();
        });
        if over {
            d.organizations.changing = None;
        }
    }
}

fn invited(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Invited")).strong());
    let address = d.platform.address().unwrap_or_default();
    let what = t("Send this link: it is shown only now.");
    crate::manage::given(d, ui, what, |token| {
        format!("{address}/#invitation={token}")
    });
    match d.organizations.invited.clone() {
        Load::Loaded(invited) => {
            for one in &invited {
                ui.horizontal_wrapped(|ui| {
                    ui.label(&one.email);
                    ui.label(RichText::new(tw(&one.role)).color(accent()));
                    let until = fill(t("Until {}"), &[&day_time(&one.expires_at)]);
                    ui.label(RichText::new(until).small().color(muted()));
                    let id = format!("invitation {}", one.id);
                    if sure(ui, &mut d.managing, &id, t("Withdraw"))
                        && let Some(path) = d.in_organization(&format!("/invitations/{}", one.id))
                    {
                        d.manage("DELETE", path, None);
                    }
                });
            }
        }
        // Not for this person to see: nor to invite.
        Load::Failed(why) => {
            ui.label(RichText::new(why).color(red()));
            return;
        }
        _ => {}
    }
    let width = ui.available_width().min(320.0);
    let email = crate::ui::field(&mut d.organizations.invite.0);
    ui.add(email.hint_text(t("e-mail")).desired_width(width));
    roles(ui, &ROLES, &mut d.organizations.invite.1);
    let ready = d.organizations.invite.0.contains('@') && !d.managing.sending;
    if ui
        .add_enabled(ready, egui::Button::new(t(n("Invite"))))
        .clicked()
    {
        d.invite();
    }
}
