//! The pages beyond the overview: logs, monitoring, domains and their
//! certificates, secrets, the server, the users.

use serde::Deserialize;

use crate::i18n::{fill, t};
use crate::model::{self, SecretInfo, encode};
use crate::{Answer, AppTab, Dashboard, Key, Load, Message, Screen, parse, problem};

/// What the server says of a secret revoked.
#[derive(Deserialize)]
struct Revoked {
    /// The environments that still hold it.
    held_by: Vec<String>,
}

impl Dashboard {
    /// Asks `path`, the answer kept for `key`.
    pub(crate) fn ask(&self, key: Key, method: &'static str, path: String, body: Option<String>) {
        self.send(method, path, body, move |answer| Message::Data(key, answer));
    }

    /// Sends the files chosen here to `path`.
    pub(crate) fn ask_with_files(&self, key: Key, path: String) {
        let wrap = move |answer| Message::Data(key, answer);
        self.send_with("POST", path, None, true, wrap);
    }

    pub(crate) fn shown_app(&self) -> Option<String> {
        match &self.screen {
            Screen::App(name) => Some(name.clone()),
            _ => None,
        }
    }

    /// Shows the tab `tab` of the application shown.
    pub fn open_tab(&mut self, tab: AppTab) {
        let Some(name) = self.shown_app() else { return };
        self.app_tab = tab;
        self.said = None;
        if tab != AppTab::Logs {
            self.following = false;
        }
        match tab {
            AppTab::Overview => {}
            AppTab::Backups => self.ask_backups(&name),
            AppTab::Executions => self.ask_executions(&name),
            AppTab::Security => self.ask_vulnerabilities(&name),
            AppTab::Settings => {
                self.settings.decided = false;
                self.settings.typed = None;
                self.ask_settings(&name);
            }
            AppTab::Logs => {
                self.search_logs();
                self.ask_sending(Some(&name));
            }
            AppTab::Requests => self.ask_requests(),
            AppTab::Metrics => {
                self.app_metrics = Load::Loading;
                self.ask(
                    Key::AppMetrics(name.clone()),
                    "GET",
                    format!("/v1/apps/{name}/metrics?window=1h"),
                    None,
                );
                self.app_traffic = Load::Loading;
                self.ask(
                    Key::AppTraffic(name.clone()),
                    "GET",
                    format!("/v1/apps/{name}/traffic?window=1h"),
                    None,
                );
                self.app_usage = Load::Loading;
                self.ask(
                    Key::AppUsage(name.clone()),
                    "GET",
                    format!("/v1/apps/{name}/usage?days=7&by=day"),
                    None,
                );
                self.ask_edge(&name);
            }
            AppTab::Domains => {
                self.domains = Load::Loading;
                self.ask(
                    Key::Domains(name.clone()),
                    "GET",
                    format!("/v1/apps/{name}/domains"),
                    None,
                );
            }
            AppTab::Variables => self.ask_variables(&name),
            AppTab::Secrets => {
                self.secrets = Load::Loading;
                let key = Key::Secrets(name.clone(), self.secrets_of_project);
                self.ask(key, "GET", self.secrets_path(&name), None);
            }
        }
    }

    /// Searches the logs of the application shown (the last 200 lines,
    /// with the text asked).
    pub fn search_logs(&mut self) {
        let Some(name) = self.shown_app() else { return };
        self.logs = Load::Loading;
        let mut path = format!("/v1/apps/{name}/logs?limit=200");
        if !self.log_query.trim().is_empty() {
            path.push_str(&format!("&q={}", encode(self.log_query.trim())));
        }
        self.ask(Key::Logs(name), "GET", path, None);
    }

    /// Follows the new lines of the log, or stops.
    pub fn set_following(&mut self, follow: bool) {
        self.following = follow;
        if follow {
            self.log_query.clear();
            self.search_logs();
        }
    }

    fn follow_from(&mut self, name: &str) {
        if !self.following || self.following_pending {
            return;
        }
        let after = match &self.logs {
            Load::Loaded(lines) => lines.last().map_or(0, |l| l.seq),
            _ => return,
        };
        self.following_pending = true;
        self.ask(
            Key::Follow(name.to_owned()),
            "GET",
            format!("/v1/apps/{name}/logs/follow?after={after}&wait=25"),
            None,
        );
    }

