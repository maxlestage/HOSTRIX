# Operations

[Documentation](README.md) · [Français](../fr/operations.md) · [Español](../es/operations.md)

## Backups

The **Backups** page says where they go, what each place keeps and how old the newest is. Without a
destination in `[backups]`, an owner chooses one there, without a terminal: a bucket at any S3
provider (Cloudflare R2, OVHcloud, Scaleway, Backblaze, AWS), its address, the id of its key and
the key. HOSTRIX first writes a small file there, reads it back and deletes it, then starts again
with it, a few seconds. A passphrase is then shown, once: **keep it away from this server**; with
the bucket, it is enough to bring everything back on a new one. The databases, the buckets and the
disks of the machines are copied there too. A bucket may take several servers, each in its folder.
*Back up now* makes one at once.

A backup holds the database and every volume, encrypted with the key in
`data_dir/secrets/backup.key` (**keep a copy of it elsewhere**: without it, a
backup cannot be read). It is sent to every destination of `[backups]` (a
directory, an S3-compatible bucket), every `every_hours` since the last one, even when HOSTRIX started again meanwhile; the newest `keep` are
kept, and the last one of each of the `keep_daily` days, `keep_weekly` weeks and
`keep_monthly` months. Each scheduled backup is restored on the side right after it is made, to
prove it can be (a drill).

```sh
hostrixd --list-backups                     # the backups, the newest first
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --backup-now # one now (hostrixd stopped), proved to restore
```

A backup also holds the configuration (`hostrix.toml`) and a manifest: every
file with its size and SHA-256, checked right after decryption, before anything
is restored (a file missing, changed or added stops the restore).

And what the server is for the others: the authority of its nodes and of its
regions, its link with the global server, its certificates, the internal
addresses and the approved plugins. Restored elsewhere, your nodes and your
regions recognise it and come back by themselves, if the address they call leads
to the new one. A new server already started once has its own: they are set
aside (`….before-<date>`). The logs are not kept; the applications are built
again from their repository. Managed databases, buckets and machines have copies
of their own (`[copies]`), and go with `--move-out`.

Its keys (`backup.key`, `database.key`, `master.key`) are needed to read it
elsewhere. With `[backups] passphrase` (better `HOSTRIX_BACKUPS__PASSPHRASE`, 12
characters or more), they are sealed under it beside each backup
(`<backup>.keys`, Argon2id and XChaCha20-Poly1305): a new server needs only the
backups and the passphrase (**keep it away from the server**). Without it, copy
the folder `data_dir/secrets/` of the old server into the new one first;
hostrixd says what is missing otherwise.

