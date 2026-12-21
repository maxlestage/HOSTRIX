# Hostrix architecture

## Goals

Hostrix is split into small, single-responsibility crates so that each concern
compiles, tests and evolves independently while sharing a common foundation.
The design favours **clear boundaries** and a **strict dependency DAG** over a
monolith.

## Dependency model

```
            ┌──────────────────────────────┐
            │          hostrix-core         │  error, result, config, prelude
            └───────────────┬──────────────┘
                            │ (every crate but the dashboard depends on core)
   ┌────────────────────────┼─────────────────────────────┐
   ▼                        ▼                               ▼
domain crates            domain crates                 domain crates
(config, events, ...)    (github, build, ...)          (proxy, database, ...)
                            │
                            ▼
                 ┌───────────────────────┐
                 │   apps/ (binaries)    │  hostrixd, hostrix-agent
                 │  compose the crates   │
                 └───────────────────────┘
```

* **`hostrix-core`** is the only shared leaf dependency. It owns `HostrixError`,
  `HostrixResult`, the base `Config` envelope and a `prelude` that every crate
  re-uses. This keeps error handling and configuration uniform platform-wide.

* **Domain crates** depend *only* on `hostrix-core`. They do not depend on one
  another, which guarantees the dependency graph is acyclic and that no crate
  can create a hidden coupling. When a real cross-crate dependency is needed, it
  is introduced explicitly and reviewed.

* **Layers talk through interfaces.** `hostrix_core::ports` defines the traits
  between the layers (`SourceFetcher`, `Detector`, `Builder`, `Runtime`,
  `HealthChecker`, `Proxy`, `LogSink`) and `hostrix_core::model` the values they
  exchange (`Checkout`, `Detection`, `BuildRequest`, `Artifact`, `InstanceSpec`,
  `Route`…). A crate implements one trait; the binaries choose the
  implementations; the tests replace any of them with a fake. Everything that
  touches the system (processes, Docker, ports 80/443, the firewall) stays
  behind such a trait, so it is tested without a VPS.

* **`apps/`** are the only composition roots. Each binary (`hostrixd`,
  `hostrix-agent`) wires the domain crates it needs together. This is where
  behaviour lives; crates stay dependency-free and testable.


Each crate, its layer, its dependencies and its dependents:
[`architecture/crates.md`](architecture/crates.md), checked against the
`Cargo.toml` files by `apps/hostrixd/tests/crates.rs`.

## Crate groups

| Group | Crates |
|-------|--------|
| Platform | `core`, `config`, `events`, `tasks`, `scheduler`, `api`, `auth`, `permissions` |
| Source / CI | `github`, `git`, `repository`, `webhooks` |
| Build | `detector`, `manifest`, `dependency`, `build`, `build-isolation`, `buildpacks`, `artifacts` |
| Runtime | `runtime`, `native`, `container`, `process`, `supervisor` |
| Delivery | `deploy`, `release`, `rollback`, `health` |
| Network | `proxy`, `proxy-ha`, `domains`, `ssl`, `network`, `firewall` |
| Data | `storage`, `database`, `secrets`, `snapshot`, `backup`, `recovery` |
| Observability | `logs`, `monitor`, `metrics`, `alerts` |
| Product | `dashboard`, `sdk`, `testkit` |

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

Every crate is implemented and tested, except `hostrix-sdk`, still a
skeleton. The phases and what remains are in [ROADMAP.md](../ROADMAP.md); the
user documentation is in [docs/en](en/README.md), [docs/fr](fr/README.md) and
[docs/es](es/README.md).