    /// Adds the domain typed.
    pub fn add_domain(&mut self) {
        let Some(name) = self.shown_app() else { return };
        let hostname = self.new_domain.trim().to_owned();
        if hostname.is_empty() {
            return;
        }
        let mut body = serde_json::json!({ "hostname": hostname });
        if self.domain_env != "production" {
            body["environment"] = self.domain_env.as_str().into();
        }
        let body = body.to_string();
        self.ask(
            Key::DomainChanged(name.clone()),
            "POST",
            format!("/v1/apps/{name}/domains"),
            Some(body),
        );
    }

    /// Adds `www`, that sends its visitors to `domain`.
    pub fn add_www(&mut self, www: &str, domain: &model::Domain) {
        let Some(name) = self.shown_app() else { return };
        let mut body = serde_json::json!({ "hostname": www, "forward_to": domain.hostname });
        if self.domain_env != "production" {
            body["environment"] = self.domain_env.as_str().into();
        }
        let path = format!("/v1/apps/{name}/domains");
        self.ask(
            Key::DomainChanged(name),
            "POST",
            path,
            Some(body.to_string()),
        );
    }

    /// Has `hostname` send its visitors to `to`; `None`: it shows the site.
    pub fn forward_domain(&mut self, hostname: &str, to: Option<&str>) {
        let Some(name) = self.shown_app() else { return };
        let path = format!("/v1/apps/{name}/domains/{hostname}/forward");
        let body = to.map(|to| serde_json::json!({ "to": to }).to_string());
        let method = if to.is_some() { "PUT" } else { "DELETE" };
        self.ask(Key::DomainChanged(name), method, path, body);
    }

    /// Checks the DNS of `hostname` again.
    pub fn verify_domain(&mut self, hostname: &str) {
        let Some(name) = self.shown_app() else { return };
        self.ask(
            Key::DomainChanged(name.clone()),
            "POST",
            format!("/v1/apps/{name}/domains/{hostname}/verify"),
            None,
        );
    }

    /// Removes `hostname`.
    pub fn remove_domain(&mut self, hostname: &str) {
        let Some(name) = self.shown_app() else { return };
        self.ask(
            Key::DomainChanged(name.clone()),
            "DELETE",
            format!("/v1/apps/{name}/domains/{hostname}"),
            None,
        );
    }

    /// Where the secrets shown are: those of `app`, or of its project.
    fn secrets_path(&self, app: &str) -> String {
        match self.project_path() {
            Some(project) if self.secrets_of_project => format!("{project}/secrets"),
            _ => format!("/v1/apps/{app}/secrets"),
        }
    }

    /// Shows the secrets of the whole project, or of the application alone.
    pub fn show_secrets_of(&mut self, project: bool) {
        self.secrets_of_project = project;
        self.secret_form = (String::new(), String::new());
        self.said = None;
        self.open_tab(AppTab::Secrets);
    }

    /// Gives `secret` at `stage` (`build`, `run`), or no more.
    pub fn give_secret(&mut self, secret: &SecretInfo, stage: &str, given: bool) {
        let Some(name) = self.shown_app() else { return };
        let mut at = secret.at.clone();
        at.retain(|one| one != stage);
        if given {
            at.push(stage.to_owned());
        }
        self.ask(
            Key::SecretChanged(name.clone()),
            "PUT",
            format!("{}/{}", self.secrets_path(&name), secret.name),
            Some(serde_json::json!({ "at": at }).to_string()),
        );
    }

    /// Sets the secret typed; its value leaves the form at once.
    pub fn set_secret(&mut self) {
        let Some(name) = self.shown_app() else { return };
        let secret = self.secret_form.0.trim().to_owned();
        if secret.is_empty() || self.secret_form.1.is_empty() {
            return;
        }
        let value = std::mem::take(&mut self.secret_form.1);
        let body = serde_json::json!({ "value": value }).to_string();
        self.ask(
            Key::SecretChanged(name.clone()),
            "PUT",
            format!("{}/{secret}", self.secrets_path(&name)),
            Some(body),
        );
    }

    /// Forgets the secret `secret`.
    pub fn delete_secret(&mut self, secret: &str) {
        let Some(name) = self.shown_app() else { return };
        self.ask(
            Key::SecretChanged(name.clone()),
            "DELETE",
            format!("{}/{secret}", self.secrets_path(&name)),
            None,
        );
    }

    /// Gives `secret` the value it had before the one it has.
    pub fn bring_secret_back(&mut self, secret: &str) {
        let Some(name) = self.shown_app() else { return };
        let path = format!("{}/{secret}/restore", self.secrets_path(&name));
        let key = Key::SecretChanged(name);
        self.ask(key, "POST", path, Some("{}".into()));
    }

