//! The programs that act by themselves, the rules of access and the keys of
//! the server: under the users.

use egui::RichText;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::i18n::{fill, t, tw};
use crate::model::day_time;
use crate::ui::{accent, amber, muted, red};
use crate::{Answer, Dashboard, Key, Load, parse};

/// A key of a program, without its value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProgramKey {
    /// Its identifier.
    pub id: String,
    /// Its name.
    pub name: String,
    /// When it ends.
    pub expires_at: Option<String>,
    /// The role it does not go beyond.
    pub role: Option<String>,
}

/// Who acts as a program without a key.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Trusted {
    /// Who signs for it.
    pub issuer: String,
    /// Who it is there.
    pub subject: String,
}

/// A program that acts by itself.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Program {
    /// Its name.
    pub name: String,
    /// What it is for.
    pub description: String,
    /// Its role everywhere.
    pub role: String,
    /// Whether it is stopped.
    pub disabled: bool,
    /// When it last did something.
    pub last_used_at: Option<String>,
    /// Its keys.
    pub keys: Vec<ProgramKey>,
    /// Whom it trusts.
    pub trusts: Vec<Trusted>,
}

/// The hours of a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hours {
    /// The days; none: every day.
    pub days: Vec<String>,
    /// From.
    pub from: String,
    /// To.
    pub to: String,
    /// The time zone.
    pub zone: String,
}

/// A rule of access. What it is about goes back as it came: this page only
/// puts a rule in force, stops it or removes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// Its name.
    #[serde(skip_serializing)]
    pub name: String,
    /// What it is for.
    pub description: String,
    /// Whether it counts.
    pub enabled: bool,
    /// About those who have one of these roles.
    pub roles: Vec<String>,
    /// About these users.
    pub users: Vec<String>,
    /// About these kinds of requests.
    pub kinds: Vec<String>,
    /// About these permissions.
    pub permissions: Vec<String>,
    /// About one thing.
    pub on: Option<Value>,
    /// Refuses anyway.
    pub never: bool,
    /// From one of these networks.
    pub networks: Vec<String>,
    /// At these hours.
    pub hours: Option<Hours>,
    /// With a second factor.
    pub two_factor: bool,
    /// From a session opened less than so many minutes ago.
    pub session_minutes: Option<u32>,
}

impl Rule {
    /// Whom and what it is about.
    fn about(&self) -> String {
        let mut said: Vec<String> = self.roles.iter().map(|r| tw(r).to_owned()).collect();
        said.extend(self.users.iter().cloned());
        said.extend(self.kinds.iter().map(|kind| tw(kind).to_owned()));
        said.extend(self.permissions.iter().cloned());
        if let Some(on) = self.on.as_ref().and_then(Value::as_object) {
            let named: Vec<&str> = ["organization", "project", "app", "environment"]
                .iter()
                .filter_map(|part| on.get(*part)?.as_str())
                .collect();
            said.push(if named.is_empty() {
                t("what is not there any more").to_owned()
            } else {
                named.join("/")
            });
        }
        if said.is_empty() {
            return t("everyone, for everything").to_owned();
        }
        said.join(" · ")
    }

    /// What it asks.
    fn asks(&self) -> String {
        let mut said = Vec::new();
        if self.never {
            said.push(t("never").to_owned());
        }
        if !self.networks.is_empty() {
            said.push(fill(t("only from {}"), &[&self.networks.join(", ")]));
        }
        if let Some(hours) = &self.hours {
            let days: Vec<&str> = hours.days.iter().map(|day| tw(day)).collect();
            let text = format!(
                "{} {}–{} {}",
                days.join(", "),
                hours.from,
                hours.to,
                hours.zone
            );
            said.push(text.trim().to_owned());
        }
        if self.two_factor {
            said.push(t("with a second factor").to_owned());
        }
        if let Some(minutes) = self.session_minutes {
            said.push(fill(
                t("signed in less than {} minutes ago"),
                &[&minutes.to_string()],
            ));
        }
        said.join(" · ")
    }
}

/// A key of the server.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ServerKey {
    /// What it protects.
    pub key: String,
    /// Its fingerprint.
    pub id: String,
    /// In use, or replaced.
    pub state: String,
    /// Since when.
    pub since: Option<String>,
    /// Whether it can be replaced here.
    pub rotates: bool,
    /// Who does not have a certificate of the next authority yet.
    #[serde(default)]
    pub awaited: Vec<String>,
}

