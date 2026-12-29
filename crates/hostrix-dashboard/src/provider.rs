//! Signing in with a provider the people have an account at already: Google,
//! GitLab, Microsoft, or their own.

use egui::RichText;
use serde::Deserialize;

use crate::i18n::{fill, n, t};
use crate::manage::sure;
use crate::ui::{accent, muted};
use crate::{Answer, Dashboard, Failure, Key, Load, parse, problem};

const PATH: &str = "/v1/server/sign-in";

/// Those known by their name: where HOSTRIX is declared there.
const KNOWN: [(&str, &str); 4] = [
    (
        "Google",
        n(
            "In the Google Cloud console, under APIs & Services, then Credentials, make an OAuth client of the type Web application.",
        ),
    ),
    (
        "GitLab",
        n(
            "In GitLab, in the settings of your account, under Applications, add one that is confidential, with the scopes openid and email.",
        ),
    ),
    (
        "Microsoft",
        n(
            "In the Microsoft Entra admin center, under App registrations, add one for the accounts of your organisation only, of the type Web. Microsoft never says that it verified an address: tick the box below.",
        ),
    ),
    (
        OTHER,
        n("Any provider of OpenID Connect: Keycloak, Authentik, Auth0… Declare HOSTRIX there."),
    ),
];
const OTHER: &str = n("Another one");

/// The one there is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Provider {
    /// What people call it.
    pub name: String,
    /// Its issuer.
    pub issuer: String,
}

/// `GET /v1/server/sign-in`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Provided {
    /// The one there is.
    pub provider: Option<Provider>,
    /// Where it sends people back.
    pub callback: Option<String>,
    /// Why it is not decided here.
    pub why_not: Option<String>,
}

/// What the page shows of it, and what is typed.
#[derive(Debug, Clone, Default)]
pub struct SignIn {
    /// The one there is.
    pub seen: Load<Provided>,
    /// The one being typed, by its name; empty: none yet.
    pub kind: String,
    /// What people call it, for another one.
    pub name: String,
    /// Its issuer, for another one; the tenant, at Microsoft.
    pub place: String,
    /// The identifier of HOSTRIX there.
    pub client_id: String,
    /// Its secret there.
    pub secret: String,
    /// Whether an address it does not say it verified counts.
    pub trust: bool,
    /// Whether it is being tried.
    pub sending: bool,
}

impl SignIn {
    /// What is sent of it, once there is enough.
    pub fn body(&self) -> Option<serde_json::Value> {
        let full = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let (name, issuer) = match self.kind.as_str() {
            "Google" => (
                "Google".to_owned(),
                "https://accounts.google.com".to_owned(),
            ),
            "GitLab" => ("GitLab".to_owned(), "https://gitlab.com".to_owned()),
            "Microsoft" => {
                let tenant = full(&self.place)?;
                let issuer = format!("https://login.microsoftonline.com/{tenant}/v2.0");
                ("Microsoft".to_owned(), issuer)
            }
            "" => return None,
            _ => (full(&self.name)?, full(&self.place)?),
        };
        // The others say whether they verified it.
        let asks = !matches!(self.kind.as_str(), "Google" | "GitLab");
        Some(serde_json::json!({
            "name": name,
            "issuer": issuer,
            "client_id": full(&self.client_id)?,
            "client_secret": full(&self.secret),
            "trust_unverified_email": asks && self.trust,
        }))
    }
}

impl Dashboard {
    pub(crate) fn ask_provider(&mut self) {
        self.ask(Key::Provider, "GET", PATH.into(), None);
    }

    /// Signs people in with the provider typed, once it answered.
    pub fn choose_provider(&mut self) {
        let form = &mut self.provider;
        let Some(body) = form.body().filter(|_| !form.sending) else {
            return;
        };
        form.sending = true;
        self.said = None;
        self.ask(
            Key::ProviderChosen,
            "PUT",
            PATH.into(),
            Some(body.to_string()),
        );
    }

    /// Signs nobody in with it any more.
    pub fn forget_provider(&mut self) {
        self.said = None;
        self.managing.armed = None;
        self.ask(Key::ProviderChosen, "DELETE", PATH.into(), None);
    }

