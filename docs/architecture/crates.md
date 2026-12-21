# The crates of HOSTRIX

The workspace holds 48 crates (`crates/`) and two programs (`apps/`):
`hostrixd`, the daemon, and `hostrix-agent`, the root agent. This page is the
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
| Foundation | `hostrix-core`, `hostrix-config`, `hostrix-events`, `hostrix-tasks`, `hostrix-scheduler`, `hostrix-testkit` |
| Data | `hostrix-database`, `hostrix-storage`, `hostrix-secrets` |
| Detection and build | `hostrix-detector`, `hostrix-manifest`, `hostrix-dependency`, `hostrix-build`, `hostrix-build-isolation`, `hostrix-artifacts`, `hostrix-buildpacks` |
| Sources | `hostrix-git`, `hostrix-github`, `hostrix-webhooks`, `hostrix-repository` |
| Runtime | `hostrix-process`, `hostrix-runtime`, `hostrix-native`, `hostrix-container`, `hostrix-supervisor`, `hostrix-health` |
| Network | `hostrix-ssl`, `hostrix-proxy`, `hostrix-proxy-ha`, `hostrix-domains`, `hostrix-network`, `hostrix-firewall` |
| Delivery | `hostrix-release`, `hostrix-rollback`, `hostrix-deploy` |
| Recovery | `hostrix-snapshot`, `hostrix-backup`, `hostrix-recovery` |
| Observability | `hostrix-logs`, `hostrix-metrics`, `hostrix-monitor`, `hostrix-alerts` |
| Interfaces | `hostrix-auth`, `hostrix-permissions`, `hostrix-api`, `hostrix-dashboard`, `hostrix-sdk` |
| Quality | `hostrix-fuzz` |
| Programs | `hostrixd`, `hostrix-agent` |

Every dependency of the workspace follows this order today. Two of them set it:
`hostrix-repository` reads the manifest of a checkout (so Sources come after
Detection), and `hostrix-snapshot` freezes the containers while it archives
(so snapshots and backups form their own layer, Recovery, after the runtime
and the delivery, as the Recovery Plane of the 2.0 specification).

## Every crate

<!-- generated: crates -->