impl ServerKey {
    /// What it protects, in words.
    fn protects(&self) -> &str {
        match self.key.as_str() {
            "secrets" => t("The secrets"),
            "identities" => t("Who enters the applications"),
            "nodes" => t("The nodes and the regions"),
            "database" => t("The database of HOSTRIX"),
            "backups" => t("The backups"),
            other => other,
        }
    }
}

/// What is typed to write a rule: the most asked for; the rest is written
/// with the command line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuleForm {
    /// Its name.
    pub name: String,
    /// The role it is about; empty: everyone.
    pub role: String,
    /// The networks, between commas.
    pub networks: String,
    /// Whether a second factor is asked.
    pub two_factor: bool,
}

/// What could contain a security incident.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Measure {
    /// Its number.
    pub id: i64,
    /// What it is.
    pub measure: String,
    /// What it is proposed for.
    pub why: String,
    /// How it stands.
    pub state: String,
    /// Until when an answer counts.
    pub expires_at: String,
}

impl Measure {
    /// What it is, what it interrupts, and how to come back from it.
    fn what(&self) -> [&'static str; 3] {
        match self.measure.as_str() {
            "close_sessions" => [
                t("Sign the account out everywhere"),
                t("Whoever uses the account signs in again."),
                t("Nothing to undo."),
            ],
            "revoke_tokens" => [
                t("Revoke its tokens"),
                t("The scripts that use them stop working."),
                t("It cannot be undone: new tokens are made."),
            ],
            "lock_account" => [
                t("Lock the account"),
                t("Nobody uses the account, nor its tokens, until it is given back."),
                t("It can be given back."),
            ],
            _ => [t("Something else"), "", ""],
        }
    }
}

/// Something that threatens an account or the installation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SecurityIncident {
    /// Its number.
    pub id: i64,
    /// What was seen first.
    pub title: String,
    /// The account it is about.
    pub account: Option<String>,
    /// How sure one is that it is an attack.
    pub confidence: Option<i64>,
    /// What could contain it.
    pub measures: Vec<Measure>,
    /// When it was opened.
    pub opened_at: String,
}

/// Something unusual in the audit log.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Unusual {
    /// Its number.
    pub id: i64,
    /// What it is.
    pub kind: String,
    /// How bad.
    pub level: String,
    /// What was seen.
    pub message: String,
    /// When.
    pub at: String,
}

impl Unusual {
    fn what(&self) -> &'static str {
        match self.kind.as_str() {
            "guessing" => t("Passwords being guessed"),
            "guessed" => t("A password perhaps guessed"),
            "new_place" => t("A sign-in from a new place"),
            "odd_hour" => t("A sign-in at an unusual hour"),
            "takeover" => t("An account perhaps in other hands"),
            "many_removed" => t("Many things removed"),
            "new_action" => t("A program does something new"),
            _ => t("Something else"),
        }
    }
}

/// Who does not follow what is asked.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Finding {
    /// Who or what.
    pub subject: String,
    /// Why.
    pub why: String,
    /// Whether it is known.
    pub sure: bool,
}

/// What the installation asks of itself.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Asked {
    /// The rule.
    pub rule: String,
    /// How it stands.
    pub state: String,
    /// Who does not follow it.
    pub findings: Vec<Finding>,
}

impl Asked {
    fn what(&self) -> &'static str {
        match self.rule.as_str() {
            "second_factor" => t("A second factor"),
            "tokens" => t("Keys replaced in time"),
            "backups" => t("What runs is backed up"),
            "vulnerabilities" => t("Vulnerabilities fixed in time"),
            "audit" => t("The audit log sent outside"),
            _ => t("Another rule"),
        }
    }
}

/// What this part of the page shows.
#[derive(Debug, Default)]
pub struct Identities {
    /// The programs.
    pub programs: Load<Vec<Program>>,
    /// The rules.
    pub rules: Load<Vec<Rule>>,
    /// The keys of the server.
    pub server: Load<Vec<ServerKey>>,
    /// What the installation asks of itself.
    pub asked: Load<Vec<Asked>>,
    /// The security incidents that are not over.
    pub incidents: Load<Vec<SecurityIncident>>,
    /// What an incident was, typed to close it.
    pub cause: String,
    /// What was unusual, and nobody expected yet.
    pub unusual: Load<Vec<Unusual>>,
    /// The name and the role typed for a new program.
    pub program: (String, String),
    /// The rule typed.
    pub rule: RuleForm,
    /// A key just made: its value, shown until it is closed.
    pub made: Option<String>,
}

