//! GitHub from the dashboard: the App made in a few touches, the
//! repositories it reaches, and an application made from one of them.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::ui::{accent, amber, loading, muted, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, parse, problem};

/// What the tab keeps while the browser is at GitHub: it is not a sign-in.
pub const TICKET: &str = "github";
/// At most this many repositories are drawn: the search finds the others.
const SHOWN: usize = 50;

/// `GET /v1/github`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Github {
    /// Whether an App is connected.
    pub connected: bool,
    /// `dashboard` or `configuration`.
    pub from: Option<String>,
    /// The App; none when GitHub did not say.
    pub app: Option<GithubApp>,
    /// Where one chooses its repositories.
    pub install_url: Option<String>,
    /// Why none can be connected from here.
    pub obstacle: Option<String>,
    /// Where GitHub sends the pushes, when it is not here.
    #[serde(default)]
    pub sends_to: Option<String>,
}

/// The App.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GithubApp {
    /// Its name.
    pub name: String,
    /// The account it belongs to.
    pub owner: String,
}

/// `GET /v1/github/repositories`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Repository {
    /// `owner/name`.
    pub full_name: String,
    /// The branch deployed.
    pub default_branch: String,
    /// Not public.
    pub private: bool,
    /// Read-only.
    pub archived: bool,
    /// The applications deployed from it.
    pub apps: Vec<String>,
}

/// `GET /v1/repositories/look`: what is at an address.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct Found {
    repository: String,
    default_branch: Option<String>,
}

/// `GET /v1/repositories/servers`: a server whose private repositories are
/// read with a token.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Reading {
    /// Like `gitlab.com`.
    pub server: String,
    /// The applications deployed from it.
    pub apps: Vec<String>,
}

/// Where the browser sends the description of the App.
#[derive(Debug, Deserialize)]
struct Begun {
    url: String,
    manifest: String,
}

/// An application being made from a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApp {
    /// The repository.
    pub repository: String,
    /// The branch deployed.
    pub branch: String,
    /// The name of the application.
    pub name: String,
    /// Sent, not answered yet.
    pub sending: bool,
}

/// What the page holds, beside what it loaded.
#[derive(Debug, Clone, Default)]
pub struct GithubForm {
    /// The organisation the App is made for; empty: one's own account.
    pub organization: String,
    /// The address of a repository anybody reads.
    pub address: String,
    /// It was not read: a token of its server may do.
    pub unread: bool,
    /// The token typed.
    pub token: String,
    /// The servers a token is kept for.
    pub servers: Load<Vec<Reading>>,
    /// What is searched among the repositories.
    pub query: String,
    /// The application being made.
    pub new_app: Option<NewApp>,
    /// Asked to forget the App: once more to do it.
    pub forgetting: bool,
    /// Something was sent, and is not answered.
    pub sending: bool,
}

/// A name an application may have, from that of a repository.
pub(crate) fn app_name(repository: &str) -> String {
    let last = repository.rsplit('/').next().unwrap_or(repository);
    let mut name = String::new();
    for c in last.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    name.truncate(40);
    name.trim_end_matches('-').to_owned()
}

impl Dashboard {
    /// Asks what is connected; the repositories follow.
    pub(crate) fn ask_github(&mut self) {
        self.github = Load::Loading;
        self.ask(Key::Github, "GET", "/v1/github".into(), None);
        let servers = "/v1/repositories/servers".to_owned();
        self.ask(Key::RepositoryServers, "GET", servers, None);
        self.ask_registries();
    }

    fn ask_repositories(&mut self) {
        self.repositories = Load::Loading;
        self.ask(
            Key::Repositories,
            "GET",
            "/v1/github/repositories".into(),
            None,
        );
    }

    /// Goes to GitHub to make the App.
    pub fn connect_github(&mut self) {
        let organization = self.github_form.organization.trim();
        let body = if organization.is_empty() {
            serde_json::json!({})
        } else {
            serde_json::json!({ "organization": organization })
        };
        self.said = None;
        self.github_form.sending = true;
        self.ask(
            Key::GithubBegun,
            "POST",
            "/v1/github/connect".into(),
            Some(body.to_string()),
        );
    }

    /// Goes to GitHub to choose the repositories.
    pub fn choose_repositories(&mut self) {
        if let Load::Loaded(github) = &self.github
            && let Some(url) = &github.install_url
        {
            self.platform.leave(url, TICKET);
        }
    }

