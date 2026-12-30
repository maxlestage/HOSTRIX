//! Beyond one application: the preferences of the browser (language,
//! colors, favorites), the search over everything, the actions on several
//! applications at once, and the pages of the nodes, the alerts, the
//! runtimes and the database.

use std::collections::BTreeSet;

use crate::i18n::{Lang, fill, n, t};
use crate::model;
use crate::{Answer, Dashboard, Failure, Key, Load, Platform, Screen, parse, problem};

const LANG_KEY: &str = "hostrix.lang";
const THEME_KEY: &str = "hostrix.theme";
/// The preferences that say nothing of a server: the language, the colors.
pub const LOOKS: [&str; 2] = [LANG_KEY, THEME_KEY];
const FAVORITES_KEY: &str = "hostrix.favorites";

/// What the browser kept: the language (or the one it asks for), whether
/// the colors are light, the favorites.
pub(crate) fn preferences(platform: &dyn Platform) -> (Lang, bool, BTreeSet<String>) {
    let lang = platform
        .kept(LANG_KEY)
        .and_then(|code| Lang::from_tag(&code))
        .or_else(|| platform.language().and_then(|tag| Lang::from_tag(&tag)))
        .unwrap_or_default();
    let light = platform.kept(THEME_KEY).as_deref() == Some("light");
    let favorites = platform
        .kept(FAVORITES_KEY)
        .map(|names| {
            names
                .split(',')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    (lang, light, favorites)
}

/// Something the search found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// What it is called.
    pub label: String,
    /// What it is: a page, an application, a node.
    pub kind: &'static str,
    /// Where it leads.
    pub screen: Screen,
}

/// An action asked on several applications, and how far it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grouped {
    /// `restart` or `deploy`.
    action: &'static str,
    /// The answers still awaited.
    waiting: usize,
    /// Those accepted.
    done: usize,
    /// Those refused, and why.
    refused: Vec<String>,
}

/// The pages, with the title each has in the menu.
pub(crate) const PAGES: [(Screen, &str); 22] = [
    (Screen::Overview, n("Overview")),
    (Screen::Apps, n("Applications")),
    (Screen::Approvals, n("To approve")),
    // A name: the same in every language.
    (Screen::Github, "GitHub"),
    (Screen::Services, n("Services")),
    (Screen::Machines, n("Machines")),
    (Screen::Databases, n("Databases")),
    (Screen::Buckets, n("Buckets")),
    (Screen::Bills, n("Billing")),
    (Screen::Nodes, n("Nodes")),
    (Screen::Regions, n("Regions")),
    (Screen::Alerts, n("Alerts")),
    (Screen::Advice, n("Recommendations")),
    (Screen::Server, n("Server")),
    (Screen::Backups, n("Backups")),
    (Screen::Runtimes, n("Runtimes")),
    // A name: the same in every language.
    (Screen::Database, "NUAGE"),
    (Screen::Organizations, n("Organisations")),
    (Screen::Users, n("Users")),
    (Screen::Journal, n("Journal")),
    (Screen::Extensions, n("Extensions")),
    (Screen::Me, n("My account")),
];

impl Dashboard {
    /// Speaks `lang` from now on, in this browser.
    pub fn set_lang(&mut self, lang: Lang) {
        self.lang = lang;
        crate::i18n::speak(lang);
        self.platform.keep(LANG_KEY, Some(lang.code()));
    }

    /// Light colors, or dark ones, from now on, in this browser.
    pub fn set_light(&mut self, light: bool) {
        self.light = light;
        self.platform
            .keep(THEME_KEY, Some(if light { "light" } else { "dark" }));
    }

    /// Whether `app` is a favorite.
    pub fn is_favorite(&self, app: &str) -> bool {
        self.favorites.contains(app)
    }

    /// Makes `app` a favorite, or no longer one: favorites come first.
    pub fn toggle_favorite(&mut self, app: &str) {
        if !self.favorites.remove(app) {
            self.favorites.insert(app.to_owned());
        }
        let names: Vec<&str> = self.favorites.iter().map(String::as_str).collect();
        self.platform.keep(
            FAVORITES_KEY,
            (!names.is_empty()).then(|| names.join(",")).as_deref(),
        );
    }

