//! Who comes with a link: to make the first account of the server, or to
//! join an organisation they were invited to.

use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::model::day_time;
use crate::ui::{loading, muted, red};
use crate::{Answer, Dashboard, Load, Message, Screen, parse, problem};

/// What a link is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    /// The first account of the server.
    FirstAccount,
    /// An organisation.
    Invitation,
}

/// What the page was opened with, after the `#` of its address: the server
/// and the proxy never see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// What it is for.
    pub what: For,
    /// What proves who holds it.
    pub token: String,
}

impl Link {
    /// The link of `#setup=…` or `#invitation=…`.
    pub fn read(fragment: &str) -> Option<Self> {
        let (name, token) = fragment.trim_start_matches('#').split_once('=')?;
        let what = match name {
            "setup" => For::FirstAccount,
            "invitation" => For::Invitation,
            _ => return None,
        };
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        let fine = !token.is_empty() && token.len() <= 200 && token.chars().all(plain);
        fine.then(|| Link {
            what,
            token: token.to_owned(),
        })
    }
}

/// What the link is worth, as the server says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Look {
    /// Until when it works.
    pub expires_at: String,
    /// The organisation one is invited to.
    #[serde(default)]
    pub title: String,
    /// The address invited.
    #[serde(default)]
    pub email: String,
    /// With which role.
    #[serde(default)]
    pub role: String,
    /// Whether that address has an account already.
    #[serde(default)]
    pub has_account: bool,
}

/// The page of a link.
#[derive(Debug, Clone)]
pub struct Welcome {
    /// The link.
    pub link: Link,
    /// What it is worth.
    pub look: Load<Look>,
    /// The address, for the first account.
    pub email: String,
    /// The name.
    pub name: String,
    /// The password.
    pub password: String,
    /// The same, typed again.
    pub again: String,
    /// Whether one signs in first.
    pub later: bool,
    /// Whether an answer is awaited.
    pub sending: bool,
    /// What was wrong.
    pub error: Option<String>,
}

/// The fewest characters of a password, as the server asks.
const FEWEST: usize = 12;

impl Welcome {
    pub(crate) fn waiting(&self) -> bool {
        self.sending || matches!(self.look, Load::Loading)
    }

    /// Whether it is shown: not while one signs in to join.
    pub(crate) fn shown(&self, signed_in: bool) -> bool {
        signed_in || !self.later
    }

    /// What keeps the form from being sent, if anything.
    pub(crate) fn missing(&self) -> Option<&'static str> {
        let first = self.link.what == For::FirstAccount;
        if first && !self.email.contains('@') {
            return Some(t("Your e-mail address"));
        }
        if self.name.trim().is_empty() {
            return Some(t("Your name"));
        }
        if self.password.chars().count() < FEWEST {
            return Some(t("A password of 12 characters or more"));
        }
        (self.password != self.again).then(|| t("The two passwords differ"))
    }
}

impl Dashboard {
    /// Opened with a link: what is it worth?
    pub(crate) fn welcome_with(&mut self, link: Link) {
        let path = match link.what {
            For::FirstAccount => "/v1/setup/look",
            For::Invitation => "/v1/invitations/look",
        };
        let body = serde_json::json!({ "token": link.token }).to_string();
        self.welcome = Some(Welcome {
            link,
            look: Load::Loading,
            email: String::new(),
            name: String::new(),
            password: String::new(),
            again: String::new(),
            later: false,
            sending: false,
            error: None,
        });
        self.send("POST", path.into(), Some(body), Message::Welcomed);
    }

    pub(crate) fn welcomed(&mut self, answer: &Answer) {
        if let Some(welcome) = &mut self.welcome {
            welcome.look = parse(answer);
        }
    }

    /// Makes the account typed.
    pub fn make_account(&mut self) {
        let Some(welcome) = &mut self.welcome else {
            return;
        };
        let joins = welcome.link.what == For::Invitation && self.token.is_some();
        if welcome.sending || (!joins && welcome.missing().is_some()) {
            return;
        }
        let mut body = serde_json::json!({ "token": welcome.link.token });
        if !joins {
            body["name"] = welcome.name.trim().into();
            body["password"] = welcome.password.clone().into();
        }
        welcome.sending = true;
        welcome.error = None;
        let path = match welcome.link.what {
            For::FirstAccount => {
                body["email"] = welcome.email.trim().into();
                "/v1/setup"
            }
            For::Invitation => "/v1/invitations/accept",
        };
        self.send(
            "POST",
            path.into(),
            Some(body.to_string()),
            Message::AccountMade,
        );
    }