impl Dashboard {
    /// Asks the programs and the rules.
    pub(crate) fn ask_identities(&mut self) {
        self.identities.programs = Load::Loading;
        self.identities.rules = Load::Loading;
        self.identities.server = Load::Loading;
        self.identities.made = None;
        self.ask(Key::Programs, "GET", "/v1/service-accounts".into(), None);
        self.ask(Key::Rules, "GET", "/v1/access-rules".into(), None);
        self.ask(Key::ServerKeys, "GET", "/v1/keys".into(), None);
        self.identities.asked = Load::Loading;
        self.ask(Key::Compliance, "GET", "/v1/compliance".into(), None);
        self.identities.incidents = Load::Loading;
        let incidents = "/v1/security-incidents?open=true".into();
        self.ask(Key::SecurityIncidents, "GET", incidents, None);
        self.identities.unusual = Load::Loading;
        let unusual = "/v1/anomalies?open=true".into();
        self.ask(Key::Anomalies, "GET", unusual, None);
    }

    /// Makes the program typed.
    pub fn create_program(&mut self) {
        let (name, role) = &self.identities.program;
        let mut body = json!({ "name": name.trim() });
        if !role.is_empty() {
            body["role"] = json!(role);
        }
        self.change_identity("POST", "/v1/service-accounts".into(), Some(body));
    }

    /// Stops the program `name`, or lets it act again.
    pub fn stop_program(&mut self, name: &str, stop: bool) {
        let path = format!("/v1/service-accounts/{name}");
        self.change_identity("PATCH", path, Some(json!({ "disabled": stop })));
    }

    /// Makes a key of the program `name`, called after today.
    pub fn add_program_key(&mut self, name: &str, called: &str) {
        self.said = None;
        self.ask(
            Key::ProgramGiven,
            "POST",
            format!("/v1/service-accounts/{name}/keys"),
            Some(json!({ "name": called }).to_string()),
        );
    }

    /// Revokes the key `id` of the program `name`.
    pub fn revoke_program_key(&mut self, name: &str, id: &str) {
        let path = format!("/v1/service-accounts/{name}/keys/{id}");
        self.change_identity("DELETE", path, None);
    }

    /// Writes the rule typed.
    pub fn write_rule(&mut self) {
        let form = &self.identities.rule;
        let networks: Vec<&str> = form
            .networks
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .collect();
        let roles: Vec<&str> = Some(form.role.as_str())
            .filter(|role| !role.is_empty())
            .into_iter()
            .collect();
        let body = json!({
            "roles": roles, "networks": networks, "two_factor": form.two_factor,
        });
        let path = format!("/v1/access-rules/{}", form.name.trim());
        self.change_identity("PUT", path, Some(body));
    }

    /// Puts `rule` in force, or stops it.
    pub fn enable_rule(&mut self, rule: &Rule, enabled: bool) {
        let rule = Rule {
            enabled,
            ..rule.clone()
        };
        let path = format!("/v1/access-rules/{}", rule.name);
        self.change_identity("PUT", path, serde_json::to_value(rule).ok());
    }

    /// Removes the rule `name`.
    pub fn remove_rule(&mut self, name: &str) {
        self.change_identity("DELETE", format!("/v1/access-rules/{name}"), None);
    }

    /// Answers what could contain an incident: `approve`, `refuse`, `undo`.
    pub fn answer_measure(&mut self, incident: i64, measure: i64, decision: &str) {
        let path = format!("/v1/security-incidents/{incident}/measures/{measure}");
        let body = json!({ "decision": decision });
        self.change_identity("POST", path, Some(body));
    }

    /// The incident is over: it was what is typed.
    pub fn close_incident(&mut self, id: i64) {
        let body = json!({ "cause": self.identities.cause.trim() });
        self.identities.cause.clear();
        let path = format!("/v1/security-incidents/{id}/close");
        self.change_identity("POST", path, Some(body));
    }

    /// Says that something unusual was expected.
    pub fn expect_anomaly(&mut self, id: i64) {
        let body = json!({ "expected": true });
        self.change_identity("PUT", format!("/v1/anomalies/{id}"), Some(body));
    }