To move to another server, `--move-out` and `HOSTRIX_MOVE_IN` do all of this in
two commands: [Moving to another VPS](install.md#moving-to-another-vps).

To restore the whole server, on a new one: just installed, even started and with
its first account made. What it had is set aside (`db.before-<date>`,
`secrets.before-<date>`); a server with applications, several accounts or nodes
of its own is refused.

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --restore-backup hostrix-20261220T030000Z-….hxb
systemctl start hostrixd
```

The configuration of the old server is put aside in
`data_dir/restored-hostrix.toml`, to compare with the new one, `hostrix.env` and
the key of the GitHub App beside it (`restored-hostrix.env`,
`restored-github-app.pem`). Once started,
hostrixd puts every application back: on a new server, where
what was built is not there, each release is built again from its commit (its
repository must be reachable), and the certificates are issued again.

Besides, the database keeps its own snapshots (`[database] backup`); an empty
database directory is restored from them at startup. `hostrixd --restore <dir>`
restores one by hand.

### The backups of one application

The backups of the server hold every application. One that writes much, or
whose data matters more, may have a policy of its own: how often, what is kept,
and where.

```sh
hostrix backups shop                       # its policy, how it goes, its backups
hostrix backups shop policy --every 6 --last 8 --daily 7 --weekly 4 --monthly 12
hostrix backups shop policy --to offsite   # these destinations only; `all` for every one
hostrix backups shop now                   # one now
hostrix backups shop off                   # only the backups of the server again
```

- The **short** retention keeps the newest (`--last`), whatever their age; the
  **long** one keeps the last of each day, week (from Monday) and month, in UTC.
  They add up; only the periods that have a backup count, so a server stopped
  for a month loses none of the older ones.
- Such a backup holds the **volumes** of the application alone, frozen while
  they are archived, encrypted with the same key. What the database of HOSTRIX
  says of it (its secrets, its settings) is in the backups of the server.
- The destinations are those of `[backups]`, by name (`folder`, `bucket`, and
  `[[backups.destinations]]`). The two kinds of backups never delete each other.
- One that fails is tried again within the hour. The state of the server says
  when it is late, failed, or missing from a destination.
- The backups of a deleted application stay on the destinations, until someone
  deletes them there.

### Restore one application, or one volume

From a phone: the page of the application, *Backups → Bring its data back*, then
the day. How often it is backed up, and for how long, is chosen there too. Or,
while hostrixd runs, touching nothing else:

```sh
hostrix backups shop restorable                          # its own backups and those of the server
hostrix backups shop restore <name> --confirm shop       # all the volumes it holds of shop
hostrix backups shop restore <name> --volume data --confirm shop
hostrix backups shop                                     # how it went
```

1. The backup is fetched, decrypted and checked, apart.
2. What is there now is **backed up first**: when it cannot be, nothing is
   changed. To change your mind, restore that backup; its name is given.
3. Each volume is unpacked beside the one in place, then exchanged at once: a
   restore cut short leaves the volume as it was.
4. What runs of the application (all its environments share its volumes) is
   started again, to mount what was brought back. What was stopped stays so.

What the application writes between the backup of step 2 and the exchange is
lost: stop its writes first when it matters. A volume the backup does not hold
stays as it is. Only the volumes come back: the settings and the secrets are in
the database, restored with the whole server. It takes the right to delete the
application.

Without the API, hostrixd stopped, `--into` does the same, and also takes the
backup of an application deleted since:

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --restore-backup app_….hxb --into shop --volume data
systemctl start hostrixd
```

### Control restores

A backup is proved right after it is made. What is kept is proved again,
because a disk or a bucket may damage it later: every `check_every_hours`
(a week), each destination has one backup of the server and one of each
application restored — the newest never checked there, then in turn, so that
all of them are.

It happens aside, in a folder of `paths.data_dir/backups` that goes afterwards:
fetched from that destination, decrypted, every file checked, the database
opened, the volumes unpacked. Nothing of the production is read nor written,
and the application is **not** started on the copy, which could write to its
customers. The restores wait for each other, and are put off when the disk has
no room for them.

One that does not restore is an alert at once, and stays critical in the health
of the server until it restores again or is no longer kept; the next one is
checked the day after. A destination that does not answer says nothing of the
backup: it is tried again an hour later.

```sh
hostrix backups shop check      # the last one, now
hostrix backups shop            # how the last one went, and how long it took
```

### What may be lost, and how long it may take

Two objectives, for the server and the applications that say nothing else:

```toml
[backups]
every_hours = 24
rpo_hours = 30      # at most 30 hours of data lost (RPO)
rto_minutes = 20    # at most 20 minutes to restore (RTO)
```

or for one application (`0` is no objective, `--as-server` goes back to those of
the server):

```sh
hostrix recovery shop --rpo 6 --rto 10
hostrix recovery          # the server and each application, measured
```

- **Lost now**: the age of the newest backup that holds its data, its own or one
  of the server; all of it since it exists when there is none. **At worst**: the
  longest time without a backup over the last 30 days, those pruned since
  counted.
- **Last restore**: how long the last one really took, volumes brought back or a
  control restore; of a backup of the server when the application was never
  restored alone. Nothing is estimated: without a restore, it is not measured. A
  whole server lost also takes the time of a new one.

What would be lost over its objective is critical in the health of the server,
and a backup is then made, as `[healing]` allows; a restore too long is a
warning. An objective needs backups more often than it: every 6 hours at most
for 8 hours, since a backup is as old as its period just before the next one.
`GET /v1/recovery` and the report (`hostrix report`) hold the same, the dashboard
shows it in the *Backups* tab of the application.

## Damaged data

At each start, hostrixd reads every page of its database (checksums, order,
sizes), checks the chain of its audit log, and walks the volumes for what can
no longer be read. A damaged database is not written to: hostrixd stops and
says what to do. A broken audit log or unreadable volumes raise a critical
alert, and the applications keep running.

```sh
hostrixd --check-integrity     # the same check, hostrixd stopped; exits 1 when something is wrong
hostrixd --restore-snapshot    # the last snapshot of the database put back; the damaged one moved aside
```

`--restore-snapshot` keeps the damaged database (`data_dir/db.damaged-<when>`),
checks the restored one, and says from when it is: what was written after is
lost. With no sound snapshot, restore a backup.

## The audit log

Every change made on the server is written in its audit log: who (a user,
GitHub, or a part of HOSTRIX), what (`app.create`, `secret.revoke`,
`github.push`…), on what, from which address, and when. Read it with
`hostrix audit` or `GET /v1/audit` (`?app=` for one application).

- **Chained.** Each entry carries the SHA-256 hash of the one before it: an
  entry changed, removed or added in the middle breaks the chain from there,
  and the check names it.
- **Copied apart from the database.** Every five minutes, at each stop and
  with `--backup-now`, the new entries are added to files of their own,
  `data_dir/backups/audit/audit-<first entry>.jsonl` (one entry a line, ten
  thousand a file, readable by hostrixd only), which are only ever added to.
  With `[backups]` configured, each file that changed is sent to every
  destination, encrypted as the backups are, beside them and never deleted
  with the old ones.
- **Checked against its copy** at each start, every day, by
  `hostrixd --check-integrity` and by `GET /v1/audit/integrity`. A log that
  is sound by itself but is no longer the one that was copied (its last
  entries removed, the whole rewritten, a database put back from an older
  backup) is found, and a critical alert says from which entry.
- **Never written over.** When the log no longer continues its copy,
  hostrixd keeps the copy whole in
  `data_dir/backups/audit-until-<entry>-<when>/` (the proof of what the log
  held), writes `audit.copy.restart` in the log and starts a new copy. This
  happens once after a database is restored from a backup: the entries
  written since that backup are in the copy set aside.
- **For every change.** Each route of the API that changes something leaves
  an entry when it succeeds; the API description says so for each
  (`x-hostrix-audit`: `always`, `sometimes` or `never`, with the reason).
  Should a route ever forget its entry, hostrixd writes one itself
  (`api.change`, with the route and the address). A push, a pull request or
  a release from GitHub is written for each application it concerns
  (`github.push`…), with who pushed: a deployment is traced back to its push.

```sh
hostrixd --audit-copies                # the copies kept beside the backups
hostrixd --fetch-audit-copy <name>     # one of them, decrypted, into data_dir/backups/audit-fetched/
```

The copy on the server protects against a database changed or replaced;
whoever is root on the server can change both. The copy sent away is the one
out of their reach: send it to a bucket that keeps the versions of what it
receives (the file being filled is sent again as it grows).

### One place for every log

```toml
[audit]
forward_url = "https://logs.example.com/hostrix"
authorization_file = "/etc/hostrix/logs.token"   # sent as `Authorization`, if it asks one
source = "paris-1"                               # what this server is called there
```

- **Sent as it is written**, in order, to an address that takes lines of JSON
  (`POST`, `application/x-ndjson`): Vector, Fluent Bit, Loki through one of them, or
  a program of yours. What was written before is sent first.
- **Nothing is lost**: how far it has gone moves only once the place answered 2xx. It
  is asked again for as long as it takes, and an alert says so after an hour. An
  entry may come twice after a cut: `source`, `series` and `seq` tell which it is.
- **Signed**: `X-Hostrix-Signature: ed25519=…` signs the body as it is, with the key
  that `hostrix audit --collection` shows. Each entry also carries its number, its
  hash and the one before.
- **The regions**: a server that is in a region of another gives it its log with
  `[region] audit = true`. It is off by default: who did what, and from which
  address, then leaves that server, maybe its country. `hostrix audit --region`
  reads what was collected; it is sent on with the rest, and stays when the region
  is removed.
- What a region gives is checked entry by entry. A log that no longer goes on from
  what was collected raises a critical alert, and is collected apart.

## How much one server carries

Measured on one server of 4 processors and 16 GiB (`tools/load.py`: a real
hostrixd, small native applications, every commit pushed at once):

| | 100 applications | 1,000 applications |
| --- | ---: | ---: |
| All built and deployed | 8 s | 76 s |
| Requests per second through the proxy | 34,000 | 37,000 |
| Requests lost while one in ten is redeployed | 0 | 0 |
| Memory of hostrixd, at most | 450 MiB | 700 MiB |
| All answering after a restart of hostrixd | 6 s | under a minute |

- What your applications take comes on top: their memory is usually the first
  limit, then their builds.
- The applications start again several at once after a restart, two for each
  processor: a slow one to start does not hold the others.
- Past some 900 instances, widen `[proxy] app_port_start` and `app_port_end`,
  and `[network] service_port_start` and `service_port_end` (1,000 ports each
  by default): a release being replaced holds its port until the new one
  serves.
- The CI runs it every night with a hundred applications, against limits
  (`tools/lib/load.ry`). On a machine of yours, never the one that serves:
  `tools/load.py --apps 1000 --out load.json`, then
  `rythme tools/load_report.ry load.json`.

### With regions

A global server and four regions of 25 applications each, all on one machine of 4
processors (`tools/load_regions.py`), then the global server and a region killed
while the visitors ask:

| | Measured |
| --- | ---: |
| Deployments per minute, ordered by the global server | 1,087 |
| An answer of the global API meanwhile, 99 times in 100 | under 8 ms |
| Requests lost while the global server is down | 0 |
| Every application known again, once it is back | 11 s |
| A region lost is said | 20 s |
| Requests lost by the other regions | 0 |
| Memory of the global server, at most | 136 MiB |

`tools/load_regions.py --out regions.json`, then
`rythme tools/load_report.ry regions.json`, does it again; the CI does every night.

## Monitoring and alerts

- `GET /v1/status` (and the dashboard): everything that can be wrong, checked
  every minute, with its kind (`fault`) and since when:

  | `fault` | What is looked at | Warning | Critical |
  | --- | --- | --- | --- |
  | `process` | The instances of each release | Some missing | None runs, or a crash loop |
  | `tcp` | An unhealthy instance accepts no connection | Some | None is well |
  | `http` | An unhealthy instance that listens; the share of failed requests over 5 minutes (from 20 requests) | Some; 10 % | None is well; 50 % |
  | `memory` | The server over 3 minutes; the instances against their limit | 90 % | 95 % (server) |
  | `cpu` | The processors over 10 minutes | 95 % | never |
  | `disk` | The disk of the data | 90 % | 95 % |
  | `proxy` | Its ports answer; each domain leads to a live instance | | Otherwise |
  | `certificate` | Its end; its files are on the server | 21 days, failed, missing | 7 days |
  | `backup` | Its age, its last restore drill; for each application with its own policy, its last backup | None configured | Late, failed, does not restore |
  | `corruption` | The database, the audit log, the artifacts running, read again every day | | Damaged |
  | `node` | Each node of the cluster | Back after an incident | Lost |
- `GET /v1/metrics`: the server, processor, memory, disk, network.
- Alerts (a deployment failing, an application crashing in a loop, a
  certificate expiring, a backup late, a disk nearly full, a volume over 90 %
  of its quota, a budget passed…) go to the channels of `[alerts]` and to those
  added from the dashboard: e-mail, Slack, Discord, ntfy, Telegram, a signed
  webhook. `POST /v1/alerts/test` sends a test to each channel.
- **A channel without a terminal**: page *Alerts*, *Tell someone else*. A test
  goes first: a channel it does not reach is not kept. Nothing restarts. The
  address is in `https://` and leads to the Internet; a service at home is named
  in `plugins.private_hosts`. E-mails always leave with TLS. These channels are
  kept in `secrets/alerts.toml`, which HOSTRIX alone reads, and follow the
  backups, encrypted. Those of the configuration are still changed there.
- **On your phone**: in the dashboard, *My account → Notifications → Show them
  on this device*. On an iPhone or an iPad, first *Share → Add to Home Screen*,
  and open HOSTRIX from there; on Android and on a computer, the browser is
  enough. No Apple or Google account is needed, nor an application. It takes
  the dashboard at an `https://` address of its own (`api.public_url`).
  - Each person chooses, for each device: everything, what needs attention, or
    only what is critical. They are told what they may see, no more: the alerts
    and the deployments of their applications, the budgets of who sees the
    bills, and what waits for the answer of who may give it.
  - Each message is encrypted for the device (Web Push, RFC 8291): Apple,
    Google, Mozilla or Microsoft carry it without reading it. A deployment that
    fails is told without why: a phone shows it to whoever stands by.
  - A phone is lost? End its session (*My account*, from another device): it is
    told nothing more. Signing out does the same, until you sign in again.
  - `alerts.push = false` turns them off for everybody;
    `alerts.push_services` adds the push service of another browser. The server
    writes to those services alone, over HTTPS.

- **Alerts of your own**, over a duration: `[[alerts.thresholds]]` says a
  measure that must not stay at a level for a while, on the server
  (`cpu_percent`, `memory_percent`, `disk_percent`), on each application
  (`on = "apps"`) or on one (`on = "shop"`: `cpu_percent` of one CPU,
  `memory_mib`, `error_percent`, `p95_ms`):

  ```toml
  [[alerts.thresholds]]
  name = "cpu-high"
  metric = "cpu_percent"
  above = 90
  for_minutes = 5
  severity = "warning"      # or critical
  ```

  It is checked every minute with the rest, on the measures taken every 15
  seconds: it holds when **every** measure of the last `for_minutes` is at the
  level or above, so a peak never alerts. It is told once when it starts to
  hold and once when it no longer does, to the channels its severity reaches,
  shows in `GET /v1/status` as `rule cpu-high` (or `rule slow: shop`), and
  opens an incident. Nothing is repaired because of it. Nothing is said of a
  rule until the measures cover its minutes: after a restart, wait that long.
- **A node that is no longer heard from** is critical (`node <name>`), told
  like the rest, and its instances are started again elsewhere (see the
  cluster).
- **A report to take away**: `GET /v1/report?days=30` answers, for each
  application you may see, what it used over the period (hours measured,
  processor, memory, requests, errors, availability, p95) and its incidents,
  then the incidents themselves, those of the server included for who sees
  everything. `format=markdown` answers a text to read, `format=csv` a table
  for a spreadsheet (`section=apps`, or `section=incidents`), both as a file:

  ```sh
  curl -H "Authorization: Bearer $TOKEN" \
    "https://hostrix.example.com/v1/report?days=30&format=csv" -o apps.csv
  ```

  The usage comes from the hours kept (`[metrics] keep_days`); the incidents
  are those the monitor recorded, kept a year.

## What repairs itself

What the monitor finds is repaired within the policies of `[healing]`
(configuration), the least costly first, and every repair is kept with its reason
(`GET /v1/repairs`):

| What is seen | What is done |
| --- | --- |
| No instance, or some missing | The release is started again, then rolled back |
| A crash loop | The last release that went live comes back; with none, **quarantine** |
| No connection, wrong answers, failing requests | Started again; rolled back first when the release is less than an hour old |
| A domain that leads nowhere | The domains are routed again |
| A certificate that ends, failed or is missing | Asked for again |
| A backup late or failed | Made now |
| A disk nearly full | Old artifacts, images and repository caches are deleted, **if a person agrees** (or `mode = "auto"`) |
| A damaged artifact | The release is built again from its commit, if a person agrees |
| A damaged database | Its last snapshot is put back, **if an owner agrees**: HOSTRIX restarts for it, what was written since the snapshot is lost, and the damaged database is kept beside (`db.damaged-…`) |

An application in **quarantine** stays stopped, even after a restart of HOSTRIX,
until someone deploys it, rolls it back, or starts it again
(`POST /v1/apps/:id/restart`). An application with one instance that works is never
put in quarantine. A rollback never goes over a destructive migration by itself,
and is asked for when `deployments.auto_rollback` is off.

## The history of incidents

`GET /v1/incidents` lists what went wrong (`?app=shop`, `?open=true`), and
`GET /v1/incidents/:id` tells one whole: the node and the application, since when,
as bad as it got, the diagnosis and how sure it was, what was measured in the
quarter of an hour before, the last 50 lines of the application, how it changed,
each repair asked or made, how it ended and how long it took. How it ended is told
apart: a repair of HOSTRIX (`repair`), a release that went live (`deployment`), or
nothing done (`by_itself`). Back within five minutes, it is the same incident.
Incidents are kept a year, or until their application is deleted.

### A page for everybody

In *Organisations*, *Status pages* makes a page that anybody reads without an account, at
`/status/<name>` of the address of HOSTRIX: the applications chosen, how each goes, its last 30
days, its past incidents, and what you want to say (works that are coming, what is being
repaired). It is in English, French or Spanish as the reader prefers, and says when an incident
was and how bad, never what was seen. "Up" is the time without a critical incident, as HOSTRIX
sees it from this server: when the whole server is down, so is the page. With the API:
`PUT /v1/organizations/:org/status-pages/:page` `{"apps": [{"app": "shop", "title": "The shop"}]}`.

## Users and security

| Role | May |
| --- | --- |
| `guest` | Nothing by itself: only what a role given on one application or environment allows |
| `viewer` | See the applications, their logs and metrics |
| `billing` | See the applications and their metrics, not their logs |
| `developer` | As a viewer, and create, configure and deploy applications, their domains and secrets; make API tokens |
| `operator` | As a viewer, and deploy, restart, scale, manage domains, and run the server (nodes, alerts, clean-ups); neither the settings of the applications nor their secrets |
| `security` | As a viewer, and manage secrets, see the users and lock them out, read the audit log |
| `admin` | Everything but the owners: also delete applications, manage users, organisations, plugins and who has access to what |
| `owner` | Everything, owners included |

`GET /v1/roles` lists every role with its permissions, and every permission
with the resource and the action it is about. `GET /v1/me` says what you hold.

### Roles on one application or environment

Beside the role on the whole installation, a role can be given on one
application, or on one of its environments alone (and on an organisation or a
project: see [Organisations](#organisations)):

```sh
# developer on the shop
curl -X PUT …/v1/apps/shop/access/ana@example.com -d '{"role": "developer"}'
# operator on its staging only
curl -X PUT …/v1/apps/shop/access/ana@example.com \
  -d '{"role": "operator", "environment": "staging"}'
curl …/v1/apps/shop/access                       # who has what there
curl -X DELETE …/v1/apps/shop/access/ana@example.com?environment=staging
```

- The roles add up: what the role on the installation allows everywhere, and
  what each given role allows where it is given. A `guest` with `developer`
  on the shop works on the shop and sees nothing else.
- A role given on one thing carries what is about the applications: seeing,
  logs, metrics, settings, deployments, domains, secrets, deletion, access,
  and the audit entries of that application (`GET /v1/audit?app=`). It never
  carries the users, the server (nodes, alerts) nor the owners; `owner` and
  `guest` are roles of the installation only. Making an application takes
  the role on the installation.
- On an environment, a role covers that environment: its settings, deploying
  and scaling it, its bounds, its domains. Restarting, rolling back, the
  canary and autoscaling act on production. The logs, the secrets and the
  settings of the application take a role on the application.
- Access is given and taken back by whoever manages it there: the admins of
  the installation, of the application or of the environment. Nobody gives
  more than they hold. Both are written in the audit log (`access.give`,
  `access.take`); the roles given go away with the application or the
  environment.
- The lists show what you may see: applications, status, incidents, repairs,
  live events. What is about the server itself is shown to who sees all of it.
- `GET /v1/users/:id/access` says everything a user may do.
- `POST /v1/users/:id/lock` locks a user out at once (disabled, sessions
  ended): for `security` as for the admins; an owner only by an owner.
  Letting them back in is `PATCH /v1/users/:id` `{"disabled": false}`.

### Organisations

An organisation groups people and projects; a project groups applications. A
role given on an organisation counts on all its applications, a role given on
a project on those of the project.

```sh
curl -X POST …/v1/organizations -d '{"name": "acme", "title": "Acme Corp"}'
curl -X PUT …/v1/organizations/acme/members/ana@example.com -d '{"role": "admin"}'
curl -X POST …/v1/organizations/acme/projects -d '{"name": "web"}'
curl -X POST …/v1/apps -d '{"name": "shop", "organization": "acme", "project": "web"}'
curl -X PUT …/v1/apps/blog/project -d '{"organization": "acme", "project": "web"}'
```

- An organisation is made and deleted by the admins of the installation
  (`manage_organizations`), who also set its **quotas**
  (`PUT /v1/organizations/:org/quotas`): the most applications, projects and
  members (everyone with a role on it or on one of its projects) it may have,
  and the most instances one environment of its applications may run. A limit
  under what is used already removes nothing: nothing more is added.
  `GET /v1/organizations/:org` shows what it uses.
- The rest is done by its own admins: its name for people, its projects, its
  members, its invitations. Its developers make projects and applications in
  it; a developer of one project makes applications in that project.
- **Members**: `PUT /v1/organizations/:org/members/:user` gives a role on the
  organisation, `…/projects/:project/access/:user` on one project.
  `DELETE …/members/:user` takes someone out of the organisation: everything
  they were given in it goes, on its projects and applications too.
- **Invitations**: `POST /v1/organizations/:org/invitations`
  `{"email", "role"}` answers a token, shown once. HOSTRIX sends no e-mail:
  pass it on. Whoever holds it joins with `POST /v1/invitations/accept`:
  signed in with the address invited, or with `name` and `password` to make
  their account (a `guest` of the installation, a member of the
  organisation). It is good for seven days and used once; inviting the same
  address again replaces it, `DELETE` withdraws it; it is worth nothing once
  who made it may no longer give that role. An account made so has not proved
  its address: the first time a sign-in provider vouches for it, whoever it
  belongs to takes the account, and its password, keys and sessions end.
- An application comes into a project (`PUT /v1/apps/:id/project`) by who
  manages its access and the applications of the project; `DELETE` takes it
  out. An organisation or a project that has applications is not deleted.
- Who has nothing in an organisation is answered 403, whether it exists or
  not.

### Accounts, sessions and protections

- Passwords are hashed with Argon2id; sign-in attempts are limited.
- Two-factor authentication (TOTP), with ten recovery codes:
  `POST /v1/me/totp/setup` then `/v1/me/totp/enable`. Changing the password,
  the second factor or the recovery codes asks the password again, and a code
  when two-factor authentication is on; the other sessions end when the
  password changes or two-factor authentication is turned on.
- Phone **and** recovery codes lost: an admin turns it off for someone with
  `POST /v1/users/:id/totp/reset` (an owner's: another owner). The only owner,
  on the server, hostrixd stopped: `hostrixd --reset-two-factor
  you@example.com`. The password is still asked.
- Where you are signed in: `GET /v1/me/sessions` and `GET /v1/me/devices`.
  `DELETE` ends one session, or forgets a device and ends its sessions;
  `POST /v1/me/sessions/end-others` ends all but this one. A sign-in from
  another device is written in the audit log (`new_device`).
- An application is fetched from a private repository with the rights of the
  GitHub App only once it was connected by who manages every
  application of the installation, or in an organisation that already uses it.
  The others
  are fetched as anybody could; so are the submodules in other repositories.
- API tokens (`POST /v1/tokens`), each with its expiry, revocable, and
  [limited](#programs-limited-tokens-rules-of-access) if you say so.
- Every change is written in an **audit log** chained by hashes and copied
  apart from the database: see [The audit log](#the-audit-log).
- Each build is limited in processor, memory and processes (a cgroup of its own,
  delegated by systemd to hostrixd) and in what it writes (`[builds]`).
- Each build command runs in a sandbox (bubblewrap, installed with
  HOSTRIX): namespaces of its own, a read-only system where the data and the
  configuration of HOSTRIX are hidden, no socket of the system (Docker, the
  agent), no capability, 44 dangerous system calls refused (seccomp), the
  network cut if `[builds] network = "none"`.
- hostrixd runs without any privilege; the database and the secrets are
  encrypted; the API answers only on `127.0.0.1` by default.

### Programs, limited tokens, rules of access

A **limited token** does less than its owner: no more than a role, on one
application, environment, organisation or project, or both.

```sh
hostrix tokens create phone --role viewer --days 90
hostrix tokens create deploy --role developer --app shop --env production --days 30
```

It makes no other token, and does nothing once what it was made for is gone.

A **service account** is a program that acts by itself: a CI, a script. It has
no password and never signs in, does not leave with the person who made it, and
roles are given to it as to a person, by its address.

```sh
hostrix service-accounts create ci --description "Deploys the shop"
curl -X PUT …/v1/apps/shop/access/ci@services.hostrix.internal -d '{"role": "developer"}'
hostrix service-accounts add-key ci main        # shown once; 90 days, 365 at most
hostrix service-accounts set ci --disabled true  # its keys do nothing any more
```

- To replace a key: make the next one, put it in place, then revoke the one
  before; both work meanwhile. Nobody gives a program more than they hold; it
  is never an owner, and makes no key itself.
- **Without a key.** A program whose CI or cloud signs who it is (OpenID
  Connect) needs nothing secret: the account trusts it, and it gets a key of an
  hour against that proof. For the main branch of a repository on GitHub:

  ```sh
  hostrix service-accounts trust ci --github acme/shop --branch main
  ```

  then, in its workflow:

  ```yaml
  permissions:
    id-token: write
  steps:
    - run: |
        export HOSTRIX_API_URL=https://hostrix.example.com
        export HOSTRIX_API_TOKEN=$(hostrix exchange ci)
        hostrix deploy shop --wait
  ```

  Elsewhere: `--issuer https://gitlab.com --subject 'project_path:acme/shop:*'
  --audience hostrix`, and the token of the CI in `HOSTRIX_ID_TOKEN`. The
  issuer is reached in HTTPS, the token must be made for that audience, and
  hold a day at most. Someone else's repository proves nothing here.

A **rule of access** asks more of a request than a role: from where, at which
hours, with a second factor, from a session just opened, or never. It only
refuses; every rule that is about a request must be met.

```sh
# applications are deleted from the office only, whoever asks
hostrix access-rules set office --to-do delete_apps --network 203.0.113.0/24
# administrators have a second factor
hostrix access-rules set second --of admin --two-factor
# programs work on the shop during the day only
hostrix access-rules set day --kind service --app shop \
  --from 08:00 --to 19:00 --days mon,tue,wed,thu,fri --zone Europe/Paris
# changing the users takes having signed in less than 15 minutes ago
hostrix access-rules set fresh --to-do manage_users --session-minutes 15
hostrix access-rules enable office --off          # stopped, still written
```

- Without a word on whom or what it is about, a rule is about everyone and
  everything. A refusal says the name of the rule and what it asks. A socket
  already open is looked at again as it goes.
- A rule that would refuse whoever writes it to change it back is not taken. A
  rule about the owners (one that names no role is) is written by an owner.
- **Locked out all the same** (an address that changed)? On the server,
  hostrixd stopped: `hostrixd --suspend-access-rules` stops every rule; they
  stay written.
- The address is that of the visitor when HOSTRIX publishes the API itself, or
  when another proxy does, with `api.trust_proxy = true`.

### The keys of the server

```sh
hostrix keys                     # what each protects, its fingerprint, how old it is
hostrix keys rotate secrets      # a new master key: nothing stops, no secret changes
hostrix keys rotate identities   # what signs who enters the protected applications
hostrix keys rotate nodes        # the authority of the nodes and of the regions
hostrix keys forget --yes        # the master keys replaced, at once
```

They are also on the Users page. A value never shows: only the start of a
SHA-256, to compare a copy kept elsewhere with what is in use.

- **`secrets`**, the master key, wraps the key of each secret, of each bucket and
  of each database. Replacing it wraps them all again. `[keys]
  rotate_secrets_days` does it by itself. If you keep a copy of
  `secrets/master.key`, make it again; `<backup>.keys` always has the right ones.
- **The one before is kept** for `keep_retired_days`, for the backups made with
  it: what a restore brings back is wrapped with the key of now at the start. If
  it leaked, `hostrix keys forget --yes` erases it: the secrets of these backups
  open no more.
- **`identities`** signs who enters the
  [applications reserved to their people](apps.md#reserved-to-its-people).
  Replaced, whoever is inside goes in again through HOSTRIX, at once.
- **`nodes`** is the authority that signs the certificates of the nodes and of the
  regions. A certificate is replaced by itself, over the connection, a month
  before it ends; the authority too, a year before (it lasts ten). Replacing it
  leaves nobody out: the two are trusted until each node and each region has its
  next certificate, at once for those connected. `hostrix keys` says who is
  awaited; `hostrix keys rotate nodes --leave` ends without them, to revoke and
  register again. If its key leaked, use it: the first one is trusted no more. A
  node or a region older than this version is awaited until it is updated.
- **`database` and `backups`** are made once: they are listed, not replaced.

A master key that leaked **with** a copy of the database reveals the secrets of
that day: replace the secrets themselves too.

### What runs: libraries, vulnerabilities, provenance

At each build HOSTRIX keeps the list of the libraries its lock files name:
`package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`, `Cargo.lock`, `go.mod`,
`requirements.txt` (the versions fixed with `==`), `poetry.lock`, `uv.lock` and
`Pipfile.lock`. The packages of the system in an image are not in it.

```sh
hostrix vulnerabilities                       # how many each application has
hostrix vulnerabilities shop                  # those of what it runs, the worst first
hostrix vulnerabilities look shop             # look them up now
hostrix vulnerabilities accept shop CVE-2021-44906 --reason "never reached" --days 30
hostrix sbom shop > shop.cdx.json             # what the build in production is made of
hostrix provenance shop > shop.intoto.json    # what made it, signed
hostrix provenance --key                      # the public key that checks it
```

- **Nobody is asked by default**: `[security] vulnerabilities = "osv"` asks
  [osv.dev](https://osv.dev) each night and after each deployment, about what runs
  now and not only about what is built. The names and the versions of the
  libraries leave the server, nothing else.
  Chosen from the page *Vulnerabilities* of an application too, by who manages the server.
- **Each is told once** per application, from `alert_from` up, with the version
  that fixes it. An application that has the same in another version of the
  library is not told again.
- **Accepted**, for a reason and for a year at most, one is neither told nor
  counted; it is again once that is over. The audit log keeps who accepted it.
- When osv.dev does not answer, what was known stays, and the next night asks
  again. No deployment waits for it or fails because of it.
- **The SBOM** is a CycloneDX 1.6 document. **The provenance** is a SLSA 1.0
  statement (the repository, the commit, the SHA-256 of the artifact, the times)
  in a DSSE envelope, signed in Ed25519 with a key that lives with the secrets of
  the server. It says what this server did: whoever controls the server could
  sign anything.
- A build made before this version has no list until the next one.

### What the installation asks of itself

```toml
[compliance]
second_factor = ["owner", "admin"]   # their people need a second factor
token_days = 180                     # no older token, nor key of a program
backup_hours = 48                    # what runs has a backup of less than that
vulnerabilities = "high"             # those rated so or worse are fixed or accepted…
fix_days = 30                        # …within so many days
block = true                         # and a build does not bring any
audit_forwarded = true               # the audit log is sent outside
```

- `hostrix compliance` checks each rule now, and names who or what does not follow
  it; it exits with 1 when one is not followed. The Users page shows it too. A rule
  not written is not asked.
- **Each night** what changed is told as an alert and written in the audit log
  (`compliance.failing`, `compliance.ok`, `compliance.unknown`): what to show an
  auditor.
- **What is not known is said so**: someone who signs in at a provider may have a
  second factor there; HOSTRIX does not see it.
- **`block`** refuses, before it is built, what would bring a vulnerability of that
  rating or keep one past `fix_days`; one that runs already leaves its time to be
  fixed, so that another fix may go. A rollback is never refused. When osv.dev does not
  answer within 20 seconds the build goes on, and the next night looks.
- It is a help to follow your own rules, not a certification (ISO 27001, SOC 2…).

### What is unusual

HOSTRIX reads the audit log as it is written and tells what people and programs never
do; `hostrix anomalies` and the Users page show it:

| What | When |
| --- | --- |
| Passwords being guessed | five accounts tried from one address within 15 minutes |
| A password perhaps guessed | a sign-in after five failures from there within 30 minutes |
| A sign-in from a new place | another network and a device never seen, once someone signed in five times |
| A sign-in at an unusual hour | a device never seen, at an hour someone never signed in around, after 30 sign-ins; shown, not told |
| An account perhaps in other hands | a new token, program, access rule or password less than an hour after one of the two sign-ins above |
| Many things removed | ten within ten minutes by the same person |
| A program does something new | a kind of thing it never touched, after 30 actions over a week |

- Each one names the entries of the audit log it was read from. No model guesses: the
  rules are these.
- **Nothing is stopped**: an alert is sent, and someone says it was expected (`hostrix
  anomalies --expected 12`), or acts. The same thing is not told twice in a day. What
  is critical opens a [security incident](#a-security-incident).
- Nothing leaves the server. `[security] anomalies = false` turns it off.

### A security incident

What is critical above opens one, and what follows about the same account goes to it;
someone opens one by hand too: `hostrix security-incidents open "a laptop was lost"
--account ada@example.com`. The Users page shows those that are not over.

- **What could contain it is proposed**: sign the account out everywhere, revoke its
  tokens, lock it. Each one says why, what it interrupts and how to come back from it.
- **Someone allows it**: `hostrix security-incidents approve 1 2`, or `refuse`. It takes
  the right to lock the users; an owner is contained by an owner alone, and nobody
  answers for their own account. The last owner is never locked out.
- **Checked again when allowed**: an answer counts for 24 hours; later, the measure is
  proposed anew. If there is nothing left to do, nothing is done, and it is said.
- `undo` gives a locked account back, for who manages the users.
- `hostrix security-incidents close 1 "a password used elsewhere"` says what it was. The
  incident, its timeline and each answer stay, in the audit log too.

### Signing in with a provider

People can sign in with the account they have elsewhere (Google, GitLab,
Keycloak, Microsoft Entra…: any OpenID Connect provider; GitHub is not one).

From the dashboard, by an owner: page **Users** → *Signing in without a password*. Choose
the provider, give it the address to come back to that is shown, then type here the
identifier and the secret it gives. HOSTRIX tries it before it keeps it; it counts at once,
without starting again.

Or in the configuration, that goes before:

1. At the provider, declare a web application whose redirect address is
   `api.public_url` followed by `/`: `https://hostrix.example.com/`.
2. In `hostrix.toml`:

   ```toml
   [oidc]
   issuer = "https://accounts.google.com"
   name = "Google"
   client_id = "…"
   ```

   and its secret in `/etc/hostrix/hostrix.env`:
   `HOSTRIX_OIDC__CLIENT_SECRET=…`. Restart hostrixd.
3. The dashboard shows "Sign in with Google".

- **The account must exist**, with the address the person has at the provider:
  nobody gets one by signing in. The first sign-in links it to that person;
  from then on it is them, whatever their address becomes.
- The address must be one the provider says it verified. Microsoft Entra does
  not say it: `trust_unverified_email = true`, with the issuer of your own
  tenant only.
- Two-factor authentication, when the account has it, is still asked. The
  password still works, and is still asked to change what protects the account.
- An account linked to the wrong person, or given to someone else:
  `DELETE /v1/users/:id/identity` (an admin) unlinks it and ends its sessions.
- Who leaves the provider keeps their password and their open sessions here:
  disable their account too.

## Plugins

An external plugin is a program written by someone else that takes the alerts
somewhere HOSTRIX does not know. (E-mail, Slack, Discord and webhooks are
built in: `hostrix plugins` lists all that is.) It is trusted as little as
possible:

- **signed**: only the publishers named in `[[plugins.publishers]]`, each for
  the plugins named there. That file is the only place to add one;
- **approved**: an administrator reads what it asks for, and approves that. A
  version that asks for more must be approved again;
- **shut in**: each alert starts it anew, in a sandbox (bubblewrap) with no
  network, no file of the server, its memory, processor and time limited, and
  nothing kept from one run to the next. Without the sandbox, it does not run;
- **without the secrets**: it asks hostrixd for its HTTPS requests. hostrixd
  makes them, only to the hosts approved, and adds the secrets itself.

### Installing one

From a publisher with a `url`, `hostrix plugins available` and `hostrix plugins
bring ntfy` do the copy of step 2 ([how to publish](services.md#publishing-one)).

1. In `hostrix.toml`, then restart hostrixd:

   ```toml
   [plugins]
   enabled = true

   [[plugins.publishers]]
   name = "acme"
   keys = ["<the public key they publish>"]
   plugins = ["ntfy"]

   [plugins.given.ntfy]
   settings = { topic = "alerts" }
   hosts = { server = "ntfy.example.org" }

   [[alerts.channels]]
   name = "phone"
   kind = "plugin"
   plugin = "ntfy"
   ```

   and the secret in `/etc/hostrix/hostrix.env`:
   `HOSTRIX_PLUGINS__GIVEN__NTFY__SECRETS__TOKEN=…`
2. The package, on the server:

   ```sh
   sudo install -o hostrix -g hostrix -m 0600 ntfy-1.0.0.hostrix-plugin \
     /var/lib/hostrix/plugins/incoming/
   ```
3. From your computer, read what it may do, then approve it:

   ```sh
   hostrix plugins install ntfy                      # installs nothing yet
   hostrix plugins install ntfy --accept <digest>
   ```

A new version goes the same way; the one before runs until it is approved.
`admin` and `owner` install, enable, remove and revoke; `operator` may also
stop one (`hostrix plugins disable`). All of it is in the audit log.

| Status | What it means | What to do |
| --- | --- | --- |
| `enabled` | It runs | |
| `disabled` | Somebody stopped it | `hostrix plugins enable` |
| `incomplete` | A setting, a secret or a host is missing in `[plugins.given]` | Add it, restart hostrixd |
| `changed` | What it may do is no longer what was approved, or its publisher is not trusted any more | Read it and approve it again |
| `damaged` | Its package is gone, or is not what was signed | Remove it, install it again |
| `revoked` | Its key, its name or its version is revoked | Remove it |

A key that leaked: `hostrix plugins revoke key:<public key> --reason "…"
--confirm key:<public key>`, at once, then take it out of `publishers`: a
server rebuilt from a backup has no plugin approved, and no revocation either.

### What an approval gives

- **What the plugin reads goes to the hosts approved**: titles, messages, names
  of applications, extracts of errors.
- A host approved receives the secret and may answer it: HOSTRIX hides it in
  what the plugin reads, but not if it comes back written another way.
- A plugin can say it is done without having sent anything: keep a built-in
  channel for what is critical.
- Some systems refuse bubblewrap its namespaces (AppArmor, on Ubuntu):
  `hostrix plugins` and `hostrixd --doctor` then say why no plugin runs.

### Writing one

In any language: a folder with `plugin.json` and its files. A complete one, in
Python, is in [`examples/plugins/ntfy`](../../examples/plugins/ntfy).

```sh
hostrix plugin key acme.key                        # once; keep it secret
hostrix plugin try ntfy --setting topic=alerts     # here, without its sandbox
PLUGIN_KEY=$(cat acme.key) hostrix plugin pack ntfy
hostrix plugin read ntfy-1.0.0.hostrix-plugin --key <public key>
```

It reads a line of JSON on its input and writes one for each thing it asks:

| Who | Line | Meaning |
| --- | --- | --- |
| hostrixd | `{"hostrix":1,"op":"trial","settings":{…}}` | When it is installed: answer `done`, ask nothing |
| hostrixd | `{"hostrix":1,"op":"notify","settings":{…},"notification":{"at","severity","title","message","app","server"}}` | An alert; `severity`: `info`, `warning` or `critical` |
| plugin | `{"op":"https","method","host","path","headers","body"}` | A request to a host of its manifest, written as there |
| hostrixd | `{"op":"answer","status","headers","body","cut"}` or `{"op":"answer","error":{"code","message"}}` | What came of it |
| plugin | `{"op":"done"}` or `{"op":"failed","message"}` | The end |

- Permissions: `alerts` (needed by a channel), `https` (hosts and methods),
  `secrets` (which host, and where: `header`, `path`, `json` or `form`), and
  `system` for a program that needs `/usr`, like Python. A program linked
  statically needs nothing.
- Limits: 16 files and 64 MiB, 5 requests of 10 s and 128 KiB, HTTPS on port
  443, half a processor, 128 processes. It writes only in `/tmp` (16 MiB).
- A host written `$server` is given by who installs it.

## Firewall

`[firewall] enabled = true` (or `HOSTRIX_FIREWALL=1` at installation), then
`systemctl reload hostrix-agent`. The agent writes the nftables table
`inet hostrix`, replaced as a whole in one transaction (Docker's tables and
yours are left alone):

- everything coming in is dropped, except SSH, ports 80 and 443, `open_tcp` and
  `open_udp`; replies, the loopback, `trusted_interfaces`, what IPv4 and IPv6
  need (ICMP errors, neighbour discovery, DHCP) pass;
- each address may open `ssh_connections_per_minute` SSH connections a minute;
- an address failing to log in `ban_after_failures` times within
  `failure_window_secs` (read in the journal of the SSH server) is banned for
  `ban_secs`, twice as long each next time, up to `max_ban_secs`; the bans
  outlive restarts; `trusted` networks are never banned;
- the applications and the builds do not ask the provider about this server
  (`169.254.169.254`, by HTTP): at some, it answers keys. `cloud_metadata =
  true` lets them.

```sh
hostrix-agent --print-firewall          # the rules it would apply; nothing applied
hostrix-agent --unban 203.0.113.5       # lifts a ban; then systemctl reload hostrix-agent
nft list table inet hostrix             # the rules in place
```

Put your own address in `trusted` before turning it on, and make sure
`ssh_ports` holds the port your SSH server listens on.

A change of rules never leaves the server worse than it found it. The kernel
checks the new rules before anything changes; they are applied in one
transaction (all of them, or none); the table is read back; and when it does
not hold what it must, the rules before are put back. With
`[firewall] confirm_secs = 120`, a reload that changes what comes in also waits
that long to be confirmed:

```sh
systemctl reload hostrix-agent          # the new rules are in place, and wait
hostrix-agent --confirm-firewall        # from a NEW SSH connection: kept
```

Nobody confirms (you locked yourself out): the rules before come back by
themselves, and the agent goes on with the configuration before until the next
reload. The start of the server never waits.

### Applications kept apart

By default every application learns where every other is, and may connect to
it. With `[network] between_apps = "restricted"` an application reaches its
own instances and the applications it was **given**, nothing else:

```toml
[network]
between_apps = "restricted"
[firewall]
enabled = true                 # the agent writes the rules
[deployments]
native_isolation = "systemd"   # each application a Linux user of its own
```

then `systemctl reload hostrix-agent` and `systemctl restart hostrixd`.

```sh
# shop may reach api (one way). It takes managing both applications.
curl -X PUT -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network/reaches/api
curl -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network
# taken back, from either side
curl -X DELETE -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network/reaches/api
curl -X DELETE -H "Authorization: Bearer $TOKEN" https://…/v1/apps/api/network/reached-by/shop
nft list table inet hostrix_apps        # the rules in place
```

- **What an application learns**: `HOSTRIX_SERVICE_<NAME>` only for itself
  and what it was given, from the next start of its instances.
- **What the kernel refuses**: the agent keeps a second table,
  `inet hostrix_apps`, for the ports of the instances and the service ports
  (`proxy.app_port_*`, `network.service_port_*`) and no other. hostrixd and
  root reach all of them; an application, known by the Linux user of its
  instances, reaches its own instances and the service ports it was given;
  a container, known by its address, the service ports its application was
  given; anything else is refused at once. A link given or taken back is
  applied within the second, no instance restarted, no connection cut.
- **Containers** join the network `hostrix-apart`, where they do not reach
  each other directly. Those already running stay on `hostrix` until their
  next release.
- **Changes are safe**: checked, one transaction, read back, what answered
  before must still answer, and the rules before put back otherwise. What was
  last asked is kept by the agent and applied again when the server starts,
  before the applications.
- Each change is in the audit log (`app.network.allow`, `app.network.deny`).
  `enforced: false` in `GET /v1/apps/:id/network` says the agent does not have
  the kernel refuse the rest (firewall off, agent stopped): only what each
  application learns differs then, and `pending` says why.

What it does not do: with `native_isolation = "process"` native applications
run as hostrixd itself and nothing tells them apart; the applications of other
nodes of a cluster are not kept apart; a container restarted by its engine may
change address, and reaches nothing of the others until its next release.
`NFTSet=` (systemd 255 and later) puts the user of an instance in its set
before it starts; on an older systemd the agent does it just after, so a
connection made in the first instant can be refused once.

## Updates

```sh
hostrix-agent --check-update            # is a newer release out?
hostrix-agent --update                  # backs up, updates the nodes, installs it
hostrix updates                         # from anywhere: how the last one went
```

An update goes in this order; whatever fails before the last step leaves the
server as it is:

1. **What it is.** The agent reads the `VERSION` of the latest release
   (`[updates] url`), then `RELEASE` and its **signature**, `RELEASE.sig`,
   checked with `[updates] public_keys`; the archive is checked against it. A
   version this one does not go to directly is refused, naming the one to
   install first.
2. **The new programs are tried** aside: their version, the configuration read
   by the new hostrixd.
3. **The server is backed up**, to the destinations of `[backups]`; without
   one, in a snapshot kept on the server.
4. **The nodes of the cluster are updated, one after the other**: held out of
   placement, given the program over their own connection, awaited with their
   instances, then taken back. The first that does not come back within
   `node_timeout_secs` stops the update. The instances of a node restart with
   it: those of an application spread on several nodes answer meanwhile.
5. **This server**: what is installed is kept in
   `/var/lib/hostrix-agent/previous`, the files replaced by renaming, hostrixd
   restarted. Ports 80 and 443 stay open meanwhile (`hostrixd.socket`): a
   client waits a moment, none is refused. If the new hostrixd does not answer
   with its new version within `health_timeout_secs`, the previous version is
   put back.

**The applications** in containers, and native ones with
`native_isolation = "systemd"`, run on meanwhile: the new hostrixd takes them
back as they are. Only those it would make otherwise now (their limits, their
isolation) start again. With `"process"`, native applications stop and start
again with hostrixd: a visitor waits up to ten seconds for them, then is asked
to come again.

**What does not go together is blocked before anything changes**: a node the
new version would no longer speak with (away, or too old to update by itself)
must be updated by hand or revoked first. One that is away but still spoken
with is left as it is, and said; the next update takes it.

**A node** checks the signature itself, with the keys given in its enrollment
(or `--release-keys`): the Control Plane cannot make it run anything else. The
new program is kept in `<data-dir>/software` and started by the one installed;
if the Control Plane does not welcome it within `--trial-secs` (240), or if it
does not start three times, the one before runs again. A node enrolled before
`public_keys` was set needs `HOSTRIX_NODE_RELEASE_KEYS=<key>` in
`/etc/hostrix/node.env`.

A cluster has only one architecture: what this server builds is what the nodes
run. A node of another one (ARM64 beside x86_64) is refused, and told why.

With `[updates] auto = true`, the agent does all this every
`check_every_hours`; that needs `public_keys`. By hand, without any key,
`--allow-unsigned` installs a release nobody signed, and leaves the nodes; when
hostrixd no longer runs, `--alone` skips the backup and the nodes.

Going back stays possible after the database was migrated: the changes of a
new version only add (tables, columns), and the previous one runs beside
them; what removes comes in a later version (`migrations/README.md`).

### The key of the releases

```sh
hostrix-agent --new-release-key release.key   # prints the public key
RELEASE_KEY=$(cat release.key) hostrix-agent --describe-release dist
```

The private key signs, and stays away from the servers; they only know the
public one. `scripts/package.sh` writes `RELEASE`, and signs it when `RELEASE_KEY`
holds the key. The CI has it in the repository secret of that name, and signs in a
job that starts no program just built (`scripts/sign-release.sh`): the code of the
dependencies never runs next to the key. One
`RELEASE` describes the archives of both architectures: `--describe-release`
takes all those of the folder. To change
the key, put both public keys on the servers, sign with the new one, then
remove the old.

## Versions

HOSTRIX is not free software (`LICENSE`): its versions are published only when its
author decides so.
`hostrixd --version` and `hostrix-agent --version` say which one runs. The CI
builds and tests the archives of each version (`hostrix-linux-x86_64.tar.gz` and
`hostrix-linux-aarch64.tar.gz`, each on a machine of its architecture;
its `SHA256SUMS` and `VERSION`, notes in `CHANGELOG.md`) and keeps it as an
artifact of its run. It publishes it as a release of the repository
only when `PUBLISH_RELEASES` is `true`, as a variable of the repository or as a
secret (the variable goes first).
It must then meet the conditions of `tools/release_check.ry`: newer than the last
one, its notes complete, every task of its version done in `ROADMAP.md`, the last
night green, its files signed with a key the installer gives the servers
(`public_keys` in `config/hostrix.example.toml`). The summary of each run says those it lacks.

To install a given archive, give it to the installer (`HOSTRIX_ARCHIVE=/path/to/hostrix-linux-x86_64.tar.gz`);
to update from a folder of your own, `[updates] url = "file:///srv/hostrix-releases"`.

A database left by a published version opens with the later ones: the CI opens that of
each of them, in place then from its backup, and compares all that the API said of it.

## Troubleshooting

Start with the doctor. It examines the server and says what is wrong, with
what to do about it:

```sh
hostrixd --doctor            # add --json for a program; exits 1 when there is a problem
```

| It looks at | And says |
| --- | --- |
| `configuration` | The file is valid; it holds secrets and everyone may read it; no public address; no alert channel; the key of the GitHub App |
| `permissions` | Who the data folder belongs to, who may write in it; whether other users reach the keys |
| `systemd` | Its version; whether `hostrixd` and `hostrix-agent` run and start with the server |
| `ports` | The API, HTTP, HTTPS and the cluster: answering while hostrixd runs, free while it is stopped, or taken by another program |
| `docker` | Whether the engine answers on its socket, and whether an application needs it |
| `storage` | The disk of the data (a warning from 90 % used, a problem from 95 %); whether it can be written |
| `database` | It opens with its key and its pages are sound |
| `certificates` | Those that end within 21 days, ended, failed, or are missing |
| `backups` | A destination is configured; the age of the last one in the folder; whether the keys are kept beside them |
| `agents` | `hostrix-agent` answers; each node of the cluster and when it was last heard from |
| `versions` | hostrixd, the kernel, nftables, git |

It works with hostrixd stopped, which is when it is needed most, and it
changes nothing: no folder, key or database is made. While hostrixd runs, its
database is left to it (not opened a second time), so the certificates and
the nodes are then read in `GET /v1/status` instead. The report holds **no
secret**: it says where things are and how they are, never what they
contain, and every key, password, passphrase and channel address of the
configuration is struck out of it (`***`) even when an error repeats one. It
can be pasted in a request for help.

| Symptom | Look at |
| --- | --- |
| hostrixd does not start | `hostrixd --doctor`; `journalctl -u hostrixd -e`; `hostrixd --check-config` |
| "the database is damaged" | `hostrixd --restore-snapshot`, as it says; see [Damaged data](#damaged-data) |
| "AUDIT LOG BROKEN" at startup | Entries were changed or removed: restore a backup, find out who had access |
| A deployment fails | Its steps and logs in the dashboard; the build in `hostrix.toml` |
| A domain has no certificate | It resolves to the server? Port 80 reachable? `proxy.acme_email` given? |
| "not enough memory", "the disk is nearly full", "no port free" | The deployment was refused before building: free what it says, or lower `run.memory_mib` / `run.instances` |
| `507 storage_full` | The disk is full: make room; hostrixd writes again at once |
| `503` "the database is busy" | Many changes at once: try again |
| Locked out by the firewall | From the console of the provider: `nft delete table inet hostrix`, then fix `[firewall]` |
| An address banned by mistake | `hostrix-agent --unban <address>` |
