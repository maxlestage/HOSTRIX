# Hostrix

HOSTRIX turns one Linux server into a platform for your applications: push to
GitHub, it builds, deploys, routes, secures and watches them. This repository contains the
platform in Rust, a Cargo workspace of small, single-responsibility crates and
its binaries, and in [Rythme 4](https://github.com/maxlestage/Rythme): the site,
the tools, and parts of the platform. Go, Python and Shell are accepted too
([which language for what](docs/ARCHITECTURE.md#languages)).

Progress, phase by phase: [`ROADMAP.md`](ROADMAP.md).

Release notes, version by version: [`CHANGELOG.md`](CHANGELOG.md).

## Layout

| Where | What |
| --- | --- |
| `crates/` | The library crates, each with one responsibility: [the list, by layer](docs/architecture/crates.md) |
| `apps/hostrixd` | The platform: API, dashboard, proxy, builds, deployments |
| `apps/hostrix-agent` | The part that runs as root: firewall, services of the applications, updates |
| `apps/hostrix-node` | Another machine of a cluster ([what it does today](docs/en/servers.md)) |
| `apps/hostrix-cli` | `hostrix`, the command line |
| `apps/hostrix-app` | The dashboard in a window of its own, without a browser |
| `site/` | The presentation site, in Rythme 4 |
| `tools/` | The tools of the repository, in Rythme 4 and Python |
| `examples/plugins/` | A plugin to start from |
| `templates/` | The projects ready to deploy |
| `fuzz/` | The fuzz targets |
| `migrations/` | How the database changes |
| `packaging/` | The systemd units |
| `scripts/` | The installer, the packaging, their tests |
| `docs/` | The documentation |

## Documentation

In English, [docs/en](docs/en/README.md); en français, [docs/fr](docs/fr/README.md);
en español, [docs/es](docs/es/README.md): installation, configuration,
applications, architecture, several servers, operations, API, command line.

## Installing on a server

On a VPS of any provider, under Debian, Ubuntu, AlmaLinux, Fedora, openSUSE,
Arch Linux… (x86_64 or ARM64), as root:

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
`hostrix-agent --update` installs a newer release: its signature checked
(`[updates] public_keys`), the server backed up, its programs tried first, `hostrixd` restarted while systemd keeps
ports 80 and 443 open (`hostrixd.socket`: no client refused), and put back if
it does not answer (`[updates] auto = true` to do it by itself).
With `HOSTRIX_DOMAIN=hostrix.example.com`, the dashboard is at that name, in
HTTPS (its DNS pointing to the server); with `HOSTRIX_DOMAIN=ip`, at the address
of the server, in HTTPS too, without a domain; with neither, through an SSH tunnel:
`ssh -L 7070:127.0.0.1:7070 root@server`, then http://127.0.0.1:7070/. The settings are listed at the top of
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
