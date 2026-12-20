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
                            │ (every crate depends on core)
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

* Every crate is `edition = "2021"` and inherits workspace lints
  (`[lints] workspace = true`): `unsafe_code = "forbid"`, clippy `all = "warn"`.
* Each crate exposes a `status() -> HostrixResult<&'static str>` entry point,
  usable by `hostrix-health` for liveness checks.
* `Cargo.lock` is committed to keep reproducible builds.
* External dependencies are declared once in `[workspace.dependencies]` and
  referenced with `{ workspace = true }` to avoid version drift.

## Roadmap

Each crate currently ships a compiling scaffold (`Cargo.toml` + `lib.rs`). The
domain implementations are developed crate-by-crate on top of this skeleton.
