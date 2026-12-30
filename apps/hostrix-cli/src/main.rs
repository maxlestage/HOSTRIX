//! `hostrix`: HOSTRIX from a terminal or a script.
//!
//! ```sh
//! hostrix login https://hostrix.example.com     # asks the e-mail and the password
//! hostrix apps
//! hostrix deploy shop --wait
//! hostrix logs shop -f
//! hostrix status
//! ```
//!
//! - It speaks to the API through `hostrix-sdk`, as any other client.
//! - **Several servers**: each `login` is kept under a name; `--server`
//!   picks one for a command, `hostrix use` for the next ones. Without a
//!   file, `HOSTRIX_API_URL` and `HOSTRIX_API_TOKEN` name the server (for CI).
//! - **`--json`** writes what the API answered, for a program; without it,
//!   the same is written for a person.
//! - **The exit code says what happened**: 0 done, 1 something is wrong on
//!   the server (a critical status, a deployment that failed), 2 the
//!   command is not understood, 3 not signed in or not allowed, 4 not
//!   found, 5 refused (invalid, conflict), 6 the server was not reached or
//!   failed.
//! - What it writes on the error output is for a person; the output holds
//!   only what was asked for.

mod advice;
mod billing;
mod bills;
mod buckets;
mod clusters;
mod config;
mod copies;
mod databases;
mod disks;
mod edge;
mod executions;
mod identities;
mod incidents;
mod machines;
mod networks;
mod plugins;
mod quorum;
mod security;
mod sending;
mod services;
mod taken;

use std::io::{BufRead, IsTerminal, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};
use hostrix_sdk::models::{
    AppBackups, AppChange, AppImage, IncidentQuery, LogLine, LogQuery, NewApp, Recovery, Region,
    Room, Scale, Updates, Variable, Variables, VariablesChange,
};
use hostrix_sdk::{Client, Error};
use serde::Serialize;
use serde_json::{Value, json};

/// Something is wrong on the server.
const WRONG: u8 = 1;
/// The command is not understood, or its file cannot be used.
const USAGE: u8 = 2;
/// Not signed in, or not allowed.
const REFUSED_WHO: u8 = 3;
/// Not found.
const NOT_FOUND: u8 = 4;
/// Refused: invalid, a conflict.
const REFUSED: u8 = 5;
/// The server was not reached, or failed.
const UNREACHED: u8 = 6;

/// How a command failed: what to say, and the exit code.
#[derive(Debug)]
struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Failure {
            code: USAGE,
            message: message.into(),
        }
    }

    /// Of a command that ran and did not go well.
    fn from_run(message: impl Into<String>) -> Self {
        Failure {
            code: WRONG,
            message: message.into(),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let code = match &error {
            Error::Address(_) => USAGE,
            Error::Transport(_) | Error::Decode(_) => UNREACHED,
            Error::Api(problem) => match problem.status {
                401 | 403 => REFUSED_WHO,
                404 => NOT_FOUND,
                status if status >= 500 => UNREACHED,
                _ => REFUSED,
            },
        };
        let mut message = error.to_string();
        if let Some(problem) = error.problem() {
            if problem.status == 401 {
                message.push_str(" (sign in with `hostrix login <address>`)");
            }
            if let Some(id) = problem
                .request_id
                .as_ref()
                .filter(|_| problem.status >= 500)
            {
                message.push_str(&format!(" (request {id})"));
            }
        }
        Failure { code, message }
    }
}

type Done = Result<(), Failure>;