    /// Erases for good the values of `secret` that were replaced, or the one
    /// given now.
    pub fn revoke_secret(&mut self, secret: &str, replaced: bool) {
        let Some(name) = self.shown_app() else { return };
        self.ask(
            Key::SecretChanged(name.clone()),
            "POST",
            format!("{}/{secret}/revoke", self.secrets_path(&name)),
            Some(serde_json::json!({ (if replaced { "older" } else { "all" }): true }).to_string()),
        );
    }

    /// Creates the user of the form; the password leaves it at once.
    pub fn create_user(&mut self) {
        let form = &mut self.user_form;
        let body = serde_json::json!({
            "email": form.email.trim(),
            "name": form.name.trim(),
            "role": form.role,
            "password": std::mem::take(&mut form.password),
        })
        .to_string();
        self.ask(Key::UserCreated, "POST", "/v1/users".into(), Some(body));
    }

    fn failed(&mut self, answer: &Answer) -> bool {
        if let Err(failure) = answer {
            self.said = Some((false, problem(failure)));
            return true;
        }
        false
    }

    pub(crate) fn data(&mut self, key: Key, answer: Answer) {
        let here = |name: &str, d: &Dashboard| d.screen == Screen::App(name.to_owned());
        match key {
            Key::Logs(name) if here(&name, self) => {
                self.logs = parse(&answer);
                self.follow_from(&name);
            }
            Key::Follow(name) => {
                self.following_pending = false;
                if !here(&name, self) || self.app_tab != AppTab::Logs {
                    return;
                }
                match parse::<Vec<model::LogLine>>(&answer) {
                    Load::Loaded(new) => {
                        if let Load::Loaded(lines) = &mut self.logs {
                            lines.extend(new);
                            let extra = lines.len().saturating_sub(1000);
                            lines.drain(..extra);
                        }
                        self.follow_from(&name);
                    }
                    _ => self.following = false,
                }
            }
            Key::AppMetrics(name) if here(&name, self) => self.app_metrics = parse(&answer),
            Key::AppTraffic(name) if here(&name, self) => self.app_traffic = parse(&answer),
            Key::AppUsage(name) if here(&name, self) => self.app_usage = parse(&answer),
            Key::HostMetrics => self.host_metrics = parse(&answer),
            Key::Domains(name) if here(&name, self) => self.domains = parse(&answer),
            Key::DomainChanged(name) => {
                if self.failed(&answer) {
                    return;
                }
                self.said = match parse::<model::DomainChecked>(&answer) {
                    Load::Loaded(checked) => match checked.verification {
                        Some(v) if !v.verified => Some((true, v.hint.unwrap_or_default())),
                        Some(_) => Some((
                            true,
                            crate::i18n::fill(
                                crate::i18n::t("{} points here."),
                                &[&checked.domain.hostname],
                            ),
                        )),
                        None => None,
                    },
                    _ => None,
                };
                self.new_domain.clear();
                if here(&name, self) {
                    // What the action said stays after the list is asked again.
                    let said = self.said.take();
                    self.open_tab(AppTab::Domains);
                    self.said = said;
                }
            }
            Key::Variables(name, env) if here(&name, self) && env == self.variables_env => {
                self.variables = parse(&answer);
            }
            Key::VariablesChanged(name, env) => {
                let here = here(&name, self) && env == self.variables_env;
                self.variables_changed(here, &answer);
            }
            Key::Secrets(name, of_project) if here(&name, self) => {
                if of_project == self.secrets_of_project {
                    self.secrets = parse(&answer);
                }
            }
            Key::SecretChanged(name) => {
                if self.failed(&answer) {
                    return;
                }
                self.secret_form.0.clear();
                if !here(&name, self) {
                    return;
                }
                self.open_tab(AppTab::Secrets);
                // Revoked: what runs keeps what it was given.
                if let Load::Loaded(revoked) = parse::<Revoked>(&answer) {
                    let held = revoked.held_by.join(", ");
                    self.said = Some(if held.is_empty() {
                        (true, t("Done.").to_owned())
                    } else {
                        let text = t("Revoked, but what runs still has it: start {} again.");
                        (false, fill(text, &[&held]))
                    });
                }
            }
            Key::Users => self.users = parse(&answer),
            Key::UserCreated => {
                if self.failed(&answer) {
                    return;
                }
                self.user_form = crate::UserForm {
                    role: "developer".into(),
                    ..crate::UserForm::default()
                };
                self.said = Some((true, crate::i18n::t("The user was created.").into()));
                self.users = Load::Loading;
                self.ask(Key::Users, "GET", "/v1/users".into(), None);
            }
            other => self.more_data(other, answer),
        }
    }
}