    /// The applications, favorites first, then by name.
    pub fn apps_in_order(&self) -> Vec<&model::App> {
        let Load::Loaded(list) = &self.apps else {
            return Vec::new();
        };
        let mut apps: Vec<&model::App> = list.iter().collect();
        apps.sort_by_key(|app| (!self.is_favorite(&app.name), app.name.clone()));
        apps
    }

    /// Ticks `app` for an action on several, or unticks it.
    pub fn toggle_selected(&mut self, app: &str) {
        if !self.selected.remove(app) {
            self.selected.insert(app.to_owned());
        }
    }

    /// Ticks every application, or none when all are.
    pub fn select_all(&mut self) {
        let Load::Loaded(list) = &self.apps else {
            return;
        };
        if self.selected.len() == list.len() {
            self.selected.clear();
        } else {
            self.selected = list.iter().map(|app| app.name.clone()).collect();
        }
    }

    /// Asks `action` (`restart` or `deploy`) for every application ticked.
    pub fn act_on_selected(&mut self, action: &'static str) {
        if self.selected.is_empty() || self.grouped.is_some() {
            return;
        }
        self.said = None;
        self.grouped = Some(Grouped {
            action,
            waiting: self.selected.len(),
            done: 0,
            refused: Vec::new(),
        });
        for name in &self.selected {
            let path = match action {
                "deploy" => format!("/v1/apps/{name}/environments/production/deploy"),
                _ => format!("/v1/apps/{name}/restart"),
            };
            let body = (action == "deploy").then(|| "{}".to_owned());
            self.ask(Key::Grouped(action, name.clone()), "POST", path, body);
        }
    }

    fn grouped_answer(&mut self, name: &str, answer: &Answer) {
        let Some(grouped) = &mut self.grouped else {
            return;
        };
        grouped.waiting = grouped.waiting.saturating_sub(1);
        match answer {
            Ok(_) => grouped.done += 1,
            Err(failure) => grouped
                .refused
                .push(format!("{name}: {}", problem(failure))),
        }
        if grouped.waiting > 0 {
            return;
        }
        let Some(grouped) = self.grouped.take() else {
            return;
        };
        let asked = match grouped.action {
            "deploy" => t("{} deployment(s) asked."),
            _ => t("{} restart(s) asked."),
        };
        let mut text = fill(asked, &[&grouped.done.to_string()]);
        if !grouped.refused.is_empty() {
            text.push(' ');
            text.push_str(&fill(t("Refused: {}"), &[&grouped.refused.join("; ")]));
        }
        self.said = Some((grouped.refused.is_empty(), text));
        self.selected.clear();
    }

    /// What the action on several under way is, and how many answers it
    /// still waits for.
    pub fn grouped_progress(&self) -> Option<(&'static str, usize)> {
        self.grouped.as_ref().map(|g| (g.action, g.waiting))
    }

    /// The search changed: what it looks through is asked, once.
    pub fn search_changed(&mut self) {
        if self.search.trim().is_empty() || !self.signed_in() {
            return;
        }
        if self.apps == Load::NotAsked {
            self.apps = Load::Loading;
            self.send("GET", "/v1/apps".into(), None, crate::Message::Apps);
        }
        if self.nodes == Load::NotAsked {
            self.nodes = Load::Loading;
            self.ask(Key::Nodes, "GET", "/v1/nodes".into(), None);
        }
    }

    /// What the search finds: pages by their title (in the language shown
    /// or in English), applications by name, repository or branch, nodes
    /// by name. Nothing while the search is empty.
    pub fn found(&self) -> Vec<Found> {
        let wanted = self.search.trim().to_lowercase();
        if wanted.is_empty() {
            return Vec::new();
        }
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        let mut found = Vec::new();
        for app in self.apps_in_order() {
            if has(&app.name) || app.repository.as_deref().is_some_and(has) || has(&app.branch) {
                found.push(Found {
                    label: app.name.clone(),
                    kind: n("Application"),
                    screen: Screen::App(app.name.clone()),
                });
            }
        }
        if let Load::Loaded(nodes) = &self.nodes {
            for node in nodes.iter().filter(|node| has(&node.name)) {
                found.push(Found {
                    label: node.name.clone(),
                    kind: n("Node"),
                    screen: Screen::Nodes,
                });
            }
        }
        for (screen, title) in PAGES {
            if has(title) || has(t(title)) {
                found.push(Found {
                    label: t(title).to_owned(),
                    kind: n("Page"),
                    screen,
                });
            }
        }
        found
    }

