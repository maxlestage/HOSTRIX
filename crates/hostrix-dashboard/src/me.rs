//! One's own account: the second factor, the password, and where it is
//! signed in.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, t, tw};
use crate::model::day_time;
use crate::ui::{accent, amber, loading, muted, said};
use crate::ui_pages::title;
use crate::{Answer, Dashboard, Key, Load, Screen, model, parse, problem};

/// An open session.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Session {
    /// Its identifier.
    pub id: String,
    /// Whether it is this one.
    pub current: bool,
    /// What it was opened with (`Safari on iPhone`).
    pub name: String,
    /// From where.
    pub ip: Option<String>,
    /// When it was used last.
    pub last_seen_at: String,
}

/// A second factor being turned on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Factor {
    /// What the application that gives the codes is told.
    pub secret: String,
    /// The same, that opens it.
    pub uri: String,
}

/// A token of the API.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Token {
    /// Its identifier.
    pub id: String,
    /// What it is for.
    pub name: String,
    /// How it begins.
    pub prefix: String,
    /// The most it may do; nothing: what its user may.
    pub role: Option<String>,
    /// Until when.
    pub expires_at: Option<String>,
    /// When it was used last.
    pub last_used_at: Option<String>,
}

/// The codes for the day the phone is lost.
#[derive(Deserialize)]
struct Codes {
    recovery_codes: Vec<String>,
}

/// What a token may be limited to.
const TOKEN_ROLES: [&str; 4] = ["viewer", "developer", "operator", "admin"];

/// What is typed.
#[derive(Debug, Clone, Default)]
pub struct MeForm {
    /// The password, asked before anything changes.
    pub password: String,
    /// A code of the second factor.
    pub code: String,
    /// A new password.
    pub new: String,
    /// The same, typed again.
    pub again: String,
}

/// The page.
#[derive(Debug, Clone, Default)]
pub struct Me {
    /// Where one is signed in.
    pub sessions: Load<Vec<Session>>,
    /// The tokens of the API.
    pub tokens: Load<Vec<Token>>,
    /// A new one: what it is for, the most it may do, and for how many days.
    pub token: (String, String, u32),
    /// The second factor being turned on.
    pub factor: Option<Factor>,
    /// The codes for the day the phone is lost, shown once.
    pub codes: Vec<String>,
    /// What is typed.
    pub form: MeForm,
    /// Whether an answer is awaited.
    pub sending: bool,
}

impl Me {
    pub(crate) fn waiting(&self) -> bool {
        self.sending || matches!(self.sessions, Load::Loading)
    }
}

impl Dashboard {
    pub(crate) fn ask_sessions(&mut self) {
        self.mine.sessions = Load::Loading;
        self.ask(Key::Sessions, "GET", "/v1/me/sessions".into(), None);
    }

    pub(crate) fn ask_tokens(&mut self) {
        self.ask(Key::Tokens, "GET", "/v1/tokens".into(), None);
    }

    /// Makes the token typed: it is shown once.
    pub fn make_token(&mut self) {
        let (name, role, days) = &self.mine.token;
        let body = serde_json::json!({
            "name": name.trim(), "role": role, "valid_for_days": days,
        });
        self.manage("POST", "/v1/tokens".into(), Some(body));
        self.mine.token.0.clear();
    }

    fn change_me(&mut self, key: Key, method: &'static str, path: &str, body: Option<String>) {
        if !std::mem::replace(&mut self.mine.sending, true) {
            self.said = None;
            self.ask(key, method, path.to_owned(), body);
        }
    }

    /// Asks for a second factor to turn on.
    pub fn begin_factor(&mut self) {
        self.change_me(Key::FactorBegun, "POST", "/v1/me/totp/setup", None);
    }

    /// Turns it on, with its first code and the password.
    pub fn enable_factor(&mut self) {
        let Some(factor) = &self.mine.factor else {
            return;
        };
        let body = serde_json::json!({
            "password": self.mine.form.password,
            "secret": factor.secret,
            "code": self.mine.form.code.trim(),
        });
        let path = "/v1/me/totp/enable";
        self.change_me(Key::FactorEnabled, "POST", path, Some(body.to_string()));
    }

