# HOSTRIX documentation

HOSTRIX turns one Linux server into a platform for your applications: push to
GitHub, and HOSTRIX builds, deploys, routes, secures and watches your code, with
no other service to run. It is one program, `hostrixd`, plus a small agent
running as root, `hostrix-agent`, for the firewall and the updates.

[Français](../fr/README.md) · [Español](../es/README.md)

## Pages

| Page | What it covers |
| --- | --- |
| [Installation](install.md) | The server, the installer, the services, upgrades |
| [Configuration](configuration.md) | Every section of `/etc/hostrix/hostrix.toml` |
| [Applications](apps.md) | Deploying, `hostrix.toml` of a repository, domains, secrets, logs |
| [Operations](operations.md) | Backups, monitoring, alerts, security, firewall, updates, troubleshooting |
| [Architecture](architecture.md) | The programs, the way of a push, what is kept where, what is trusted |
| [Storage](storage.md) | The databases of the applications; buckets, for the programs that speak S3 |
| [Services](services.md) | Installed in one click: a password store, a monitor, a blog; those others publish |
| [Billing](billing.md) | What each thing uses, day by day, for the server and each organisation |
| [Recommendations](advice.md) | What could be better, what it would cost, and what a lost node would change |
| [Several servers](servers.md) | Servers side by side, a cluster and what it does today |
| [API](api.md) | Authentication, every route, live events |
| [Command line](cli.md) | `hostrix`: signing in, several servers, every command, scripts |

## In five minutes

1. A VPS of any provider, under a common Linux (x86_64 or ARM64; [which ones](install.md#the-server)), and SSH access as root.
2. Install, with Docker and the firewall:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
     | HOSTRIX_EMAIL=you@example.com HOSTRIX_DOCKER=1 HOSTRIX_FIREWALL=1 bash
   ```

   The password of the owner account is asked for.
3. Open the dashboard through an SSH tunnel, from your computer:

   ```sh
   ssh -L 7070:127.0.0.1:7070 root@your-server
   ```

   then <http://localhost:7070>, and sign in.
4. Create an application, link its GitHub repository, push: it is built,
   deployed and reachable at `<name>.<domains.base>`, with a certificate.

## How it fits together

- **hostrixd** (user `hostrix`, no privilege): the API and the dashboard
  (`127.0.0.1:7070`), the reverse proxy (ports 80 and 443, held by systemd
  through `hostrixd.socket`), the builds, the deployments, the health checks,
  the logs, the metrics, the backups, the alerts. Its state is an encrypted
  embedded database in `/var/lib/hostrix`.
- **hostrix-agent** (root, network rights only): the nftables firewall, the
  bans of SSH attackers, the updates of HOSTRIX itself.
- **The dashboard**: Egui compiled to WebAssembly, served by hostrixd, usable on
  a phone and installable there, in English, French and Spanish.

The design is described in [ARCHITECTURE.md](../ARCHITECTURE.md); the API
contract in [openapi.json](../openapi.json).