/// HOSTRIX from a terminal or a script.
#[derive(Debug, Parser)]
#[command(name = "hostrix", version, about, long_about = None)]
struct Cli {
    /// The server to speak to, among those signed in to (see `hostrix servers`).
    #[arg(long, global = true, value_name = "NAME")]
    server: Option<String>,
    /// Write what the API answered, as JSON.
    #[arg(long, global = true)]
    json: bool,
    /// The file the servers are kept in (~/.config/hostrix/config.toml).
    #[arg(long, global = true, value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Signs in to a server and keeps it under a name.
    ///
    /// Asks the e-mail address and the password (or reads the password from
    /// HOSTRIX_PASSWORD), makes an API token for this computer, and keeps
    /// only that token.
    Login {
        /// The address of the server, as `https://hostrix.example.com`.
        url: String,
        /// The name to keep it under (its host name when not said).
        #[arg(long)]
        name: Option<String>,
        /// The e-mail address to sign in with (asked when not said).
        #[arg(long)]
        email: Option<String>,
        /// The code of the authenticator app, with two-factor authentication.
        #[arg(long)]
        code: Option<String>,
        /// Reads an API token on the input instead of signing in.
        #[arg(long, conflicts_with_all = ["email", "code"])]
        token_stdin: bool,
        /// How many days the token made is valid.
        #[arg(long, default_value_t = 90, value_parser = clap::value_parser!(u32).range(1..=3650))]
        valid_days: u32,
        /// Accepts a server reached without TLS, on a private network.
        #[arg(long)]
        insecure: bool,
    },
    /// Forgets a server, and revokes the token made for it.
    Logout,
    /// The servers signed in to.
    Servers,
    /// Chooses the server the next commands go to.
    Use {
        /// Its name, as `hostrix servers` shows it.
        name: String,
    },
    /// Who the server takes you for.
    Whoami,
    /// The applications.
    Apps,
    /// One application: its environments, its domains.
    App {
        /// Its name or its id.
        app: String,
    },
    /// Makes an application.
    Create {
        /// Its name: lower-case letters, digits and `-`.
        name: String,
        /// The repository it is built from: owner/name.
        #[arg(long)]
        repository: Option<String>,
        /// The branch it follows.
        #[arg(long)]
        branch: Option<String>,
        /// A push does not deploy it.
        #[arg(long)]
        no_auto_deploy: bool,
        /// An image already built, instead of a repository: ghost:5.
        #[arg(long, conflicts_with = "repository")]
        image: Option<String>,
        /// The port the image listens on, when it does not say it.
        #[arg(long, requires = "image")]
        port: Option<u16>,
        /// A folder of the image kept across its deployments, beside those it
        /// says; may be repeated.
        #[arg(long, requires = "image")]
        keep: Vec<String>,
    },
    /// Deploys an application from another image (ghost:6), or with another
    /// port or other folders kept: `hostrix deploy` then puts it online.
    Image {
        /// Its name or its id.
        app: String,
        /// The image.
        image: String,
        /// The port it listens on, when it does not say it.
        #[arg(long)]
        port: Option<u16>,
        /// A folder kept across its deployments, beside those it says; may be
        /// repeated.
        #[arg(long)]
        keep: Vec<String>,
    },
    /// Changes an application.
    Set {
        /// Its name or its id.
        app: String,
        /// Another branch.
        #[arg(long)]
        branch: Option<String>,
        /// Whether a push deploys it.
        #[arg(long, value_name = "true|false")]
        auto_deploy: Option<bool>,
        /// How it runs: native or container.
        #[arg(long)]
        mode: Option<String>,
        /// A new name.
        #[arg(long)]
        rename: Option<String>,
    },
    /// Deletes an application and everything it has.
    Delete {
        /// Its name.
        app: String,
        /// Its name again: nothing is deleted without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
    /// Deploys an environment.
    Deploy {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
        /// The commit (40 hexadecimal characters); the head of the branch
        /// when not said.
        #[arg(long)]
        commit: Option<String>,
        /// Builds it again from the start, even when nothing changed.
        #[arg(long)]
        rebuild: bool,
        /// Waits for the deployment to end; exits with 1 when it fails.
        #[arg(long)]
        wait: bool,
        /// With --wait: for how long, in seconds.
        #[arg(long, default_value_t = 1800, requires = "wait")]
        timeout: u64,
    },
    /// Sends a folder of this computer and deploys it, without a repository.
    Send(sending::Sending),
    /// The last deployments of an application.
    Deployments {
        /// The application.
        app: String,
        /// How many.
        #[arg(long)]
        limit: Option<u32>,
    },
    /// The releases of an application.
    Releases {
        /// The application.
        app: String,
        /// How many.
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Goes back to the release before, or to a version.
    Rollback {
        /// The application.
        app: String,
        /// The version to go back to.
        #[arg(long)]
        version: Option<u32>,
        /// Even over what would hold it back.
        #[arg(long)]
        force: bool,
    },
    /// Has HOSTRIX call an application: a path, a message for a queue, a
    /// workflow or an event.
    Call(executions::Call),
    /// Runs a command once, with the release in production, its variables and
    /// its volumes: `hostrix run shop python manage.py createsuperuser --noinput`.
    /// Waits for its end, says what it wrote.
    Run(executions::Run),
    /// The calls HOSTRIX made to an application, or will: what became of
    /// them, tried again, stopped.
    Executions(executions::Executions),
    /// What calls an application without a visitor: its queues, the events
    /// and the hours it asks for, its workflows.
    Triggers {
        /// The application.
        app: String,
    },
    /// Starts the instances of an application again.
    Restart {
        /// The application.
        app: String,
    },
    /// Your API tokens: those there are; makes one, limited if you say so;
    /// revokes one.
    Tokens {
        #[command(subcommand)]
        action: Option<identities::Tokens>,
    },
    /// The programs that act by themselves: their keys, and those that need
    /// none.
    ServiceAccounts {
        #[command(subcommand)]
        action: Option<identities::Accounts>,
    },
    /// The audit log: who did what, the newest first.
    Audit {
        /// Only the actions that start so: `app.`, `user.sign_in`.
        #[arg(long)]
        action: Option<String>,
        /// The logs collected from the regions, instead of the one of this
        /// server; of one, or of all.
        #[arg(long, value_name = "SERVER", num_args = 0..=1, default_missing_value = "")]
        region: Option<String>,
        /// Entries before this number.
        #[arg(long)]
        before: Option<i64>,
        /// At most this many (500).
        #[arg(long, default_value_t = 50)]
        limit: u64,
        /// How far the logs were collected and sent on, instead.
        #[arg(long, conflicts_with_all = ["action", "region", "before"])]
        collection: bool,
    },
    /// What people and programs did that they never do, as the audit log says.
    Anomalies {
        /// Also what someone said was expected.
        #[arg(long)]
        all: bool,
        /// Says that this one was expected.
        #[arg(long, value_name = "NUMBER")]
        expected: Option<i64>,
    },
    /// The security incidents, and what could contain them.
    SecurityIncidents {
        /// This one, whole.
        number: Option<i64>,
        /// Also those that are over.
        #[arg(long)]
        all: bool,
        #[command(subcommand)]
        action: Option<security::Incidents>,
    },
    /// What was used, thing by thing.
    Consumption(billing::Used),
    /// What it costs: prices, plans, credits, budgets and invoices.
    #[command(subcommand)]
    Billing(bills::Money),
    /// What the installation asks of itself (`[compliance]`), and who does not
    /// follow it; exits with 1 when a rule is not followed.
    Compliance {
        /// Writes what changed in the audit log and tells it, as each night.
        #[arg(long)]
        look: bool,
    },
    /// The vulnerabilities known in what the applications run.
    #[command(args_conflicts_with_subcommands = true)]
    Vulnerabilities {
        /// Those of this application, one by one.
        app: Option<String>,
        #[command(subcommand)]
        action: Option<security::Vulnerabilities>,
    },
    /// What a build is made of: a CycloneDX bill of materials.
    Sbom {
        /// The application.
        app: String,
        /// The build; the one production runs unless you say which.
        #[arg(long, default_value = "current")]
        build: String,
    },
    /// What made a build: a SLSA provenance, in a signed envelope.
    Provenance {
        /// The application.
        #[arg(required_unless_present = "key")]
        app: Option<String>,
        /// The build; the one production runs unless you say which.
        #[arg(long, default_value = "current")]
        build: String,
        /// The public key that checks the signature, in PEM, instead.
        #[arg(long, conflicts_with = "app")]
        key: bool,
    },
    /// The keys of the server: what each protects, how old it is, and their
    /// replacement.
    Keys {
        #[command(subcommand)]
        action: Option<identities::Keys>,
    },
    /// What is asked of a request beside a role: from where, at which hours,
    /// with a second factor.
    AccessRules {
        #[command(subcommand)]
        action: Option<identities::Rules>,
    },
    /// Writes a key of an hour for this program, whose CI or cloud says who
    /// it is: nothing secret is kept there.
    ///
    /// The proof is read from HOSTRIX_ID_TOKEN, or asked of GitHub Actions;
    /// the server is the one of HOSTRIX_API_URL.
    /// `export HOSTRIX_API_TOKEN=$(hostrix exchange ci)`.
    Exchange {
        /// The service account that trusts this program.
        account: String,
        /// For whom the proof is made, as the account says.
        #[arg(long, default_value = "hostrix")]
        audience: String,
    },
    /// What answers before the instances of an application: its cache, its
    /// limits, its edges.
    Edge {
        /// The application.
        app: String,
    },
    /// Asks an application again for what its cache kept, here and at every
    /// edge: all of it, unless you say what.
    Purge {
        /// The application.
        app: String,
        /// This path, as asked: `/news?page=2`.
        #[arg(long = "path", value_name = "PATH")]
        paths: Vec<String>,
        /// What starts so: `/news/`.
        #[arg(long = "prefix", value_name = "PREFIX")]
        prefixes: Vec<String>,
        /// What it answered with this tag (`Cache-Tag`).
        #[arg(long = "tag", value_name = "TAG")]
        tags: Vec<String>,
    },
    /// Closes a site for works: its visitors read a message, its people still
    /// come in.
    Close {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
        /// What the visitors read; HOSTRIX writes it unless you do.
        #[arg(long, default_value = "")]
        message: String,
    },
    /// Opens a site closed for works.
    Open {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
    },
    /// Asks the visitors of a site for a password: whoever knows it comes in,
    /// without an account. It is asked for here, or read from the input.
    Lock {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
    },
    /// Gives the address another service (a CMS, a clock) calls to have an
    /// environment built and deployed again; it is shown once, and the one
    /// before leads nowhere any more.
    Hook {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
        /// Takes it back instead: it leads nowhere any more.
        #[arg(long)]
        remove: bool,
    },
    /// Asks the visitors of a site for no password any more.
    Unlock {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
    },
    /// Gives an environment more or fewer instances, memory or CPU.
    Scale {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
        /// How many instances.
        #[arg(long)]
        instances: Option<u32>,
        /// The memory of each, in MiB.
        #[arg(long)]
        memory_mib: Option<u64>,
        /// The CPU of each, in thousandths of one.
        #[arg(long)]
        cpu_millis: Option<u64>,
    },
    /// What could be better, as measured; nothing is done before a person
    /// approves it.
    Recommendations {
        /// This one, whole.
        number: Option<i64>,
        /// Also those that were answered, with what they gave.
        #[arg(long)]
        all: bool,
        #[command(subcommand)]
        action: Option<advice::Answer>,
    },
    /// Where the memory and the CPU an environment takes are going.
    Forecast {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
    },
    /// What an environment would cost, and whether there is room for it;
    /// exits with 1 when there is none.
    Estimate {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production")]
        env: String,
        /// How many instances; as now when not said.
        #[arg(long)]
        instances: Option<u32>,
        /// The memory of each, in MiB.
        #[arg(long)]
        memory_mib: Option<u64>,
        /// The CPU of each, in thousandths of one.
        #[arg(long)]
        cpu_millis: Option<u64>,
    },
    /// What a node lost, or one more, would change; no node is touched.
    /// Exits with 1 when something would have no place.
    Simulate(advice::Tried),
    /// The variables of an application; `set`, `unset`, `import`, `apply`.
    ///
    /// They are written in HOSTRIX, not in the repository, and replace those
    /// of `hostrix.toml`. A secret (what is named or looks like one) is
    /// sealed: its value never comes back.
    Env {
        /// The application.
        app: String,
        /// The environment.
        #[arg(long, default_value = "production", global = true)]
        env: String,
        /// Those that its project gives to all its applications.
        #[arg(long, conflicts_with = "env", global = true)]
        project: bool,
        #[command(subcommand)]
        action: Option<EnvAction>,
    },
    /// The lines an application wrote.
    Logs {
        /// The application.
        app: String,
        /// Goes on with the lines written from now, until stopped.
        #[arg(short, long)]
        follow: bool,
        /// Only the lines containing this, case ignored.
        #[arg(long, value_name = "TEXT")]
        grep: Option<String>,
        /// Only the lines of this instance.
        #[arg(long)]
        instance: Option<String>,
        /// How many lines.
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Where the logs are sent as they are written, outside the server; with
    /// an address, sends them there from now on. Without `--app`: those of all
    /// the applications.
    LogsTo {
        /// The address the service gives for OpenTelemetry over HTTP.
        address: Option<String>,
        /// Those of this application only.
        #[arg(long)]
        app: Option<String>,
        /// A header that opens it: `NAME=VALUE`, or `NAME` to be asked for it.
        #[arg(long = "header", value_name = "NAME=VALUE", requires = "address")]
        headers: Vec<String>,
        /// Sends them there no longer.
        #[arg(long, conflicts_with = "address")]
        remove: bool,
    },
    /// The domains of an application, or `add`, `verify`, `remove`.
    Domains {
        /// The application.
        app: String,
        #[command(subcommand)]
        action: Option<DomainAction>,
    },
    /// The backups of an application; `now`, `policy`, `off`, `check`, `restorable`, `restore`.
    Backups {
        /// The application.
        app: String,
        #[command(subcommand)]
        action: Option<BackupAction>,
    },
    /// The volumes of an application; `take` one away, in one file.
    Volumes {
        /// The application.
        app: String,
        #[command(subcommand)]
        action: Option<taken::VolumeAction>,
    },
    /// How the server and everything on it are; exits with 1 when critical.
    Status,
    /// One incident, whole; or who sees to it, and what is said of it.
    Incident {
        /// Its number, as `hostrix incidents` gives it.
        number: i64,
        #[command(subcommand)]
        action: Option<incidents::Doing>,
    },
    /// What waits for your answer: repairs, recommendations, measures.
    Approvals,
    /// What went wrong lately.
    Incidents {
        /// Those of this application.
        #[arg(long)]
        app: Option<String>,
        /// Only those going on.
        #[arg(long)]
        open: bool,
        /// How many.
        #[arg(long)]
        limit: Option<u32>,
    },
    /// What would be lost, and how long it would take to be back.
    ///
    /// Without an application: the server and each of them, against their
    /// objectives (RPO, the hours of data that may be lost; RTO, the
    /// minutes a restore may take).
    Recovery {
        /// The application.
        app: Option<String>,
        /// The hours of data that may be lost of it; 0: no objective.
        #[arg(
            long,
            value_name = "HOURS",
            requires = "app",
            conflicts_with = "as_server"
        )]
        rpo: Option<u32>,
        /// The minutes a restore of it may take; 0: no objective.
        #[arg(
            long,
            value_name = "MINUTES",
            requires = "app",
            conflicts_with = "as_server"
        )]
        rto: Option<u32>,
        /// Forgets its own objectives: those of the server count.
        #[arg(long, requires = "app")]
        as_server: bool,
    },
    /// The nodes of the cluster.
    Nodes,
    /// The nodes that answer the visitors near them.
    Edges,
    /// The regions, their machines and what these have free.
    Regions {
        /// Takes this region out of placement, for a maintenance.
        #[arg(long, value_name = "REGION", conflicts_with = "reintegrate")]
        drain: Option<String>,
        /// Puts this region back in placement.
        #[arg(long, value_name = "REGION")]
        reintegrate: Option<String>,
    },
    /// The servers of the other regions, each a HOSTRIX of its own: what they
    /// run, what happened there, and what is asked of them.
    Clusters(clusters::Clusters),
    /// Virtual machines: a system of your own, opened by SSH.
    Machines(machines::Machines),
    /// Private networks of the virtual machines: who may talk to whom.
    Networks(networks::Networks),
    /// Disks apart from the virtual machines: given to one, then to another.
    Disks(disks::Disks),
    /// The databases of the applications: PostgreSQL, MariaDB, MySQL, Valkey
    /// and Redis.
    Databases(databases::Databases),
    /// Services installed in one click: a wiki, a monitor, a password store.
    Services(services::Services),
    /// Makes a service others can install.
    Service {
        #[command(subcommand)]
        action: services::Author,
    },
    /// The disks and the buckets copied away from the server, and put back.
    Copies(copies::Copies),
    /// Buckets: files kept by name, for the programs that speak S3.
    Buckets(buckets::Buckets),
    /// The servers this Control Plane goes on with when it is lost: which
    /// one leads, and how far the others follow.
    Quorum(quorum::Quorum),
    /// The version of HOSTRIX that runs, and how its last update went.
    ///
    /// It is installed on the server, by root: hostrix-agent --update.
    Updates,
    /// The external plugins: those installed, those waiting on the server.
    Plugins {
        #[command(subcommand)]
        action: Option<plugins::Action>,
    },
    /// Writes a plugin: its key, its package, a try on this computer. No
    /// server is needed.
    Plugin {
        #[command(subcommand)]
        action: plugins::Author,
    },
    /// The report of the last days: usage and incidents.
    Report {
        /// How many days back.
        #[arg(long)]
        days: Option<u32>,
        /// markdown or csv, instead of what --json or a summary writes.
        #[arg(long, value_parser = ["markdown", "csv"])]
        format: Option<String>,
        /// With --format csv: apps or incidents.
        #[arg(long, value_parser = ["apps", "incidents"])]
        section: Option<String>,
    },
    /// Checks that this computer can speak to the server, and how it is.
    Doctor,
    /// Calls any route of the API: `hostrix api GET /v1/apps/shop/secrets`.
    Api {
        /// GET, POST, PUT, PATCH or DELETE.
        method: String,
        /// The path, as the reference writes it.
        path: String,
        /// The body, as JSON.
        #[arg(long, value_name = "JSON")]
        data: Option<String>,
        /// A query pair, name=value; may be repeated.
        #[arg(short, long = "query", value_name = "NAME=VALUE")]
        query: Vec<String>,
    },
    /// Writes the completion script of a shell.
    ///
    /// bash: `hostrix completions bash > ~/.local/share/bash-completion/completions/hostrix`
    Completions {
        /// bash, zsh, fish, elvish or powershell.
        shell: clap_complete::Shell,
    },
}

