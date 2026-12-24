# Services

Things others made, installed in one click on your server: a password store, a
monitor, a blog, with the database they need. Each is then an application like
the others: its logs, its domains, its [variables](apps.md#variables) and its
backups are in the same places. The page **Services** of the dashboard does all
of this too, from a phone.

## Installing one

```sh
hostrix services catalog                         # what there is
hostrix services read miniflux                   # what it is, and what it would do
hostrix services install miniflux feeds --set ADMIN_USERNAME=ada
hostrix services                                 # how far it is, and where it answers
```

- **What it needs is made**: its settings, its secrets, its volumes, and a
  [database](storage.md#databases) of its own when it wants one (`[databases]`
  must then be enabled). Its address is under `domains.base`, or a
  [domain](apps.md#domains-and-certificates) you add.
- **A password HOSTRIX makes to sign in with is said once**, when it is
  installed: write it down. Said yourself with `--set`, it is yours.
- It belongs to a project of an organisation: `--org` and `--project` when there
  are several. It has no repository: it is deployed from what was read when it
  was installed, kept in the database of HOSTRIX.

| Service | What for | Its database |
| --- | --- | --- |
| `gitea` | Git repositories | - |
| `grafana` | Drawing measures | - |
| `meilisearch` | A search engine | - |
| `memos` | Short notes | - |
| `miniflux` | Reading feeds | PostgreSQL |
| `ntfy` | Notifications on a phone | - |
| `umami` | Counting visits, without cookies | PostgreSQL |
| `uptime-kuma` | Watching sites | - |
| `vaultwarden` | Passwords | - |
| `wordpress` | A site or a blog | MariaDB |

The first person to open `gitea`, `memos`, `uptime-kuma`, `vaultwarden` or
`wordpress` may make its account: open it at once.

### Several at once

```sh
hostrix services install-all watch home          # home-…: Uptime Kuma, ntfy, Grafana
```

`watch`, `team` (Gitea, Memos, Vaultwarden), `site` (WordPress, Umami, Uptime
Kuma) and `web-app` (an application to replace by yours, its PostgreSQL and its
cache: give it a repository when you have one). All the parts are made, or none.

## Later versions

```sh
hostrix services update feeds                    # to the newest, or --version
hostrix services rollback feeds                  # the version before, the data as it is
hostrix services rollback feeds --data --confirm feeds   # and the data as it was then
```

- **Before an update**, its volumes are copied on the server (it stops
  meanwhile, and there must be room for them) and its databases must have a
  backup to go back to. One copy is kept: that of the last update.
- **A version that does not start changes nothing**: the one before goes on, and
  `hostrix services` says why.
- `--data` loses what was written since; the volumes as they are now are kept
  aside until the next change.
- Updates are never made by themselves. What HOSTRIX offers follows its own
  versions; what others publish is looked at every hour, or at once with
  `hostrix services catalog --refresh`.

## Taking one away

```sh
hostrix services show feeds                      # what goes with it
hostrix services remove feeds --confirm feeds    # all of it
```

Its application, its addresses, its secrets, its images, its volumes and their
copies, its databases and their backups. A database another application uses
stays. `--keep-data` leaves the volumes and the databases.

## Services others publish

Only those of the publishers you name, each for the services you name. In
`hostrix.toml`, then hostrixd restarted:

```toml
[[plugins.publishers]]
name = "acme"
keys = ["<public key>"]
services = ["notes"]
url = "https://acme.example.org/hostrix"         # or a folder of the server: /srv/acme
```

- **Signed**: a package that is not signed by one of these keys, or whose name
  is not in `services`, is not there. A publisher cannot take the name of a
  service that comes with HOSTRIX.
- **Read, then accepted**: `hostrix services install notes` first shows its
  images, the commands run to make it, what it keeps and what it is given, and
  installs nothing. Said again with `--accept` and the digest shown, it installs
  that and nothing else; so does an update.
- **Checked**: refused, whoever signed it, when an image is not pinned by its
  digest, when its Dockerfile reads the web (`ADD`), another image or a secret of
  the build, or when its `hostrix.toml` is not that of a container.
- **Shut in**, as any [container](apps.md#native-or-container): no privilege,
  not root, its volumes and nothing else of the server. It may reach the
  Internet, and what it is given: trust its publisher with that.

### Publishing one

A folder with `service.json`, `hostrix.toml`, a `Dockerfile` and nothing it does
not need. Those of HOSTRIX are in [`services`](../../services), to start from.

```sh
hostrix plugin key acme.key                       # once; keep it secret
hostrix service check notes                       # what is refused, and what it would do
PLUGIN_KEY=$(cat acme.key) hostrix service publish notes --to public
```

`public` then has the package and `index.json`: serve this folder in HTTPS, as it
is. A version is never changed once published: raise `version`. Plugins are
published the same way, `hostrix plugin publish ntfy --to public`; those who name
`acme` see them with `hostrix plugins available`, bring one with `hostrix plugins
bring ntfy`, then [approve it](operations.md#installing-one).

In `service.json`, each setting has one of `default`, `fill = "url"` (its own
address) or `generate` (a secret of so many characters), or is asked. `told`:
what is made is said to who installs it.
