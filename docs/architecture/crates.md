# The crates of HOSTRIX

The workspace holds 68 crates (`crates/`) and five programs (`apps/`):
`hostrixd`, the daemon, `hostrix-agent`, the root agent, `hostrix-node`,
a remote node, `hostrix-cli`, the command line `hostrix`, and `hostrix-app`,
the dashboard in a window of its own. This page is the
review of roadmap 21.1: what each one is for, what it depends on, who uses it,
and what should change. `apps/hostrixd/tests/crates.rs` checks it against the
`Cargo.toml` files on every run; after a change, the table is written again
with `UPDATE_CRATES_DOC=1 cargo test -p hostrixd --test crates`.

## Layers

Each crate sits in one layer. A crate may use the layers above it in this
table, and its own; its tests may reach any layer. No dependency of any kind,
tests included, may form a cycle. `apps/hostrixd/tests/crates.rs` checks both
on every run, in the CI too.

| Layer | Crates |
| --- | --- |
| Foundation | `hostrix-core`, `hostrix-contracts`, `hostrix-agent-protocol`, `hostrix-config`, `hostrix-events`, `hostrix-tasks`, `hostrix-scheduler`, `hostrix-testkit`, `hostrix-update`, `hostrix-plugin-protocol` |
| Data | `hostrix-database`, `hostrix-objects`, `hostrix-storage`, `hostrix-secrets`, `hostrix-security`, `hostrix-billing` |
| Detection and build | `hostrix-detector`, `hostrix-manifest`, `hostrix-dependency`, `hostrix-build`, `hostrix-build-isolation`, `hostrix-artifacts`, `hostrix-buildpacks`, `hostrix-templates` |
| Sources | `hostrix-git`, `hostrix-github`, `hostrix-webhooks`, `hostrix-repository` |
| Runtime | `hostrix-compute`, `hostrix-process`, `hostrix-runtime`, `hostrix-native`, `hostrix-container`, `hostrix-supervisor`, `hostrix-health`, `hostrix-functions` |
| Network | `hostrix-ssl`, `hostrix-proxy`, `hostrix-proxy-ha`, `hostrix-domains`, `hostrix-network`, `hostrix-firewall` |
| Delivery | `hostrix-databases`, `hostrix-release`, `hostrix-rollback`, `hostrix-deploy`, `hostrix-nodes`, `hostrix-quorum`, `hostrix-executions`, `hostrix-marketplace` |
| Recovery | `hostrix-snapshot`, `hostrix-backup`, `hostrix-recovery` |
| Observability | `hostrix-logs`, `hostrix-metrics`, `hostrix-monitor`, `hostrix-healing`, `hostrix-alerts`, `hostrix-traces`, `hostrix-plugins` |
| Interfaces | `hostrix-oidc`, `hostrix-auth`, `hostrix-permissions`, `hostrix-api`, `hostrix-dashboard`, `hostrix-sdk`, `hostrix-mobile-core` |
| Quality | `hostrix-fuzz` |
| Programs | `hostrixd`, `hostrix-agent`, `hostrix-node`, `hostrix-cli`, `hostrix-app` |

Every dependency of the workspace follows this order today. Two of them set it:
`hostrix-repository` reads the manifest of a checkout (so Sources come after
Detection), and `hostrix-snapshot` freezes the containers while it archives
(so snapshots and backups form their own layer, Recovery, after the runtime
and the delivery, as the Recovery Plane of the 2.0 specification). A third
follows it: `hostrix-plugins` holds the registry of what is built in, so it
sits in the first layer that may name an alert channel, a backup destination
and an issuer of certificates together.

## Planes

The layers say in what order the crates are built; the planes say what each
one is for once it runs. HOSTRIX has six. On one server they run together, in
`hostrixd`; on several they part.