    /// Back from GitHub: with a code, the App is made and is connected now;
    /// without one, repositories were chosen.
    pub(crate) fn back_from_github(&mut self, state: &str, code: Option<&str>) {
        if self.token.is_none() {
            self.notice = Some(t("Sign in, then connect GitHub again.").to_owned());
            return;
        }
        self.landing = Some(Screen::Github);
        if let Some(code) = code {
            self.github_form.sending = true;
            self.ask(
                Key::GithubFinished,
                "POST",
                "/v1/github/finish".into(),
                Some(serde_json::json!({ "state": state, "code": code }).to_string()),
            );
        }
    }

    /// Forgets the App: the first time, asks to be told again.
    pub fn forget_github(&mut self) {
        if !std::mem::replace(&mut self.github_form.forgetting, true) {
            return;
        }
        self.github_form.forgetting = false;
        self.said = None;
        self.ask(Key::GithubForgotten, "DELETE", "/v1/github".into(), None);
    }

    /// Asks what is at the address typed: an application is begun from it.
    pub fn look_at_address(&mut self) {
        let address = crate::model::encode(self.github_form.address.trim());
        self.said = None;
        self.github_form.sending = true;
        self.ask(
            Key::RepositoryFound,
            "GET",
            format!("/v1/repositories/look?address={address}"),
            None,
        );
    }

    /// Gives the token typed, for the server of the address typed; when it
    /// reads it, the application is begun.
    pub fn give_repository_token(&mut self) {
        let token = std::mem::take(&mut self.github_form.token);
        let body = serde_json::json!({
            "address": self.github_form.address.trim(),
            "token": token.trim(),
        });
        self.said = None;
        self.github_form.sending = true;
        let path = "/v1/repositories/token".to_owned();
        self.ask(Key::RepositoryToken, "PUT", path, Some(body.to_string()));
    }

    /// Begins an application from `repository`.
    pub fn new_app_from(&mut self, repository: &Repository) {
        self.said = None;
        self.github_form.new_app = Some(NewApp {
            repository: repository.full_name.clone(),
            branch: repository.default_branch.clone(),
            name: app_name(&repository.full_name),
            sending: false,
        });
    }

    /// Makes the application, then deploys it.
    pub fn create_app(&mut self) {
        let Some(new) = &mut self.github_form.new_app else {
            return;
        };
        if new.sending {
            return;
        }
        new.sending = true;
        let name = new.name.trim().to_owned();
        let body = serde_json::json!({
            "name": name,
            "repository": new.repository,
            "branch": new.branch.trim(),
        });
        self.said = None;
        self.ask(
            Key::AppCreated(name),
            "POST",
            "/v1/apps".into(),
            Some(body.to_string()),
        );
    }

    /// Says why, when `answer` is a refusal.
    pub(crate) fn refused(&mut self, answer: &Answer) -> bool {
        if let Err(failure) = answer {
            self.said = Some((false, problem(failure)));
            return true;
        }
        false
    }

    /// The answers of this page.
    pub(crate) fn github_data(&mut self, key: Key, answer: &Answer) {
        match key {
            Key::Github => {
                self.github = parse(answer);
                if matches!(&self.github, Load::Loaded(github) if github.connected) {
                    self.ask_repositories();
                }
            }
            Key::Repositories => self.repositories = parse(answer),
            Key::RepositoryServers => self.github_form.servers = parse(answer),
            Key::RepositoryToken => {
                self.github_form.sending = false;
                if self.refused(answer) {
                    return;
                }
                self.github_form.servers = parse(answer);
                self.look_at_address();
            }
            Key::RepositoryFound => {
                self.github_form.sending = false;
                self.github_form.unread = matches!(answer, Err(why) if why.status == 400);
                if self.refused(answer) {
                    return;
                }
                if let Load::Loaded(found) = parse::<Found>(answer) {
                    self.github_form.address.clear();
                    self.github_form.new_app = Some(NewApp {
                        name: app_name(&found.repository),
                        branch: found.default_branch.unwrap_or_else(|| "main".to_owned()),
                        repository: found.repository,
                        sending: false,
                    });
                }
            }
            Key::GithubBegun => {
                self.github_form.sending = false;
                match parse::<Begun>(answer) {
                    Load::Loaded(begun) => {
                        // Still sending: the page is about to be left.
                        self.github_form.sending = true;
                        self.platform
                            .post_away(&begun.url, "manifest", &begun.manifest, TICKET);
                    }
                    Load::Failed(why) => self.said = Some((false, why)),
                    _ => {}
                }
            }
            Key::GithubFinished => {
                self.github_form.sending = false;
                if self.refused(answer) {
                    return;
                }
                self.github = parse(answer);
                self.said = Some((
                    true,
                    t("GitHub is connected. Now choose the repositories HOSTRIX may read.")
                        .to_owned(),
                ));
                self.ask_repositories();
            }
            Key::GithubForgotten => {
                if self.refused(answer) {
                    return;
                }
                self.repositories = Load::NotAsked;
                self.said = Some((
                    true,
                    t("Forgotten here. On GitHub, delete the App in its settings.").to_owned(),
                ));
                self.ask_github();
            }
            Key::AppCreated(name) => {
                if self.refused(answer) {
                    self.github_form.sending = false;
                    self.files_form.sending = false;
                    self.files_form.to = None;
                    if let Some(new) = &mut self.github_form.new_app {
                        new.sending = false;
                    }
                    return;
                }
                self.github_form.new_app = None;
                self.github_form.sending = false;
                if self.files_form.to.as_ref() == Some(&name) {
                    self.files_form.to = None;
                    self.send_files(&name);
                    return;
                }
                self.image_form = crate::images::ImageForm::default();
                self.ask(
                    Key::FirstDeployment(name.clone()),
                    "POST",
                    format!("/v1/apps/{name}/environments/production/deploy"),
                    Some("{}".into()),
                );
                self.open(Screen::App(name));
            }
            Key::FirstDeployment(name) if self.screen == Screen::App(name.clone()) => {
                self.refused(answer);
                self.ask_deployments(&name);
            }
            _ => {}
        }
    }
}

