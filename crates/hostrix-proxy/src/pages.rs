//! What a visitor reads when the proxy answers in the place of an
//! application: a page, in their language. Programs keep the plain text.

use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};

use hostrix_contracts::access::ENTER;

use crate::{Body, ByProxy, full};

/// The languages these pages speak: the first is for everybody else.
const LANGS: [&str; 3] = ["en", "fr", "es"];

/// What the proxy says, and how a visitor reads it.
const SENTENCES: [(&str, [&str; 3]); 11] = [
    (
        "the applications are starting: try again in a moment",
        [
            "This site is starting: one moment.",
            "Ce site démarre : un instant.",
            "Este sitio se está iniciando: un momento.",
        ],
    ),
    (
        "the application has no instance running",
        [
            "This site is stopped for now.",
            "Ce site est arrêté pour le moment.",
            "Este sitio está detenido por ahora.",
        ],
    ),
    (
        "the application cannot be reached",
        [
            "This site does not answer. Try again in a moment.",
            "Ce site ne répond pas. Réessayez dans un instant.",
            "Este sitio no responde. Inténtelo de nuevo en un momento.",
        ],
    ),
    (
        "the application did not answer in time",
        [
            "This site took too long to answer. Try again in a moment.",
            "Ce site a mis trop de temps à répondre. Réessayez dans un instant.",
            "Este sitio ha tardado demasiado en responder. Inténtelo de nuevo en un momento.",
        ],
    ),
    (
        "too many requests",
        [
            "Too many requests at once. Wait a moment, then try again.",
            "Trop de demandes à la fois. Attendez un instant, puis réessayez.",
            "Demasiadas peticiones a la vez. Espere un momento e inténtelo de nuevo.",
        ],
    ),
    (
        "your network is refused by this application",
        [
            "This site does not accept visits from your network.",
            "Ce site n'accepte pas les visites depuis votre réseau.",
            "Este sitio no acepta visitas desde su red.",
        ],
    ),
    (
        "the request body is too large",
        [
            "What you sent is too large for this site.",
            "Ce que vous avez envoyé est trop volumineux pour ce site.",
            "Lo que ha enviado es demasiado grande para este sitio.",
        ],
    ),
    (
        CLOSED,
        [
            "This site is closed for works. It will be back soon.",
            "Ce site est fermé pour travaux. Il revient bientôt.",
            "Este sitio está cerrado por obras. Volverá pronto.",
        ],
    ),
    (
        RESERVED,
        [
            "This site is reserved to those who have its password.",
            "Ce site est réservé à ceux qui ont son mot de passe.",
            "Este sitio está reservado a quienes tienen su contraseña.",
        ],
    ),
    (
        WRONG,
        [
            "This is not the password of this site.",
            "Ce n'est pas le mot de passe de ce site.",
            "Esa no es la contraseña de este sitio.",
        ],
    ),
    (
        "too many passwords tried: wait a few minutes",
        [
            "Too many wrong passwords. Wait a few minutes, then try again.",
            "Trop de mots de passe faux. Attendez quelques minutes, puis réessayez.",
            "Demasiadas contraseñas incorrectas. Espere unos minutos e inténtelo de nuevo.",
        ],
    ),
];

/// What is said of a site closed by its people, who said nothing else.
pub(crate) const CLOSED: &str = "closed for works: try again later";

/// What is said of a site that asks its visitors for a password.
pub(crate) const RESERVED: &str = "this site asks its visitors for a password";
/// What is said of a wrong one.
pub(crate) const WRONG: &str = "this is not the password of this site";

/// The start of what is said when nothing answers for a name.
pub(crate) const NOWHERE: &str = "no application at ";

const NOWHERE_SAID: [&str; 3] = [
    "There is no site at {}.",
    "Il n'y a pas de site à l'adresse {}.",
    "No hay ningún sitio en {}.",
];
const AGAIN: [&str; 3] = ["Try again", "Réessayer", "Intentar de nuevo"];
const TEAM: [&str; 3] = [
    "Its team signs in here",
    "Son équipe entre ici",
    "Su equipo entra aquí",
];

const PASSWORD: [&str; 3] = ["Password", "Mot de passe", "Contraseña"];
const COME_IN: [&str; 3] = ["Come in", "Entrer", "Entrar"];

/// Waits this short are waited for by the page itself.
const SOON_SECS: u64 = 30;

/// A browser that asks for a page.
pub(crate) struct Reader {
    /// Its place in [`LANGS`].
    lang: usize,
}

impl Reader {
    /// The one who sent a request, when a page is what they expect.
    pub(crate) fn of(method: &Method, headers: &HeaderMap) -> Option<Self> {
        let text = |name| {
            headers
                .get(name)
                .and_then(|v: &HeaderValue| v.to_str().ok())
        };
        let page = matches!(*method, Method::GET | Method::HEAD | Method::POST)
            && text(header::ACCEPT).is_some_and(|accept| accept.contains("text/html"));
        page.then(|| Reader {
            lang: spoken(text(header::ACCEPT_LANGUAGE).unwrap_or_default()),
        })
    }

    /// `response`, made a page when the proxy said it itself.
    pub(crate) fn page(&self, mut response: Response<Body>) -> Response<Body> {
        let status = response.status();
        if !(status.is_client_error() || status.is_server_error()) {
            return response;
        }
        let Some(said) = response.extensions().get::<ByProxy>().cloned() else {
            return response;
        };
        let wait = response
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
        *response.body_mut() = full(self.html(status, &said, wait));
        let headers = response.headers_mut();
        headers.remove(header::CONTENT_LENGTH);
        for (name, value) in [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::VARY, "Accept, Accept-Language"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'",
            ),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        response
    }

