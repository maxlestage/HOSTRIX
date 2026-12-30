//! Who may enter an application: the `[access]` section of its
//! `hostrix.toml`, and the [`Gate`] the proxy asks at each request.
//!
//! An application that says nothing is open to everybody. One that names
//! `people` is reached by those signed in to HOSTRIX, and by programs that
//! hold a key of it: the proxy asks who comes, whatever network they come
//! from, and the application receives who it is, signed.

use std::net::IpAddr;

use hostrix_core::id::AppId;
use hostrix_core::secret::Secret;
use serde::{Deserialize, Serialize};

/// Where the pass of a visitor is given to an application protected: the
/// proxy answers it, never the application.
pub const ENTER: &str = "/.hostrix/enter";

/// Where the people of a site closed for works come in by: the proxy answers
/// it, never the application.
pub const DOOR: &str = "/.hostrix/door";

/// The header a program gives its key in: `Authorization` stays that of the
/// application.
pub const KEY_HEADER: &str = "x-hostrix-token";

/// The headers the application receives who comes in: taken away from what
/// a visitor sends.
pub const SAID_HEADERS: [&str; 3] = ["x-hostrix-user", "x-hostrix-email", "x-hostrix-identity"];

/// The cookies of the gate, never given to the application: who came in, and
/// who asked to. By HTTPS, with the prefix that keeps any other domain from
/// writing them.
pub const COOKIES: [[&str; 2]; 2] = [
    ["hostrix_door", "hostrix_ask"],
    ["__Host-hostrix_door", "__Host-hostrix_ask"],
];

/// How long one stays in without being asked again, when nothing says.
const SESSION_HOURS: u32 = 12;
const MAX_SESSION_HOURS: u32 = 30 * 24;
const MAX_PUBLIC: usize = 100;

/// Who enters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum People {
    /// Those who may see the application in HOSTRIX: by their role, or by
    /// one given on it, on its project or on its organisation.
    Members,
    /// Whoever has an account on this HOSTRIX.
    SignedIn,
}

/// `[access]`: who enters the application.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AccessPolicy {
    /// Who enters; none said: everybody.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub people: Option<People>,
    /// The paths everybody reaches: `/health`, `/webhooks/*`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub public: Vec<String>,
    /// After how many hours one is asked again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_hours: Option<u32>,
}

/// Whether `path` could be read as another one by the application: it is
/// then never taken for a public one.
fn ambiguous(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    path.contains("//")
        || path.contains('\\')
        || path.contains(';')
        || path.split('/').any(|part| part == "." || part == "..")
        || ["%2e", "%2f", "%5c", "%25", "%00"]
            .iter()
            .any(|coded| lower.contains(coded))
}

impl AccessPolicy {
    /// Whether it asks for nothing.
    pub fn is_empty(&self) -> bool {
        *self == AccessPolicy::default()
    }

    /// Who may reach `path` (without its query); `None`: everybody.
    pub fn asks(&self, path: &str) -> Option<People> {
        let people = self.people?;
        let public = path != ENTER
            && !ambiguous(path)
            && self.public.iter().any(|p| crate::edge::matches(p, path));
        (!public).then_some(people)
    }

    /// How long one stays in, in seconds.
    pub fn session_secs(&self) -> i64 {
        i64::from(self.session_hours.unwrap_or(SESSION_HOURS)) * 3600
    }

    /// What is wrong with it.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.people.is_none() && !self.is_empty() {
            out.push(
                "access: say who enters (`people = \"members\"` or `\"signed-in\"`)".to_owned(),
            );
        }
        if self.public.len() > MAX_PUBLIC {
            out.push(format!(
                "access.public: {} of them, {MAX_PUBLIC} at the most",
                self.public.len()
            ));
        }
        for path in &self.public {
            let start = path.strip_suffix('*').unwrap_or(path);
            if !start.starts_with('/') || start.contains(['*', '?', '#']) || ambiguous(start) {
                out.push(format!(
                    "access.public: `{path}` is not a path (`/health`, `/webhooks/*`)"
                ));
            }
        }
        if let Some(hours) = self.session_hours
            && !(1..=MAX_SESSION_HOURS).contains(&hours)
        {
            out.push(format!(
                "access.session_hours: {hours} is not between 1 and {MAX_SESSION_HOURS}"
            ));
        }
        out
    }
}

/// Who enters by the routes of an environment, whatever runs behind them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Doors {
    /// Closed for works: what its visitors read.
    pub closed: Option<String>,
    /// Who enters when it is open; `None`: as before.
    pub access: Option<AccessPolicy>,
}

impl Doors {
    /// Puts them on `route`; `false`: they were on it.
    pub fn put_on(&self, route: &mut crate::model::Route) -> bool {
        let access = self.access.as_ref().unwrap_or(&route.access);
        if route.closed == self.closed && route.access == *access {
            return false;
        }
        route.access = access.clone();
        route.closed.clone_from(&self.closed);
        true
    }
}