| Plane | Crates |
| --- | --- |
| Global Control | `hostrix-alerts`, `hostrix-api`, `hostrix-billing`, `hostrix-dashboard`, `hostrix-mobile-core`, `hostrix-plugins`, `hostrix-quorum`, `hostrix-sdk` |
| Regional Control | `hostrix-deploy`, `hostrix-executions`, `hostrix-github`, `hostrix-healing`, `hostrix-marketplace`, `hostrix-monitor`, `hostrix-nodes`, `hostrix-recovery`, `hostrix-release`, `hostrix-repository`, `hostrix-rollback`, `hostrix-templates`, `hostrix-webhooks` |
| Security | `hostrix-auth`, `hostrix-build-isolation`, `hostrix-oidc`, `hostrix-permissions`, `hostrix-secrets`, `hostrix-security` |
| Compute | `hostrix-build`, `hostrix-buildpacks`, `hostrix-compute`, `hostrix-container`, `hostrix-dependency`, `hostrix-detector`, `hostrix-functions`, `hostrix-git`, `hostrix-health`, `hostrix-logs`, `hostrix-manifest`, `hostrix-metrics`, `hostrix-native`, `hostrix-process`, `hostrix-runtime`, `hostrix-supervisor`, `hostrix-traces` |
| Data | `hostrix-artifacts`, `hostrix-backup`, `hostrix-database`, `hostrix-databases`, `hostrix-objects`, `hostrix-snapshot`, `hostrix-storage` |
| Network & Edge | `hostrix-domains`, `hostrix-firewall`, `hostrix-network`, `hostrix-proxy`, `hostrix-proxy-ha`, `hostrix-ssl` |
| Shared | `hostrix-agent-protocol`, `hostrix-config`, `hostrix-contracts`, `hostrix-core`, `hostrix-events`, `hostrix-fuzz`, `hostrix-plugin-protocol`, `hostrix-scheduler`, `hostrix-tasks`, `hostrix-testkit`, `hostrix-update` |

One rule holds them, `hostrix_contracts::cloud::Plane::may_use`: **nothing that
serves needs what decides**. Security, Compute, Data and Network & Edge use
neither control plane, and Regional Control does not use the Global one. That is
what lets an application go on when a control plane is lost. What is shared uses
no plane at all. The programs (`apps/`) assemble the planes, and `hostrix-fuzz`
tries them all: the rule is not for them. `apps/hostrixd/tests/crates.rs` checks
it on every run.

A crate is added only when none has the responsibility already: the regions, the
resources and the quotas of phase 34 are in `hostrix-contracts` (the rules),
`hostrix-database` (where they are kept), `hostrix-testkit` (their simulator) and
`hostrix-api`.

## Every crate

<!-- generated: crates -->