    /// Replaces the key of the server that protects `what`.
    pub fn replace_key(&mut self, what: &str) {
        let body = json!({ "key": what });
        self.change_identity("POST", "/v1/keys/rotate".into(), Some(body));
    }

    fn change_identity(&mut self, method: &'static str, path: String, body: Option<Value>) {
        self.said = None;
        let body = body.map(|body| body.to_string());
        self.ask(Key::IdentityChanged, method, path, body);
    }

    pub(crate) fn identities_data(&mut self, key: &Key, answer: &Answer) {
        match key {
            Key::Programs => self.identities.programs = parse(answer),
            Key::Rules => self.identities.rules = parse(answer),
            Key::ServerKeys => self.identities.server = parse(answer),
            Key::Compliance => self.identities.asked = parse(answer),
            Key::Anomalies => self.identities.unusual = parse(answer),
            Key::SecurityIncidents => self.identities.incidents = parse(answer),
            Key::ProgramGiven => {
                #[derive(Deserialize)]
                struct Made {
                    token: String,
                }
                match parse::<Made>(answer) {
                    Load::Loaded(made) => {
                        self.ask_identities();
                        self.identities.made = Some(made.token);
                    }
                    _ => {
                        self.refused(answer);
                    }
                }
            }
            Key::IdentityChanged => {
                if self.refused(answer) {
                    return;
                }
                self.identities.program = Default::default();
                self.identities.rule = RuleForm::default();
                self.ask_identities();
            }
            _ => {}
        }
    }
}

/// A role to choose, or none.
fn roles(ui: &mut egui::Ui, chosen: &mut String, none: &str, some: &[&'static str]) {
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(chosen, String::new(), none);
        for role in some {
            ui.radio_value(chosen, (*role).to_owned(), tw(role));
        }
    });
}

/// The programs, the rules and the keys, under the users.
pub(crate) fn section(d: &mut Dashboard, ui: &mut egui::Ui) {
    if let Load::Loaded(incidents) = &d.identities.incidents {
        let incidents = incidents.clone();
        incidents_of(d, ui, &incidents);
    }
    if let Load::Loaded(unusual) = &d.identities.unusual {
        let unusual = unusual.clone();
        unusual_of(d, ui, &unusual);
    }
    // Whoever may not see them, or a server without them: nothing to say.
    if let Load::Loaded(programs) = &d.identities.programs {
        let programs = programs.clone();
        programs_of(d, ui, &programs);
    }
    if let Load::Loaded(rules) = &d.identities.rules {
        let rules = rules.clone();
        rules_of(d, ui, &rules);
    }
    if let Load::Loaded(keys) = &d.identities.server {
        let keys = keys.clone();
        keys_of(d, ui, &keys);
    }
    if let Load::Loaded(asked) = &d.identities.asked {
        asked_of(ui, asked);
    }
}

/// The security incidents, before everything: nothing when there is none.
fn incidents_of(d: &mut Dashboard, ui: &mut egui::Ui, incidents: &[SecurityIncident]) {
    if incidents.is_empty() {
        return;
    }
    ui.add_space(12.0);
    ui.label(RichText::new(t("Security incidents")).strong().color(red()));
    let what = t("Nothing is done until someone allows it.");
    ui.label(RichText::new(what).color(muted()));
    for incident in incidents {
        ui.add_space(4.0);
        ui.group(|ui| {
            ui.label(RichText::new(&incident.title).strong());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(day_time(&incident.opened_at)).color(muted()));
                if let Some(account) = &incident.account {
                    ui.label(account);
                }
                if let Some(sure) = incident.confidence {
                    let sure = fill(t("An attack: {}% sure"), &[&sure.to_string()]);
                    ui.label(RichText::new(sure).color(amber()));
                }
            });
            for measure in &incident.measures {
                measure_of(d, ui, incident.id, measure);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(t("What it was"));
                ui.text_edit_singleline(&mut d.identities.cause);
                let said = !d.identities.cause.trim().is_empty();
                let over = egui::Button::new(t("It is over"));
                if ui.add_enabled(said, over).clicked() {
                    d.close_incident(incident.id);
                }
            });
        });
    }
}