    /// The password typed, with a code of the second factor.
    fn proved(&self) -> Option<String> {
        let form = &self.mine.form;
        let body = serde_json::json!({ "password": form.password, "code": form.code.trim() });
        Some(body.to_string())
    }

    /// Turns the second factor off: another phone takes its place.
    pub fn disable_factor(&mut self) {
        let proof = self.proved();
        self.change_me(Key::FactorOff, "POST", "/v1/me/totp/disable", proof);
    }

    /// New codes for the day the phone is lost, instead of the others.
    pub fn renew_codes(&mut self) {
        let proof = self.proved();
        self.change_me(Key::CodesMade, "POST", "/v1/me/recovery-codes", proof);
    }

    /// Changes the password; the other sessions end.
    pub fn change_password(&mut self) {
        let form = &self.mine.form;
        let mut body = serde_json::json!({ "password": form.password, "new": form.new });
        if !form.code.trim().is_empty() {
            body["code"] = form.code.trim().into();
        }
        let path = "/v1/me/password";
        self.change_me(Key::PasswordChanged, "POST", path, Some(body.to_string()));
    }

    /// Ends the session `id`; `None`: all but this one.
    pub fn end_session(&mut self, id: Option<&str>) {
        match id {
            Some(id) => {
                let path = format!("/v1/me/sessions/{}", model::encode(id));
                self.change_me(Key::SessionEnded, "DELETE", &path, None);
            }
            None => {
                let path = "/v1/me/sessions/end-others";
                self.change_me(Key::SessionEnded, "POST", path, None);
            }
        }
    }

    /// The answers of this page.
    pub(crate) fn me_data(&mut self, key: &Key, answer: &Answer) {
        if *key == Key::Sessions {
            self.mine.sessions = parse(answer);
            return;
        }
        if *key == Key::Tokens {
            self.mine.tokens = parse(answer);
            return;
        }
        self.mine.sending = false;
        if let Err(failure) = answer {
            self.said = Some((false, problem(failure)));
            return;
        }
        match key {
            Key::FactorBegun => {
                if let Load::Loaded(factor) = parse::<Factor>(answer) {
                    self.mine.factor = Some(factor);
                }
            }
            Key::FactorEnabled => {
                if let Load::Loaded(codes) = parse::<Codes>(answer) {
                    self.mine.codes = codes.recovery_codes;
                }
                self.mine.factor = None;
                self.mine.form = MeForm::default();
                if let Load::Loaded(me) = &mut self.me {
                    me.two_factor = true;
                }
                self.ask_sessions();
            }
            Key::CodesMade => {
                self.mine.form = MeForm::default();
                if let Load::Loaded(codes) = parse::<Codes>(answer) {
                    self.mine.codes = codes.recovery_codes;
                }
            }
            Key::FactorOff => {
                self.mine.form = MeForm::default();
                self.mine.codes.clear();
                if let Load::Loaded(me) = &mut self.me {
                    me.two_factor = false;
                }
                self.said = Some((true, t("The second factor is off").to_owned()));
            }
            Key::PasswordChanged => {
                self.mine.form = MeForm::default();
                self.said = Some((true, t("Your password is changed").to_owned()));
                self.ask_sessions();
            }
            _ => self.ask_sessions(),
        }
    }
}

pub(crate) fn page(d: &mut Dashboard, ui: &mut egui::Ui) {
    if title(ui, t("My account")) {
        d.open(Screen::Me);
        return;
    }
    let Load::Loaded(me) = d.me.clone() else {
        loading(ui, &d.me);
        return;
    };
    ui.label(format!("{} · {} · {}", me.name, me.email, tw(&me.role)));
    said(d, ui);
    ui.add_space(8.0);
    codes(d, ui);
    ui.label(RichText::new(t("Second factor")).strong());
    if me.two_factor {
        ui.label(RichText::new(t("On: a code is asked at each sign-in")).color(accent()));
        another_phone(d, ui);
    } else {
        factor(d, ui);
    }
    ui.add_space(8.0);
    password(d, ui, me.two_factor);
    ui.add_space(8.0);
    crate::notify::choice(d, ui);
    ui.add_space(8.0);
    sessions(d, ui);
    ui.add_space(8.0);
    tokens(d, ui);
    ui.add_space(8.0);
    crate::offline::choice(d, ui);
}