| Crate | What it does | Depends on | Used by |
| --- | --- | --- | --- |
| `hostrix-agent-protocol` | versioned messages between the Control Plane and its nodes, sequenced, authenticated, never replayed, over mutual TLS | `contracts`, `core` | `agent`, `api`, `fuzz`, `healing`, `node`, `nodes`, `quorum`, `hostrixd` |
| `hostrix-alerts` | rules, notifications by e-mail (SMTP) and webhook (JSON signed, Slack, Discord) and on the devices of people (Web Push), cooldown, retries, history | `contracts`, `core`, `database`, `events` | `api`, `plugins`, `hostrixd` |
| `hostrix-api` | Paquets server, uniform JSON errors, versioned routes | `agent-protocol`, `alerts`, `artifacts`, `auth`, `backup`, `billing`, `compute`, `contracts`, `core`, `database`, `databases`, `dependency`, `domains`, `events`, `executions`, `git`, `github`, `healing`, `logs`, `manifest`, `marketplace`, `metrics`, `monitor`, `network`, `nodes`, `objects`, `oidc`, `permissions`, `plugins`, `quorum`, `release`, `repository`, `rollback`, `secrets`, `security`, `storage`, `templates`, `traces`, `update`, `webhooks` | `fuzz`, `hostrixd` |
| `hostrix-artifacts` | versioned per application, SHA-256 verified before deploying, kept as a retention says, shared between nodes | `contracts`, `core` | `api`, `buildpacks`, `deploy`, `monitor`, `node`, `nodes`, `quorum`, `hostrixd` |
| `hostrix-auth` | Argon2id passwords, sessions, revocable API tokens | `contracts`, `core`, `database`, `permissions` | `api`, `fuzz`, `hostrixd` |
| `hostrix-backup` | snapshots packed, encrypted by chunks, sent to folders or S3 (Cloudflare R2) buckets on a schedule, a policy of its own for an application, short and long retention, fetched back | `contracts`, `core`, `database`, `snapshot`, `storage` | `api`, `monitor`, `plugins`, `hostrixd` |
| `hostrix-billing` | what was used, resource by resource, and what it costs | `contracts`, `core`, `database` | `api`, `hostrixd` |
| `hostrix-build` | a pipeline of steps, the live log, the duration of each step | `contracts`, `core` | `build-isolation`, `buildpacks`, `deploy`, `hostrixd` |
| `hostrix-build-isolation` | a bubblewrap sandbox (namespaces, seccomp, read-only system, network cut on demand) and limits in cgroups delegated by systemd | `build`, `contracts`, `core` | `container`, `plugins`, `hostrixd` |
| `hostrix-buildpacks` | one per language, from the final plan to the steps of a native build | `artifacts`, `build`, `contracts`, `core`, `dependency`, `manifest` | `deploy`, `hostrixd` |
| `hostrix-compute` | virtual machines made from a catalogue of Linux images, brought to what their owner wants by what runs them (QEMU, a provider of servers, a simulator) | `contracts`, `dependency` | `api`, `hostrixd` |
| `hostrix-config` | hostrix.toml and HOSTRIX_* variables, with defaults and validation | `contracts`, `core` | `agent`, `healing`, `plugins`, `proxy-ha`, `hostrixd` |
| `hostrix-container` | the Docker Engine API on its socket (no CLI), images, containers, networks, and the container runtime | `build-isolation`, `contracts`, `core`, `dependency`, `manifest`, `storage` | `databases`, `deploy`, `metrics`, `node`, `recovery`, `snapshot`, `hostrixd` |
| `hostrix-contracts` | what the domains exchange (the model, the events) and the interfaces between the layers | `core` | `agent`, `agent-protocol`, `alerts`, `api`, `artifacts`, `auth`, `backup`, `billing`, `build`, `build-isolation`, `buildpacks`, `compute`, `config`, `container`, `database`, `databases`, `dependency`, `deploy`, `detector`, `domains`, `events`, `executions`, `firewall`, `functions`, `git`, `github`, `healing`, `health`, `logs`, `manifest`, `marketplace`, `metrics`, `monitor`, `native`, `network`, `node`, `nodes`, `objects`, `oidc`, `permissions`, `plugins`, `process`, `proxy`, `proxy-ha`, `quorum`, `recovery`, `release`, `repository`, `rollback`, `runtime`, `scheduler`, `secrets`, `security`, `snapshot`, `ssl`, `storage`, `supervisor`, `tasks`, `templates`, `testkit`, `traces`, `update`, `webhooks`, `hostrixd` |
| `hostrix-core` | the fundamentals, the error type, the identifiers, the clock and secrets kept out of logs | — | `agent`, `agent-protocol`, `alerts`, `api`, `artifacts`, `auth`, `backup`, `billing`, `build`, `build-isolation`, `buildpacks`, `cli`, `config`, `container`, `contracts`, `database`, `databases`, `dependency`, `deploy`, `detector`, `domains`, `events`, `executions`, `firewall`, `fuzz`, `git`, `github`, `healing`, `health`, `logs`, `manifest`, `marketplace`, `metrics`, `monitor`, `native`, `network`, `node`, `nodes`, `objects`, `oidc`, `permissions`, `plugin-protocol`, `plugins`, `process`, `proxy`, `proxy-ha`, `quorum`, `recovery`, `release`, `repository`, `rollback`, `runtime`, `scheduler`, `secrets`, `security`, `snapshot`, `ssl`, `storage`, `supervisor`, `tasks`, `testkit`, `traces`, `webhooks`, `hostrixd` |
| `hostrix-dashboard` | an Egui application compiled to WebAssembly, served by hostrixd | — | `app` |
| `hostrix-database` | nuage embedded and encrypted, its models and migrations | `contracts`, `core` | `alerts`, `api`, `auth`, `backup`, `billing`, `deploy`, `domains`, `executions`, `fuzz`, `healing`, `marketplace`, `metrics`, `monitor`, `nodes`, `objects`, `permissions`, `plugins`, `quorum`, `recovery`, `release`, `rollback`, `secrets`, `security`, `snapshot`, `hostrixd` |
| `hostrix-databases` | PostgreSQL, MariaDB, MySQL, Valkey and Redis made, given to the applications of one organisation, looked after | `container`, `contracts`, `core`, `network`, `secrets` | `api`, `marketplace`, `node`, `hostrixd` |
| `hostrix-dependency` | the runtimes a project needs and the versions it asks for | `contracts`, `core` | `api`, `buildpacks`, `compute`, `container`, `deploy`, `node`, `nodes`, `hostrixd` |
| `hostrix-deploy` | from a push to a running application, each step recorded and published | `artifacts`, `build`, `buildpacks`, `container`, `contracts`, `core`, `database`, `dependency`, `detector`, `events`, `git`, `health`, `manifest`, `native`, `network`, `process`, `release`, `repository`, `rollback`, `runtime`, `secrets`, `security`, `storage`, `supervisor`, `templates` | `node`, `recovery`, `hostrixd` |
| `hostrix-detector` | what a project is (stack, framework, binary to run), why, and what it needs around it | `contracts`, `core` | `deploy`, `fuzz`, `manifest` |
| `hostrix-domains` | custom domains verified by DNS, automatic sub-domains under a base domain | `contracts`, `core`, `database` | `api`, `marketplace`, `hostrixd` |
| `hostrix-events` | a typed event bus, subscriptions by filter, a bounded history | `contracts`, `core` | `alerts`, `api`, `deploy`, `executions`, `github`, `healing`, `hostrixd` |
| `hostrix-executions` | queues, events, schedules and workflows, tried again until they succeed, their history kept | `contracts`, `core`, `database`, `events`, `release`, `scheduler` | `api`, `hostrixd` |
| `hostrix-firewall` | nftables rules (SSH, 80, 443), SSH rate limits and bans, rules between applications, changes checked and rolled back | `contracts`, `core` | `agent` |
| `hostrix-functions` | a WebAssembly component answering HTTP requests, each in an instance of its own, with its memory, its time and what it may reach counted; and serves the sites of plain files | `contracts` | `node`, `hostrixd` |
| `hostrix-fuzz` | what comes from outside (webhooks, manifests, API requests), given anything | `agent-protocol`, `api`, `auth`, `core`, `database`, `detector`, `manifest`, `plugin-protocol`, `update`, `webhooks` | — |
| `hostrix-git` | fetch a branch or a commit (gix, pure Rust) and write its tree | `contracts`, `core` | `api`, `deploy`, `repository` |
| `hostrix-github` | the GitHub App (JWT, installation tokens) and the API client | `contracts`, `core`, `events` | `api`, `repository`, `hostrixd` |
| `hostrix-healing` | from what is wrong to a diagnosis, and what a policy allows to repair by itself, asks a person, or leaves to one | `agent-protocol`, `config`, `contracts`, `core`, `database`, `events`, `logs`, `metrics`, `monitor`, `nodes`, `release`, `runtime` | `api`, `hostrixd` |
| `hostrix-health` | HTTP, TCP and command checks, time limits and thresholds, watched all along | `contracts`, `core`, `manifest`, `runtime` | `deploy` |
| `hostrix-logs` | the output of the instances collected per application, rotated and compressed, searched, followed live | `contracts`, `core`, `runtime` | `api`, `healing`, `hostrixd` |
| `hostrix-manifest` | the hostrix.toml of an application, read from its repository and checked; the needs proposed, then decided | `contracts`, `core`, `detector`, `scheduler` | `api`, `buildpacks`, `container`, `deploy`, `fuzz`, `health`, `release`, `repository`, `templates` |
| `hostrix-marketplace` | the services of the catalogue and of the publishers trusted, with their databases, updated with their data copied first, brought back, taken away whole | `contracts`, `core`, `database`, `databases`, `domains`, `secrets`, `storage`, `templates`, `update` | `api`, `hostrixd` |
| `hostrix-metrics` | CPU, memory, disk and network of the server and of each application, and the requests the proxy counted for each, sampled and kept a day, then hour by hour in the database, with what each environment is given against what its instances took | `container`, `contracts`, `core`, `database`, `runtime`, `storage` | `api`, `healing`, `monitor`, `node`, `hostrixd` |
| `hostrix-mobile-core` | what the iOS and Android clients share, without their screens (servers, sign-in kept in the safe of the device, one state, its actions) | `sdk` | — |
| `hostrix-monitor` | every kind of trouble in one report (processes, answers, load, disk, proxy, certificates, backups, corruption, nodes, the rules people add over a duration), alerts when it gets worse | `artifacts`, `backup`, `contracts`, `core`, `database`, `metrics`, `release`, `runtime`, `supervisor` | `api`, `healing`, `hostrixd` |
| `hostrix-native` | the start command of an artifact, with its variables, its log and a graceful stop | `contracts`, `core`, `process` | `agent`, `deploy`, `network`, `hostrixd` |
| `hostrix-network` | a stable service port per application, forwarded to its live instances, where each one is for the others, and which application may reach which | `contracts`, `core`, `native` | `api`, `databases`, `deploy`, `hostrixd` |
| `hostrix-nodes` | registered, authenticated by mutual TLS, their capacity and heartbeats followed, the lost ones found, their program updated one after the other | `agent-protocol`, `artifacts`, `contracts`, `core`, `database`, `dependency`, `update` | `api`, `healing`, `node`, `hostrixd` |
| `hostrix-objects` | files kept by name in buckets, encrypted, with their versions, for the programs that speak S3 | `contracts`, `core`, `database`, `secrets` | `api`, `hostrixd` |
| `hostrix-oidc` | authorization code, PKCE, ID tokens | `contracts`, `core` | `api`, `hostrixd` |
| `hostrix-permissions` | what each role may do, on the installation or on one thing | `contracts`, `core`, `database` | `api`, `auth` |
| `hostrix-plugin-protocol` | the signed package of a plugin, what it declares, and the messages it exchanges with hostrixd | `core`, `update` | `cli`, `fuzz`, `plugins` |
| `hostrix-plugins` | the registry of the adapters built in, and external plugins, signed, approved, isolated, revocable | `alerts`, `backup`, `build-isolation`, `config`, `contracts`, `core`, `database`, `plugin-protocol`, `ssl`, `update` | `api`, `hostrixd` |
| `hostrix-process` | signals to processes and groups, graceful stops, ports handed out automatically | `contracts`, `core` | `deploy`, `native`, `hostrixd` |
| `hostrix-proxy` | HTTP/1.1 and HTTP/2 (hyper), HTTPS (rustls, SNI), routing by domain, WebSockets, X-Forwarded headers, gzip, limits, requests counted by application | `contracts`, `core`, `ssl` | `node`, `proxy-ha`, `hostrixd` |
| `hostrix-proxy-ha` | hot reload of its configuration, process replaced on a shared port | `config`, `contracts`, `core`, `proxy`, `ssl` | `hostrixd` |
| `hostrix-quorum` | several global Control Planes that elect one leader (Raft) and keep a copy of its state, each in its own database | `agent-protocol`, `artifacts`, `contracts`, `core`, `database` | `api`, `hostrixd` |
| `hostrix-recovery` | after a restart, fails what was cut short, removes leftover containers and starts every current release again | `container`, `contracts`, `core`, `database`, `deploy` | `hostrixd` |
| `hostrix-release` | numbered per environment, their configuration frozen, fingerprinted and compared | `contracts`, `core`, `database`, `manifest` | `api`, `deploy`, `executions`, `healing`, `monitor`, `rollback` |
| `hostrix-repository` | the cache of fetched repositories, its cleanup and one lock per repository | `contracts`, `core`, `git`, `github`, `manifest` | `api`, `deploy`, `hostrixd` |
| `hostrix-rollback` | back to an earlier release, started again from its frozen configuration | `contracts`, `core`, `database`, `release` | `api`, `deploy` |
| `hostrix-runtime` | the common layer starting, stopping and following instances, native or container | `contracts`, `core` | `deploy`, `healing`, `health`, `logs`, `metrics`, `monitor`, `supervisor`, `hostrixd` |
| `hostrix-scheduler` | periodic jobs (cron expressions, intervals), never run twice at once | `contracts`, `core` | `executions`, `manifest`, `hostrixd` |
| `hostrix-sdk` | the Rust client of the API, typed (sign-in and tokens, applications, deployments, logs, monitoring, domains, nodes) | — | `cli`, `mobile-core` |
| `hostrix-secrets` | envelope encryption (XChaCha20-Poly1305), versions, master key rotation, values only for deployments | `contracts`, `core`, `database` | `api`, `databases`, `deploy`, `marketplace`, `objects`, `hostrixd` |
| `hostrix-security` | what a build is made of, its known vulnerabilities, its bill of materials and its provenance | `contracts`, `core`, `database` | `api`, `deploy`, `hostrixd` |
| `hostrix-snapshot` | the database and every volume at one moment, applications frozen while archived, checked and restorable | `container`, `contracts`, `core`, `database`, `storage` | `backup`, `hostrixd` |
| `hostrix-ssl` | Let's Encrypt (ACME, HTTP-01), certificate store, SNI resolver for rustls, automatic renewal | `contracts`, `core` | `node`, `plugins`, `proxy`, `proxy-ha`, `hostrixd` |
| `hostrix-storage` | persistent volumes per application, kept on the server, measured against a quota | `contracts`, `core` | `api`, `backup`, `container`, `deploy`, `marketplace`, `metrics`, `node`, `snapshot`, `hostrixd` |
| `hostrix-supervisor` | restarts crashed instances with a growing delay, detects crash loops | `contracts`, `core`, `runtime` | `deploy`, `monitor`, `hostrixd` |
| `hostrix-tasks` | a persistent queue of background work with priorities, cancellation, time limits and retries | `contracts`, `core` | `hostrixd` |
| `hostrix-templates` | projects ready to deploy (Rust, Node.js, Python, Go, PHP, static, Rythme), and the services of the catalogue | `contracts`, `manifest`, `update` | `api`, `cli`, `deploy`, `marketplace`, `hostrixd` |
| `hostrix-testkit` | temporary projects, a manual clock and fake layers (source, runtime, proxy, health) for the tests | `contracts`, `core` | — |
| `hostrix-traces` | the spans the proxy records of the requests, kept in memory, found by trace or by application, and exported to an OpenTelemetry collector (OTLP over HTTP) | `contracts`, `core` | `api`, `hostrixd` |
| `hostrix-update` | what one holds, its signature (Ed25519), what it goes with, where it is fetched from | `contracts` | `agent`, `api`, `cli`, `fuzz`, `marketplace`, `node`, `nodes`, `plugin-protocol`, `plugins`, `templates`, `hostrixd` |
| `hostrix-webhooks` | GitHub deliveries, their HMAC signature and their identity | `contracts`, `core` | `api`, `fuzz` |
| `hostrix-agent` | the firewall of the server and the updates of HOSTRIX itself | `agent-protocol`, `config`, `contracts`, `core`, `firewall`, `native`, `update` | — |
| `hostrix-app` | the dashboard, without a browser | `dashboard` | — |
| `hostrix-cli` | signs in to one or several servers, deploys, rolls back, reads logs and status, from a terminal or a script | `core`, `plugin-protocol`, `sdk`, `templates`, `update` | — |
| `hostrix-node` | it dials out to the Control Plane over mutual TLS and runs instances with the same runtime as hostrixd | `agent-protocol`, `artifacts`, `container`, `contracts`, `core`, `databases`, `dependency`, `deploy`, `functions`, `metrics`, `nodes`, `proxy`, `ssl`, `storage`, `update` | — |
| `hostrixd` | deploys, runs and manages the applications of a VPS | `agent-protocol`, `alerts`, `api`, `artifacts`, `auth`, `backup`, `billing`, `build`, `build-isolation`, `buildpacks`, `compute`, `config`, `container`, `contracts`, `core`, `database`, `databases`, `dependency`, `deploy`, `domains`, `events`, `executions`, `functions`, `github`, `healing`, `logs`, `marketplace`, `metrics`, `monitor`, `native`, `network`, `nodes`, `objects`, `oidc`, `plugins`, `process`, `proxy`, `proxy-ha`, `quorum`, `recovery`, `repository`, `runtime`, `scheduler`, `secrets`, `security`, `snapshot`, `ssl`, `storage`, `supervisor`, `tasks`, `templates`, `traces`, `update` | — |

