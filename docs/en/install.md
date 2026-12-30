# Installation

[Documentation](README.md) · [Français](../fr/install.md) · [Español](../es/install.md)

## The server

- Any VPS, of any provider, or a machine of your own: x86_64 or ARM64, with
  systemd and the GNU C library 2.28 or more. The installer is tried by the CI
  on Debian 12 and 13, Ubuntu 22.04, 24.04 and 26.04, AlmaLinux 8, 9 and 10,
  Fedora, Amazon Linux 2023, openSUSE Leap and Arch Linux; those made from them
  (Rocky Linux, RHEL, CentOS Stream, Linux Mint…) install the same way. Not
  Alpine, which has another C library: choose another image.
- 2 GB of memory at least (4 GB to build in containers), 20 GB of disk.
- Ports 22, 80 and 443 reachable; a domain whose records point to the server if
  the applications are to have certificates.

## The installer

As root:

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | bash
```

It checks the system, installs what is missing (`curl`, `tar`, `nftables`,
`bubblewrap`…) with the packages of the system, lets the web through its firewall
(firewalld, ufw) when it has one, creates the system user `hostrix` (no login), downloads the latest
release and checks that HOSTRIX signed it (Ed25519) and that it is whole, installs it, writes the
configuration if there is none, checks it, and starts the services.

Settings, given as variables before `bash`:

| Variable | Effect |
| --- | --- |
| `HOSTRIX_EMAIL=you@example.com` | Also creates the owner account; the password is asked for (left empty: chosen in a browser, with the link given at the end) |
| `HOSTRIX_DOMAIN=hostrix.example.com` | Publishes the dashboard at this name, in HTTPS (with `HOSTRIX_EMAIL`, given to Let's Encrypt; an address already configured is kept) |
| `HOSTRIX_DOMAIN=ip` | The same without a domain: at the address of the server, `https://203.0.113.5` |
| `HOSTRIX_PASSWORD=…` | The password, given at once (12 characters or more) |
| `HOSTRIX_NAME="Your name"` | The name of the owner (`Owner` by default) |
| `HOSTRIX_DOCKER=1` | Also installs Docker, for applications in containers and for [databases](storage.md#databases), which a new configuration then turns on |
| `HOSTRIX_MACHINES=1` | Also installs QEMU and passt, for [virtual machines](servers.md#virtual-machines), and turns them on in a new configuration |
| `HOSTRIX_FIREWALL=1` | Turns the firewall on in a new configuration, with the ports the SSH server listens on |
| `HOSTRIX_ARCHIVE=/path.tar.gz` | Installs this archive (made by `scripts/package.sh`) instead of downloading |
| `HOSTRIX_URL=https://…` | Where the release is: its archive, `SHA256SUMS`, `RELEASE` and `RELEASE.sig` |
| `HOSTRIX_KEY=…` | The public key it is signed with, for a release of yours; empty: the signature is not checked |
| `HOSTRIX_START=0` | Installs without starting the services |
| `HOSTRIX_MOVE_IN=/folder` | Brings here the server put in this folder by `hostrixd --move-out` ([moving](#moving-to-another-vps)) |
| `HOSTRIX_MOVE_PASSPHRASE=…` | Its passphrase, when nobody can type it |

## What is installed

| Path | What |
| --- | --- |
| `/usr/local/bin/hostrixd`, `/usr/local/bin/hostrix-agent` | The programs |
| `/usr/local/bin/hostrix` | [The command line](cli.md) |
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

If no password was given, the installation ends with a link: open it in
a browser, on a phone too, to make the first account. It works once, for a day,
and only while the server has no account; whoever holds it owns the server, so
keep it for yourself. For another one (the one before no longer works):

```sh
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --setup-link
```

The dashboard then opens on your account: turn on a second factor there, and keep
its recovery codes. Or, from the command line:

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --create-owner you@example.com --name "Your name"
systemctl start hostrixd
```

The password is read from the first line of the input (or from
`HOSTRIX_OWNER_PASSWORD`), never from the command line.

## The dashboard

**At a name of its own**, for a phone and for the webhooks of GitHub: point the
DNS of that name to the server, then say it in `/etc/hostrix/hostrix.toml`
(`HOSTRIX_DOMAIN` does it at installation):

```toml
[api]
public_url = "https://hostrix.example.com"
[proxy]
acme_email = "you@example.com"
```

and `systemctl restart hostrixd`. HOSTRIX publishes itself there, through its
own proxy, with a certificate it renews; in HTTP it only sends people to HTTPS.
No application can take that name. While the DNS does not point to the server
yet, HOSTRIX tries again by itself.

**Without a domain**, at the public IPv4 address of the server, with a real
certificate of Let's Encrypt (it lives six days, HOSTRIX renews it long before):

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh |
  HOSTRIX_DOMAIN=ip HOSTRIX_EMAIL=you@example.com bash
```

The same line does it on a server already installed that has no address. A name
is chosen later from the phone, in *Menu → Server → Its address*: HOSTRIX checks
that it leads to this server, has its certificate, then starts again with it, and
stays at the address before too. Your applications still need their names.

**With nothing said**, hostrixd listens on `127.0.0.1:7070` only, out of reach
from outside. From your computer:

```sh
ssh -L 7070:127.0.0.1:7070 root@your-server
```

then <http://localhost:7070>. If another proxy publishes it instead of HOSTRIX,
have it forward the name to `127.0.0.1:7070`, and set `api.public_url` and
`api.trust_proxy = true`.

What it shows and does:

- **Pages**: the overview, the applications (deployments, logs, monitoring,
  domains, variables, secrets), the nodes of a cluster (drain, reintegrate), the alerts
  (incidents, what was sent to each channel, a test), the server, the
  runtimes installed, NUAGE (the embedded database, its encryption, its
  backup), the users.
- **The whole cloud from a phone**: what waits for your answer (**To approve**:
  repairs, recommendations, security measures, each with its reason, its risk and
  its cost), deploying, starting again, going back and scaling an application, its
  settings (what it asks for, its canary, its previews, its volumes), an incident
  taken by someone and what was said of it, the organisations (members,
  invitations, projects, limits), the journal, the plugins and the updates.
- **Several regions in one view** (**Regions**): what is well, what is online,
  what is left, what goes wrong; each server of a region opens, with what it runs,
  what happened there, and what is asked of it.
- **Your account**: the second factor (a code to scan), the password, where you are
  signed in, the tokens of the API.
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
  the network, to say the server cannot be reached.
- **To read without the network**, if you ask for it (**My account**): how the
  server, the applications and the incidents are is kept on this device, a week
  at most, and shown with its age. No secret and no value of a variable is kept.
  Nothing is done meanwhile, nor kept to be done later; the server is asked again
  as soon as it answers. Signing out erases it. Whoever holds the device can read
  it: leave it off on one you share.

### In a window of its own

`hostrix-app` is the same dashboard, without a browser. It is built from the sources for now
(`cargo build --release -p hostrix-app`), and was only tried on Linux:

- it first asks for the address of the server, and checks that a HOSTRIX answers there; without
  HTTPS it refuses, but to this machine or the private network;
- the address, the session and the preferences are in one file that you alone read
  (`~/.config/hostrix-app/kept.json`, or the folder `HOSTRIX_APP_DIR`); signing out erases the
  session, *Another server* erases all that came from the first;
- the files given (recovery codes, bills…) go to *Downloads*, without replacing another;
- signing in with Google or another provider, and connecting GitHub, are done in the browser;
  notifications stay those of the installed dashboard.

## Connecting GitHub

From a phone, once HOSTRIX is published at its name: the **GitHub** page of the
dashboard, **Connect GitHub**. GitHub asks you to name an App and to accept, then
brings you back; **Choose the repositories** says which ones HOSTRIX may read.
There is nothing to copy and nothing to restart.

The same page deploys: touch **Deploy** beside a repository, keep or change the
name and the branch, and follow the first deployment. Each push to this branch
deploys from then on.

- The App belongs to your account, or to the organisation you name, and installs
  only there. It reads the code, and may write the state of the deployments and
  on pull requests.
- Its key stays on the server (`secrets/github-app.json`), for `hostrixd` alone;
  it goes in the sealed backups and follows a move. When the address of
  HOSTRIX changes, GitHub sends the pushes to the new one, by itself. Restored on
  another server, HOSTRIX does not take them on its own (it may be a copy): an
  alert says so, and **Send them here**, on the page **GitHub**, does it.
- **Forget this App** deletes its key here; delete it on GitHub too, in
  *Settings → Developer settings → GitHub Apps*.
- Connecting and forgetting take an administrator (`manage_settings`); `[github]`
  in `hostrix.toml` gives an App instead.

### Your files, without a repository

On the page **GitHub**, under **The files of this device**: choose a `.zip` or a
`.tar.gz` of the project, or a page alone (`.html`), from a phone or a computer. In a
terminal, `hostrix send shop --create` packs the folder it is in and sends it: what git
ignores there stays.

- The project is built as that of a repository. Others replace them, in the
  **Settings** of the application or with `hostrix send shop`; going back puts online
  again those of before (the last five are kept, and those that serve).
- `.git`, `node_modules` and the files of secrets (`.env`) are left out, and it is said:
  a secret goes in the [secrets](operations.md).
- 100 MiB at most, 500 MiB once unpacked. They go in the backups of HOSTRIX.
- Given a repository later, the application follows it instead.

### An image already built

`ghost:5`, `ghcr.io/you/shop:1`…, without a repository: on the page **GitHub**,
under **An image already built**, give its name (or `hostrix create blog --image
ghost:5`).

- The port and the folders it keeps are those the image says; both may be given
  beside. The folders are volumes, as those of any application.
- Each deployment takes what the image is then in its registry, by its digest:
  going back starts the very image that ran before. A service that publishes one
  may call the [address that deploys](operations.md) the application.
- **Put online when a new one is published** (or `hostrix set blog --auto-deploy true`):
  what the image is, is looked for every hour; one that does not answer is not put online,
  and going back stays.
- Another version (`ghost:6`): in its **Settings**, or `hostrix image blog ghost:6`,
  then deploy.

### Private images

A Dockerfile that starts from an image not everybody reads (`FROM
ghcr.io/acme/base:1`), in a container: on the page **GitHub**, under **Private
images**, give the name of the image, and an account of its registry with a token
that only reads the images (Docker Hub too: `docker.io`, that then allows more
downloads).

- Tried on this image first, it is kept in `secrets/registry-logins.json`, for
  `hostrixd` alone, and goes in the sealed backups. There is one for each registry,
  given by an administrator (`PUT /v1/registries`); **Forget its token** deletes it.
- It serves the applications whose repository was given by who manages the
  installation. The engine alone sees it: no command of a build does, nor the image.

### A repository elsewhere

Without the GitHub App, or elsewhere than on GitHub (GitLab, Codeberg, Bitbucket,
a server of your own): on the page **GitHub**, paste the address of the
repository under **Any public repository**, then **Deploy it**.

- Nobody tells of the pushes to these: HOSTRIX looks at their branches every two
  minutes (`deployments.look_every_secs`) and deploys what is new. It catches up
  in the same way on a push to GitHub missed while it was away. Going back to a
  release before stays: only a new commit deploys.
- **Private**, elsewhere than on GitHub: the page asks for a token of that server,
  that only reads the repositories. Tried first, it is kept in
  `secrets/repository-tokens.json`, for `hostrixd` alone, and goes in the sealed
  backups. There is one for each server, given by an administrator; **Forget its
  token** deletes it. On GitHub, the App reads the private repositories.
- The address is in `https://`, and its server is reached from the Internet: an
  address of the private network is refused.
- The previews of pull requests and the state of the deployments remain those of
  GitHub alone.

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
2. From here on, updates are signed: add the key of the releases to
   `/etc/hostrix/hostrix.toml`, under the line `[updates]` already there. Not
   before step 1: 0.1.0 does not know this setting.

   ```toml
   public_keys = ["fae65c8fca77dc253d7c2d83e65c216562b593b71a3a7abf481cf9ee580b0f04"]
   ```

3. Run the installer of the new version. It also replaces the services, which
   the sandbox of the builds needs.
4. `hostrixd --doctor` says what is left to do.

From one later version to the next, the previous one still starts on the
database: an update that fails goes back by itself.

## Moving to another VPS

HOSTRIX belongs to no provider: the whole server (applications, variables,
secrets, volumes, accounts, configuration, with `hostrix.env` and the key of
the GitHub App) moves in one folder, sealed under a passphrase you choose (12
characters or more).

On the old server:

```sh
systemctl stop hostrixd hostrix-machines
runuser -u hostrix -- /usr/local/bin/hostrixd --move-out /var/lib/hostrix/move   # asks: type the passphrase, then Enter
scp -r /var/lib/hostrix/move root@NEW-SERVER:/root/hostrix-move
```

On the new one, whatever its Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
  | HOSTRIX_MOVE_IN=/root/hostrix-move bash
```

Then point the DNS of your domains to it. Each application is built again there
from its commit (its repository must be reachable), and the certificates are
issued again. Put the new addresses in `domains.server_addresses` if it was
set. Add `HOSTRIX_DOCKER=1` for applications in containers, and
`HOSTRIX_MACHINES=1` for virtual machines, which come too. The databases of
`[databases]` stop, then come with all they can go back to: they need
`HOSTRIX_DOCKER=1`, and a disk that has room for them once more in the folder. If
`[database] encryption_key` was set, the new server needs the same one first.
Keep the old server until the new one answers: nothing is deleted from it. The
folder holds everything: delete it from both once done.

## Uninstalling

```sh
systemctl disable --now hostrixd hostrixd.socket hostrix-agent
nft delete table inet hostrix
rm /etc/systemd/system/hostrixd.service /etc/systemd/system/hostrixd.socket /etc/systemd/system/hostrix-agent.service
rm /usr/local/bin/hostrixd /usr/local/bin/hostrix-agent /usr/local/bin/hostrix
rm -r /usr/share/hostrix /var/log/hostrix-apps
```

`/etc/hostrix`, `/var/lib/hostrix` and `/var/lib/hostrix-agent` hold the
configuration and the data: remove them only once you have a backup you no
longer need.