| Crate | What it does | Depends on | Used by |
| --- | --- | --- | --- |
| `hostrix-alerts` | rules, notifications by e-mail (SMTP) and webhook (JSON signed, Slack, Discord), cooldown, retries, history | `core`, `database`, `events` | `api`, `hostrixd` |
| `hostrix-api` | Paquets server, uniform JSON errors, versioned routes | `alerts`, `auth`, `core`, `database`, `domains`, `events`, `github`, `logs`, `metrics`, `monitor`, `permissions`, `release`, `rollback`, `secrets`, `storage`, `webhooks` | `fuzz`, `hostrixd` |
| `hostrix-artifacts` | versioned per application, SHA-256 verified before deploying, cleaned up | `core` | `buildpacks`, `deploy`, `hostrixd` |
| `hostrix-auth` | Argon2id passwords, sessions, revocable API tokens | `core`, `database` | `api`, `fuzz`, `hostrixd` |
| `hostrix-backup` | snapshots packed, encrypted by chunks, sent to a folder or a Cloudflare R2 (S3) bucket on a schedule, kept by number, fetched back | `core`, `database`, `snapshot`, `storage` | `monitor`, `hostrixd` |
| `hostrix-build` | a pipeline of steps, the live log, the duration of each step | `core` | `build-isolation`, `buildpacks`, `deploy`, `hostrixd` |
| `hostrix-build-isolation` | a bubblewrap sandbox (namespaces, seccomp, read-only system, network cut on demand) and limits in cgroups delegated by systemd | `build`, `core` | `hostrixd` |
| `hostrix-buildpacks` | one per language, from the final plan to the steps of a native build | `artifacts`, `build`, `core`, `dependency`, `manifest` | `deploy`, `hostrixd` |
| `hostrix-config` | hostrix.toml and HOSTRIX_* variables, with defaults and validation | `core` | `agent`, `proxy-ha`, `hostrixd` |
| `hostrix-container` | the Docker Engine API on its socket (no CLI), images, containers, networks, and the container runtime | `core`, `dependency`, `manifest`, `storage` | `deploy`, `metrics`, `recovery`, `snapshot`, `hostrixd` |
| `hostrix-core` | the error type, identifiers, the clock, the shared model and the interfaces between the layers | — | `agent`, `alerts`, `api`, `artifacts`, `auth`, `backup`, `build`, `build-isolation`, `buildpacks`, `config`, `container`, `database`, `dependency`, `deploy`, `detector`, `domains`, `events`, `firewall`, `fuzz`, `git`, `github`, `health`, `logs`, `manifest`, `metrics`, `monitor`, `native`, `network`, `permissions`, `process`, `proxy`, `proxy-ha`, `recovery`, `release`, `repository`, `rollback`, `runtime`, `scheduler`, `sdk`, `secrets`, `snapshot`, `ssl`, `storage`, `supervisor`, `tasks`, `testkit`, `webhooks`, `hostrixd` |
| `hostrix-dashboard` | an Egui application compiled to WebAssembly, served by hostrixd | — | — |
| `hostrix-database` | nuage embedded and encrypted, its models and migrations | `core` | `alerts`, `api`, `auth`, `backup`, `deploy`, `domains`, `fuzz`, `monitor`, `permissions`, `recovery`, `release`, `rollback`, `secrets`, `snapshot`, `hostrixd` |
| `hostrix-dependency` | the runtimes a project needs and the versions it asks for | `core` | `buildpacks`, `container`, `deploy`, `hostrixd` |
| `hostrix-deploy` | from a push to a running application, each step recorded and published | `artifacts`, `build`, `buildpacks`, `container`, `core`, `database`, `dependency`, `detector`, `events`, `git`, `health`, `manifest`, `network`, `process`, `release`, `repository`, `rollback`, `runtime`, `secrets`, `supervisor` | `recovery`, `hostrixd` |
| `hostrix-detector` | what a project is (stack, framework, binary to run), and why | `core` | `deploy`, `fuzz`, `manifest` |
| `hostrix-domains` | custom domains verified by DNS, automatic sub-domains under a base domain | `core`, `database` | `api`, `hostrixd` |
| `hostrix-events` | a typed event bus, subscriptions by filter, a bounded history | `core` | `alerts`, `api`, `deploy`, `github`, `hostrixd` |
| `hostrix-firewall` | nftables rules (SSH, 80, 443), SSH rate limits and bans of the addresses failing to come in | `core` | `agent` |
| `hostrix-fuzz` | what comes from outside (webhooks, manifests, API requests), given anything | `api`, `auth`, `core`, `database`, `detector`, `manifest`, `webhooks` | — |
| `hostrix-git` | fetch a branch or a commit (gix, pure Rust) and write its tree | `core` | `deploy`, `repository` |
| `hostrix-github` | the GitHub App (JWT, installation tokens) and the API client | `core`, `events` | `api`, `repository`, `hostrixd` |
| `hostrix-health` | HTTP, TCP and command checks, time limits and thresholds, watched all along | `core`, `manifest`, `runtime` | `deploy` |
| `hostrix-logs` | the output of the instances collected per application, rotated and compressed, searched, followed live | `core`, `runtime` | `api`, `hostrixd` |
| `hostrix-manifest` | the hostrix.toml of an application, read from its repository and checked | `core`, `detector` | `buildpacks`, `container`, `deploy`, `fuzz`, `health`, `release`, `repository` |
| `hostrix-metrics` | CPU, memory, disk and network of the server and of each application, sampled and kept a day | `container`, `core`, `runtime`, `storage` | `api`, `monitor`, `hostrixd` |
| `hostrix-monitor` | the state of the applications, the certificates, the backups and the disk in one report, alerts when it gets worse | `backup`, `core`, `database`, `metrics`, `release`, `runtime`, `supervisor` | `api`, `hostrixd` |
| `hostrix-native` | the start command of an artifact, with its variables, its log and a graceful stop | `core`, `process` | `hostrixd` |
| `hostrix-network` | a stable service port per application, forwarded to its live instances, and where each one is for the others | `core` | `deploy`, `hostrixd` |
| `hostrix-permissions` | what each role may do, checked on every route | `core`, `database` | `api` |
| `hostrix-process` | signals to processes and groups, graceful stops, ports handed out automatically | `core` | `deploy`, `native`, `hostrixd` |
| `hostrix-proxy` | HTTP/1.1 and HTTP/2 (hyper), HTTPS (rustls, SNI), routing by domain, WebSockets, X-Forwarded headers, gzip, limits | `core`, `ssl` | `proxy-ha`, `hostrixd` |
| `hostrix-proxy-ha` | hot reload of its configuration, process replaced on a shared port | `config`, `core`, `proxy`, `ssl` | `hostrixd` |
| `hostrix-recovery` | after a restart, fails what was cut short, removes leftover containers and starts every current release again | `container`, `core`, `database`, `deploy` | `hostrixd` |
| `hostrix-release` | numbered per environment, their configuration frozen, fingerprinted and compared | `core`, `database`, `manifest` | `api`, `deploy`, `monitor`, `rollback` |
| `hostrix-repository` | the cache of fetched repositories, its cleanup and one lock per repository | `core`, `git`, `github`, `manifest` | `deploy`, `hostrixd` |
| `hostrix-rollback` | back to an earlier release, started again from its frozen configuration | `core`, `database`, `release` | `api`, `deploy` |
| `hostrix-runtime` | the common layer starting, stopping and following instances, native or container | `core` | `deploy`, `health`, `logs`, `metrics`, `monitor`, `supervisor`, `hostrixd` |
| `hostrix-scheduler` | periodic jobs (cron expressions, intervals), never run twice at once | `core` | `hostrixd` |
| `hostrix-sdk` | the Rust client of the API (an empty shell until roadmap 30.1) | `core` | — |
| `hostrix-secrets` | envelope encryption (XChaCha20-Poly1305), versions, master key rotation, values only for deployments | `core`, `database` | `api`, `deploy`, `hostrixd` |
| `hostrix-snapshot` | the database and every volume at one moment, applications frozen while archived, checked and restorable | `container`, `core`, `database`, `storage` | `backup`, `hostrixd` |
| `hostrix-ssl` | Let's Encrypt (ACME, HTTP-01), certificate store, SNI resolver for rustls, automatic renewal | `core` | `proxy`, `proxy-ha`, `hostrixd` |
| `hostrix-storage` | persistent volumes per application, kept on the server, measured against a quota | `core` | `api`, `backup`, `container`, `metrics`, `snapshot`, `hostrixd` |
| `hostrix-supervisor` | restarts crashed instances with a growing delay, detects crash loops | `core`, `runtime` | `deploy`, `monitor`, `hostrixd` |
| `hostrix-tasks` | a persistent queue of background work with priorities, cancellation, time limits and retries | `core` | `hostrixd` |
| `hostrix-testkit` | temporary projects, a manual clock and fake layers (source, runtime, proxy, health) for the tests | `core` | — |
| `hostrix-webhooks` | GitHub deliveries, their HMAC signature and their identity | `core` | `api`, `fuzz` |
| `hostrix-agent` | the firewall of the server and the updates of HOSTRIX itself | `config`, `core`, `firewall` | — |
| `hostrixd` | deploys, runs and manages the applications of a VPS | `alerts`, `api`, `artifacts`, `auth`, `backup`, `build`, `build-isolation`, `buildpacks`, `config`, `container`, `core`, `database`, `dependency`, `deploy`, `domains`, `events`, `github`, `logs`, `metrics`, `monitor`, `native`, `network`, `process`, `proxy`, `proxy-ha`, `recovery`, `repository`, `runtime`, `scheduler`, `secrets`, `snapshot`, `ssl`, `storage`, `supervisor`, `tasks` | — |