<!-- end -->

## Findings

**Fixed by this review**

- `hostrix-core` had a `config::Config` (an empty envelope, re-exported by
  the prelude) that nothing used: a leftover of the first scaffolding, and a
  second place for configuration beside `hostrix-config`. Removed.
- Six descriptions no longer said what their crate does (`hostrix-core`,
  `hostrix-build-isolation`, `hostrix-events`, `hostrix-scheduler`,
  `hostrix-sdk`, `hostrix-agent`): rewritten.

**Done in 21.3: `hostrix-contracts`**

- `hostrix-core` keeps the fundamentals only: the error type, the
  identifiers, the clock and secrets kept out of logs.
- `hostrix-contracts` holds what the domains exchange: the model passed
  between the layers, the events, and the interfaces between the layers. Its
  prelude adds them to the one of `hostrix-core`
  (`use hostrix_contracts::prelude::*;`), and its `db` feature stores the
  enums of the model in nuage columns, as `hostrix-core`'s does for the
  identifiers.
- The two unused interfaces are gone: `Builder` (never implemented) and
  `SourceFetcher` (implemented only by a fake of `hostrix-testkit`, itself
  used by nothing else); the source and the build go through
  `hostrix-repository` and `hostrix-build`.

**Coupling to watch (21.2, 21.4)**