/// The page.
pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, "GitHub") {
        d.open(Screen::Github);
        return;
    }
    said(d, ui);
    if loading(ui, &d.github) {
        return;
    }
    let Load::Loaded(github) = d.github.clone() else {
        return;
    };
    if d.github_form.new_app.is_some() {
        new_app(d, ui);
        return;
    }
    if !github.connected {
        connect(d, ui, github.obstacle.as_deref());
        ui.add_space(16.0);
        by_address(d, ui);
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("●").color(accent()));
        match &github.app {
            Some(app) => {
                ui.label(RichText::new(&app.name).strong());
                ui.label(RichText::new(&app.owner).color(muted()));
            }
            None => {
                ui.label(t("Connected"));
            }
        }
    });
    if let Some(to) = &github.sends_to {
        let text = t(
            "GitHub sends the pushes to {}, not to this server: they deploy nothing here. If this server replaces it, have them sent here.",
        );
        ui.label(RichText::new(fill(text, &[to])).color(amber()));
        if ui.button(t("Send them here")).clicked() {
            let body = Some(serde_json::json!({}));
            d.manage("POST", "/v1/github/here".into(), body);
        }
        ui.add_space(6.0);
    }
    if github.install_url.is_some() && ui.button(t("Choose the repositories")).clicked() {
        d.choose_repositories();
    }
    ui.add_space(6.0);
    repositories(d, ui);
    ui.add_space(12.0);
    by_address(d, ui);
    ui.add_space(12.0);
    ui.label(RichText::new(t("Previews of the pull requests")).strong());
    let text = t(
        "Each pull request has the application running with its changes, at an address of its own, until it is closed. Never one from a fork.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    crate::supply::part(d, ui, "previews", "");
    ui.add_space(12.0);
    if github.from.as_deref() == Some("dashboard") {
        let label = if d.github_form.forgetting {
            t("Forget it: pushes will no longer deploy")
        } else {
            t("Forget this App")
        };
        if ui.button(RichText::new(label).color(muted())).clicked() {
            d.forget_github();
        }
    }
}

fn connect(d: &mut Dashboard, ui: &mut egui::Ui, obstacle: Option<&str>) {
    ui.label(t(
        "Connect GitHub, and each push deploys. GitHub asks you to name an App and to accept; nothing to copy.",
    ));
    if let Some(why) = obstacle {
        ui.colored_label(amber(), why);
        return;
    }
    let width = ui.available_width();
    ui.label(t("Organisation on GitHub (empty: your own account)"));
    ui.add(crate::ui::field(&mut d.github_form.organization).desired_width(width));
    ui.add_space(6.0);
    let button = egui::Button::new(t("Connect GitHub")).min_size(egui::vec2(width, 40.0));
    if ui.add_enabled(!d.github_form.sending, button).clicked() {
        d.connect_github();
    }
}

