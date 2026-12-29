//! Where the server is: the first screen of a client that is not a page of
//! this server.

use egui::RichText;

use crate::Lang;
use crate::i18n::{fill, t};
use crate::ui::{muted, red};

/// The address typed, and what came of it.
#[derive(Debug, Clone, Default)]
pub struct Connect {
    /// The address, as typed.
    pub typed: String,
    /// Whether an answer is awaited.
    pub trying: bool,
    /// Why it is not there.
    pub wrong: Option<String>,
}

/// Whether `host` is this machine, or one of the network it is on: there,
/// an address without a certificate is accepted.
fn near(host: &str) -> bool {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    match bare.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unique_local(),
        Err(_) => bare == "localhost",
    }
}

/// The address of the server typed as `typed` (`https://hostrix.example.com`):
/// in HTTPS unless it is near.
///
/// # Errors
/// What is wrong with it, in the language spoken.
pub fn address(typed: &str) -> Result<String, &'static str> {
    let typed = typed.trim();
    let (scheme, rest) = match typed.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => (String::new(), typed),
    };
    // What follows is a page of the dashboard: the address is enough.
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.to_ascii_lowercase();
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) if !port.contains(']') => (name, Some(port)),
        _ => (host.as_str(), None),
    };
    let reads = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._:[]".contains(c))
        && (!name.contains(':') || (name.starts_with('[') && name.ends_with(']')))
        && port.is_none_or(|port| port.parse::<u16>().is_ok_and(|port| port > 0));
    let scheme = match scheme.as_str() {
        "" if near(name) => "http",
        "" | "https" => "https",
        "http" => "http",
        _ => return Err(t("This is not the address of a server.")),
    };
    if !reads {
        return Err(t("This is not the address of a server."));
    }
    if scheme == "http" && !near(name) {
        return Err(t(
            "Without HTTPS, anyone on the way would read your password: type an https:// address.",
        ));
    }
    Ok(format!("{scheme}://{host}"))
}

/// Speaks the language kept, else that of the machine, `system`, in the
/// colors kept, on the whole of `ctx`.
pub fn speak(kept: &dyn Fn(&str) -> Option<String>, system: Option<&str>, ctx: &egui::Context) {
    let [lang, theme] = crate::LOOKS.map(kept);
    let lang = lang.as_deref().and_then(Lang::from_tag);
    let lang = lang.or_else(|| Lang::from_tag(system?)).unwrap_or_default();
    let light = theme.as_deref() == Some("light");
    crate::i18n::speak(lang);
    crate::ui::paint_light(light);
    ctx.set_theme(match light {
        true => egui::Theme::Light,
        false => egui::Theme::Dark,
    });
    ctx.layer_painter(egui::LayerId::background()).rect_filled(
        ctx.content_rect(),
        0.0,
        crate::ui::background(),
    );
}

impl Connect {
    /// Draws the question; the address to try, once asked.
    pub fn show(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let mut asked = None;
        ui.add_space(24.0);
        ui.heading("HOSTRIX");
        ui.add_space(8.0);
        ui.label(t("The address of your server"));
        let width = ui.available_width().min(420.0);
        let field = egui::TextEdit::singleline(&mut self.typed)
            .hint_text("https://hostrix.example.com")
            .desired_width(width);
        let typed = ui.add_enabled(!self.trying, field);
        let entered = typed.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let button = egui::Button::new(t("Connect")).min_size(egui::vec2(120.0, 44.0));
        let ready = !self.trying && !self.typed.trim().is_empty();
        ui.add_space(8.0);
        if ui.add_enabled(ready, button).clicked() || (ready && entered) {
            match address(&self.typed) {
                Ok(address) => {
                    self.trying = true;
                    self.wrong = None;
                    asked = Some(address);
                }
                Err(wrong) => self.wrong = Some(wrong.to_owned()),
            }
        }
        if self.trying {
            ui.spinner();
        }
        if let Some(wrong) = &self.wrong {
            ui.label(RichText::new(wrong).color(red()));
        }
        ui.add_space(8.0);
        let text = t("It is the one its dashboard opens at. Your password goes to it alone.");
        ui.label(RichText::new(text).color(muted()));
        asked
    }

    /// The server did not answer as HOSTRIX does: `why`.
    pub fn failed(&mut self, why: &str) {
        self.trying = false;
        self.wrong = Some(fill(t("No HOSTRIX answers there: {}"), &[why]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_in_https_unless_it_is_near() {
        for (typed, read) in [
            ("hostrix.example.com", "https://hostrix.example.com"),
            (
                " HTTPS://Hostrix.Example.com/#open=apps ",
                "https://hostrix.example.com",
            ),
            (
                "hostrix.example.com:8443/",
                "https://hostrix.example.com:8443",
            ),
            ("127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://192.168.1.20", "http://192.168.1.20"),
            ("https://10.0.0.2", "https://10.0.0.2"),
            ("[::1]:8080", "http://[::1]:8080"),
            ("localhost", "http://localhost"),
        ] {
            assert_eq!(address(typed).as_deref(), Ok(read), "{typed}");
        }
        for wrong in [
            "http://hostrix.example.com",
            "http://203.0.113.4",
            "http://localhost.example.com",
            "ftp://10.0.0.2",
            "https://",
            "",
            "a b",
            "https://me@example.com",
            "example.com:0",
            "example.com:x",
            "::1",
        ] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
    }
}