/// What programs and the command line come in with.
fn tokens(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Tokens of the API")).strong());
    let what = t("Keep it now: it is not shown again.");
    crate::manage::given(d, ui, what, str::to_owned);
    if loading(ui, &d.mine.tokens) {
        return;
    }
    let Load::Loaded(tokens) = d.mine.tokens.clone() else {
        return;
    };
    for token in &tokens {
        ui.horizontal_wrapped(|ui| {
            ui.label(&token.name);
            ui.label(RichText::new(format!("{}…", token.prefix)).monospace());
            if let Some(role) = &token.role {
                ui.label(RichText::new(tw(role)).color(accent()));
            }
            if let Some(until) = &token.expires_at {
                let until = fill(t("Until {}"), &[&day_time(until)]);
                ui.label(RichText::new(until).small().color(muted()));
            }
            let used = match &token.last_used_at {
                Some(at) => fill(t("last used {}"), &[&day_time(at)]),
                None => t("never used").to_owned(),
            };
            ui.label(RichText::new(used).small().color(muted()));
            let id = format!("token {}", token.id);
            if crate::manage::sure(ui, &mut d.managing, &id, t("Revoke")) {
                let path = format!("/v1/tokens/{}", model::encode(&token.id));
                d.manage("DELETE", path, None);
            }
        });
    }
    ui.collapsing(t("A new token"), |ui| {
        let (name, role, days) = &mut d.mine.token;
        if role.is_empty() {
            "viewer".clone_into(role);
            *days = 90;
        }
        let edit = crate::ui::field(name);
        ui.add(edit.hint_text(t("what it is for")).desired_width(200.0));
        ui.label(t("The most it may do"));
        crate::manage::roles(ui, &TOKEN_ROLES, role);
        ui.horizontal_wrapped(|ui| {
            ui.label(t("Days it works"));
            ui.add(egui::DragValue::new(days).range(1..=365));
        });
        let ready = !name.trim().is_empty() && !d.managing.sending;
        if ui
            .add_enabled(ready, egui::Button::new(t("Create")))
            .clicked()
        {
            d.make_token();
        }
    });
}

/// The codes for the day the phone is lost: shown once.
fn codes(d: &mut Dashboard, ui: &mut egui::Ui) {
    if d.mine.codes.is_empty() {
        return;
    }
    let text = d.mine.codes.join("\n");
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(t("If you lose your phone")).strong());
        let what = t("Each of these codes signs you in once. They are shown only now.");
        ui.label(RichText::new(what).color(amber()));
        ui.label(RichText::new(&text).monospace());
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Copy")).clicked() {
                ui.ctx().copy_text(text.clone());
            }
            if ui.button(t("Save as a file")).clicked() {
                d.platform.save("hostrix-recovery-codes.txt", &text);
            }
            if ui.button(t("I kept them")).clicked() {
                d.mine.codes.clear();
            }
        });
    });
    ui.add_space(8.0);
}

fn typed(ui: &mut egui::Ui, form: &str, label: &str, text: &mut String, hidden: bool) {
    ui.label(label);
    let width = ui.available_width().min(320.0);
    let edit = crate::ui::field(text)
        .id_salt(("me", form, label))
        .password(hidden);
    ui.add(edit.desired_width(width));
}

fn factor(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Some(factor) = d.mine.factor.clone() else {
        let text = t("Off: whoever learns your password is you");
        ui.label(RichText::new(text).color(amber()));
        if ui
            .add_enabled(!d.mine.sending, egui::Button::new(t("Turn it on")))
            .clicked()
        {
            d.begin_factor();
        }
        return;
    };
    ui.label(t("1. Give this key to your authenticator application:"));
    crate::networks::code(ui, &factor.uri);
    let secret = RichText::new(&factor.secret).monospace();
    ui.add(egui::Label::new(secret).wrap());
    ui.horizontal_wrapped(|ui| {
        if ui.button(t("Open the application")).clicked() {
            ui.ctx().open_url(egui::OpenUrl::same_tab(&factor.uri));
        }
        if ui.button(t("Copy")).clicked() {
            ui.ctx().copy_text(factor.secret.clone());
        }
    });
    ui.label(t("2. Type the code it shows, and your password:"));
    typed(ui, "factor", t("Code"), &mut d.mine.form.code, false);
    typed(ui, "factor", t("Password"), &mut d.mine.form.password, true);
    let form = &d.mine.form;
    let ready = !d.mine.sending && form.code.trim().len() >= 6 && !form.password.is_empty();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(ready, egui::Button::new(t("Turn it on")))
            .clicked()
        {
            d.enable_factor();
        }
        if ui.button(t("Cancel")).clicked() {
            d.mine.factor = None;
            d.mine.form = MeForm::default();
        }
    });
}