/// A repository that needs no App: wherever it is, its address is all.
fn by_address(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Any public repository")).strong());
    let text = t(
        "On GitHub, GitLab, Codeberg, Bitbucket or a server of your own: paste its address. HOSTRIX looks every two minutes for what is new there.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    let width = ui.available_width();
    ui.add(
        crate::ui::field(&mut d.github_form.address)
            .hint_text("https://gitlab.com/acme/shop")
            .desired_width(width),
    );
    let ready = !d.github_form.sending && !d.github_form.address.trim().is_empty();
    let look = egui::Button::new(t("Deploy it"));
    if ui.add_enabled(ready, look).clicked() {
        d.look_at_address();
    }
    if !d.github_form.unread {
        crate::files::part(d, ui);
        crate::images::part(d, ui);
    }
    // Only who manages the installation is told of them, and may give one.
    let Load::Loaded(servers) = d.github_form.servers.clone() else {
        return;
    };
    if d.github_form.unread {
        ui.add_space(6.0);
        let text = t(
            "Private, on another server than GitHub? Make a token there that only reads the repositories, and paste it. It reads those of this server from now on.",
        );
        ui.label(RichText::new(text).small().color(muted()));
        ui.add(
            crate::ui::field(&mut d.github_form.token)
                .password(true)
                .hint_text(t("token"))
                .desired_width(width),
        );
        let ready = ready && !d.github_form.token.trim().is_empty();
        let give = egui::Button::new(t("Give this token"));
        if ui.add_enabled(ready, give).clicked() {
            d.give_repository_token();
        }
    }
    for one in servers {
        ui.add_space(6.0);
        let text = fill(
            t("The private repositories of {} are read."),
            &[&one.server],
        );
        ui.label(text);
        let id = format!("server {}", one.server);
        if crate::manage::sure(ui, &mut d.managing, &id, t("Forget its token")) {
            let path = format!("/v1/repositories/servers/{}", one.server);
            d.manage("DELETE", path, None);
        }
    }
    crate::registries::part(d, ui);
}

fn repositories(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Deploy a repository")).strong());
    if loading(ui, &d.repositories) {
        return;
    }
    let Load::Loaded(all) = d.repositories.clone() else {
        return;
    };
    if all.is_empty() {
        ui.label(RichText::new(t("No repository yet: choose them on GitHub.")).color(muted()));
        return;
    }
    let width = ui.available_width();
    ui.add(
        crate::ui::field(&mut d.github_form.query)
            .hint_text(t("Search the repositories"))
            .desired_width(width),
    );
    let wanted = d.github_form.query.trim().to_lowercase();
    let mut found = all
        .iter()
        .filter(|r| !r.archived && r.full_name.to_lowercase().contains(&wanted));
    let mut chosen = None;
    let mut opened = None;
    for repository in found.by_ref().take(SHOWN) {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&repository.full_name).strong());
                if repository.private {
                    ui.label(RichText::new(t("private")).small().color(muted()));
                }
            });
            ui.horizontal_wrapped(|ui| {
                for app in &repository.apps {
                    if ui.button(app).clicked() {
                        opened = Some(app.clone());
                    }
                }
                if ui.button(t("Deploy")).clicked() {
                    chosen = Some(repository.clone());
                }
            });
        });
    }
    let more = found.count();
    if more > 0 {
        ui.label(
            RichText::new(fill(
                t("{} more: search to find them."),
                &[&more.to_string()],
            ))
            .color(muted()),
        );
    }
    if let Some(repository) = chosen {
        d.new_app_from(&repository);
    }
    if let Some(app) = opened {
        d.open(Screen::App(app));
    }
}

fn new_app(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    let Some(new) = &mut d.github_form.new_app else {
        return;
    };
    ui.label(RichText::new(fill(t("Deploy {}"), &[&new.repository])).strong());
    ui.label(t("Name of the application"));
    ui.add(crate::ui::field(&mut new.name).desired_width(width));
    ui.label(t("Branch"));
    ui.add(crate::ui::field(&mut new.branch).desired_width(width));
    ui.add_space(6.0);
    let ready = !new.sending && !new.name.trim().is_empty() && !new.branch.trim().is_empty();
    let button = egui::Button::new(t("Create and deploy")).min_size(egui::vec2(width, 40.0));
    let (mut create, mut back) = (false, false);
    if ui.add_enabled(ready, button).clicked() {
        create = true;
    }
    if ui.button(t("Back")).clicked() {
        back = true;
    }
    if create {
        d.create_app();
    } else if back {
        d.github_form.new_app = None;
    }
}

#[cfg(test)]
mod tests {
    use super::app_name;

    #[test]
    fn a_repository_gives_a_name_an_application_may_have() {
        assert_eq!(app_name("max/My_Shop.js"), "my-shop-js");
        assert_eq!(app_name("max/2048"), "2048");
        assert_eq!(app_name("max/-x-"), "x");
        assert!(app_name(&format!("max/{}", "a".repeat(100))).len() <= 40);
    }
}