fn measure_of(d: &mut Dashboard, ui: &mut egui::Ui, incident: i64, measure: &Measure) {
    let [what, costs, back] = measure.what();
    match measure.state.as_str() {
        "asked" => {
            ui.add_space(4.0);
            ui.label(RichText::new(what).strong());
            ui.label(&measure.why);
            ui.label(RichText::new(costs).color(amber()));
            ui.label(RichText::new(back).color(muted()));
            let until = fill(t("Until {}"), &[&day_time(&measure.expires_at)]);
            ui.label(RichText::new(until).color(muted()));
            ui.horizontal_wrapped(|ui| {
                if ui.button(t("Do it")).clicked() {
                    d.answer_measure(incident, measure.id, "approve");
                }
                if ui.button(t("Do not")).clicked() {
                    d.answer_measure(incident, measure.id, "refuse");
                }
            });
        }
        "done" => {
            ui.horizontal_wrapped(|ui| {
                ui.label(what);
                ui.label(RichText::new(t("it was done")).color(accent()));
                if measure.measure == "lock_account" && ui.button(t("Give it back")).clicked() {
                    d.answer_measure(incident, measure.id, "undo");
                }
            });
        }
        _ => {}
    }
}

/// What was unusual, first: nothing when nothing was.
fn unusual_of(d: &mut Dashboard, ui: &mut egui::Ui, unusual: &[Unusual]) {
    if unusual.is_empty() {
        return;
    }
    ui.add_space(12.0);
    ui.label(RichText::new(t("Unusual")).strong());
    let what = t("What people and programs never did before. Nothing was stopped.");
    ui.label(RichText::new(what).color(muted()));
    for one in unusual {
        ui.add_space(4.0);
        let color = match one.level.as_str() {
            "critical" => red(),
            "warning" => amber(),
            _ => muted(),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(one.what()).strong().color(color));
            ui.label(RichText::new(day_time(&one.at)).color(muted()));
            if ui.button(t("It was expected")).clicked() {
                d.expect_anomaly(one.id);
            }
        });
        ui.label(&one.message);
    }
}

/// What the installation asks of itself; nothing when it asks nothing.
fn asked_of(ui: &mut egui::Ui, asked: &[Asked]) {
    if asked.is_empty() {
        return;
    }
    ui.add_space(12.0);
    ui.label(RichText::new(t("What the installation asks of itself")).strong());
    for rule in asked {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(rule.what()).strong());
            let (how, color) = match rule.state.as_str() {
                "ok" => (t("followed"), accent()),
                "failing" => (t("not followed"), red()),
                _ => (t("not known of all"), amber()),
            };
            ui.label(RichText::new(how).color(color));
        });
        for finding in rule.findings.iter().take(20) {
            let color = if finding.sure { red() } else { muted() };
            let said = format!("{}: {}", finding.subject, finding.why);
            ui.label(RichText::new(said).color(color));
        }
    }
}

fn keys_of(d: &mut Dashboard, ui: &mut egui::Ui, keys: &[ServerKey]) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("Keys of the server")).strong());
    let what = t("By their fingerprints. Replacing one stops nothing and changes no secret.");
    ui.label(RichText::new(what).color(muted()));
    for key in keys {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(key.protects()).strong());
            ui.label(RichText::new(&key.id).monospace());
            if key.state == "retired" {
                ui.label(RichText::new(tw("retired")).color(amber()));
            }
            if key.state == "next" {
                ui.label(RichText::new(tw("next")).color(accent()));
            }
            if let Some(since) = &key.since {
                let since = fill(t("since {}"), &[&day_time(since)]);
                ui.label(RichText::new(since).color(muted()));
            }
            if key.rotates && ui.button(t("Replace")).clicked() {
                d.replace_key(&key.key);
            }
        });
        if !key.awaited.is_empty() {
            let text = fill(t("Awaited: {}"), &[&key.awaited.join(", ")]);
            ui.label(RichText::new(text).color(muted()));
        }
    }
}