    pub(crate) fn provider_data(&mut self, key: &Key, answer: &Answer) {
        if *key == Key::Provider {
            self.provider.seen = match answer {
                // For the owners.
                Err(Failure {
                    status: 403 | 503, ..
                }) => Load::NotAsked,
                _ => parse(answer),
            };
            return;
        }
        self.provider.sending = false;
        match answer {
            Err(failure) => self.said = Some((false, problem(failure))),
            Ok(_) => {
                self.provider = SignIn::default();
                self.said = Some((true, t("Done.").to_owned()));
                self.ask_provider();
            }
        }
    }
}

/// The part of the page of the users that chooses it, for the owners.
pub(crate) fn part(d: &mut Dashboard, ui: &mut egui::Ui) {
    let Load::Loaded(now) = d.provider.seen.clone() else {
        return;
    };
    ui.add_space(12.0);
    ui.label(RichText::new(t("Signing in without a password")).strong());
    if let Some(one) = &now.provider {
        ui.label(RichText::new(fill(t("With {}"), &[&one.name])).color(accent()));
        ui.label(RichText::new(&one.issuer).small().color(muted()));
    }
    if let Some(why) = &now.why_not {
        ui.label(RichText::new(why).color(muted()));
        return;
    }
    let text = t(
        "Those who have an account here sign in with the one they have there, at the same e-mail address. Nobody gets an account by it, and the passwords go on working.",
    );
    ui.label(RichText::new(text).small().color(muted()));
    if now.provider.is_some() && sure(ui, &mut d.managing, "provider", t("Remove")) {
        d.forget_provider();
    }
    ui.horizontal_wrapped(|ui| {
        for (kind, _) in KNOWN {
            let on = d.provider.kind == kind;
            if ui.selectable_label(on, t(kind)).clicked() {
                kind.clone_into(&mut d.provider.kind);
            }
        }
    });
    let Some((kind, how)) = KNOWN.iter().find(|(kind, _)| *kind == d.provider.kind) else {
        return;
    };
    ui.label(RichText::new(t(how)).small().color(muted()));
    if let Some(back) = &now.callback {
        ui.label(t("The address it sends people back to, to give there:"));
        ui.add(egui::Label::new(RichText::new(back).monospace()).wrap());
        if ui.button(t("Copy")).clicked() {
            ui.ctx().copy_text(back.clone());
        }
    }
    let form = &mut d.provider;
    match *kind {
        "Microsoft" => line(
            ui,
            t("The identifier of your organisation there (tenant)"),
            "",
            &mut form.place,
            false,
        ),
        OTHER => {
            line(ui, t("Its name"), "SSO", &mut form.name, false);
            let hint = "https://sso.example.com/realms/acme";
            line(ui, t("Its address (issuer)"), hint, &mut form.place, false);
        }
        _ => {}
    }
    let id = t("The identifier it gives (client ID)");
    line(ui, id, "", &mut form.client_id, false);
    let secret = t("The secret it gives (client secret)");
    line(ui, secret, "", &mut form.secret, true);
    if matches!(*kind, "Microsoft" | OTHER) {
        ui.checkbox(&mut form.trust, t("It knows only my people"));
        let why = t(
            "It does not always say that it verified an address. Ticked, any address it gives counts: only for one where nobody makes an account by themselves.",
        );
        ui.label(RichText::new(why).small().color(muted()));
    }
    let ready = form.body().is_some() && !form.sending;
    let keep =
        egui::Button::new(t("Try it and keep it")).min_size(egui::vec2(ui.available_width(), 40.0));
    if ui.add_enabled(ready, keep).clicked() {
        d.choose_provider();
    }
}

fn line(ui: &mut egui::Ui, label: &str, hint: &str, value: &mut String, hidden: bool) {
    ui.label(label);
    let edit = crate::ui::field(value)
        .id_salt(("provider", label))
        .hint_text(hint)
        .password(hidden)
        .desired_width(ui.available_width());
    ui.add(edit);
}
