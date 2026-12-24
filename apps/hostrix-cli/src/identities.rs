//! `hostrix tokens`, `hostrix service-accounts`, `hostrix access-rules` and
//! `hostrix exchange`: who a program is, and what it may do; `hostrix keys`:
//! the keys of the server.

use std::io::Read as _;
use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Subcommand};
use hostrix_sdk::Client;
use hostrix_sdk::models::{
    AccessAsked, AccessRule, CreatedToken, Hours, ServiceAccount, Thing, Token, TokenLimits,
};

use crate::{Done, Failure, Out, REFUSED_WHO, UNREACHED, day_time, or_dash, table};

/// How GitHub Actions signs its tokens.
const GITHUB: &str = "https://token.actions.githubusercontent.com";

/// One thing.
#[derive(Debug, Args)]
pub struct On {
    /// On this application only.
    #[arg(long, value_name = "APP", conflicts_with_all = ["org", "project"])]
    app: Option<String>,
    /// On this environment of it only.
    #[arg(long, value_name = "ENV", requires = "app")]
    env: Option<String>,
    /// On this organisation only.
    #[arg(long, value_name = "ORG")]
    org: Option<String>,
    /// On this project of it only.
    #[arg(long, value_name = "PROJECT", requires = "org")]
    project: Option<String>,
}

impl On {
    fn thing(self) -> Option<Thing> {
        (self.app.is_some() || self.org.is_some()).then_some(Thing {
            organization: self.org,
            project: self.project,
            app: self.app,
            environment: self.env,
            gone: false,
        })
    }
}

/// What a token is limited to, and until when it holds.
#[derive(Debug, Args)]
pub struct Limited {
    /// It ends after so many days.
    #[arg(long, value_name = "DAYS")]
    days: Option<u32>,
    /// It does no more than this role: developer, viewer…
    #[arg(long)]
    role: Option<String>,
    #[command(flatten)]
    on: On,
}

