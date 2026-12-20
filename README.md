# Hostrix

Hostrix is a platform for building, running, deploying and operating
applications across managed and self-hosted nodes. This repository contains the
**official Rust architecture**: a Cargo workspace that decomposes the platform
into small, single-responsibility crates plus two binaries.

Progress, phase by phase: [`ROADMAP.md`](ROADMAP.md).

## Layout

```
hostrix/
├── Cargo.toml            # workspace manifest
├── Cargo.lock            # generated, committed
├── rust-toolchain.toml   # pins the stable toolchain
│
├── crates/               # library crates (47)
│   ├── hostrix-core/         # shared error, result, config, prelude
│   ├── hostrix-config/       # configuration loading & hot-reload
│   ├── hostrix-events/       # typed event bus / pub-sub
│   ├── hostrix-tasks/        # task model & execution state
│   ├── hostrix-scheduler/    # cron / interval scheduling
│   ├── hostrix-api/          # REST/HTTP API surface
│   ├── hostrix-auth/         # authentication
│   ├── hostrix-permissions/  # authorization & capabilities
│   │
│   ├── hostrix-github/       # GitHub API client
│   ├── hostrix-git/          # git operations
│   ├── hostrix-repository/   # repository abstraction
│   ├── hostrix-webhooks/     # webhook ingestion & dispatch
│   │
│   ├── hostrix-detector/     # language/runtime detection
│   ├── hostrix-manifest/     # manifest parsing
│   ├── hostrix-dependency/   # dependency resolution
│   ├── hostrix-build/        # build orchestration
│   ├── hostrix-build-isolation/
│   ├── hostrix-buildpacks/   # buildpack support
│   ├── hostrix-artifacts/    # artifact storage
│   │
│   ├── hostrix-runtime/      # runtime lifecycle
│   ├── hostrix-native/       # native runtime
│   ├── hostrix-container/    # container runtime
│   ├── hostrix-process/      # process supervision
│   ├── hostrix-supervisor/   # restart policies
│   │
│   ├── hostrix-deploy/       # deployment pipeline
│   ├── hostrix-release/      # releases & promotion
│   ├── hostrix-rollback/     # rollback
│   ├── hostrix-health/       # health checks
│   │
│   ├── hostrix-proxy/        # reverse proxy
│   ├── hostrix-proxy-ha/     # HA failover
│   ├── hostrix-domains/      # domain management
│   ├── hostrix-ssl/          # TLS / SSL
│   ├── hostrix-network/      # networking & ports
│   ├── hostrix-firewall/     # firewall rules
│   │
│   ├── hostrix-storage/      # storage abstraction
│   ├── hostrix-database/     # database & migrations
│   ├── hostrix-secrets/      # secret storage
│   ├── hostrix-snapshot/     # snapshots
│   ├── hostrix-backup/       # backup orchestration
│   ├── hostrix-recovery/     # recovery & restore
│   │
│   ├── hostrix-logs/         # log collection
│   ├── hostrix-monitor/      # monitoring
│   ├── hostrix-metrics/      # metrics
│   ├── hostrix-alerts/       # alerting
│   │
│   ├── hostrix-dashboard/    # dashboard data model
│   ├── hostrix-sdk/          # client SDK
│   └── hostrix-testkit/      # testing utilities
│
├── apps/
│   ├── hostrixd/             # management daemon (binary)
│   └── hostrix-agent/        # per-node agent (binary)
│
├── migrations/               # database migrations
├── templates/                # deployable templates
├── tests/                    # workspace / integration tests
├── docs/                     # documentation (see docs/ARCHITECTURE.md)
└── scripts/
    └── install-ovh-vps.sh    # VPS provisioning script
```

## Getting started

```sh
# Build the whole workspace
cargo build --workspace

# Run the daemon
./target/debug/hostrixd --help

# Lint / format
cargo clippy --workspace --all-targets
cargo fmt --all
```

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the dependency model
and the rationale behind the crate boundaries.

## License

MIT OR Apache-2.0

## Presentation site

[`site/`](site) is the presentation site of HOSTRIX, written in Rythme with
Facile (English, French, Spanish; installable PWA), tested, merged into
`master`, exported as static files and published on GitHub Pages
(<https://maxlestage.github.io/HOSTRIX/>) by
[`.github/workflows/ci.yml`](.github/workflows/ci.yml).