<!-- end -->

## Findings

**Fixed by this review**

- `hostrix-core` had a `config::Config` (an empty envelope, re-exported by
  the prelude) that nothing used: a leftover of the first scaffolding, and a
  second place for configuration beside `hostrix-config`. Removed.
- Six descriptions no longer said what their crate does (`hostrix-core`,
  `hostrix-build-isolation`, `hostrix-events`, `hostrix-scheduler`,
  `hostrix-sdk`, `hostrix-agent`): rewritten.

**For 21.3 (`hostrix-contracts`)**

- Two of the interfaces of `hostrix-core::ports` are not used: `Builder` has
  no implementation at all, `SourceFetcher` only a fake in `hostrix-testkit`;
  the real pipeline goes through `hostrix-build` and `hostrix-repository`.
  They go, or move to the contracts with a real implementation.
- `hostrix-core` holds, besides the error, the identifiers and the clock, the
  model and the interfaces between the layers (`model`, `ports`, `events`):
  those are the contracts that 21.3 moves out.

**Coupling to watch (21.2, 21.4)**

- `hostrixd` uses 35 crates: expected, it is where everything is assembled.
- `hostrix-deploy` uses 20: the deployment engine drives the build, the
  runtime, the network and the data. The Control Plane / Data Plane split
  (21.4) goes through it first: what starts and stops instances must reach a
  node through an interface, not a direct call.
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

`hostrix-permissions` (about 230 lines), `hostrix-rollback` (about 300) and
`hostrix-proxy-ha` (about 320) could live inside `hostrix-auth`,
`hostrix-release` and `hostrix-proxy`. They stay apart: each has one clear
responsibility and costs little; merging them would win nothing today.

**Empty**

`hostrix-sdk` is an empty shell until 30.1 (the Rust client of the API).

**Exceptions to the rule "every crate depends on `hostrix-core`"**

`hostrix-dashboard` depends on no HOSTRIX crate: compiled to WebAssembly, it
only speaks to the API over HTTP. `hostrix-core` itself depends on nothing.