/// Another phone, or no code left.
fn another_phone(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.collapsing(t("New phone or new codes"), |ui| {
        let text = t(
            "Turn it off, then on again with the new phone. The code may be one of those kept for the day the phone is lost.",
        );
        ui.label(RichText::new(text).small().color(muted()));
        typed(ui, "phone", t("Password"), &mut d.mine.form.password, true);
        typed(ui, "phone", t("Code"), &mut d.mine.form.code, false);
        let form = &d.mine.form;
        let ready =
            !d.mine.sending && !form.password.is_empty() && form.code.trim().len() >= 6;
        ui.horizontal_wrapped(|ui| {
            let renew = egui::Button::new(t("Make new codes"));
            if ui.add_enabled(ready, renew).clicked() {
                d.renew_codes();
            }
            let off = egui::Button::new(t("Turn the second factor off"));
            if ui.add_enabled(ready, off).clicked() {
                d.disable_factor();
            }
        });
    });
}

fn password(d: &mut Dashboard, ui: &mut egui::Ui, two_factor: bool) {
    // One form at a time: the password typed is that of the one shown.
    if d.mine.factor.is_some() {
        return;
    }
    ui.collapsing(t("Change my password"), |ui| {
        typed(
            ui,
            "password",
            t("Password"),
            &mut d.mine.form.password,
            true,
        );
        if two_factor {
            typed(ui, "password", t("Code"), &mut d.mine.form.code, false);
        }
        typed(
            ui,
            "password",
            t("New password"),
            &mut d.mine.form.new,
            true,
        );
        typed(
            ui,
            "password",
            t("The password again"),
            &mut d.mine.form.again,
            true,
        );
        let form = &d.mine.form;
        let long = form.new.chars().count() >= 12;
        if !long {
            let text = t("A password of 12 characters or more");
            ui.label(RichText::new(text).color(muted()));
        } else if form.new != form.again {
            let text = t("The two passwords differ");
            ui.label(RichText::new(text).color(amber()));
        }
        let ready = long
            && form.new == form.again
            && !form.password.is_empty()
            && !d.mine.sending
            && (!two_factor || !form.code.trim().is_empty());
        if ui
            .add_enabled(ready, egui::Button::new(t("Change it")))
            .clicked()
        {
            d.change_password();
        }
    });
}

fn sessions(d: &mut Dashboard, ui: &mut egui::Ui) {
    ui.label(RichText::new(t("Where you are signed in")).strong());
    if loading(ui, &d.mine.sessions) {
        return;
    }
    let Load::Loaded(sessions) = d.mine.sessions.clone() else {
        return;
    };
    for one in &sessions {
        ui.horizontal_wrapped(|ui| {
            ui.label(&one.name);
            let from = one.ip.as_deref().unwrap_or("-");
            let last = fill(t("{}, last used {}"), &[from, &day_time(&one.last_seen_at)]);
            ui.label(RichText::new(last).small().color(muted()));
            if one.current {
                ui.label(RichText::new(t("here")).color(accent()));
            } else if ui
                .add_enabled(!d.mine.sending, egui::Button::new(t("Sign out")).small())
                .clicked()
            {
                d.end_session(Some(&one.id));
            }
        });
    }
    if sessions.len() > 1
        && ui
            .add_enabled(
                !d.mine.sending,
                egui::Button::new(t("Sign out everywhere else")),
            )
            .clicked()
    {
        d.end_session(None);
    }
}