#[derive(Debug, Subcommand)]
enum EnvAction {
    /// Sets some: NAME=value. With NAME alone, its value is read on the
    /// input, away from the history of the shell.
    Set {
        /// NAME=value, or one NAME.
        #[arg(required = true, value_name = "NAME=VALUE")]
        variables: Vec<String>,
        /// They are secrets, whatever their names.
        #[arg(long, conflicts_with = "plain")]
        secret: bool,
        /// They are not, whatever their names.
        #[arg(long)]
        plain: bool,
        /// Deploys what runs again, with them.
        #[arg(long)]
        apply: bool,
    },
    /// Forgets some.
    Unset {
        /// Their names.
        #[arg(required = true, value_name = "NAME")]
        names: Vec<String>,
        /// Deploys what runs again, without them.
        #[arg(long)]
        apply: bool,
    },
    /// Sets those of a `.env` file; the others stay.
    Import {
        /// The file; `-` for the input.
        file: PathBuf,
        /// Deploys what runs again, with them.
        #[arg(long)]
        apply: bool,
    },
    /// Deploys what runs again, with the variables as they are now.
    Apply,
}

#[derive(Debug, Subcommand)]
enum DomainAction {
    /// Gives it a domain.
    Add {
        /// The domain.
        hostname: String,
        /// The environment it leads to (production when not said).
        #[arg(long)]
        env: Option<String>,
        /// Another of its domains, that the visitors are sent to.
        #[arg(long, value_name = "DOMAIN")]
        forward_to: Option<String>,
    },
    /// Sends the visitors of a domain to another one: `www.shop.com` to
    /// `shop.com`.
    Forward {
        /// The domain.
        hostname: String,
        /// The one they are sent to; none: it shows the site again.
        to: Option<String>,
    },
    /// Checks the DNS of a domain again.
    Verify {
        /// The domain.
        hostname: String,
    },
    /// Takes a domain away.
    Remove {
        /// The domain.
        hostname: String,
    },
}

#[derive(Debug, Subcommand)]
enum BackupAction {
    /// Backs its volumes up now, in the background.
    Now,
    /// Backs it up by itself; what is not said stays as it is.
    Policy {
        /// Hours between two backups.
        #[arg(long, value_name = "HOURS")]
        every: Option<u32>,
        /// How many of the newest are kept.
        #[arg(long)]
        last: Option<u32>,
        /// And the last one of each of this many days.
        #[arg(long)]
        daily: Option<u32>,
        /// And of each of this many weeks.
        #[arg(long)]
        weekly: Option<u32>,
        /// And of each of this many months.
        #[arg(long)]
        monthly: Option<u32>,
        /// The destinations, separated by commas; `all` for every one.
        #[arg(long, value_delimiter = ',')]
        to: Option<Vec<String>>,
    },
    /// Leaves it to the backups of the whole server.
    Off,
    /// Restores one aside, to know that it can be: nothing else changes.
    Check {
        /// The backup; its last one when not said.
        backup: Option<String>,
    },
    /// The backups it can be restored from, those of the server included.
    Restorable,
    /// Brings its volumes back from a backup, the rest left as it is.
    ///
    /// What they replace is backed up first; then the application is
    /// started again.
    Restore {
        /// The backup, as `restorable` names it.
        backup: String,
        /// Only this volume.
        #[arg(long)]
        volume: Option<String>,
        /// The name of the application again: nothing is replaced without it.
        #[arg(long, value_name = "NAME")]
        confirm: String,
    },
}

/// Where what was asked for is written.
struct Out {
    json: bool,
}

impl Out {
    /// `value` as JSON, or what `said` makes of it for a person.
    fn show<T: Serialize>(&self, value: &T, said: impl FnOnce(&T) -> String) -> Done {
        let text = if self.json {
            let mut text =
                serde_json::to_string_pretty(value).map_err(|e| Failure::usage(e.to_string()))?;
            text.push('\n');
            text
        } else {
            said(value)
        };
        write(&text)
    }
}

/// Writes on the output; a reader gone (`| head`) is no failure.
fn write(text: &str) -> Done {
    let mut out = std::io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(Failure {
            code: UNREACHED,
            message: format!("writing the output: {e}"),
        }),
    }
}

/// Rows under their headers, each column as wide as its widest cell.
fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let mut out = String::new();
        for (index, (cell, width)) in cells.iter().zip(&widths).enumerate() {
            if index > 0 {
                out.push_str("  ");
            }
            out.push_str(cell);
            if index + 1 < cells.len() {
                out.extend(std::iter::repeat_n(' ', width - cell.chars().count()));
            }
        }
        out.push('\n');
        out
    };
    let mut out = line(headers.iter().map(|h| &**h).collect());
    for row in rows {
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    out
}

fn or_dash(value: Option<&str>) -> String {
    value.unwrap_or("-").to_owned()
}

fn day_time(at: chrono::DateTime<chrono::Utc>) -> String {
    at.format("%Y-%m-%d %H:%M").to_string()
}

fn log_line(line: &LogLine) -> String {
    format!(
        "{} {}{}\n",
        line.at.format("%Y-%m-%d %H:%M:%S"),
        line.instance
            .as_deref()
            .map(|i| format!("[{i}] "))
            .unwrap_or_default(),
        line.line
    )
}

/// Where logs go, in words.
fn logs_to(now: &hostrix_sdk::models::LogDestination, app: Option<&str>) -> String {
    let whose = app.map_or("all the applications".to_owned(), str::to_owned);
    let mut text = match &now.to {
        None => format!("the logs of {whose} are sent nowhere of their own\n"),
        Some(place) => {
            let lost = match place.lost {
                0 => String::new(),
                lost => format!(", {lost} never taken"),
            };
            let mut text = format!(
                "the logs of {whose} go to {}\n{} lines sent since the server started{lost}\n",
                place.address, place.sent
            );
            if let Some(error) = &place.error {
                let since = place.failing_since.map(day_time);
                let since = since.map_or(String::new(), |at| format!(" since {at}"));
                text += &format!("failing{since}: {error}\n");
            }
            text
        }
    };
    if let (Some(_), Some(all)) = (app, &now.all_to) {
        text += &format!("with those of all the applications, they go to {all}\n");
    }
    text
}

/// Asks something on the terminal; `hidden` is not shown while typed.
fn ask(question: &str, hidden: bool) -> Result<String, Failure> {
    let stdin = std::io::stdin();
    let typed = stdin.is_terminal();
    if typed {
        eprint!("{question}: ");
    }
    // `stty` is asked to stop showing what is typed, and to show it again.
    let echo = |on: bool| {
        if typed && hidden {
            let _ = std::process::Command::new("stty")
                .arg(if on { "echo" } else { "-echo" })
                .status();
        }
    };
    echo(false);
    let mut line = String::new();
    let read = stdin.lock().read_line(&mut line);
    echo(true);
    if typed && hidden {
        eprintln!();
    }
    read.map_err(|e| Failure::usage(format!("reading the input: {e}")))?;
    let answer = line.trim_end_matches(['\n', '\r']).to_owned();
    if answer.is_empty() {
        return Err(Failure::usage(format!("{question}: nothing was given")));
    }
    Ok(answer)
}

/// What is known when a command starts.
struct Session {
    out: Out,
    /// The file of the servers; `None`: this user has no home.
    file: Option<PathBuf>,
    servers: config::Config,
    /// The server named with `--server`.
    asked: Option<String>,
}

impl Session {
    /// The name of the server the command goes to.
    fn chosen(&self) -> Result<&str, Failure> {
        let name = self
            .asked
            .as_deref()
            .or(self.servers.current.as_deref())
            .or_else(|| {
                // The only one there is needs no choosing.
                (self.servers.servers.len() == 1)
                    .then(|| self.servers.servers.keys().next().map(String::as_str))
                    .flatten()
            })
            .ok_or_else(|| Failure {
                code: REFUSED_WHO,
                message: if self.servers.servers.is_empty() {
                    "not signed in to any server: hostrix login <address>".into()
                } else {
                    "several servers are known: choose one with --server, or `hostrix use <name>`"
                        .into()
                },
            })?;
        if !self.servers.servers.contains_key(name) {
            return Err(Failure {
                code: REFUSED_WHO,
                message: format!(
                    "no server is kept under `{name}` (known: {})",
                    self.servers
                        .servers
                        .keys()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
        Ok(name)
    }

    /// The server the command goes to, before anyone is signed in to it.
    fn server(&self) -> Result<Client, Failure> {
        let url = std::env::var("HOSTRIX_API_URL").unwrap_or_default();
        if self.asked.is_none() && !url.is_empty() {
            return Ok(Client::new(&url)?);
        }
        let server = &self.servers.servers[self.chosen()?];
        Ok(if server.insecure {
            Client::insecure(&server.url)?
        } else {
            Client::new(&server.url)?
        })
    }

    /// The client of the server the command goes to: the one of the
    /// environment (`HOSTRIX_API_URL`, `HOSTRIX_API_TOKEN`) unless one is named.
    fn client(&self) -> Result<Client, Failure> {
        let from_env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        if self.asked.is_none()
            && let (Some(url), Some(token)) =
                (from_env("HOSTRIX_API_URL"), from_env("HOSTRIX_API_TOKEN"))
        {
            return Ok(Client::new(&url)?.with_token(token));
        }
        let token = &self.servers.servers[self.chosen()?].token;
        Ok(self.server()?.with_token(token))
    }

    fn save(&self) -> Done {
        let file = self.file.as_ref().ok_or_else(|| {
            Failure::usage("no home folder to keep the servers in: give --config <file>")
        })?;
        config::save(file, &self.servers).map_err(Failure::usage)
    }
}

/// Runs with room enough: describing every command takes more than the
/// stack a program has on Windows, or a thread anywhere.
fn roomy(what: impl FnOnce() -> ExitCode + Send + 'static) -> ExitCode {
    let thread = std::thread::Builder::new().stack_size(16 << 20);
    match thread.spawn(what).map(std::thread::JoinHandle::join) {
        Ok(Ok(code)) => code,
        // What stopped it is already said.
        Ok(Err(_)) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("hostrix: {e}");
            ExitCode::from(UNREACHED)
        }
    }
}

fn main() -> ExitCode {
    roomy(asked)
}

/// Does what the command line asks.
fn asked() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("hostrix: {e}");
            return ExitCode::from(UNREACHED);
        }
    };
    match runtime.block_on(run(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("hostrix: {}", failure.message);
            ExitCode::from(failure.code)
        }
    }
}

