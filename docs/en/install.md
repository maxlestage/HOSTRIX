# Installation

[Documentation](README.md) · [Français](../fr/install.md) · [Español](../es/install.md)

## The server

- Debian 13 or Ubuntu 26.04 LTS, x86_64 or ARM64, freshly installed.
- 2 GB of memory at least (4 GB to build in containers), 20 GB of disk.
- Ports 22, 80 and 443 reachable; a domain whose records point to the server if
  the applications are to have certificates.

## The installer

As root:

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | bash
```

It checks the system, installs `ca-certificates`, `curl`, `tar` and
`nftables`, creates the system user `hostrix` (no login), downloads the latest
release and checks it against its `SHA256SUMS`, installs it, writes the
configuration if there is none, checks it, and starts the services.

Settings, given as variables before `bash`:

| Variable | Effect |
| --- | --- |
| `HOSTRIX_EMAIL=you@example.com` | Also creates the owner account; the password is asked for |
| `HOSTRIX_PASSWORD=…` | The password, when nobody can type it (12 characters or more) |
| `HOSTRIX_NAME="Your name"` | The name of the owner (`Owner` by default) |
| `HOSTRIX_DOCKER=1` | Also installs Docker, for applications in containers |
| `HOSTRIX_FIREWALL=1` | Turns the firewall on in a new configuration, with the ports the SSH server listens on |
| `HOSTRIX_ARCHIVE=/path.tar.gz` | Installs this archive (made by `scripts/package.sh`) instead of downloading |
| `HOSTRIX_URL=https://…` | Where the archive and its `SHA256SUMS` are |
| `HOSTRIX_START=0` | Installs without starting the services |
| `HOSTRIX_ANY_OS=1` | Tries another system, at your own risk |

## What is installed

| Path | What |
| --- | --- |
| `/usr/local/bin/hostrixd`, `/usr/local/bin/hostrix-agent` | The programs |
| `/usr/share/hostrix/dashboard/` | The dashboard |
| `/etc/hostrix/hostrix.toml` | The configuration (`root:hostrix`, `0640`), never overwritten |
| `/etc/hostrix/hostrix.env` | Optional, made by you: the secrets of the configuration ([how](configuration.md)) |
| `/var/lib/hostrix/` | The data of hostrixd (`hostrix`, `0750`) |
| `/var/lib/hostrix-agent/` | The state of the agent: bans, previous version (`root`, `0700`) |
| `/etc/systemd/system/hostrixd.service` | hostrixd, as `hostrix`, without any privilege |
| `/etc/systemd/system/hostrixd.socket` | Ports 80 and 443, opened by systemd and kept open across restarts |
| `/etc/systemd/system/hostrix-agent.service` | The agent, as root, with the network capability only |

## The services

```sh
systemctl status hostrixd hostrix-agent
journalctl -u hostrixd -f            # what hostrixd does
systemctl reload hostrixd            # applies the limits of the proxy, without closing a connection
systemctl reload hostrix-agent       # applies the firewall again
```

## The owner account

If `HOSTRIX_EMAIL` was not given:

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --create-owner you@example.com --name "Your name"
systemctl start hostrixd
```

The password is read from the first line of the input (or from
`HOSTRIX_OWNER_PASSWORD`), never from the command line.

## The dashboard

hostrixd listens on `127.0.0.1:7070`, out of reach from outside. From your
computer:

```sh
ssh -L 7070:127.0.0.1:7070 root@your-server
```

then <http://localhost:7070>. To reach it on a domain of its own instead, put
it behind a proxy forwarding that domain to `127.0.0.1:7070`, and set
`api.public_url` and `api.trust_proxy = true`.

What it shows and does:

- **Pages**: the overview, the applications (deployments, logs, monitoring,
  domains, secrets), the nodes of a cluster (drain, reintegrate), the alerts
  (incidents, what was sent to each channel, a test), the server, the
  runtimes installed, NUAGE (the embedded database, its encryption, its
  backup), the users.
- **One search field** for the applications, the nodes and the pages.
- **Favorites** (the star) come first in the list; **tick several
  applications** to restart them or deploy them (their `production`
  environment) at once.
- **English, French or Spanish**, **dark or light**: the language is the one of
  the browser until you choose. The messages of the server itself (checks,
  errors, incidents) stay in English. These choices and the favorites are
  kept by the browser, not by the server.
- **Installed like an application**, from the menu of the browser ("Add to
  Home Screen"): this takes HTTPS, or `localhost`. It then opens even without
  the network, to say the server cannot be reached; nothing the API answers
  is kept on the device.

## Upgrades

- Running the installer again upgrades the programs, the dashboard and the
  units; the configuration and the data stay.
- Or `hostrix-agent --update`: see [Operations](operations.md#updates).

### From 0.1.0

The applications, the users, the secrets and `hostrix.toml` stay as they are: no
setting was removed. Once, by hand:

1. **Back up, and keep that backup**: `hostrixd --backup-now`, hostrixd stopped. The database gains
   tables 0.1.0 does not know, and 0.1.0 then refuses to start on it: going back
   to 0.1.0 means restoring this backup.
2. Run the installer of the new version. It also replaces the services, which
   the sandbox of the builds needs.
3. With `[updates] auto = true`, set `[updates] public_keys` first: without it
   the configuration is refused. From here on, updates are signed.
4. `hostrixd --doctor` says what is left to do.

From one later version to the next, the previous one still starts on the
database: an update that fails goes back by itself.

## Uninstalling

```sh
systemctl disable --now hostrixd hostrixd.socket hostrix-agent
nft delete table inet hostrix
rm /etc/systemd/system/hostrixd.service /etc/systemd/system/hostrixd.socket /etc/systemd/system/hostrix-agent.service
rm /usr/local/bin/hostrixd /usr/local/bin/hostrix-agent
rm -r /usr/share/hostrix
```

`/etc/hostrix`, `/var/lib/hostrix` and `/var/lib/hostrix-agent` hold the
configuration and the data: remove them only once you have a backup you no
longer need.