/// A request to an application protected.
#[derive(Debug, Clone)]
pub struct Visit {
    /// The application.
    pub app: AppId,
    /// Who may enter.
    pub people: People,
    /// How long one stays in, in seconds.
    pub session_secs: i64,
    /// The host asked for, with its port when it says one.
    pub host: String,
    /// Whether it came by HTTPS.
    pub https: bool,
    /// The path, with its query.
    pub path_and_query: String,
    /// Whether a browser asks for a page, and can be sent elsewhere.
    pub page: bool,
    /// The cookies sent.
    pub cookies: String,
    /// The key of a program ([`KEY_HEADER`]).
    pub key: Option<String>,
    /// The address of who asks.
    pub from: IpAddr,
    /// Whether only its people come in here, whatever password its visitors
    /// were given: closed for works, or by [`DOOR`].
    pub team: bool,
    /// What was sent from the page that asks for the password of the
    /// visitors: a form, `password` and `to`.
    pub typed: Option<Secret<String>>,
}

/// What a gate answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Come in; the application is told these headers.
    Enter(Vec<(&'static str, String)>),
    /// Go there first, with this cookie.
    Go {
        /// The address.
        to: String,
        /// The value of `Set-Cookie`.
        cookie: Option<String>,
    },
    /// The password of its visitors first, on a page.
    Ask {
        /// Whether the one just typed is not it.
        wrong: bool,
        /// Whether its people can sign in from there ([`DOOR`]).
        team: bool,
        /// Where they were going: a path of the application.
        to: String,
    },
    /// No.
    Refuse {
        /// The status: 401, 403, 503…
        status: u16,
        /// Why, for who reads it.
        why: String,
    },
}

/// Who knows who may enter an application.
#[async_trait::async_trait]
pub trait Gate: Send + Sync {
    /// Whether this one does.
    async fn enter(&self, visit: Visit) -> Verdict;
}

/// The value of the cookie `name` in `cookies`.
pub fn cookie<'a>(cookies: &'a str, name: &str) -> Option<&'a str> {
    cookies.split(';').find_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.trim())
    })
}

/// `cookies` without those of the gate.
pub fn without_ours(cookies: &str) -> String {
    cookies
        .split(';')
        .map(str::trim)
        .filter(|pair| {
            let name = pair.split_once('=').map_or(*pair, |(name, _)| name);
            !pair.is_empty() && !COOKIES.iter().flatten().any(|ours| *ours == name)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_public_only_when_it_is_read_one_way() {
        let policy = AccessPolicy {
            people: Some(People::Members),
            public: vec!["/health".into(), "/hooks/*".into(), "/*".into()],
            session_hours: None,
        };
        for open in ["/health", "/hooks/github", "/hooks/", "/anything"] {
            assert_eq!(policy.asks(open), None, "{open}");
        }
        for closed in [
            "/hooks/../admin",
            "/hooks/%2e%2E/admin",
            "/hooks/%2fadmin",
            "/hooks//admin",
            "/hooks/..;/admin",
            "/hooks/\\admin",
            "/hooks/%252e%252e/admin",
            ENTER,
        ] {
            assert_eq!(policy.asks(closed), Some(People::Members), "{closed}");
        }
        assert_eq!(AccessPolicy::default().asks("/admin"), None);
    }

    #[test]
    fn what_is_wrong_is_said() {
        let said = |policy: AccessPolicy| policy.problems().join("; ");
        assert_eq!(said(AccessPolicy::default()), "");
        let nobody = AccessPolicy {
            public: vec!["/health".into()],
            ..AccessPolicy::default()
        };
        assert!(said(nobody).contains("say who enters"));
        let wrong = AccessPolicy {
            people: Some(People::SignedIn),
            public: vec!["health".into(), "/a*b".into(), "/ok/*".into()],
            session_hours: Some(0),
        };
        let said = said(wrong);
        assert!(
            said.contains("`health`") && said.contains("`/a*b`"),
            "{said}"
        );
        assert!(!said.contains("/ok/*`"), "{said}");
        assert!(said.contains("session_hours: 0"), "{said}");
    }

    #[test]
    fn the_application_never_sees_the_cookies_of_the_gate() {
        let cookies = "a=1; hostrix_door=x.y; b=2;__Host-hostrix_ask=z; hostrix_doors=3";
        assert_eq!(without_ours(cookies), "a=1; b=2; hostrix_doors=3");
        assert_eq!(cookie(cookies, "hostrix_door"), Some("x.y"));
        assert_eq!(cookie(cookies, "door"), None);
        assert_eq!(without_ours("hostrix_door=x"), "");
    }
}