async fn run(cli: Cli) -> Done {
    if let Command::Completions { shell } = cli.command {
        let mut script = Vec::new();
        clap_complete::generate(shell, &mut Cli::command(), "hostrix", &mut script);
        return write(&String::from_utf8_lossy(&script));
    }
    if let Command::Plugin { action } = cli.command {
        return plugins::author(action, cli.json).await;
    }
    if let Command::Service { action } = cli.command {
        return services::author(action, cli.json);
    }
    let file = config::path(cli.config.as_deref());
    let servers = match &file {
        Some(file) => config::load(file).map_err(Failure::usage)?,
        None => config::Config::default(),
    };
    let mut session = Session {
        out: Out { json: cli.json },
        file,
        servers,
        asked: cli.server,
    };
    match cli.command {
        Command::Completions { .. } | Command::Plugin { .. } | Command::Service { .. } => Ok(()),
        Command::Login {
            url,
            name,
            email,
            code,
            token_stdin,
            valid_days,
            insecure,
        } => {
            login(
                &mut session,
                Login {
                    url,
                    name,
                    email,
                    code,
                    token_stdin,
                    valid_days,
                    insecure,
                },
            )
            .await
        }
        Command::Logout => logout(&mut session).await,
        Command::Servers => servers_known(&session),
        Command::Use { name } => {
            if !session.servers.servers.contains_key(&name) {
                return Err(Failure::usage(format!("no server is kept under `{name}`")));
            }
            session.servers.current = Some(name.clone());
            session.save()?;
            eprintln!("hostrix: the next commands go to `{name}`");
            Ok(())
        }
        Command::Exchange { account, audience } => {
            identities::exchange(&session.server()?, &session.out, &account, &audience).await
        }
        command => served(&session, command).await,
    }
}

struct Login {
    url: String,
    name: Option<String>,
    email: Option<String>,
    code: Option<String>,
    token_stdin: bool,
    valid_days: u32,
    insecure: bool,
}

async fn login(session: &mut Session, login: Login) -> Done {
    let mut client = if login.insecure {
        Client::insecure(&login.url)?
    } else {
        Client::new(&login.url)?
    };
    let (token, token_id) = if login.token_stdin {
        let token = ask("API token", true)?;
        client = client.with_token(&token);
        (token, None)
    } else {
        let email = match login.email {
            Some(email) => email,
            None => ask("E-mail address", false)?,
        };
        let password = match std::env::var("HOSTRIX_PASSWORD") {
            Ok(password) if !password.is_empty() => password,
            _ => ask("Password", true)?,
        };
        let mut code = login.code;
        loop {
            match client.sign_in(&email, &password, code.as_deref()).await {
                Ok(_) => break,
                // An account with two-factor authentication: its code.
                Err(error) if code.is_none() && error.needs_code() => {
                    code = Some(ask("Code of the authenticator app", false)?);
                }
                Err(error) => return Err(error.into()),
            }
        }
        // A token of its own for this computer; the session is not kept.
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_default();
        let host: String = host
            .trim()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
            .take(40)
            .collect();
        let label = if host.is_empty() {
            "hostrix-cli".to_owned()
        } else {
            format!("hostrix-cli on {host}")
        };
        let made = client
            .create_device_token(&label, Some(login.valid_days))
            .await?;
        client.sign_out().await?;
        client = client.with_token(&made.token);
        (made.token, Some(made.about.id))
    };
    let given = token.clone();
    // Whoever holds this token, as the server sees them.
    let me = client.me().await?;
    let name = match login.name {
        Some(name) => name,
        None => client
            .address()
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split(['/', ':']).next())
            // A name to type: the host, unless it is an address in brackets.
            .filter(|host| {
                !host.is_empty()
                    && host
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
            })
            .unwrap_or("server")
            .to_owned(),
    };
    let before = session.servers.servers.insert(
        name.clone(),
        config::Server {
            url: client.address().to_owned(),
            token,
            token_id,
            insecure: login.insecure,
        },
    );
    session.servers.current = Some(name.clone());
    session.save()?;
    // Signed in again under the same name: the token before is of no use any
    // more. Best effort: it ends by itself, and may have already.
    if let Some(config::Server {
        url,
        token,
        token_id: Some(id),
        insecure,
    }) = before
        && token != given
        && let Ok(old) = if insecure {
            Client::insecure(&url)
        } else {
            Client::new(&url)
        }
    {
        let _ = old.with_token(token).revoke_token(&id).await;
    }
    eprintln!(
        "hostrix: signed in to {} as {} ({}); kept as `{name}`",
        client.address(),
        me.user.email,
        me.user.role
    );
    Ok(())
}

async fn logout(session: &mut Session) -> Done {
    let name = session.chosen()?.to_owned();
    // Its token is revoked when the server still answers; forgotten anyway.
    if let Some(id) = session.servers.servers[&name].token_id.clone() {
        match session.client() {
            Ok(client) => {
                if let Err(error) = client.revoke_token(&id).await {
                    eprintln!("hostrix: the token was not revoked on the server: {error}");
                }
            }
            Err(failure) => eprintln!(
                "hostrix: the token was not revoked on the server: {}",
                failure.message
            ),
        }
    }
    session.servers.servers.remove(&name);
    if session.servers.current.as_deref() == Some(name.as_str()) {
        session.servers.current = None;
    }
    session.save()?;
    eprintln!("hostrix: `{name}` is forgotten");
    Ok(())
}

fn servers_known(session: &Session) -> Done {
    let current = session.servers.current.as_deref();
    // Never the tokens.
    let known: Vec<Value> = session
        .servers
        .servers
        .iter()
        .map(|(name, server)| {
            json!({ "name": name, "url": server.url, "current": current == Some(name.as_str()) })
        })
        .collect();
    session.out.show(&known, |known| {
        if known.is_empty() {
            return "No server yet: hostrix login <address>\n".into();
        }
        let rows: Vec<Vec<String>> = known
            .iter()
            .map(|s| {
                vec![
                    if s["current"] == true { "*" } else { "" }.to_owned(),
                    s["name"].as_str().unwrap_or_default().to_owned(),
                    s["url"].as_str().unwrap_or_default().to_owned(),
                ]
            })
            .collect();
        table(&["", "NAME", "ADDRESS"], &rows)
    })
}