fn programs_of(d: &mut Dashboard, ui: &mut egui::Ui, programs: &[Program]) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("Programs")).strong());
    let what = t("A program acts by itself, with keys of its own: a CI, a script.");
    ui.label(RichText::new(what).color(muted()));
    if let Some(made) = d.identities.made.clone() {
        ui.group(|ui| {
            ui.label(t("The key, shown only now:"));
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&made).monospace());
                if ui.button(t("Copy")).clicked() {
                    ui.ctx().copy_text(made.clone());
                }
                if ui.button(t("Close")).clicked() {
                    d.identities.made = None;
                }
            });
        });
    }
    for program in programs {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&program.name).strong());
            ui.label(RichText::new(tw(&program.role)).color(accent()));
            if program.disabled {
                ui.label(RichText::new(tw("stopped")).color(red()));
            }
            ui.label(RichText::new(&program.description).color(muted()));
        });
        let used = match &program.last_used_at {
            Some(at) => fill(t("Last used on {}"), &[&day_time(at)]),
            None => t("Never used").to_owned(),
        };
        ui.label(RichText::new(used).color(muted()));
        for key in &program.keys {
            ui.horizontal_wrapped(|ui| {
                ui.label(&key.name);
                if let Some(role) = &key.role {
                    ui.label(RichText::new(tw(role)).color(accent()));
                }
                if let Some(end) = &key.expires_at {
                    let end = fill(t("ends on {}"), &[&day_time(end)]);
                    ui.label(RichText::new(end).color(muted()));
                }
                if ui.button(t("Revoke")).clicked() {
                    d.revoke_program_key(&program.name, &key.id);
                }
            });
        }
        for trusted in &program.trusts {
            let host = trusted.issuer.trim_start_matches("https://");
            let text = fill(t("Without a key: {} of {}"), &[&trusted.subject, host]);
            ui.label(RichText::new(text).color(muted()));
        }
        ui.horizontal_wrapped(|ui| {
            if !program.disabled && ui.button(t("New key")).clicked() {
                // A name no other of its keys has.
                let mut called = (program.keys.len() + 1..).map(|n| format!("key-{n}"));
                let free = called.find(|name| program.keys.iter().all(|k| k.name != *name));
                d.add_program_key(&program.name, &free.unwrap_or_default());
            }
            let stop = if program.disabled {
                t("Let it act again")
            } else {
                t("Stop it")
            };
            if ui.button(stop).clicked() {
                d.stop_program(&program.name, !program.disabled);
            }
        });
    }
    ui.add_space(4.0);
    let width = ui.available_width();
    let form = &mut d.identities.program;
    ui.add(
        egui::TextEdit::singleline(&mut form.0)
            .hint_text(t("a new program: ci"))
            .desired_width(width),
    );
    let some = ["viewer", "developer", "operator", "security", "admin"];
    roles(ui, &mut form.1, t("no role yet"), &some);
    let ready = !form.0.trim().is_empty();
    if ui
        .add_enabled(ready, egui::Button::new(t("Create the program")))
        .clicked()
    {
        d.create_program();
    }
}

fn rules_of(d: &mut Dashboard, ui: &mut egui::Ui, rules: &[Rule]) {
    ui.add_space(12.0);
    ui.label(RichText::new(t("Rules of access")).strong());
    let what = t("What is asked beside a role: from where, at which hours, with a second factor.");
    ui.label(RichText::new(what).color(muted()));
    for rule in rules {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&rule.name).strong());
            if !rule.enabled {
                ui.label(RichText::new(tw("stopped")).color(amber()));
            }
            ui.label(RichText::new(rule.about()).color(muted()));
        });
        ui.label(rule.asks());
        ui.horizontal_wrapped(|ui| {
            let change = if rule.enabled {
                t("Stop the rule")
            } else {
                t("Put it in force")
            };
            if ui.button(change).clicked() {
                d.enable_rule(rule, !rule.enabled);
            }
            // One in force is stopped first: nothing goes in one touch.
            if !rule.enabled && ui.button(t("Remove")).clicked() {
                d.remove_rule(&rule.name);
            }
        });
    }
    ui.add_space(4.0);
    let width = ui.available_width();
    let form = &mut d.identities.rule;
    ui.add(
        egui::TextEdit::singleline(&mut form.name)
            .hint_text(t("a new rule: office"))
            .desired_width(width),
    );
    let some = ["viewer", "developer", "operator", "security", "admin"];
    roles(ui, &mut form.role, t("everyone"), &some);
    ui.add(
        egui::TextEdit::singleline(&mut form.networks)
            .hint_text(t("from these networks: 203.0.113.0/24"))
            .desired_width(width),
    );
    ui.checkbox(&mut form.two_factor, t("with a second factor"));
    let asks = form.two_factor || !form.networks.trim().is_empty();
    let ready = asks && !form.name.trim().is_empty();
    if ui
        .add_enabled(ready, egui::Button::new(t("Write the rule")))
        .clicked()
    {
        d.write_rule();
    }
}