impl Limited {
    fn limits(self) -> TokenLimits {
        TokenLimits {
            role: self.role,
            on: self.on.thing(),
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Tokens {
    /// Makes one, shown only once.
    Create {
        /// What it is for.
        name: String,
        #[command(flatten)]
        limited: Limited,
    },
    /// Revokes one.
    Revoke {
        /// Its identifier: `tok_…`.
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum Accounts {
    /// One of them: its keys, and the programs it trusts.
    Show {
        /// Its name.
        name: String,
    },
    /// Makes one.
    Create {
        /// Its name: `ci`.
        name: String,
        /// What it is for.
        #[arg(long, default_value = "")]
        description: String,
        /// What it may do everywhere. Without one, nothing until a role is
        /// given to its address on an application, a project…
        #[arg(long)]
        role: Option<String>,
    },
    /// Changes one: what it is for, its role; stops its keys, or not.
    Set {
        /// Its name.
        name: String,
        /// What it is for.
        #[arg(long)]
        description: Option<String>,
        /// What it may do everywhere.
        #[arg(long)]
        role: Option<String>,
        /// `true`: its keys do nothing until it is `false` again.
        #[arg(long, value_name = "true|false")]
        disabled: Option<bool>,
    },
    /// Deletes one, with its keys and its roles.
    Delete {
        /// Its name.
        name: String,
        /// Its name again.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// Makes a key, shown only once: 90 days unless you say.
    AddKey {
        /// The account.
        name: String,
        /// What the key is for.
        key: String,
        #[command(flatten)]
        limited: Limited,
    },
    /// Revokes a key.
    RevokeKey {
        /// The account.
        name: String,
        /// Its identifier: `tok_…`.
        id: String,
    },
    /// Lets a program act as the account without a key: see `hostrix
    /// exchange`.
    Trust {
        /// The account.
        name: String,
        /// A repository on GitHub, whose Actions act as it: `acme/shop`.
        #[arg(long, value_name = "OWNER/NAME", required_unless_present = "issuer")]
        github: Option<String>,
        /// This branch of it only.
        #[arg(
            long,
            value_name = "BRANCH",
            requires = "github",
            default_value = "main"
        )]
        branch: String,
        /// Whoever else signs: an address that speaks OpenID Connect.
        #[arg(long, conflicts_with_all = ["github", "branch"], requires = "subject")]
        issuer: Option<String>,
        /// Who it is there; `*` stands for anything.
        #[arg(long, conflicts_with = "github")]
        subject: Option<String>,
        /// For whom its proof is made: `hostrix` unless you say.
        #[arg(long)]
        audience: Option<String>,
    },
    /// No longer trusts a program.
    Distrust {
        /// The account.
        name: String,
        /// The number shown by `show`.
        id: i64,
    },
}

#[derive(Debug, Subcommand)]
pub enum Rules {
    /// Writes one, in place of the one of this name. Without a word on whom
    /// or what it is about, it is about everyone and everything.
    Set(Box<Rule>),
    /// Stops one, or puts it in force again.
    Enable {
        /// Its name.
        name: String,
        /// Stops it.
        #[arg(long)]
        off: bool,
    },
    /// Removes one.
    Delete {
        /// Its name.
        name: String,
    },
}

#[derive(Debug, Args)]
pub struct Rule {
    /// Its name: `office-only`.
    name: String,
    /// What it is for.
    #[arg(long, default_value = "")]
    description: String,
    /// Reads the whole rule from a file, in JSON (`-`: the input).
    #[arg(long, value_name = "FILE", conflicts_with_all = [
        "description", "of", "users", "kinds", "to_do", "app", "env", "org", "project",
        "never", "networks", "from", "to", "days", "zone", "two_factor", "session_minutes",
    ])]
    file: Option<PathBuf>,
    /// About those who have this role.
    #[arg(long, value_name = "ROLE")]
    of: Vec<String>,
    /// About this user.
    #[arg(long = "user", value_name = "EMAIL")]
    users: Vec<String>,
    /// About requests of a `session`, a `token`, a `service`.
    #[arg(long = "kind", value_name = "KIND")]
    kinds: Vec<String>,
    /// About this permission: `delete_apps`.
    #[arg(long, value_name = "PERMISSION")]
    to_do: Vec<String>,
    #[command(flatten)]
    on: On,
    /// Refuses, whatever the request brings.
    #[arg(long)]
    never: bool,
    /// Asks to come from this network: `203.0.113.0/24`.
    #[arg(long = "network", value_name = "NETWORK")]
    networks: Vec<String>,
    /// Asks to come from this hour on: `08:00`.
    #[arg(long, value_name = "HH:MM", requires = "to")]
    from: Option<String>,
    /// And until this one.
    #[arg(long, value_name = "HH:MM", requires = "from")]
    to: Option<String>,
    /// On these days only: `mon,tue,wed,thu,fri`.
    #[arg(long, value_delimiter = ',', requires = "from")]
    days: Vec<String>,
    /// The time zone of the hours: `Europe/Paris`.
    #[arg(long, requires = "from")]
    zone: Option<String>,
    /// Asks for two-factor authentication.
    #[arg(long)]
    two_factor: bool,
    /// Asks to have signed in less than so many minutes ago.
    #[arg(long, value_name = "MINUTES")]
    session_minutes: Option<u32>,
}

impl Rule {
    fn asked(self) -> Result<AccessAsked, Failure> {
        if let Some(file) = self.file {
            let mut text = String::new();
            let read = if file.as_os_str() == "-" {
                std::io::stdin().read_to_string(&mut text).map(drop)
            } else {
                std::fs::read_to_string(&file).map(|read| text = read)
            };
            return read
                .map_err(|e| e.to_string())
                .and_then(|()| serde_json::from_str(&text).map_err(|e| e.to_string()))
                .map_err(|e| Failure::usage(format!("{}: {e}", file.display())));
        }
        let hours = self.from.zip(self.to).map(|(from, to)| Hours {
            days: self.days,
            from,
            to,
            zone: self.zone.unwrap_or_default(),
        });
        Ok(AccessAsked {
            description: self.description,
            enabled: true,
            roles: self.of,
            users: self.users,
            kinds: self.kinds,
            permissions: self.to_do,
            on: self.on.thing(),
            never: self.never,
            networks: self.networks,
            hours,
            two_factor: self.two_factor,
            session_minutes: self.session_minutes,
        })
    }
}

fn on(thing: &Thing) -> String {
    if thing.gone {
        return "what is not there any more".into();
    }
    [
        &thing.organization,
        &thing.project,
        &thing.app,
        &thing.environment,
    ]
    .into_iter()
    .flatten()
    .map(String::as_str)
    .collect::<Vec<_>>()
    .join("/")
}

fn limits(limits: &TokenLimits) -> String {
    let said: Vec<String> = [
        limits.role.clone(),
        limits.on.as_ref().map(|thing| format!("on {}", on(thing))),
    ]
    .into_iter()
    .flatten()
    .collect();
    or_dash((!said.is_empty()).then(|| said.join(" ")).as_deref())
}

fn keys(keys: &[Token]) -> String {
    let when = |at: Option<_>| or_dash(at.map(day_time).as_deref());
    let rows: Vec<Vec<String>> = keys
        .iter()
        .map(|token| {
            vec![
                token.id.clone(),
                token.name.clone(),
                limits(&token.limits),
                when(token.expires_at),
                when(token.last_used_at),
            ]
        })
        .collect();
    table(
        &["ID", "NAME", "LIMITED TO", "ENDS (UTC)", "LAST USED"],
        &rows,
    )
}

/// The value alone on the output, for a script; the rest is for a person.
fn made(out: &Out, made: &CreatedToken) -> Done {
    if let Some(end) = made.about.expires_at {
        eprintln!("hostrix: shown only now; it ends on {}", day_time(end));
    } else {
        eprintln!("hostrix: shown only now; it does not end by itself");
    }
    out.show(made, |made| format!("{}\n", made.token))
}

/// Your tokens.
pub async fn tokens(hostrix: &Client, out: &Out, action: Option<Tokens>) -> Done {
    match action {
        None => out.show(&hostrix.tokens().await?, |tokens| {
            if tokens.is_empty() {
                return "No token.\n".into();
            }
            keys(tokens)
        }),
        Some(Tokens::Create { name, limited }) => {
            let days = limited.days;
            let limits = limited.limits();
            let answer = hostrix.create_limited_token(&name, days, &limits).await?;
            made(out, &answer)
        }
        Some(Tokens::Revoke { id }) => {
            hostrix.revoke_token(&id).await?;
            out.show(&serde_json::json!({ "revoked": id }), |_| {
                format!("{id} is revoked\n")
            })
        }
    }
}

fn account(account: &ServiceAccount) -> String {
    let mut text = format!(
        "{} ({}){}\n",
        account.name,
        account.role,
        if account.disabled { ", stopped" } else { "" }
    );
    if !account.description.is_empty() {
        text.push_str(&format!("  {}\n", account.description));
    }
    text.push_str(&format!("  roles are given to {}\n", account.email));
    if !account.keys.is_empty() {
        text.push_str(&keys(&account.keys));
    }
    if !account.trusts.is_empty() {
        let rows: Vec<Vec<String>> = account
            .trusts
            .iter()
            .map(|trust| {
                vec![
                    trust.id.to_string(),
                    trust.subject.clone(),
                    trust.issuer.clone(),
                    trust.audience.clone(),
                ]
            })
            .collect();
        text.push_str(&table(&["", "PROGRAM", "SAID BY", "FOR"], &rows));
    }
    text
}

/// The programs that act by themselves.
pub async fn accounts(hostrix: &Client, out: &Out, action: Option<Accounts>) -> Done {
    match action {
        None => out.show(&hostrix.service_accounts().await?, |accounts| {
            if accounts.is_empty() {
                return "No service account.\n".into();
            }
            let rows: Vec<Vec<String>> = accounts
                .iter()
                .map(|account| {
                    vec![
                        account.name.clone(),
                        account.role.clone(),
                        if account.disabled { "stopped" } else { "ok" }.to_owned(),
                        account.keys.len().to_string(),
                        account.trusts.len().to_string(),
                        or_dash(account.last_used_at.map(day_time).as_deref()),
                    ]
                })
                .collect();
            let headers = ["NAME", "ROLE", "STATE", "KEYS", "TRUSTS", "LAST USED"];
            table(&headers, &rows)
        }),
        Some(Accounts::Show { name }) => out.show(&hostrix.service_account(&name).await?, account),
        Some(Accounts::Create {
            name,
            description,
            role,
        }) => {
            let made = hostrix.create_service_account(&name, &description, role.as_deref());
            out.show(&made.await?, account)
        }
        Some(Accounts::Set {
            name,
            description,
            role,
            disabled,
        }) => {
            if description.is_none() && role.is_none() && disabled.is_none() {
                return Err(Failure::usage(
                    "nothing to change: --description, --role or --disabled",
                ));
            }
            let (description, role) = (description.as_deref(), role.as_deref());
            let changed = hostrix.change_service_account(&name, description, role, disabled);
            out.show(&changed.await?, account)
        }
        Some(Accounts::Delete { name, confirm }) => {
            if name != confirm {
                return Err(Failure::usage(format!("give --confirm {name}")));
            }
            hostrix.delete_service_account(&name).await?;
            out.show(&serde_json::json!({ "deleted": name }), |_| {
                format!("{name} is deleted\n")
            })
        }
        Some(Accounts::AddKey { name, key, limited }) => {
            let days = limited.days;
            let limits = limited.limits();
            let answer = hostrix.create_service_key(&name, &key, days, &limits);
            made(out, &answer.await?)
        }
        Some(Accounts::RevokeKey { name, id }) => {
            hostrix.revoke_service_key(&name, &id).await?;
            out.show(&serde_json::json!({ "revoked": id }), |_| {
                format!("{id} is revoked\n")
            })
        }
        Some(Accounts::Trust {
            name,
            github,
            branch,
            issuer,
            subject,
            audience,
        }) => {
            let (issuer, subject) = match github {
                Some(repository) => (
                    GITHUB.to_owned(),
                    format!("repo:{repository}:ref:refs/heads/{branch}"),
                ),
                None => (issuer.unwrap_or_default(), subject.unwrap_or_default()),
            };
            let trust = hostrix.trust(&name, &issuer, &subject, audience.as_deref());
            out.show(&trust.await?, |trust| {
                format!("{name} trusts {} of {}\n", trust.subject, trust.issuer)
            })
        }
        Some(Accounts::Distrust { name, id }) => {
            hostrix.distrust(&name, id).await?;
            out.show(&serde_json::json!({ "distrusted": id }), |_| {
                format!("{name} no longer trusts it\n")
            })
        }
    }
}

/// Whom and what a rule is about, then what it asks.
fn said(rule: &AccessRule) -> [String; 2] {
    let asked = &rule.asked;
    let mut about: Vec<String> = [&asked.roles, &asked.users, &asked.kinds, &asked.permissions]
        .into_iter()
        .filter(|list| !list.is_empty())
        .map(|list| list.join("|"))
        .collect();
    about.extend(asked.on.as_ref().map(|thing| format!("on {}", on(thing))));
    if about.is_empty() {
        about.push("everyone".into());
    }
    let mut asks = Vec::new();
    if asked.never {
        asks.push("never".to_owned());
    }
    if !asked.networks.is_empty() {
        asks.push(format!("from {}", asked.networks.join("|")));
    }
    if let Some(hours) = &asked.hours {
        let days = hours.days.join("|");
        let text = format!("{days} {}-{} {}", hours.from, hours.to, hours.zone);
        asks.push(text.trim().to_owned());
    }
    if asked.two_factor {
        asks.push("two-factor".to_owned());
    }
    if let Some(minutes) = asked.session_minutes {
        asks.push(format!("signed in {minutes} min ago at most"));
    }
    [about.join(", "), asks.join(", ")]
}

#[derive(Debug, Subcommand)]
pub enum Keys {
    /// Replaces one: nothing stops, no secret changes.
    Rotate {
        /// `secrets` (the master key), `identities` (what signs who enters
        /// the protected applications: they sign in again), or `nodes` (the
        /// authority of the nodes and of the regions).
        #[arg(value_parser = ["secrets", "identities", "nodes"])]
        key: String,
        /// Ends the replacement of `nodes` without those still awaited: they
        /// are to be revoked and registered again.
        #[arg(long)]
        leave: bool,
    },
    /// Forgets now the master keys replaced, when one leaked: the secrets of
    /// a backup made with one of them open no more.
    Forget {
        /// Says it is understood.
        #[arg(long)]
        yes: bool,
    },
}

/// Who holds the replacement of the authority back.
fn awaited(names: &[String]) -> String {
    format!(
        "Until they have their next certificate, both are trusted: {}. `hostrix keys rotate nodes \
         --leave` ends it without them.\n",
        names.join(", ")
    )
}

/// The keys of the server.
pub async fn server_keys(hostrix: &Client, out: &Out, action: Option<Keys>) -> Done {
    match action {
        None => out.show(&hostrix.keys().await?, |keys| {
            let rows: Vec<Vec<String>> = keys
                .iter()
                .map(|key| {
                    vec![
                        key.key.clone(),
                        key.id.clone(),
                        key.state.clone(),
                        or_dash(key.since.map(day_time).as_deref()),
                        or_dash(key.wraps.map(|n| n.to_string()).as_deref()),
                    ]
                })
                .collect();
            let mut said = table(&["KEY", "ID", "", "SINCE", "PROTECTS"], &rows);
            for key in keys.iter().filter(|key| !key.awaited.is_empty()) {
                said.push_str(&awaited(&key.awaited));
            }
            said
        }),
        Some(Keys::Rotate { key, leave: true }) if key != "nodes" => {
            Err(Failure::usage("--leave is for `nodes`"))
        }
        Some(Keys::Rotate { leave: true, .. }) => {
            out.show(&hostrix.leave_awaited_nodes().await?, |done| {
                let left = match done.awaited.join(", ") {
                    none if none.is_empty() => "nobody is left".to_owned(),
                    left => format!("revoke and register again: {left}"),
                };
                format!("nodes: {} is the only one now; {left}\n", done.id)
            })
        }
        Some(Keys::Rotate { key, .. }) => out.show(&hostrix.rotate_key(&key).await?, |done| {
            let mut said = format!(
                "{}: {} takes the place of {}\n",
                done.key, done.id, done.before
            );
            if done.key == "secrets" {
                said.push_str(&format!(
                    "{} keys are wrapped again. If you keep a copy of secrets/master.key, make it \
                     again.\n",
                    done.wrapped
                ));
            }
            if !done.awaited.is_empty() {
                said.push_str(&awaited(&done.awaited));
            }
            said
        }),
        Some(Keys::Forget { yes: false }) => Err(Failure::usage(
            "the secrets of the backups made with these keys will open no more: add --yes",
        )),
        Some(Keys::Forget { yes: true }) => {
            let gone = hostrix.forget_retired_keys().await?;
            out.show(&serde_json::json!({ "forgotten": gone }), |_| {
                match gone.len() {
                    0 => "No master key replaced was kept.\n".into(),
                    n => format!("{n} forgotten: {}\n", gone.join(", ")),
                }
            })
        }
    }
}

/// The rules of access.
pub async fn rules(hostrix: &Client, out: &Out, action: Option<Rules>) -> Done {
    let written = |rule: &AccessRule| {
        let [about, asks] = said(rule);
        format!("{}: {about}: {asks}\n", rule.name)
    };
    match action {
        None => out.show(&hostrix.access_rules().await?, |rules| {
            if rules.is_empty() {
                return "No rule: a role is enough, from anywhere, at any hour.\n".into();
            }
            let rows: Vec<Vec<String>> = rules
                .iter()
                .map(|rule| {
                    let state = if rule.asked.enabled { "" } else { "off" };
                    let mut row = vec![rule.name.clone(), state.to_owned()];
                    row.extend(said(rule));
                    row
                })
                .collect();
            table(&["NAME", "", "ABOUT", "ASKS"], &rows)
        }),
        Some(Rules::Set(rule)) => {
            let name = rule.name.clone();
            let asked = rule.asked()?;
            out.show(&hostrix.set_access_rule(&name, &asked).await?, written)
        }
        Some(Rules::Enable { name, off }) => {
            let rules = hostrix.access_rules().await?;
            let Some(rule) = rules.into_iter().find(|rule| rule.name == name) else {
                return Err(Failure {
                    code: crate::NOT_FOUND,
                    message: format!("no rule is called `{name}`"),
                });
            };
            let asked = AccessAsked {
                enabled: !off,
                ..rule.asked
            };
            out.show(&hostrix.set_access_rule(&name, &asked).await?, |rule| {
                let state = if off { "off" } else { "in force" };
                format!("{} is {state}\n", rule.name)
            })
        }
        Some(Rules::Delete { name }) => {
            hostrix.delete_access_rule(&name).await?;
            out.show(&serde_json::json!({ "deleted": name }), |_| {
                format!("{name} is deleted\n")
            })
        }
    }
}

/// What the CI this program runs in signed for `audience`.
async fn proof(audience: &str) -> Result<String, Failure> {
    let given = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    if let Some(token) = given("HOSTRIX_ID_TOKEN") {
        return Ok(token);
    }
    let (Some(url), Some(right)) = (
        given("ACTIONS_ID_TOKEN_REQUEST_URL"),
        given("ACTIONS_ID_TOKEN_REQUEST_TOKEN"),
    ) else {
        return Err(Failure::usage(
            "nothing says who this program is: give the token of your CI in HOSTRIX_ID_TOKEN; on \
             GitHub Actions, the job needs `permissions: id-token: write`",
        ));
    };
    let url = reqwest::Url::parse_with_params(&url, &[("audience", audience)])
        .map_err(|_| Failure::usage("ACTIONS_ID_TOKEN_REQUEST_URL is not an address"))?;
    let asked = async {
        let answer: reqwest::Response = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .get(url)
            .bearer_auth(right)
            .send()
            .await?
            .error_for_status()?;
        answer.json::<serde_json::Value>().await
    };
    let failed = |why: String| Failure {
        code: UNREACHED,
        message: format!("GitHub Actions gave no proof: {why}"),
    };
    // Never the address: it is a right to ask.
    let answer = asked
        .await
        .map_err(|e| failed(e.without_url().to_string()))?;
    answer["value"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| failed("its answer holds none".into()))
}

/// Writes a key of an hour of `account`.
pub async fn exchange(hostrix: &Client, out: &Out, account: &str, audience: &str) -> Done {
    let proof = proof(audience).await?;
    let given = hostrix.exchange(account, &proof).await.map_err(|error| {
        // Not the advice given to a person who is not signed in.
        let refused = error.problem().is_some_and(|p| p.status == 401);
        let message = error.to_string();
        let failure = Failure::from(error);
        if refused {
            Failure {
                code: REFUSED_WHO,
                message,
            }
        } else {
            failure
        }
    })?;
    out.show(&given, |given| format!("{}\n", given.token))
}
