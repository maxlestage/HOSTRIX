# Hostrix

Hostrix is a platform for building, running, deploying and operating
applications across managed and self-hosted nodes. This repository contains the
platform in Rust, a Cargo workspace of small, single-responsibility crates and
its binaries, and what is around it in
[Rythme 4](https://github.com/maxlestage/Rythme): the site and the tools
([which language for what](docs/ARCHITECTURE.md#languages)).

Progress, phase by phase: [`ROADMAP.md`](ROADMAP.md).

Release notes, version by version: [`CHANGELOG.md`](CHANGELOG.md).

## Layout

```
hostrix/
├── Cargo.toml            # workspace manifest
├── Cargo.lock            # generated, committed
├── rust-toolchain.toml   # pins the stable toolchain
│
├── crates/               # library crates (49, docs/architecture/crates.md)
│   ├── hostrix-core/         # errors, identifiers, clock, secrets
│   ├── hostrix-contracts/    # model, events, interfaces between the layers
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
│   ├── hostrix-firewall/     # nftables firewall, SSH protection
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
│   ├── hostrix-mobile-core/  # what the mobile clients share
│   └── hostrix-testkit/      # testing utilities
│
├── apps/
│   ├── hostrixd/             # management daemon (binary)
│   └── hostrix-agent/        # the root agent: firewall, updates (binary)
│
├── site/                     # the presentation site, in Rythme 4
├── tools/                    # the tools of the repository, in Rythme 4
├── migrations/               # database migrations
├── templates/                # deployable templates
├── tests/                    # workspace / integration tests
├── docs/                     # documentation (see docs/ARCHITECTURE.md)
├── packaging/
│   ├── hostrixd.service      # systemd service (user hostrix, no privilege)
│   ├── hostrixd.socket       # ports 80 and 443, kept open across restarts
│   └── hostrix-agent.service # systemd service (root: firewall, updates)
└── scripts/
    ├── install-rythme.sh     # Rythme and Facile, in the versions used here
    ├── install.sh            # one-command installer (Debian 13, Ubuntu 26.04)
    ├── package.sh            # the archive install.sh installs
    └── test-install.sh       # install.sh in Debian and Ubuntu containers
```

## Documentation

In English, [docs/en](docs/en/README.md); en français, [docs/fr](docs/fr/README.md);
en español, [docs/es](docs/es/README.md): installation, configuration,
applications, operations, API.

## Installing on a server

On a fresh Debian 13 or Ubuntu 26.04 LTS server (x86_64 or ARM64), as root:

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
  | HOSTRIX_EMAIL=you@example.com HOSTRIX_DOCKER=1 HOSTRIX_FIREWALL=1 bash
```

It downloads the latest release and checks it against its SHA256SUMS, creates
the system user `hostrix`, writes `/etc/hostrix/hostrix.toml` (kept on later
runs, which upgrade), creates the owner account (the password is asked) and
starts the `hostrixd` systemd service, and `hostrix-agent`, the small part
running as root: with `HOSTRIX_FIREWALL=1`, it applies the firewall (nftables:
SSH, 80 and 443 only; SSH connections limited per address; addresses failing
to log in banned, for longer each time). Its rules: `hostrix-agent
--print-firewall`; its settings: `[firewall]` in the configuration.
`hostrix-agent --update` installs a newer release: checked against its
SHA256SUMS, its programs tried first, `hostrixd` restarted while systemd keeps
ports 80 and 443 open (`hostrixd.socket`: no client refused), and put back if
it does not answer (`[updates] auto = true` to do it by itself).
The dashboard is then reached through an
SSH tunnel: `ssh -L 7070:127.0.0.1:7070 root@server`, then
http://127.0.0.1:7070/. The settings are listed at the top of
[`scripts/install.sh`](scripts/install.sh).

## Getting started

```sh
# Build the whole workspace
cargo build --workspace

# Run the daemon
./target/debug/hostrixd --help

# Lint / format
cargo clippy --workspace --all-targets
cargo fmt --all

# Dependencies: RustSec advisories, licenses, sources (as the CI does)
cargo audit
cargo deny check
```

The site and the tools, in Rythme 4:

```sh
./scripts/install-rythme.sh          # rythme and facile, in ~/.local/bin
rythme test tools                    # the tools
facile dev site                      # the site, on http://localhost:3000
rythme tools/roadmap.ry              # the roadmap page, from ROADMAP.md
```

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the dependency model
and the rationale behind the crate boundaries.

## License

Private and proprietary: all rights reserved. HOSTRIX is not distributed,
and no use is allowed without the written permission of its author
([`LICENSE`](LICENSE)).

## Presentation site

[`site/`](site) is the presentation site of HOSTRIX, written in Rythme with
Facile (English, French, Spanish; installable PWA), tested, merged into
`master`, exported as static files and published on GitHub Pages
(<https://maxlestage.github.io/HOSTRIX/>) by
[`.github/workflows/ci.yml`](.github/workflows/ci.yml).