- `hostrixd` uses 43 crates: expected, it is where everything is assembled.
- `hostrix-deploy` uses 20: the deployment engine drives the build, the
  runtime, the network and the data. Since 21.4 it reaches the instances only
  through `hostrix_contracts::node::DataPlane` (reserve a port, start, wait
  for health, keep, retire, forget, list), implemented for this machine by
  `hostrix_deploy::node::LocalNode`; a test checks that a deployment asks the
  node nothing else. The proxy, the internal network and the image builds are
  still called directly: they run beside the Control Plane until the nodes
  come (24.x).
- `hostrix-api` uses 16, `hostrix-release` and `hostrix-rollback` among them:
  it checks a rollback itself (to answer a mistake at once) and leaves the
  work to the engine through an event. No duplicated logic, but a second
  reader of the release rules.
- `hostrix-recovery` uses `hostrix-deploy` to start the releases again after
  a restart: Recovery comes after Delivery, never the other way round.
- `hostrix-monitor` reads `hostrix-backup`, `hostrix-release` and
  `hostrix-supervisor`: Observability reading the other layers, as it should,
  never writing to them.

**Small crates, kept**

`hostrix-rollback` (about 300 lines) and `hostrix-proxy-ha` (about 320) could
live inside `hostrix-release` and `hostrix-proxy`. They stay apart: each has
one clear responsibility and costs little; merging them would win nothing
today.

**Empty**

`hostrix-sdk` is an empty shell until 30.1 (the Rust client of the API).

**Exceptions to the rule "every crate depends on `hostrix-core`"**

`hostrix-dashboard` depends on no HOSTRIX crate: compiled to WebAssembly, it
only speaks to the API over HTTP. `hostrix-app` is around it, and speaks as it does. `hostrix-core` itself depends on nothing.