    /// Stops a node from taking instances, and moves those it has.
    pub fn drain_node(&mut self, name: &str) {
        self.ask(
            Key::NodeChanged,
            "POST",
            format!("/v1/nodes/{}/drain", model::encode(name)),
            None,
        );
    }

    /// Lets a drained node take instances again.
    pub fn reintegrate_node(&mut self, name: &str) {
        self.ask(
            Key::NodeChanged,
            "POST",
            format!("/v1/nodes/{}/reintegrate", model::encode(name)),
            None,
        );
    }

    /// The node `name` is no longer one: refused from now on.
    pub fn revoke_node(&mut self, name: &str) {
        self.managing.armed = None;
        self.ask(
            Key::NodeChanged,
            "DELETE",
            format!("/v1/nodes/{}", model::encode(name)),
            None,
        );
    }

    /// Sends a test to every channel of the alerts.
    pub fn test_alerts(&mut self) {
        self.said = None;
        self.ask(Key::AlertsTested, "POST", "/v1/alerts/test".into(), None);
    }

    /// The answers of the pages of this file.
    pub(crate) fn more_data(&mut self, key: Key, answer: Answer) {
        match key {
            Key::Nodes => {
                self.nodes = match &answer {
                    // No cluster: one server, no node to list.
                    Err(Failure { status: 503, .. }) => Load::Loaded(Vec::new()),
                    _ => parse(&answer),
                };
            }
            Key::NodeChanged => {
                if let Err(failure) = &answer {
                    self.said = Some((false, problem(failure)));
                    return;
                }
                self.said = Some((true, t("Asked: the node follows.").to_owned()));
                self.ask(Key::Nodes, "GET", "/v1/nodes".into(), None);
            }
            Key::Incidents => self.incidents = parse(&answer),
            Key::Alerts => {
                self.alerts = match &answer {
                    // No channel configured, or not for this account to see.
                    Err(Failure {
                        status: 503 | 403, ..
                    }) => Load::Loaded(model::Alerts::default()),
                    _ => parse(&answer),
                };
            }
            Key::AlertsTested => {
                if let Err(failure) = &answer {
                    self.said = Some((false, problem(failure)));
                    return;
                }
                let failed = match parse::<Vec<model::Delivery>>(&answer) {
                    Load::Loaded(sent) => sent.iter().filter(|d| d.error.is_some()).count(),
                    _ => 0,
                };
                self.said = Some(if failed == 0 {
                    (true, t("The test was sent to every channel.").to_owned())
                } else {
                    (
                        false,
                        fill(
                            t("{} channel(s) failed: see below."),
                            &[&failed.to_string()],
                        ),
                    )
                });
                self.ask(Key::Alerts, "GET", "/v1/alerts".into(), None);
            }
            Key::Runtimes => self.runtimes = parse(&answer),
            Key::Database => self.database = parse(&answer),
            key @ (Key::Programs
            | Key::ProgramGiven
            | Key::Rules
            | Key::ServerKeys
            | Key::Compliance
            | Key::Anomalies
            | Key::SecurityIncidents
            | Key::IdentityChanged) => {
                self.identities_data(&key, &answer);
            }
            key @ (Key::Vulnerabilities(_) | Key::LookedUp(_) | Key::Waived(_)) => {
                self.security_data(key, &answer);
            }
            key @ (Key::AppEdge(_) | Key::Purged(_) | Key::Edges) => self.edge_data(key, &answer),
            key @ (Key::Triggers(_)
            | Key::Executions(_)
            | Key::Execution(_)
            | Key::RunOnce(_)
            | Key::ExecutionChanged(_)) => self.executions_data(key, &answer),
            key @ (Key::Backups(_) | Key::Recovery(_) | Key::BackupAsked(..)) => {
                self.backups_data(key, &answer);
            }
            key @ (Key::Requests(_) | Key::Request(_)) => self.requests_data(&key, &answer),
            Key::Gone => self.gone_data(&answer),
            Key::Registries => self.registry_form.known = parse(&answer),
            Key::RegistryKept => self.registry_kept(&answer),
            Key::FilesSent(app) => self.files_sent(app, &answer),
            key @ (Key::Github
            | Key::Repositories
            | Key::RepositoryFound
            | Key::RepositoryServers
            | Key::RepositoryToken
            | Key::GithubBegun
            | Key::GithubFinished
            | Key::GithubForgotten
            | Key::AppCreated(_)
            | Key::FirstDeployment(_)) => self.github_data(key, &answer),
            key @ (Key::Organizations
            | Key::MachineImages
            | Key::MachineHosts
            | Key::Machines(_)
            | Key::Disks(_)
            | Key::Networks(_)
            | Key::MachineChanged
            | Key::MachineConsole(_)
            | Key::MachineTyped
            | Key::MachineSnapshots(..)
            | Key::MachineUsage(_)) => self.machines_data(&key, &answer),
            key @ (Key::Approvals | Key::Mended | Key::ApprovalAnswered) => {
                self.approvals_data(&key, &answer)
            }
            key @ (Key::Incident(_) | Key::IncidentActed(_)) => self.incident_data(&key, &answer),
            key @ (Key::Releases(_) | Key::Estimate(_) | Key::Acted(_)) => {
                self.acting_data(&key, &answer);
            }
            key @ (Key::Sessions
            | Key::SessionEnded
            | Key::FactorBegun
            | Key::FactorEnabled
            | Key::FactorOff
            | Key::CodesMade
            | Key::PasswordChanged
            | Key::Tokens) => self.me_data(&key, &answer),
            key @ (Key::PushDevices | Key::PushOn | Key::PushChanged | Key::PushTested) => {
                self.notify_data(&key, &answer);
            }
            Key::Managed(screen) => self.managed(screen, &answer),
            key @ (Key::OrganizationList | Key::Organization(..)) => {
                self.organizations_data(&key, &answer);
            }
            key @ (Key::Journal(_) | Key::JournalChecked) => self.journal_data(&key, &answer),
            key @ (Key::Plugins | Key::Offers | Key::Updates) => {
                self.extensions_data(&key, &answer);
            }
            Key::Cluster(name) => self.cluster_data(&name, &answer),
            Key::Settings(name, part) => self.settings_data(&name, part, &answer),
            Key::AppDeleted => self.app_deleted(&answer),
            key @ (Key::Restorable(_) | Key::RestoreAsked(_) | Key::PolicyAsked(_)) => {
                self.restoring_data(&key, &answer);
            }
            Key::Address => self.address_data(&answer),
            key @ (Key::ChannelAdded | Key::ChannelRemoved) => self.channel_data(&key, &answer),
            key @ (Key::Supply | Key::SupplyChosen) => self.supply_data(&key, &answer),
            Key::Invited => self.joining_data(&answer),
            key @ (Key::Sending | Key::SendingChosen) => self.sending_data(&key, &answer),
            key @ (Key::Provider | Key::ProviderChosen) => self.provider_data(&key, &answer),
            key @ (Key::Destination | Key::DestinationAsked) => {
                self.destination_data(&key, &answer);
            }
            key @ (Key::Copies(_) | Key::CopyAsked) => self.copies_data(&key, &answer),
            key @ (Key::Recommendations | Key::RecommendationAnswered) => {
                self.advice_data(&key, &answer);
            }
            key @ (Key::BillOrganizations
            | Key::Months(_)
            | Key::Terms(_)
            | Key::Bill(..)
            | Key::Used(..)
            | Key::BudgetSet(_)
            | Key::InvoiceFile(_)) => self.bills_data(&key, &answer),
            key @ (Key::ServiceOrganizations
            | Key::ServiceProjects(_)
            | Key::Catalog
            | Key::ServiceRead(_)
            | Key::Installations(_)
            | Key::InstallationRead(_)
            | Key::InstallationChanged) => self.services_data(&key, &answer),
            key @ (Key::DatabaseOrganizations
            | Key::DatabaseEngines
            | Key::Databases(_)
            | Key::DatabaseUsage(_)
            | Key::DatabaseBackups(_)
            | Key::DatabaseAddress(_)
            | Key::DatabaseChanged
            | Key::FileToTake) => self.databases_data(&key, &answer),
            key @ (Key::BucketOrganizations
            | Key::Buckets(_)
            | Key::BucketKeys(_)
            | Key::BucketObjects(..)
            | Key::BucketLink(_)
            | Key::BucketKeyMade
            | Key::BucketChanged) => self.buckets_data(&key, &answer),
            key @ (Key::Regions
            | Key::RegionChanged
            | Key::Clusters
            | Key::Uplink
            | Key::Quorum) => self.regions_data(&key, &answer),
            Key::Grouped(_, name) => self.grouped_answer(&name, &answer),
            _ => {}
        }
    }
}