    pub(crate) fn account_made(&mut self, answer: Answer) {
        let Some(welcome) = &mut self.welcome else {
            return;
        };
        welcome.sending = false;
        if let Err(failure) = &answer {
            welcome.error = Some(problem(failure));
            return;
        }
        let Some(welcome) = self.welcome.take() else {
            return;
        };
        match welcome.link.what {
            // The session came with it; what it lacks is a second factor.
            For::FirstAccount => {
                self.landing = Some(Screen::Me);
                self.signed_in_with(answer);
            }
            For::Invitation if self.token.is_some() => {
                self.open(Screen::Overview);
            }
            For::Invitation => {
                if let Load::Loaded(look) = welcome.look {
                    self.form.email = look.email;
                    self.form.password = welcome.password;
                    self.sign_in();
                }
            }
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    let width = ui.available_width();
    let signed_in = d.signed_in();
    let Some(welcome) = &mut d.welcome else {
        return;
    };
    let first = welcome.link.what == For::FirstAccount;
    let title = if first {
        t("The first account of this server")
    } else {
        t("You are invited")
    };
    ui.label(egui::RichText::new(title).size(18.0).strong());
    let (mut leave, mut make) = (false, false);
    if loading(ui, &welcome.look) {
        // It is worth nothing: signing in is what is left.
        let known = !matches!(welcome.look, Load::Loading);
        let text = if signed_in { t("Go on") } else { t("Sign in") };
        leave = known && ui.button(text).clicked();
    } else if let Load::Loaded(look) = welcome.look.clone() {
        if first {
            let text = t("It will own everything here: keep its password well.");
            ui.label(egui::RichText::new(text).color(muted()));
        } else {
            let text = fill(
                t("{}, as {}, for {}"),
                &[&look.title, tw(&look.role), &look.email],
            );
            ui.label(text);
        }
        let until = fill(t("Until {}"), &[&day_time(&look.expires_at)]);
        ui.label(egui::RichText::new(until).color(muted()));
        if signed_in {
            if let Some(error) = &welcome.error {
                ui.colored_label(red(), error);
            }
            if first {
                ui.label(t("You are signed in: there is an account already."));
            } else {
                let join = egui::Button::new(t("Join")).min_size(egui::vec2(96.0, 40.0));
                make = ui.add_enabled(!welcome.sending, join).clicked();
            }
            leave = ui.button(t("Not now")).clicked();
        } else if look.has_account {
            ui.label(t("This address has an account: sign in, then join."));
            if ui.button(t("Sign in")).clicked() {
                welcome.later = true;
                d.form.email = look.email;
            }
        } else {
            make = form(ui, width, first, welcome);
        }
    }
    if make {
        d.make_account();
    }
    if leave {
        d.welcome = None;
    }
}

/// Whether the account is to be made.
fn form(ui: &mut egui::Ui, width: f32, first: bool, welcome: &mut Welcome) -> bool {
    ui.add_space(6.0);
    let line = |ui: &mut egui::Ui, label: &str, text: &mut String, hidden: bool| {
        ui.label(label);
        let edit = crate::ui::field(text)
            .id_salt(("welcome", label))
            .password(hidden);
        ui.add(edit.desired_width(width));
    };
    if first {
        line(ui, t("E-mail"), &mut welcome.email, false);
    }
    line(ui, t("Name"), &mut welcome.name, false);
    line(ui, t("Password"), &mut welcome.password, true);
    line(ui, t("The password again"), &mut welcome.again, true);
    let missing = welcome.missing();
    if let Some(missing) = missing {
        ui.label(egui::RichText::new(missing).color(muted()));
    }
    if let Some(error) = &welcome.error {
        ui.colored_label(red(), error);
    }
    ui.add_space(6.0);
    let button = egui::Button::new(t("Make the account")).min_size(egui::vec2(width, 36.0));
    let ready = missing.is_none() && !welcome.sending;
    ui.add_enabled(ready, button).clicked()
}