    fn html(&self, status: StatusCode, said: &ByProxy, wait: Option<u64>) -> String {
        let lang = self.lang;
        let sentence = escaped(&self.sentence(&said.text));
        // Asked again by itself when it is a matter of seconds.
        let soon = wait
            .filter(|secs| status == StatusCode::SERVICE_UNAVAILABLE && *secs <= SOON_SECS)
            .map(|secs| format!("<meta http-equiv=\"refresh\" content=\"{secs}\">"))
            .unwrap_or_default();
        let link = |to: &str, text: &str| format!("<p><a href=\"{to}\">{text}</a></p>");
        let next = match (&said.door, status.as_u16()) {
            (Some(door), _) => link(door, TEAM[lang]),
            (None, 429 | 502..=504) => link("", AGAIN[lang]),
            _ => String::new(),
        };
        let form = said.asks.as_deref().map(|to| {
            format!(
                "<form method=\"post\" action=\"{ENTER}\">\
                 <input type=\"hidden\" name=\"to\" value=\"{}\">\
                 <label for=\"p\">{}</label>\
                 <input id=\"p\" name=\"password\" type=\"password\" required autofocus \
                 autocomplete=\"current-password\" autocapitalize=\"none\">\
                 <button>{}</button></form>",
                escaped(to),
                PASSWORD[lang],
                COME_IN[lang]
            )
        });
        // What went wrong, for who asks for help: nothing did when it asks.
        let code = match form {
            Some(_) => String::new(),
            None => format!("<small>{}</small>", status.as_u16()),
        };
        let form = form.unwrap_or_default();
        format!(
            "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
             <meta name=\"color-scheme\" content=\"light dark\">{soon}\
             <title>{sentence}</title><style>\
             body{{margin:0;min-height:100vh;display:grid;place-content:center;\
             font:1.1rem/1.5 system-ui,sans-serif;text-align:center}}\
             main{{padding:1.5rem;max-width:32rem;overflow-wrap:anywhere}}\
             h1{{font-size:1.4rem;font-weight:600;white-space:pre-line}}\
             a{{color:inherit;display:inline-block;padding:.75rem}}\
             form{{display:grid;gap:.75rem;max-width:18rem;margin:1.5rem auto}}\
             label{{text-align:left}}\
             input,button{{font:inherit;padding:.75rem;border-radius:.5rem;\
             border:1px solid GrayText;box-sizing:border-box;width:100%}}\
             small{{opacity:.6}}</style></head>\
             <body><main><h1>{sentence}</h1>{form}{next}{code}</main></body></html>\n",
            LANGS[lang]
        )
    }

    /// `text` as a visitor reads it.
    fn sentence(&self, text: &str) -> String {
        if let Some(name) = text.strip_prefix(NOWHERE) {
            return NOWHERE_SAID[self.lang].replace("{}", name);
        }
        SENTENCES
            .iter()
            .find(|(ours, _)| *ours == text)
            .map_or(text, |(_, said)| said[self.lang])
            .to_owned()
    }
}

/// The language of [`LANGS`] that an `Accept-Language` prefers.
fn spoken(accept: &str) -> usize {
    let mut best = (0, 0.0_f32);
    for item in accept.split(',').take(20) {
        let mut parts = item.split(';');
        let tag = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        let weight = parts
            .find_map(|part| part.trim().strip_prefix("q=")?.parse::<f32>().ok())
            .unwrap_or(1.0);
        let primary = tag.split('-').next().unwrap_or_default();
        if let Some(lang) = LANGS.iter().position(|lang| *lang == primary)
            && weight > best.1
        {
            best = (lang, weight);
        }
    }
    best.0
}

/// `text`, that no page can take for its own.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_language_preferred_is_spoken() {
        for (accept, lang) in [
            ("", "en"),
            ("fr-FR,fr;q=0.9,en;q=0.8", "fr"),
            ("de, es-MX;q=0.7, en;q=0.3", "es"),
            ("en;q=0.2, fr;q=0.4", "fr"),
            ("fr;q=0", "en"),
            ("de", "en"),
            ("*", "en"),
        ] {
            assert_eq!(LANGS[spoken(accept)], lang, "{accept}");
        }
    }

    #[test]
    fn what_a_name_or_a_message_holds_stays_text() {
        let reader = Reader { lang: 1 };
        let said = ByProxy {
            text: format!("{NOWHERE}<script>alert('x')</script>"),
            door: None,
            asks: None,
        };
        let page = reader.html(StatusCode::NOT_FOUND, &said, None);
        assert!(!page.contains("<script"), "{page}");
        assert!(page.contains("&lt;script&gt;alert(&#39;x&#39;)"));
        assert!(page.contains("lang=\"fr\"") && page.contains("Il n&#39;y a pas de site"));
    }

    #[test]
    fn a_short_wait_is_waited_for_by_the_page() {
        let reader = Reader { lang: 0 };
        let said = ByProxy {
            text: SENTENCES[0].0.to_owned(),
            door: None,
            asks: None,
        };
        let page = |status, wait| reader.html(status, &said, wait);
        let unavailable = StatusCode::SERVICE_UNAVAILABLE;
        assert!(page(unavailable, Some(5)).contains("content=\"5\""));
        assert!(!page(unavailable, Some(300)).contains("http-equiv"));
        assert!(!page(unavailable, None).contains("http-equiv"));
        assert!(!page(StatusCode::TOO_MANY_REQUESTS, Some(5)).contains("http-equiv"));
    }
}
