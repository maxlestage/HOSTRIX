# Hostrix architecture

## Goals

Hostrix is split into small, single-responsibility crates so that each concern
compiles, tests and evolves independently while sharing a common foundation.
The design favours **clear boundaries** and a **strict dependency DAG** over a
monolith.

## Dependency model

```
            ┌──────────────────────────────┐
            │          hostrix-core        │  errors, identifiers, clock, secrets
            └───────────────┬──────────────┘
                            ▼
            ┌──────────────────────────────┐
            │       hostrix-contracts      │  model, events, interfaces between layers
            └───────────────┬──────────────┘
                            ▼
   layers, each using only those above it (docs/architecture/crates.md):
   data · detection and build · sources · runtime · network · delivery ·
   recovery · observability · interfaces
                            │
                            ▼
                 ┌───────────────────────┐
                 │   apps/ (binaries)    │  hostrixd, hostrix-agent
                 │  compose the crates   │
                 └───────────────────────┘
```

* **`hostrix-core`** holds the fundamentals: `HostrixError` and
  `HostrixResult`, the typed identifiers, the injected clock, secrets kept out
  of logs, and a `prelude`.
* **`hostrix-contracts`** holds what the domains exchange: the model passed
  between the layers, the events, and the interfaces (`Runtime`, `Proxy`,
  `Detector`, `HealthChecker`, `LogSink`). Its `prelude` adds them to the one
  of `hostrix-core`.
* **Domain crates** sit in layers: a crate uses the layers above its own, and
  its tests may reach any layer; no dependency, of any kind, forms a cycle.
  `apps/hostrixd/tests/crates.rs` checks it on every run.
* **Binaries** in `apps/` compose the crates; `hostrixd` is where everything
  is assembled.

## Control Plane and Data Plane

The Control Plane decides: the API, the database, the deployment engine, the
scheduler. The Data Plane runs: a node reserves the ports, starts and stops
the instances, checks their health and restarts them when they crash. The
engine asks a node only through `hostrix_contracts::node::DataPlane`, with the
types of the contracts, so the node can be this machine
(`hostrix_deploy::node::LocalNode`, the single-node mode, assembled by
`hostrixd`). In a cluster, the native runtime of that node is a
`hostrix_nodes::cluster::ClusterRuntime`: it places the instances of the
applications that ask for the nodes, sends their artifacts, listens in their
place on the loopback of the server and carries each connection to them, over
streams the nodes open. The engine, the supervisor, the monitoring, the logs and
the proxy see instances like any other. A node lost is a crash of its instances:
the supervisor starts them again, elsewhere.

Each crate, its layer, its dependencies and its dependents:
[`architecture/crates.md`](architecture/crates.md), checked against the
`Cargo.toml` files by `apps/hostrixd/tests/crates.rs`.

## Languages

New code, of the platform and of its tools, is written in one of five languages.

* **Rust** for the crates and the programs of the workspace: `crates/` and `apps/`. It holds processes,
  sockets, TLS, encryption and system privileges.
* **Rythme 4** for the platform as for what is around it: a service, a plugin or
  an analysis that speaks to the rest by the API, the presentation site (`site/`,
  with Facile) and the tools of the repository (`tools/`: the roadmap page, the
  notes of a version and what it lacks to be published, the static export of
  the site). It is formatted by `rythme fmt` and tested by `rythme test`.
* **Python** (its standard library only) for the trials, the measures and what
  starts programs, or reads and writes files that are not text.
* **Go** for a part of the platform that is a program of its own: one file to
  put on a server, that speaks to the rest by the API, a plugin or a socket.
  It is formatted by `gofmt`, passes `go vet` and has its tests (`go test`).
* **Shell** (`sh`, or `bash` where its first line says so) for what installs, packages and
  checks a system: `scripts/`. It passes `shellcheck`.

Each new part takes the one that finishes it soonest and most precisely. What
is not in Rust does not repeat what a crate does: it goes through the
API ([`openapi.json`](openapi.json)), so that there is one place for each
decision.

What exists in another language stays as it is: the browser tests of the site.

`.rythme-version` says which version; `scripts/install-rythme.sh` installs it,
with the Facile built for it, here as in the CI.

## Crate groups

| Group | Crates |
|-------|--------|
| Platform | `core`, `contracts`, `config`, `events`, `tasks`, `scheduler`, `api`, `auth`, `permissions`, `update` |
| Source / CI | `github`, `git`, `repository`, `webhooks` |
| Build | `detector`, `manifest`, `dependency`, `build`, `build-isolation`, `buildpacks`, `artifacts`, `templates` |
| Runtime | `runtime`, `native`, `container`, `process`, `supervisor`, `agent-protocol`, `nodes` |
| Delivery | `deploy`, `release`, `rollback`, `health` |
| Network | `proxy`, `proxy-ha`, `domains`, `ssl`, `network`, `firewall` |
| Data | `storage`, `database`, `secrets`, `snapshot`, `backup`, `recovery` |
| Observability | `logs`, `monitor`, `metrics`, `traces`, `alerts`, `healing`, `plugin-protocol`, `plugins` |
| Product | `dashboard`, `sdk`, `mobile-core`, `testkit`, `fuzz` |

## Conventions

* Rust stable (`rust-toolchain.toml`), `edition = "2024"` for every crate, set
  once in `[workspace.package]`.
* Every crate inherits the workspace lints (`[lints] workspace = true`):
  `unsafe_code = "forbid"`, documentation required, clippy with
  `-D warnings` in the CI.
* `Cargo.lock` is committed and the CI builds with `--locked`; `cargo audit`
  and `cargo deny` check every dependency (`deny.toml`, `.cargo/audit.toml`).
* External dependencies are declared once in `[workspace.dependencies]` and
  referenced with `{ workspace = true }` to avoid version drift.
* What touches the system (processes, Docker, cgroups, nftables, systemd, the
  network) is behind a trait, tested with a simulated implementation, and
  with the real one where the CI allows it (namespaces, containers).

## State

Every crate is implemented and tested. The phases and what remains are in
[ROADMAP.md](../ROADMAP.md); the user documentation is in
[docs/en](en/README.md), [docs/fr](fr/README.md) and [docs/es](es/README.md).