/// The commands that speak to the server.
#[allow(clippy::too_many_lines)]
async fn served(session: &Session, command: Command) -> Done {
    let hostrix = session.client()?;
    let out = &session.out;
    match command {
        Command::Login { .. }
        | Command::Logout
        | Command::Servers
        | Command::Use { .. }
        | Command::Plugin { .. }
        | Command::Service { .. }
        | Command::Exchange { .. }
        | Command::Completions { .. } => Ok(()),
        Command::Tokens { action } => identities::tokens(&hostrix, out, action).await,
        Command::ServiceAccounts { action } => identities::accounts(&hostrix, out, action).await,
        Command::Audit {
            collection: true, ..
        } => security::collection(&hostrix, out).await,
        Command::Audit {
            action,
            region,
            before,
            limit,
            ..
        } => security::audit(&hostrix, out, action, region, before, limit).await,
        Command::Anomalies { all, expected } => {
            security::anomalies(&hostrix, out, all, expected).await
        }
        Command::SecurityIncidents {
            number,
            all,
            action,
        } => security::incidents(&hostrix, out, number, all, action).await,
        Command::Consumption(asked) => billing::run(&hostrix, out, asked).await,
        Command::Billing(asked) => bills::run(&hostrix, out, asked).await,
        Command::Compliance { look } => security::compliance(&hostrix, out, look).await,
        Command::Vulnerabilities { app, action } => {
            security::vulnerabilities(&hostrix, out, app, action).await
        }
        Command::Sbom { app, build } => {
            security::document(&hostrix.build_sbom(&app, &build).await?, out)
        }
        Command::Provenance {
            app: Some(app),
            build,
            ..
        } => security::document(&hostrix.build_provenance(&app, &build).await?, out),
        Command::Provenance { app: None, .. } => {
            out.show(&hostrix.provenance_key().await?, |key| key.pem.clone())
        }
        Command::Keys { action } => identities::server_keys(&hostrix, out, action).await,
        Command::AccessRules { action } => identities::rules(&hostrix, out, action).await,
        Command::Whoami => out.show(&hostrix.me().await?, |me| {
            format!(
                "{} <{}>, {} (by {})\n",
                me.user.name, me.user.email, me.user.role, me.via
            )
        }),
        Command::Apps => out.show(&hostrix.apps().await?, |apps| {
            if apps.is_empty() {
                return "No application yet: hostrix create <name>\n".into();
            }
            let rows: Vec<Vec<String>> = apps
                .iter()
                .map(|a| {
                    vec![
                        a.name.clone(),
                        or_dash(a.repository.as_deref()),
                        a.branch.clone(),
                        or_dash(a.mode.as_deref()),
                        or_dash(a.stack.as_deref()),
                    ]
                })
                .collect();
            table(&["NAME", "REPOSITORY", "BRANCH", "MODE", "STACK"], &rows)
        }),
        Command::App { app } => out.show(&hostrix.app(&app).await?, |detail| {
            let a = &detail.app;
            let mut text = format!(
                "{} ({})\n  repository  {}\n  branch      {}{}\n  mode        {}\n",
                a.name,
                a.id,
                or_dash(a.repository.as_deref()),
                a.branch,
                if a.auto_deploy {
                    ", deployed on push"
                } else {
                    ""
                },
                or_dash(a.mode.as_deref()),
            );
            if let Some(its) = &detail.image {
                text.push_str(&format!("  image       {}\n", its.image));
            }
            for environment in &detail.environments {
                text.push_str(&format!(
                    "  {:<11} {}\n",
                    environment.name,
                    environment
                        .current_release
                        .as_deref()
                        .unwrap_or("nothing deployed")
                ));
            }
            for domain in &detail.domains {
                text.push_str(&format!(
                    "  domain      {}{}\n",
                    domain.hostname,
                    if domain.verified {
                        ""
                    } else {
                        " (not verified)"
                    }
                ));
            }
            text
        }),
        Command::Create {
            name,
            repository,
            branch,
            no_auto_deploy,
            image,
            port,
            keep,
        } => {
            let of = |image| AppImage {
                image,
                port,
                folders: keep,
            };
            let new = NewApp {
                image: image.map(of),
                repository,
                branch,
                auto_deploy: no_auto_deploy.then_some(false),
                ..NewApp::named(name)
            };
            out.show(&hostrix.create_app(&new).await?, |app| {
                format!("{} is made ({})\n", app.name, app.id)
            })
        }
        Command::Image {
            app,
            image,
            port,
            keep,
        } => {
            let image = AppImage {
                image,
                port,
                folders: keep,
            };
            out.show(&hostrix.set_image(&app, &image).await?, |app| {
                format!(
                    "{} is deployed from {} from now on\n",
                    app.name, image.image
                )
            })
        }
        Command::Set {
            app,
            branch,
            auto_deploy,
            mode,
            rename,
        } => {
            let change = AppChange {
                name: rename,
                branch,
                auto_deploy,
                mode,
            };
            if change == AppChange::default() {
                return Err(Failure::usage(
                    "nothing to change: --branch, --auto-deploy, --mode or --rename",
                ));
            }
            out.show(&hostrix.update_app(&app, &change).await?, |app| {
                format!("{} is changed\n", app.name)
            })
        }
        Command::Delete { app, confirm } => {
            hostrix.delete_app(&app, &confirm).await?;
            out.show(&json!({ "deleted": app }), |_| {
                format!("{app} is deleted\n")
            })
        }
        Command::Deploy {
            app,
            env,
            commit,
            rebuild,
            wait,
            timeout,
        } => {
            deploy(
                &hostrix,
                out,
                (&app, &env),
                commit.as_deref(),
                rebuild,
                wait.then_some(timeout),
            )
            .await
        }
        Command::Send(asked) => sending::run(&hostrix, out, asked).await,
        Command::Deployments { app, limit } => {
            out.show(&hostrix.deployments(&app, limit).await?, |deployments| {
                let rows: Vec<Vec<String>> = deployments
                    .iter()
                    .map(|d| {
                        vec![
                            day_time(d.created_at),
                            d.status.clone(),
                            d.trigger.clone(),
                            d.commit.chars().take(10).collect(),
                            or_dash(d.error.as_deref()),
                        ]
                    })
                    .collect();
                table(&["WHEN (UTC)", "STATUS", "BY", "COMMIT", "ERROR"], &rows)
            })
        }
        Command::Releases { app, limit } => {
            out.show(&hostrix.releases(&app, limit).await?, |releases| {
                let rows: Vec<Vec<String>> = releases
                    .iter()
                    .map(|r| {
                        vec![
                            format!("v{}", r.version),
                            if r.current { "live" } else { "" }.to_owned(),
                            day_time(r.created_at),
                            match &r.blocked {
                                Some(why) => format!("cannot go back: {why}"),
                                None => String::new(),
                            },
                        ]
                    })
                    .collect();
                table(&["VERSION", "", "MADE (UTC)", ""], &rows)
            })
        }
        Command::Rollback {
            app,
            version,
            force,
        } => out.show(&hostrix.rollback(&app, version, force).await?, |back| {
            format!("{app} goes back to v{}\n", back.to_version)
        }),
        Command::Call(asked) => executions::call(&hostrix, out, asked).await,
        Command::Run(asked) => executions::run_once(&hostrix, out, asked).await,
        Command::Executions(asked) => executions::run(&hostrix, out, asked).await,
        Command::Triggers { app } => executions::triggers(&hostrix, out, &app).await,
        Command::Restart { app } => out.show(&hostrix.restart(&app).await?, |restarting| {
            format!("{app} starts again (v{})\n", restarting.version)
        }),
        Command::Recommendations {
            number,
            all,
            action,
        } => advice::recommendations(&hostrix, out, number, all, action).await,
        Command::Forecast { app, env } => advice::forecast(&hostrix, out, &app, &env).await,
        Command::Estimate {
            app,
            env,
            instances,
            memory_mib,
            cpu_millis,
        } => {
            let with = Scale {
                instances,
                memory_mib,
                cpu_millis,
            };
            advice::estimate(&hostrix, out, &app, &env, &with).await
        }
        Command::Simulate(tried) => advice::simulate(&hostrix, out, tried).await,
        Command::Close { app, env, message } => {
            let closed = hostrix.close_site(&app, &env, &message).await?;
            out.show(&closed, |_| {
                format!(
                    "{app} ({env}) is closed for works: `hostrix open {app}` when they are over\n"
                )
            })
        }
        Command::Open { app, env } => {
            hostrix.open_site(&app, &env).await?;
            out.show(&serde_json::json!({ "open": true }), |_| {
                format!("{app} ({env}) is open\n")
            })
        }
        Command::Lock { app, env } => {
            let password = ask("The password its visitors will type", true)?;
            let locked = hostrix.lock_site(&app, &env, &password).await?;
            out.show(&locked, |_| {
                format!(
                    "{app} ({env}) asks its visitors for this password: `hostrix unlock {app}` \
                     to ask for none\n"
                )
            })
        }
        Command::Hook { app, env, remove } => {
            if remove {
                hostrix.remove_deploy_hook(&app, &env).await?;
                return out.show(&serde_json::json!({ "hook": false }), |_| {
                    format!("no address deploys {app} ({env}) any more\n")
                });
            }
            let hook = hostrix.add_deploy_hook(&app, &env).await?;
            let base = hostrix.address().trim_end_matches('/');
            out.show(&hook, |hook| {
                let here = format!("{base}/v1/hooks/{}", hook.token);
                format!(
                    "{}\nA POST there builds {app} ({env}) again and deploys it. It is not shown \
                     again.\n",
                    hook.url.as_ref().unwrap_or(&here)
                )
            })
        }
        Command::Unlock { app, env } => {
            hostrix.unlock_site(&app, &env).await?;
            out.show(&serde_json::json!({ "locked": false }), |_| {
                format!("{app} ({env}) asks its visitors for no password\n")
            })
        }
        Command::Scale {
            app,
            env,
            instances,
            memory_mib,
            cpu_millis,
        } => {
            let scale = Scale {
                instances,
                memory_mib,
                cpu_millis,
            };
            if scale == Scale::default() {
                return Err(Failure::usage(
                    "nothing to change: --instances, --memory-mib or --cpu-millis",
                ));
            }
            out.show(&hostrix.scale(&app, &env, &scale).await?, |_| {
                format!("{app} ({env}) is being scaled\n")
            })
        }
        Command::Logs {
            app,
            follow,
            grep,
            instance,
            limit,
        } => {
            let which = LogQuery {
                contains: grep,
                instance,
                limit,
                ..LogQuery::default()
            };
            logs(&hostrix, out, &app, &which, follow).await
        }
        Command::LogsTo {
            address,
            app,
            headers,
            remove,
        } => {
            let app = app.as_deref();
            let now = match address {
                Some(address) => {
                    let mut opens = std::collections::BTreeMap::new();
                    for header in headers {
                        let (name, value) = match header.split_once('=') {
                            Some((name, value)) => (name.to_owned(), value.to_owned()),
                            None => (header.clone(), ask(&header, true)?),
                        };
                        opens.insert(name, value);
                    }
                    hostrix.send_logs(app, &address, &opens).await?
                }
                None if remove => hostrix.keep_logs_here(app).await?,
                None => hostrix.log_destination(app).await?,
            };
            out.show(&now, |now| logs_to(now, app))
        }
        Command::Env {
            app,
            project: true,
            action,
            ..
        } => shared(&hostrix, out, &app, action).await,
        Command::Env {
            app, env, action, ..
        } => variables(&hostrix, out, &app, &env, action).await,
        Command::Domains { app, action } => domains(&hostrix, out, &app, action).await,
        Command::Backups { app, action } => backups(&hostrix, out, &app, action).await,
        Command::Volumes { app, action } => taken::volumes(&hostrix, out, &app, action).await,
        Command::Updates => out.show(&hostrix.updates().await?, updates_text),
        Command::Plugins { action } => plugins::plugins(&hostrix, out, action).await,
        Command::Recovery {
            app,
            rpo,
            rto,
            as_server,
        } => recovery(&hostrix, out, app.as_deref(), (rpo, rto), as_server).await,
        Command::Status => {
            let status = hostrix.status().await?;
            out.show(&status, |status| {
                let rows: Vec<Vec<String>> = status
                    .checks
                    .iter()
                    .map(|c| vec![c.level.clone(), c.subject.clone(), c.message.clone()])
                    .collect();
                format!(
                    "{}\n{}",
                    status.level,
                    table(&["LEVEL", "WHAT", "FOUND"], &rows)
                )
            })?;
            if status.level == "critical" {
                return Err(Failure {
                    code: WRONG,
                    message: format!(
                        "{} thing(s) critical",
                        status
                            .checks
                            .iter()
                            .filter(|c| c.level == "critical")
                            .count()
                    ),
                });
            }
            Ok(())
        }
        Command::Incident { number, action } => {
            incidents::incident(&hostrix, out, number, action).await
        }
        Command::Approvals => incidents::approvals(&hostrix, out).await,
        Command::Incidents { app, open, limit } => {
            let which = IncidentQuery { app, open, limit };
            out.show(&hostrix.incidents(&which).await?, |incidents| {
                if incidents.is_empty() {
                    return "No incident.\n".into();
                }
                let rows: Vec<Vec<String>> = incidents
                    .iter()
                    .map(|i| {
                        vec![
                            i.id.to_string(),
                            day_time(i.started_at),
                            match i.lasted_secs {
                                Some(secs) => format!("{} min", secs / 60),
                                None => "going on".into(),
                            },
                            i.level.clone(),
                            i.subject.clone(),
                            i.message.clone(),
                        ]
                    })
                    .collect();
                table(
                    &["N°", "BEGAN (UTC)", "LASTED", "LEVEL", "WHAT", "FOUND"],
                    &rows,
                )
            })
        }
        Command::Nodes => out.show(&hostrix.nodes().await?, |nodes| {
            if nodes.is_empty() {
                return "No node: one server.\n".into();
            }
            let rows: Vec<Vec<String>> = nodes
                .iter()
                .map(|n| {
                    vec![
                        n.name.clone(),
                        n.state.clone(),
                        n.instances.to_string(),
                        n.last_seen_at.map_or_else(|| "never".into(), day_time),
                        or_dash(n.held.as_deref()),
                    ]
                })
                .collect();
            table(
                &["NAME", "STATE", "INSTANCES", "LAST SEEN (UTC)", "HELD"],
                &rows,
            )
        }),
        Command::Edges => edge::list(&hostrix, out).await,
        Command::Edge { app } => edge::of(&hostrix, out, &app).await,
        Command::Purge {
            app,
            paths,
            prefixes,
            tags,
        } => {
            let everything = paths.is_empty() && prefixes.is_empty() && tags.is_empty();
            let what = hostrix_sdk::models::Purge {
                everything,
                paths,
                prefixes,
                tags,
            };
            edge::purge(&hostrix, out, &app, &what).await
        }
        Command::Clusters(asked) => clusters::run(&hostrix, out, asked).await,
        Command::Machines(asked) => machines::run(&hostrix, out, asked).await,
        Command::Networks(asked) => networks::run(&hostrix, out, asked).await,
        Command::Disks(asked) => disks::run(&hostrix, out, asked).await,
        Command::Databases(asked) => databases::run(&hostrix, out, asked).await,
        Command::Services(asked) => services::run(&hostrix, out, asked).await,
        Command::Copies(asked) => copies::run(&hostrix, out, asked).await,
        Command::Buckets(asked) => buckets::run(&hostrix, out, asked).await,
        Command::Quorum(asked) => quorum::run(&hostrix, out, asked).await,
        Command::Regions { drain, reintegrate } => {
            for (region, drain) in [(drain, true), (reintegrate, false)] {
                if let Some(region) = region {
                    hostrix.drain_region(&region, drain).await?;
                }
            }
            out.show(&hostrix.regions().await?, |regions| regions_text(regions))
        }
        Command::Report {
            days,
            format,
            section,
        } => match format {
            Some(format) => write(
                &hostrix
                    .report_text(days, &format, section.as_deref())
                    .await?,
            ),
            None if out.json => out.show(&hostrix.report(days).await?, |_| String::new()),
            None => write(&hostrix.report_text(days, "markdown", None).await?),
        },
        Command::Doctor => doctor(session, &hostrix).await,
        Command::Api {
            method,
            path,
            data,
            query,
        } => {
            let body: Option<Value> = match data {
                Some(text) => Some(
                    serde_json::from_str(&text)
                        .map_err(|e| Failure::usage(format!("--data is not JSON: {e}")))?,
                ),
                None => None,
            };
            let mut pairs = Vec::new();
            for pair in &query {
                pairs.push(
                    pair.split_once('=').ok_or_else(|| {
                        Failure::usage(format!("--query {pair}: write name=value"))
                    })?,
                );
            }
            let answer: Value = hostrix
                .request(&method, &path, &pairs, body.as_ref())
                .await?;
            let mut text =
                serde_json::to_string_pretty(&answer).map_err(|e| Failure::usage(e.to_string()))?;
            text.push('\n');
            write(&text)
        }
    }
}

