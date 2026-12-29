//! Who is told what happens: the channels of the notifications, added and
//! removed without a terminal, each tried first.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{n, t};
use crate::manage::sure;
use crate::model::encode;
use crate::ui::muted;
use crate::{Answer, Dashboard, Key, problem};

const PATH: &str = "/v1/alerts/channels";

/// The kinds that are added from here, with the name each is known by.
pub const KINDS: [(&str, &str); 6] = [
    ("ntfy", "ntfy"),
    ("slack", "Slack"),
    ("discord", "Discord"),
    ("telegram", "Telegram"),
    ("email", n("E-mail")),
    ("webhook", "Webhook"),
];

/// A channel added from here.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Added {
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: String,
    /// Where it leads.
    pub to: String,
}

/// A channel, as it is typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Form {
    /// What it is; empty: not chosen yet.
    pub kind: String,
    /// Its name; that of its kind without one.
    pub name: String,
    /// Its address.
    pub url: String,
    /// Its token, or its key.
    pub secret: String,
    /// The addresses of e-mails, between commas, or the id of the chat.
    pub to: String,
    /// The server of e-mails.
    pub host: String,
    /// Its port.
    pub port: String,
    /// The account.
    pub account: String,
    /// Its password.
    pub password: String,
    /// Whether it is being tried.
    pub sending: bool,
}

impl Form {
    /// What is sent of it, once there is enough.
    pub fn body(&self) -> Option<serde_json::Value> {
        let full = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let to: Vec<String> = self.to.split(',').filter_map(full).collect();
        let mut body = serde_json::json!({ "kind": self.kind });
        match self.kind.as_str() {
            "telegram" => {
                body["secret"] = full(&self.secret)?.into();
                body["to"] = serde_json::json!([full(&self.to)?]);
            }
            "email" => {
                if to.is_empty() {
                    return None;
                }
                body["to"] = to.into();
                // Without one: that of the configuration.
                if let Some(host) = full(&self.host) {
                    let account = full(&self.account)?;
                    body["smtp"] = serde_json::json!({
                        "host": host,
                        "port": full(&self.port).map_or(Some(587), |port| port.parse::<u16>().ok())?,
                        "username": account,
                        "password": full(&self.password)?,
                        "from": account,
                    });
                }
            }
            "" => return None,
            _ => {
                body["url"] = full(&self.url)?.into();
                if let Some(secret) = full(&self.secret) {
                    body["secret"] = secret.into();
                }
            }
        }
        Some(body)
    }
}

impl Dashboard {
    /// Adds the channel typed, once a test reached it.
    pub fn add_channel(&mut self) {
        let form = &mut self.channel;
        let Some(body) = form.body().filter(|_| !form.sending) else {
            return;
        };
        form.sending = true;
        let name = match form.name.trim() {
            "" => form.kind.clone(),
            name => name.to_owned(),
        };
        self.said = None;
        let path = format!("{PATH}/{}", encode(&name));
        self.ask(Key::ChannelAdded, "PUT", path, Some(body.to_string()));
    }

    /// Removes the channel `name`.
    pub fn remove_channel(&mut self, name: &str) {
        self.said = None;
        self.managing.armed = None;
        let path = format!("{PATH}/{}", encode(name));
        self.ask(Key::ChannelRemoved, "DELETE", path, None);
    }

    pub(crate) fn channel_data(&mut self, key: &Key, answer: &Answer) {
        self.channel.sending = false;
        let said = match answer {
            Err(failure) => (false, problem(failure)),
            Ok(_) => {
                if *key == Key::ChannelAdded {
                    self.channel = Form::default();
                }
                let done = match key {
                    Key::ChannelAdded => t("It is told from now on: the test reached it."),
                    _ => t("Removed."),
                };
                self.ask(Key::Alerts, "GET", "/v1/alerts".into(), None);
                (true, done.to_owned())
            }
        };
        self.said = Some(said);
    }
}

/// Those added from here, and adding one.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui, added: &[Added]) {
    for one in added {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&one.name).strong());
            let kind = KINDS.iter().find(|(kind, _)| *kind == one.kind);
            ui.label(kind.map_or(one.kind.as_str(), |(_, name)| t(name)));
            ui.label(RichText::new(&one.to).color(muted()));
            let id = format!("channel-{}", one.name);
            if sure(ui, &mut d.managing, &id, t("Remove")) {
                d.remove_channel(&one.name);
            }
        });
    }
    ui.add_space(8.0);
    ui.label(RichText::new(t("Tell someone else")).strong());
    ui.horizontal_wrapped(|ui| {
        for (kind, name) in KINDS {
            let on = d.channel.kind == kind;
            if ui.selectable_label(on, t(name)).clicked() {
                kind.clone_into(&mut d.channel.kind);
            }
        }
    });
    fields(&mut d.channel, ui);
    if d.channel.kind.is_empty() {
        return;
    }
    let ready = d.channel.body().is_some() && !d.channel.sending;
    let button = egui::Button::new(t("Send a test and keep it"))
        .min_size(egui::vec2(ui.available_width(), 40.0));
    if ui.add_enabled(ready, button).clicked() {
        d.add_channel();
    }
}

fn line(ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String, hidden: bool) {
    ui.label(label);
    let edit = crate::ui::field(value)
        .id_salt(("channel", label))
        .hint_text(hint)
        .password(hidden)
        .desired_width(ui.available_width());
    ui.add(edit);
}

fn fields(form: &mut Form, ui: &mut egui::Ui) {
    let kind = form.kind.clone();
    let about = match kind.as_str() {
        "ntfy" => t(
            "Install the ntfy application on the phone and follow a topic there: no account needed. Whoever knows its name reads it: choose one hard to guess.",
        ),
        "slack" => t("The address of an incoming webhook, made in the settings of Slack."),
        "discord" => {
            t("The address of a webhook, made in the settings of the channel, under Integrations.")
        }
        "telegram" => {
            t("Make a bot with @BotFather, write to it once, then give its token and your id.")
        }
        "email" => t("The server your provider of e-mails gives to send them, and its account."),
        "webhook" => t("JSON is sent there; signed, when there is a key."),
        _ => return,
    };
    ui.label(RichText::new(about).small().color(muted()));
    match kind.as_str() {
        "telegram" => {
            line(ui, t("The token of the bot"), "", &mut form.secret, true);
            line(
                ui,
                t("Your id, or that of the chat"),
                "",
                &mut form.to,
                false,
            );
        }
        "email" => {
            let to = "you@example.com";
            line(ui, t("To (between commas)"), to, &mut form.to, false);
            let host = "smtp.example.com";
            line(
                ui,
                t("The server that sends them"),
                host,
                &mut form.host,
                false,
            );
            line(ui, t("Its port"), "587", &mut form.port, false);
            line(ui, t("The account"), to, &mut form.account, false);
            line(ui, t("Password"), "", &mut form.password, true);
        }
        _ => {
            let hint = match kind.as_str() {
                "ntfy" => "https://ntfy.sh/…",
                "slack" => "https://hooks.slack.com/services/…",
                "discord" => "https://discord.com/api/webhooks/…",
                _ => "https://example.com/hook",
            };
            line(ui, t("Address"), hint, &mut form.url, false);
            if kind == "ntfy" {
                let token = t("Its token, if it asks for one");
                line(ui, token, "", &mut form.secret, true);
            } else if kind == "webhook" {
                let key = t("The key that signs it, if you want one");
                line(ui, key, "", &mut form.secret, true);
            }
        }
    }
    line(ui, t("Its name here"), &kind, &mut form.name, false);
}