async fn deploy(
    hostrix: &Client,
    out: &Out,
    (app, env): (&str, &str),
    commit: Option<&str>,
    rebuild: bool,
    wait: Option<u64>,
) -> Done {
    // What was last, to tell the new one apart.
    let before = match wait {
        Some(_) => hostrix.deployments(app, Some(1)).await?.into_iter().next(),
        None => None,
    };
    let queued = hostrix.deploy(app, env, commit, rebuild).await?;
    let Some(timeout) = wait else {
        return out.show(&queued, |_| {
            format!("{app} ({env}) is queued for deployment; follow it with `hostrix deployments {app}`\n")
        });
    };
    let started = std::time::Instant::now();
    let mut step = -1;
    loop {
        let last = hostrix.deployments(app, Some(1)).await?.into_iter().next();
        if let Some(deployment) = last.filter(|d| before.as_ref().is_none_or(|b| b.id != d.id)) {
            if deployment.step != step {
                step = deployment.step;
                eprintln!("hostrix: {} (step {step})", deployment.status);
            }
            if deployment.is_over() {
                let failed = deployment.status != "succeeded";
                out.show(&deployment, |d| format!("{app} ({env}): {}\n", d.status))?;
                return if failed {
                    Err(Failure {
                        code: WRONG,
                        message: deployment
                            .error
                            .unwrap_or_else(|| format!("the deployment was {}", deployment.status)),
                    })
                } else {
                    Ok(())
                };
            }
        }
        if started.elapsed().as_secs() >= timeout {
            return Err(Failure {
                code: WRONG,
                message: format!("the deployment is not over after {timeout} seconds"),
            });
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

async fn logs(hostrix: &Client, out: &Out, app: &str, which: &LogQuery, follow: bool) -> Done {
    let lines = hostrix.logs(app, which).await?;
    if !follow {
        return out.show(&lines, |lines| lines.iter().map(log_line).collect());
    }
    // Followed: a line each, JSON or not, as they come.
    let said = |line: &LogLine| {
        if out.json {
            serde_json::to_string(line).map_or_else(|_| String::new(), |text| text + "\n")
        } else {
            log_line(line)
        }
    };
    let mut after = 0;
    for line in &lines {
        after = line.seq;
        write(&said(line))?;
    }
    let wanted = |line: &LogLine| {
        which
            .instance
            .as_ref()
            .is_none_or(|i| line.instance.as_ref() == Some(i))
            && which
                .contains
                .as_ref()
                .is_none_or(|text| line.line.to_lowercase().contains(&text.to_lowercase()))
    };
    loop {
        for line in hostrix.follow_logs(app, after, 20).await? {
            after = line.seq;
            if wanted(&line) {
                write(&said(&line))?;
            }
        }
    }
}

async fn backups(hostrix: &Client, out: &Out, app: &str, action: Option<BackupAction>) -> Done {
    match &action {
        Some(BackupAction::Restorable) => {
            return out.show(&hostrix.restorable(app).await?, |found| {
                if found.is_empty() {
                    return "No backup on the destinations yet.\n".into();
                }
                let rows: Vec<Vec<String>> = found
                    .iter()
                    .map(|r| {
                        vec![
                            day_time(r.taken_at),
                            if r.server { "server" } else { "application" }.into(),
                            format!("{} KiB", r.bytes.div_ceil(1024)),
                            r.destinations.join(", "),
                            r.name.clone(),
                        ]
                    })
                    .collect();
                table(&["TAKEN (UTC)", "OF THE", "SIZE", "ON", "NAME"], &rows)
            });
        }
        Some(BackupAction::Check { backup }) => {
            let name = hostrix.check_app_backup(app, backup.as_deref()).await?;
            return out.show(&serde_json::json!({ "backup": name }), |_| {
                format!("{name} is being restored aside: hostrix backups {app}\n")
            });
        }
        Some(BackupAction::Restore {
            backup,
            volume,
            confirm,
        }) => {
            let begun = hostrix
                .restore_app(app, backup, volume.as_deref(), confirm)
                .await?;
            return out.show(&begun, |_| {
                format!("{app} is being restored: hostrix backups {app}\n")
            });
        }
        _ => {}
    }
    let known = hostrix.app_backups(app).await?;
    let mut policy = known.policy.clone();
    match action {
        None
        | Some(
            BackupAction::Check { .. } | BackupAction::Restorable | BackupAction::Restore { .. },
        ) => out.show(&known, |known| backups_text(app, known)),
        Some(BackupAction::Now) => out.show(&hostrix.back_up_app(app).await?, |_| {
            format!("{app} is being backed up: hostrix backups {app}\n")
        }),
        Some(BackupAction::Off) => {
            policy.enabled = false;
            out.show(&hostrix.set_backup_policy(app, &policy).await?, |_| {
                format!("{app} is left to the backups of the whole server\n")
            })
        }
        Some(BackupAction::Policy {
            every,
            last,
            daily,
            weekly,
            monthly,
            to,
        }) => {
            policy.enabled = true;
            policy.every_hours = every.unwrap_or(policy.every_hours);
            policy.keep_last = last.unwrap_or(policy.keep_last);
            policy.keep_daily = daily.unwrap_or(policy.keep_daily);
            policy.keep_weekly = weekly.unwrap_or(policy.keep_weekly);
            policy.keep_monthly = monthly.unwrap_or(policy.keep_monthly);
            if let Some(to) = to {
                policy.destinations = if to == ["all"] { Vec::new() } else { to };
            }
            out.show(&hostrix.set_backup_policy(app, &policy).await?, |set| {
                backups_text(app, set)
            })
        }
    }
}

/// The policy of an application, how it goes, and its backups.
fn backups_text(app: &str, known: &AppBackups) -> String {
    let policy = &known.policy;
    let mut text = if policy.enabled {
        let to = if policy.destinations.is_empty() {
            &known.destinations
        } else {
            &policy.destinations
        };
        format!(
            "{}: every {} h to {}; kept: the {} newest, {} day(s), {} week(s), {} month(s)\n",
            known.health,
            policy.every_hours,
            to.join(", "),
            policy.keep_last,
            policy.keep_daily,
            policy.keep_weekly,
            policy.keep_monthly
        )
    } else {
        format!(
            "off: only the backups of the whole server hold it (hostrix backups {app} policy)\n"
        )
    };
    if known.running {
        text.push_str("One is being made, or restored.\n");
    } else if let Some(next) = known.next_at {
        text.push_str(&format!("The next one: {} (UTC)\n", day_time(next)));
    }
    if let Some(error) = &known.error {
        text.push_str(&format!("The last one: {error}\n"));
    }
    if !known.backups.is_empty() {
        let rows: Vec<Vec<String>> = known
            .backups
            .iter()
            .map(|b| {
                vec![
                    day_time(b.taken_at),
                    format!("{} KiB", b.bytes.div_ceil(1024)),
                    b.destinations.join(", "),
                    b.name.clone(),
                ]
            })
            .collect();
        text.push_str(&table(&["TAKEN (UTC)", "SIZE", "ON", "NAME"], &rows));
    }
    if let Some(last) = known.checks.first() {
        text.push_str(&format!(
            "Checked {} (UTC), {} of {}: {}\n",
            day_time(last.checked_at),
            last.backup,
            last.destination,
            match &last.error {
                None => format!("restores ({} files, {} s)", last.files, last.took_secs),
                Some(error) => format!("{}, {error}", last.outcome),
            }
        ));
    }
    if let Some(last) = known.restores.first() {
        text.push_str(&format!(
            "Restored {} (UTC) from {}: {}\n",
            day_time(last.started_at),
            last.backup,
            match (&last.error, &last.before) {
                (Some(error), _) => format!("failed, {error}"),
                (None, Some(before)) => format!("done; what was there is in {before}"),
                (None, None) => "done".into(),
            }
        ));
    }
    text
}

/// The regions, one line for each zone and one for each machine under it.
fn regions_text(regions: &[Region]) -> String {
    let free = |room: &Room| {
        let (cores, memory) = (room.cpu_millis / 1000, room.memory_mib / 1024);
        format!("{cores} cores, {memory} GiB, {} GiB", room.disk_mib / 1024)
    };
    let mut rows = Vec::new();
    for region in regions {
        rows.push(vec![
            region.name.clone(),
            region.state.clone(),
            or_dash(region.country.as_deref()),
            free(&region.free),
            "-".into(),
        ]);
        let zones = region.zones.iter().map(|z| (z.name.as_str(), &z.nodes));
        let none = (!region.elsewhere.is_empty()).then_some(("(no zone)", &region.elsewhere));
        for (zone, nodes) in zones.chain(none) {
            for node in nodes {
                let made = node.machine.as_ref().map(|m| {
                    let memory = m.memory_mib / 1024;
                    format!("{} cores, {memory} GiB, {}", m.cores, m.system)
                });
                rows.push(vec![
                    format!("  {zone}/{}", node.name),
                    node.held.clone().unwrap_or_else(|| node.state.clone()),
                    "-".into(),
                    free(&node.capacity),
                    or_dash(made.as_deref()),
                ]);
            }
        }
    }
    table(&["REGION", "STATE", "COUNTRY", "FREE", "MACHINE"], &rows)
}

fn updates_text(updates: &Updates) -> String {
    let mut text = format!("HOSTRIX {}", updates.version);
    if !updates.signed {
        text.push_str("\nno key of the releases is known ([updates] public_keys)");
    }
    let Some(last) = &updates.preparation else {
        return text;
    };
    text.push_str(&format!(
        "\nupdate to {}: {}{}",
        last.version,
        last.phase,
        last.error
            .as_ref()
            .map(|why| format!(": {why}"))
            .unwrap_or_default()
    ));
    if let Some(backup) = &last.backup {
        text.push_str(&format!("\nbacked up first: {backup}"));
    }
    if !last.nodes.is_empty() {
        let rows: Vec<Vec<String>> = last
            .nodes
            .iter()
            .map(|step| {
                vec![
                    step.node.clone(),
                    step.from.clone().unwrap_or_else(|| "-".into()),
                    step.state.clone(),
                    step.note.clone().unwrap_or_default(),
                ]
            })
            .collect();
        text.push('\n');
        text.push_str(&table(&["NODE", "FROM", "STATE", "WHY"], &rows));
    }
    text
}

async fn recovery(
    hostrix: &Client,
    out: &Out,
    app: Option<&str>,
    (rpo, rto): (Option<u32>, Option<u32>),
    as_server: bool,
) -> Done {
    let Some(app) = app else {
        return out.show(&hostrix.recovery().await?, |found| {
            recovery_text(&found.server.iter().chain(&found.apps).collect::<Vec<_>>())
        });
    };
    let found = if as_server {
        hostrix.set_app_recovery(app, None, None).await?
    } else if rpo.is_some() || rto.is_some() {
        // What is not said stays as it is.
        let now = hostrix.app_recovery(app).await?;
        let kept = |own: bool, value: Option<i64>| {
            own.then(|| u32::try_from(value.unwrap_or(0)).unwrap_or(0))
        };
        hostrix
            .set_app_recovery(
                app,
                rpo.or(kept(now.rpo.own, now.rpo.objective_hours)),
                rto.or(kept(now.rto.own, now.rto.objective_minutes)),
            )
            .await?
    } else {
        hostrix.app_recovery(app).await?
    };
    out.show(&found, |found| recovery_text(&[found]))
}

/// What would be lost and how long it would take, a line each.
fn recovery_text(all: &[&Recovery]) -> String {
    let lasted = |secs: Option<i64>| match secs {
        None => "-".to_owned(),
        Some(s) if s >= 86_400 => format!("{} d {} h", s / 86_400, s % 86_400 / 3600),
        Some(s) if s >= 3600 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        Some(s) if s >= 60 => format!("{} min", s / 60),
        Some(s) => format!("{s} s"),
    };
    let allowed = |value: Option<i64>, unit: &str, met: Option<bool>| match (value, met) {
        (None, _) => "-".to_owned(),
        (Some(value), Some(false)) => format!("{value} {unit}, OVER"),
        (Some(value), _) => format!("{value} {unit}"),
    };
    let rows: Vec<Vec<String>> = all
        .iter()
        .map(|one| {
            vec![
                one.app.clone().unwrap_or_else(|| "(the server)".into()),
                lasted(one.rpo.now_secs),
                lasted(one.rpo.worst_secs),
                allowed(one.rpo.objective_hours, "h", one.rpo.met),
                lasted(one.rto.last_secs),
                allowed(one.rto.objective_minutes, "min", one.rto.met),
            ]
        })
        .collect();
    let head = [
        "WHAT",
        "LOST NOW",
        "AT WORST",
        "ALLOWED",
        "LAST RESTORE",
        "ALLOWED",
    ];
    table(&head, &rows)
}

/// What `action` asks to change.
fn variables_change(action: EnvAction) -> Result<VariablesChange, Failure> {
    let mut change = VariablesChange::default();
    match action {
        EnvAction::Set {
            variables,
            secret,
            plain,
            apply,
        } => {
            let one = variables.len() == 1;
            for variable in variables {
                let (name, value) = match variable.split_once('=') {
                    Some((name, value)) => (name.to_owned(), value.to_owned()),
                    None if one => {
                        let value = ask(&format!("Value of {variable}"), true)?;
                        (variable, value)
                    }
                    None => {
                        return Err(Failure::usage(format!(
                            "{variable}: NAME=value (a NAME alone is read on the input, by itself)"
                        )));
                    }
                };
                change.set.insert(name, value);
            }
            let names = change.set.keys().cloned().collect();
            if secret {
                change.secret = names;
            } else if plain {
                change.plain = names;
            }
            change.apply = apply;
        }
        EnvAction::Unset { names, apply } => {
            change.unset = names;
            change.apply = apply;
        }
        EnvAction::Import { file, apply } => {
            let text = if file.as_os_str() == "-" {
                std::io::read_to_string(std::io::stdin())
            } else {
                std::fs::read_to_string(&file)
            };
            let text = text.map_err(|e| Failure::usage(format!("{}: {e}", file.display())))?;
            change.dotenv = Some(text);
            change.apply = apply;
        }
        EnvAction::Apply => change.apply = true,
    }
    Ok(change)
}

/// `variables` as a table, or how to write the first with `command`.
fn variables_table(command: &str, variables: &[Variable]) -> String {
    if variables.is_empty() {
        return format!("No variable: {command} set NAME=value\n");
    }
    let rows: Vec<Vec<String>> = variables
        .iter()
        .map(|v| {
            let value = match &v.value {
                // On its line, whatever it holds.
                Some(value) => value.escape_debug().to_string().replace("\\\"", "\""),
                None if v.revoked => "(secret, revoked: set it again)".to_owned(),
                None if v.inherited => "(secret, of the application)".to_owned(),
                None => "(secret)".to_owned(),
            };
            let from = if v.shared { "the project" } else { "" };
            vec![v.name.clone(), value, from.to_owned()]
        })
        .collect();
    if rows.iter().all(|row| row[2].is_empty()) {
        let rows: Vec<Vec<String>> = rows.into_iter().map(|row| row[..2].to_vec()).collect();
        return table(&["NAME", "VALUE"], &rows);
    }
    table(&["NAME", "VALUE", "FROM"], &rows)
}

fn variables_text(app: &str, view: &Variables) -> String {
    let mut text = variables_table(&format!("hostrix env {app}"), &view.variables);
    if view.pending {
        text.push_str(&format!(
            "Changed since what runs was deployed: hostrix env {app} apply --env {}\n",
            view.environment
        ));
    }
    text
}

/// What a change did, name by name.
fn changes_text(set: &[String], unset: &[String], ignored: &[String]) -> String {
    let aside = "left aside (HOSTRIX sets it, or a secret without a value)";
    let mut text = String::new();
    for (what, names) in [("set", set), ("unset", unset), (aside, ignored)] {
        if !names.is_empty() {
            text.push_str(&format!("{what}: {}\n", names.join(", ")));
        }
    }
    text
}

async fn variables(
    hostrix: &Client,
    out: &Out,
    app: &str,
    env: &str,
    action: Option<EnvAction>,
) -> Done {
    let Some(action) = action else {
        let view = hostrix.variables(app, env).await?;
        return out.show(&view, |view| variables_text(app, view));
    };
    let change = variables_change(action)?;
    let changed = hostrix.change_variables(app, env, &change).await?;
    out.show(&changed, |changed| {
        let mut text = changes_text(&changed.set, &changed.unset, &changed.ignored);
        text.push_str(&if changed.applied {
            format!("{app} ({env}) is being deployed again with them\n")
        } else {
            format!("used from the next deployment, or now: hostrix env {app} apply --env {env}\n")
        });
        text
    })
}

/// The variables that the project of `app` gives to all its applications.
async fn shared(hostrix: &Client, out: &Out, app: &str, action: Option<EnvAction>) -> Done {
    let at = hostrix.app(app).await?;
    let (Some(organization), Some(project)) = (at.organization, at.project) else {
        return Err(Failure::usage(format!(
            "{app} is in no project: its variables are its own"
        )));
    };
    let command = format!("hostrix env {app} --project");
    let Some(action) = action else {
        let view = hostrix.project_variables(&organization, &project).await?;
        return out.show(&view, |view| {
            let mut variables = view.variables.clone();
            // All of them are.
            variables.iter_mut().for_each(|one| one.shared = false);
            let mut text = variables_table(&command, &variables);
            text.push_str(&format!("Given to: {}\n", view.apps.join(", ")));
            if view.pending {
                text.push_str(&format!(
                    "Changed since what runs was deployed: {command} apply\n"
                ));
            }
            text
        });
    };
    let change = variables_change(action)?;
    let changed = hostrix
        .change_project_variables(&organization, &project, &change)
        .await?;
    out.show(&changed, |changed| {
        let mut text = changes_text(&changed.set, &changed.unset, &changed.ignored);
        let apps = changed.now.apps.join(", ");
        text.push_str(&if changed.applied {
            format!("deployed again with them: {apps}\n")
        } else {
            format!("used from the next deployment of each ({apps}), or now: {command} apply\n")
        });
        text
    })
}

async fn domains(hostrix: &Client, out: &Out, app: &str, action: Option<DomainAction>) -> Done {
    let checked = |checked: &hostrix_sdk::models::DomainChecked| {
        let domain = &checked.domain;
        if domain.verified {
            return format!("{} leads to {app}\n", domain.hostname);
        }
        let hint = checked
            .verification
            .as_ref()
            .and_then(|v| v.hint.clone())
            .unwrap_or_else(|| "point its DNS to the server".into());
        format!("{} is added, not verified yet: {hint}\n", domain.hostname)
    };
    match action {
        None => out.show(&hostrix.domains(app).await?, |domains| {
            if domains.is_empty() {
                return format!("No domain: hostrix domains {app} add <hostname>\n");
            }
            let rows: Vec<Vec<String>> = domains
                .iter()
                .map(|d| {
                    vec![
                        d.hostname.clone(),
                        if d.verified {
                            "verified"
                        } else {
                            "not verified"
                        }
                        .to_owned(),
                        d.tls.clone(),
                        d.tls_expires_at.map_or_else(String::new, day_time),
                        d.forwards_to.clone().unwrap_or_default(),
                    ]
                })
                .collect();
            let columns = ["DOMAIN", "DNS", "CERTIFICATE", "ENDS (UTC)", "SENDS TO"];
            table(&columns, &rows)
        }),
        Some(DomainAction::Add {
            hostname,
            env,
            forward_to,
        }) => {
            let (env, to) = (env.as_deref(), forward_to.as_deref());
            out.show(&hostrix.add_domain(app, &hostname, env, to).await?, checked)
        }
        Some(DomainAction::Forward { hostname, to }) => {
            hostrix
                .forward_domain(app, &hostname, to.as_deref())
                .await?;
            out.show(&json!({ "hostname": hostname, "to": to }), |_| match &to {
                Some(to) => format!("{hostname} sends its visitors to {to}\n"),
                None => format!("{hostname} shows {app} itself\n"),
            })
        }
        Some(DomainAction::Verify { hostname }) => {
            out.show(&hostrix.verify_domain(app, &hostname).await?, checked)
        }
        Some(DomainAction::Remove { hostname }) => {
            hostrix.remove_domain(app, &hostname).await?;
            out.show(&json!({ "removed": hostname }), |_| {
                format!("{hostname} no longer leads to {app}\n")
            })
        }
    }
}

/// `hostrix doctor`: whether this computer can speak to the server, and
/// how the server is. What is wrong on the machine of the server itself is
/// examined there, by `hostrixd --doctor`.
async fn doctor(session: &Session, hostrix: &Client) -> Done {
    use std::os::unix::fs::PermissionsExt;
    let mut findings: Vec<Value> = Vec::new();
    let mut say = |verdict: &str, what: &str, message: String| {
        findings.push(json!({ "what": what, "verdict": verdict, "message": message }));
    };
    // The file that holds the tokens.
    if let Some(file) = session.file.as_ref().filter(|file| file.exists()) {
        let open = std::fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o077 != 0);
        if open {
            say(
                "problem",
                "file",
                format!(
                    "{} holds tokens and other users may read it: chmod 600 it",
                    file.display()
                ),
            );
        } else {
            say("ok", "file", format!("{} is yours alone", file.display()));
        }
    }
    if hostrix.address().starts_with("http://") {
        say(
            "warning",
            "address",
            format!("{} is reached without TLS", hostrix.address()),
        );
    } else {
        say("ok", "address", hostrix.address().to_owned());
    }
    match hostrix.health().await {
        Ok(health) if health.status == "ok" => say("ok", "server", "answers".into()),
        Ok(health) => say(
            "problem",
            "server",
            format!(
                "answers, {}: its database is {}",
                health.status, health.database
            ),
        ),
        Err(error) => say("problem", "server", error.to_string()),
    }
    match hostrix.info().await {
        Ok(info) if info.version == env!("CARGO_PKG_VERSION") => {
            say(
                "ok",
                "versions",
                format!("hostrix and hostrixd {}", info.version),
            );
        }
        Ok(info) => say(
            "warning",
            "versions",
            format!(
                "hostrix is {}, hostrixd is {}: take the same",
                env!("CARGO_PKG_VERSION"),
                info.version
            ),
        ),
        Err(error) => say("problem", "versions", error.to_string()),
    }
    match hostrix.me().await {
        Ok(me) => say(
            "ok",
            "signed in",
            format!("as {} ({}), by {}", me.user.email, me.user.role, me.via),
        ),
        Err(error) => say("problem", "signed in", Failure::from(error).message),
    }
    // The token `hostrix login` made: how long it still holds.
    let known = session
        .chosen()
        .ok()
        .and_then(|name| session.servers.servers[name].token_id.clone());
    if let (Some(id), Ok(tokens)) = (known, hostrix.tokens().await)
        && let Some(ends) = tokens
            .iter()
            .find(|t| t.id == id)
            .and_then(|t| t.expires_at)
    {
        let days = (ends - chrono::Utc::now()).num_days();
        if days < 7 {
            say(
                "warning",
                "token",
                format!("ends in {days} day(s): sign in again with `hostrix login`"),
            );
        } else {
            say("ok", "token", format!("ends in {days} day(s)"));
        }
    }
    match hostrix.status().await {
        Ok(status) => {
            let troubles: Vec<String> = status
                .troubles()
                .map(|c| format!("{} ({})", c.subject, c.level))
                .collect();
            let verdict = match status.level.as_str() {
                "critical" => "problem",
                "warning" => "warning",
                _ => "ok",
            };
            say(
                verdict,
                "status",
                if troubles.is_empty() {
                    "everything is fine".into()
                } else {
                    format!("{}; see `hostrix status`", troubles.join(", "))
                },
            );
        }
        // Not everyone may read it: that is no trouble of the server.
        Err(Error::Api(problem)) if problem.status == 403 => {
            say("ok", "status", "not shown to this account".into());
        }
        Err(error) => say("problem", "status", error.to_string()),
    }
    let problems = findings
        .iter()
        .filter(|f| f["verdict"] == "problem")
        .count();
    session.out.show(&findings, |findings| {
        let mut text = String::new();
        for finding in findings {
            text.push_str(&format!(
                "{:<8} {}: {}\n",
                finding["verdict"].as_str().unwrap_or_default(),
                finding["what"].as_str().unwrap_or_default(),
                finding["message"].as_str().unwrap_or_default()
            ));
        }
        text.push_str("On the machine of the server itself: hostrixd --doctor\n");
        text
    })?;
    if problems > 0 {
        return Err(Failure {
            code: WRONG,
            message: format!("{problems} problem(s)"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_is_well_formed() {
        let code = roomy(|| {
            Cli::command().debug_assert();
            ExitCode::SUCCESS
        });
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn every_command_is_documented() {
        let code = roomy(|| {
            let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
            for language in ["en", "fr", "es"] {
                let page = std::fs::read_to_string(docs.join(language).join("cli.md")).unwrap();
                for command in Cli::command().get_subcommands() {
                    let name = command.get_name();
                    let there = page
                        .split('`')
                        .any(|code| code.split([' ', '[']).any(|word| word == name));
                    assert!(there, "docs/{language}/cli.md says nothing of {name}");
                }
            }
            ExitCode::SUCCESS
        });
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn an_update_says_what_it_did_and_where_it_stopped() {
        let mut updates: Updates = serde_json::from_value(serde_json::json!({
            "version": "1.0.0", "signed": false, "preparation": null
        }))
        .unwrap();
        let text = updates_text(&updates);
        assert!(text.starts_with("HOSTRIX 1.0.0\nno key"), "{text}");
        updates.signed = true;
        updates.preparation = serde_json::from_value(serde_json::json!({
            "version": "1.1.0", "phase": "failed", "signed": true,
            "backup": "hostrix-1.hxb",
            "nodes": [
                { "node": "paris-1", "from": "1.0.0", "state": "updated", "note": null },
                { "node": "paris-2", "from": null, "state": "failed", "note": "not back" }
            ],
            "error": "paris-2 is not back",
            "started_at": "2026-12-22T10:00:00Z", "ended_at": "2026-12-22T10:05:00Z"
        }))
        .unwrap();
        let text = updates_text(&updates);
        for part in [
            "update to 1.1.0: failed: paris-2 is not back",
            "backed up first: hostrix-1.hxb",
            "paris-1",
            "not back",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert!(!text.contains("no key"), "{text}");
    }

    #[test]
    fn a_table_is_as_wide_as_what_it_holds() {
        let text = table(
            &["NAME", "STATE", "NOTE"],
            &[
                vec!["shop".into(), "live".into(), "fine".into()],
                vec!["a-longer-name".into(), "é".into(), String::new()],
            ],
        );
        assert_eq!(
            text,
            "NAME           STATE  NOTE\nshop           live   fine\na-longer-name  é      \n"
        );
        assert_eq!(or_dash(None), "-");
    }

    #[test]
    fn what_the_api_refused_decides_the_exit_code() {
        let refused = |status: u16| {
            Failure::from(Error::Api(hostrix_sdk::Problem {
                status,
                code: "x".into(),
                title: "Refused".into(),
                detail: None,
                retryable: false,
                request_id: Some("req-1".into()),
            }))
        };
        assert_eq!(refused(401).code, REFUSED_WHO);
        assert!(refused(401).message.contains("hostrix login"));
        assert_eq!(refused(403).code, REFUSED_WHO);
        assert_eq!(refused(404).code, NOT_FOUND);
        assert_eq!(refused(400).code, REFUSED);
        assert_eq!(refused(409).code, REFUSED);
        assert_eq!(refused(503).code, UNREACHED);
        assert!(refused(500).message.contains("request req-1"));
        assert!(!refused(404).message.contains("req-1"));
        assert_eq!(
            Failure::from(Error::Transport("down".into())).code,
            UNREACHED
        );
        assert_eq!(Failure::from(Error::Address("odd".into())).code, USAGE);
    }
}
