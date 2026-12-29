# Configuration

[Documentation](README.md) · [Français](../fr/configuration.md) · [Español](../es/configuration.md)

hostrixd and hostrix-agent read `/etc/hostrix/hostrix.toml` (or the file given
with `--config`, or in `HOSTRIX_CONFIG`). Every setting has a default: an empty
file works. The commented example is
[config/hostrix.example.toml](../../config/hostrix.example.toml).

- Any setting can also be given as a variable: `HOSTRIX_<SECTION>__<KEY>`,
  two underscores between section and key (`HOSTRIX_API__LISTEN=127.0.0.1:9000`,
  `HOSTRIX_BACKUPS__S3__SECRET_ACCESS_KEY=…`). Secrets are better given
  this way.
- **What is chosen from the dashboard**: the databases and the buckets of this server
  (`PUT /v1/server/services/:service`). The choice is kept in `/var/lib/hostrix/chosen.toml`, goes
  before `hostrix.toml` and follows the server in its backups. The variable
  `HOSTRIX_DATABASES__ENABLED` (or `HOSTRIX_OBJECTS__ENABLED`) keeps it for who administers the
  system. So is the destination of the backups (`PUT /v1/server/backups`), when `[backups]` has
  none: it is kept with its keys in `secrets/backups.toml`.
- `hostrix.env`, beside `hostrix.toml`, takes the same settings, one a line: it
  is the place of the secrets. The variables of the process win over it. To
  make it: `sudo install -m 0640 -g hostrix /dev/null /etc/hostrix/hostrix.env`.
- An unknown key is an error, and every problem is reported at once:
  `hostrixd --check-config` (exit code 2 when something is wrong).
- `hostrixd --print-config` prints the configuration in effect, secrets hidden.
- `systemctl reload hostrixd` applies the limits of the proxy;
  `systemctl reload hostrix-agent` the firewall. Anything else: restart.

## `[paths]`

| Key | Default | Meaning |
| --- | --- | --- |
| `data_dir` | `/var/lib/hostrix` | The database, repositories, builds, artifacts, logs, volumes and backups |

## `[api]`

| Key | Default | Meaning |
| --- | --- | --- |
| `listen` | `127.0.0.1:7070` | Where the API and the dashboard listen |
| `dashboard_dir` | `/usr/share/hostrix/dashboard` | The dashboard served at `/` |
| `public_url` | none | The address of the dashboard. In `https://`, once there are certificates (`proxy.acme_email`), HOSTRIX publishes it there itself, at a name or at the public IPv4 address of the server, with the API and the webhooks ([how](install.md#the-dashboard)). A name chosen from the page Server goes before it, without replacing it |
| `rate_limit_per_second`, `rate_limit_burst` | `20`, `50` | Requests allowed per address |
| `trust_proxy` | `false` | Read the client address from `X-Forwarded-For` (only when another proxy, that sets it, publishes the API instead of HOSTRIX) |

## `[proxy]`

| Key | Default | Meaning |
| --- | --- | --- |
| `http_port`, `https_port` | `80`, `443` | The ports of the proxy (also in `hostrixd.socket`) |
| `certificates` | `acme` | `acme`: Let's Encrypt (with `acme_email`); `local`: an authority of the server (internal or staging servers), its root to trust in `data_dir/ssl/local-authority.pem` |
| `acme_email` | none | With it, every domain of an application gets a Let's Encrypt certificate, renewed 30 days before it expires (sooner in its life when it is short); HTTP then redirects to HTTPS |
| `app_port_start`, `app_port_end` | `41000`, `41999` | The local ports given to the instances |
| `max_body_mib` | `100` | The largest request body |
| `max_connections` | `10000` | Client connections at once; the next ones wait |
| `header_timeout_secs` | `10` | Time for a client to send its headers |
| `upstream_timeout_secs` | `60` | Time for an instance to answer |
| `cache_mib` | `128` | The memory for the answers kept, of all the applications ([`[edge]`](apps.md#before-the-application)); `0`: none |
| `cache_object_mib` | `8` | The largest answer kept |
| `connections_per_address` | `1000` | Connections at once of one address; the next ones are closed (`0`: no limit) |

## `[builds]`

| Key | Default | Meaning |
| --- | --- | --- |
| `max_parallel` | `2` | Builds at once |
| `timeout_secs` | `1800` | Longest build |
| `memory_mib` | `4096` | Memory of a build; past it, it is stopped and the log says so |
| `cpu_millis` | all | Processor of a build, in thousandths of a CPU (`1500`: one and a half) |
| `disk_mib` | `10240` | What a build may write in its folder; past it, it is stopped |
| `sandbox` | `true` | Run the build commands in a sandbox (bubblewrap): see [Operations](operations.md#users-and-security) |
| `network` | `open` | `open`: the network of the server, to download dependencies; `none`: cut |

## `[deployments]`

| Key | Default | Meaning |
| --- | --- | --- |
| `auto_rollback` | `true` | A release crashing in a loop once live (5 crashes in 5 minutes) is replaced by the last release that went live |
| `min_free_disk_mib` | `1024` | The free disk kept to build; below it, a deployment is refused before anything is built |
| `artifacts_kept` | `5` | The newest artifacts kept per application |
| `artifacts_max_age_days` | `0` | Older artifacts go (`0`: no limit) |
| `artifacts_max_mib` | `0` | What the artifacts of one application may weigh, the oldest going first (`0`: no limit); the newest one and those of the releases in use always stay |
| `previews` | `false` | Each pull request (never one from a fork) gets its preview: an environment `preview-<number>`, deployed at each push, at `preview-<number>-<app>.<domains.base>` |
| `preview_ttl_hours` | `72` | A preview nothing was pushed to for this long is deleted (it also goes when its pull request is closed) |
| `look_every_secs` | `120` | Each repository an application follows is looked at this often, for the commits nobody told of: a repository outside GitHub, one without the GitHub App, or a push made while HOSTRIX was away. `0`: never |
| `blue_green_keep_mins` | `30` | With the blue-green strategy, the release before stays ready this long to switch back |
| `native_isolation` | `process` | How native applications run: `process` (processes of hostrixd) or `systemd`: each a service of its own made by hostrix-agent, as a Linux user of its own (systemd's `DynamicUser`), its artifact read-only at `/app`, one folder to write in (`$STATE_DIRECTORY`), a `/tmp` of its own, the data and configuration of HOSTRIX out of sight, no capability. As services they go on while HOSTRIX restarts or is updated, and are taken back as they run; processes stop and start again with it |

## `[runtimes]`

| Key | Default | Meaning |
| --- | --- | --- |
| `install` | `true` | HOSTRIX installs the runtime versions the server lacks (Node.js, Python, Go, Rust, Java, Maven, Gradle, .NET, Bun, Deno, Rythme, Facile), checksums verified, in `data_dir/runtimes`; `false`: only those of the server |
| `rythme_facile_url` | `https://pub-557c67d3ac8344c8a14acaf22f106562.r2.dev` | Where Rythme and Facile are published (`https://`) |

## `[domains]`

| Key | Default | Meaning |
| --- | --- | --- |
| `base` | none | Each application gets `<name>.<base>`; the wildcard `*.<base>` must point to the server. Chosen from the page “Server” of the dashboard too, when the file says nothing of it |
| `server_addresses` | found by itself | The public addresses of the server, to say when it is behind a router that translates them: a custom domain is verified when it resolves only to them |

## `[network]`

| Key | Default | Meaning |
| --- | --- | --- |
| `service_port_start`, `service_port_end` | `40000`, `40999` | A stable port per application, for the others: `HOSTRIX_SERVICE_<NAME>` |
| `listen` | `["127.0.0.1"]` | Where the service ports listen; add `172.17.0.1` for containers |
| `between_apps` | `open` | What applications reach of each other: `open` (all of them) or `restricted` (only what each was given). See [Operations](operations.md#applications-kept-apart) |

## `[firewall]`

Applied by hostrix-agent. See [Operations](operations.md#firewall).

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether the agent applies it |
| `ssh_ports` | `[22]` | The SSH ports (never empty: the server must stay reachable) |
| `open_tcp`, `open_udp` | `[]` | Other ports open to all (the proxy's are open anyway) |
| `trusted` | `[]` | Addresses or networks let in everywhere and never banned |
| `trusted_interfaces` | `["docker0"]` | Interfaces let in everywhere (`br-*` for every `br-…`) |
| `cloud_metadata` | `false` | Whether the applications and the builds may ask the provider about this server (`169.254.169.254`): at some, it answers its keys. Root always may |
| `ping` | `true` | Answer ping (10 a second at most) |
| `ssh_connections_per_minute` | `6` | New SSH connections per address and minute |
| `ban_after_failures`, `failure_window_secs` | `5`, `600` | Failed logins that ban an address, and within what time |
| `ban_secs`, `max_ban_secs` | `3600`, `604800` | First ban; each next one twice as long, up to the maximum |
| `nft` | `nft` | The nftables program |
| `confirm_secs` | `0` | After a reload changed what comes in, the seconds the new rules wait for `hostrix-agent --confirm-firewall` before the ones before come back (0: never waits; 3600 at most) |

## `[updates]`

Used by hostrix-agent. See [Operations](operations.md#updates).

| Key | Default | Meaning |
| --- | --- | --- |
| `auto` | `false` | Update by itself |
| `url` | the latest GitHub release | Where `VERSION`, `RELEASE`, its signature and the archive are (or `file:///dir`) |
| `check_every_hours` | `24` | How often to look |
| `health_timeout_secs` | `60` | Time for the new hostrixd to answer before it is put back |
| `public_keys` | `[]` | The keys the releases are signed with (64 hexadecimal digits each); needed by `auto` and by the updates of the nodes, given to each node at its registration |
| `node_timeout_secs` | `300` | How long each node has to come back on its new program with its instances (at least 30) |

## `[storage]`

| Key | Default | Meaning |
| --- | --- | --- |
| `volume_quota_mib` | `10240` | What all the volumes of one application may hold; an alert at 90 % |
| `keep_deleted_days` | `30` | Days the volumes of a deleted application are kept, set aside; `0`: deleted with it |

## `[metrics]`

| Key | Default | Meaning |
| --- | --- | --- |
| `keep_days` | `90` | Days the hours of use of each application are kept in the database (1 to 730); see [Applications](apps.md#what-an-application-used-over-the-days) |

## `[tracing]`

How the requests are followed through the proxy; see
[Applications](apps.md#following-a-request-traces). Read when HOSTRIX starts.

| Key | Default | Meaning |
| --- | --- | --- |
| `sample_percent` | `100` | Of a hundred traces the proxy starts, how many are recorded (0 to 100) |
| `continue_incoming` | `true` | A request that comes with a `traceparent` stays in its trace, recorded or not as it says; `false`: every request starts its own |
| `keep` | `10000` | The spans kept in memory, the newest (100 to 1000000) |
| `otlp_endpoint` | `""` | An OpenTelemetry collector the spans are sent to (OTLP over HTTP, `http://127.0.0.1:4318`); empty: not sent |
| `export_every_secs` | `5` | Seconds between two sends (1 to 300) |

## `[backups]`

See [Operations](operations.md#backups).

| Key | Default | Meaning |
| --- | --- | --- |
| `every_hours` | `24` | How often |
| `keep` | `7` | Backups kept on each destination: the newest |
| `keep_daily`, `keep_weekly`, `keep_monthly` | `0` | Besides them, the last one of each of this many days, weeks and months |
| `check_every_hours` | `168` | How often a backup of each destination is restored aside, to know that it can be; `0`: never |
| `rpo_hours`, `rto_minutes` | `0` | The hours of data that may be lost and the minutes a restore may take, at most, for the server and the applications without objectives of their own: measured, and alerted when they are not met; `0`: no objective |
| `dir` | none | A directory destination (another disk) |
| `s3.endpoint`, `s3.bucket`, `s3.prefix`, `s3.access_key_id`, `s3.secret_access_key` | none | An S3-compatible destination (Cloudflare R2, Scaleway, OVHcloud, AWS…) |
| `[[backups.destinations]]` | none | More destinations: a `name`, and either `dir` or `s3.…` as above. `dir` and `s3` of `[backups]` are named `folder` and `bucket` |
| `country` | none | The country of `dir` and `s3`, in two letters (`FR`); each destination of `[[backups.destinations]]` has its own. It counts for the applications whose [data stays in a country](servers.md#choosing-the-region-and-the-country-and-keeping-instances-apart) |
| `passphrase` | none | Seals the keys of the server beside each backup: the backups and it bring a new server back (better `HOSTRIX_BACKUPS__PASSPHRASE`; 12 characters or more) |

## `[alerts]`

| Key | Default | Meaning |
| --- | --- | --- |
| `server_name` | `hostrix` | Named in every alert |
| `cooldown_minutes` | `15` | The same alert is not sent again within this time |
| `push` | `true` | Each person may be told on their own devices (*My account → Notifications*); needs `api.public_url` in `https://` |
| `push_services` | none | Push services of browsers beside those of Apple, Google, Mozilla and Microsoft (`push.example.com`, `*.example.com`) |
| `smtp.host`, `smtp.port`, `smtp.security`, `smtp.username`, `smtp.password`, `smtp.from` | none | The mail server for e-mail channels (`starttls`, `tls` or `none`) |
| `[[alerts.channels]]` | none | `name`, `kind` (`email`, `slack`, `discord`, `ntfy`, `telegram`, `webhook`, `plugin`), `to` (the addresses, or the id of the Telegram chat), `url` or `plugin` (the name of an installed [plugin](#plugins)), `secret` for signed webhooks, the token of ntfy or that of the Telegram bot. Others are added without a restart from the page [Alerts](operations.md#monitoring-and-alerts) |
| `[[alerts.rules]]` | none | `min_severity` and `channels`; without rules, warnings and critical alerts go everywhere |
| `[[alerts.thresholds]]` | none | Alerts of your own over a duration: `name`, `on` (`server` by default, `apps`, or the name of an application), `metric`, `above`, `for_minutes` (1 to 1440), `severity` (`warning` by default, or `critical`); see [Operations](operations.md) |

## `[plugins]`

Channels of alerts written by others: see [Plugins](operations.md#plugins).
What is changed here counts once hostrixd restarts.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether external plugins run; `false` stops them all |
| `timeout_secs` | `20` | How long one run may take (5 to 60) |
| `memory_mib` | `128` | The memory of one run, the files of the plugin aside (32 to 1024) |
| `private_hosts` | none | The names that may lead to a private address (a ntfy at home): refused everywhere else |
| `[[plugins.publishers]]` | none | Who is trusted: `name`, `keys` (public keys, two while one changes), `plugins` and `services` (the only names they may sign), `url` (where they are read, needed for `services`: an address in https, or a folder of the server). See [Services](services.md#services-others-publish) |
| `[plugins.given.<plugin>]` | none | What a plugin is given: `settings` (it reads them: never a secret), `secrets` (it never sees them; better as `HOSTRIX_PLUGINS__GIVEN__<PLUGIN>__SECRETS__<NAME>`), `hosts` (what `$server` is in its manifest) |

## `[repositories]`

| Key | Default | Meaning |
| --- | --- | --- |
| `keep_unused_days` | `14` | A repository unused by any build for this long is removed |
| `max_cache_mib` | `10240` | Past this size, the least recently used go first |

## `[cluster]`

How to add a node, and which applications go there: [Several servers](servers.md).

The nodes of the cluster connect to the Control Plane with mutual TLS: each
is registered (`POST /v1/nodes`), gets its certificate and its keys once, and
can be revoked (`DELETE /v1/nodes/:name`). The nodes listen on nothing.

On the machine of a node, `hostrix-node` (in the archive, with
`hostrix-node.service`) runs with the enrollment saved as
`/etc/hostrix/node.json` and `/etc/hostrix/node.env` holding
`HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json` and
`HOSTRIX_NODE_CONTROL=<host>:443`. It runs instances with the same runtime
as hostrixd, sends a heartbeat every 10 seconds, connects again by itself, and
stops (code 3) when the Control Plane refuses it.
Alone, a node goes on: the instances the Control Plane validated are kept in
`<data-dir>/state` (readable by its user only: their variables hold the
secrets) and started again if it restarts; its events are queued there (at
most 10,000, an alert says how many were lost beyond). Connected again, it
says what it runs and sends its events, each published once and dropped once
acknowledged.

An instance goes only to a node that carries every label asked
(`PUT /v1/nodes/:name/labels`), has the memory, CPU and ports, is online and
not held out; among those, to the one that runs the fewest of its application,
then has the most memory left. `POST /v1/nodes/:name/drain` holds a node out, `…/reintegrate` takes it
back; a node lost then heard from again stays held out until reintegrated.
`POST /v1/apps/:id/placement` says where instances would go, or every reason
they could not.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Nodes connect, on the HTTPS port of HOSTRIX: it needs an `https://` address. Chosen in the page *Nodes* too |
| `listen` | none | A port of their own as well (`0.0.0.0:7443`), for a server without that address |
| `heartbeat_timeout_secs` | `30` | A node not heard from for this long is lost |

## `[region]`

When this server is the one of a region of a global HOSTRIX:
[A whole server for each region](servers.md#a-whole-server-for-each-region).

| Key | Default | Meaning |
| --- | --- | --- |
| `enrollment` | none | The file given by the global server (`hostrix clusters NAME --register REGION --save FILE`); none: this server is alone |
| `control` | none | Where the global server is (`cloud.example.com:7443`); goes with `enrollment`. Several, separated by commas, when it is on [several servers](servers.md#the-control-plane-on-several-servers) |
| `orders` | `true` | Whether it may deploy, restart and scale the applications of this server; otherwise it only sees them |
| `audit` | `false` | Whether its [audit log](operations.md#one-place-for-every-log) is given to it: who did what here, from where |

## `[compute]`

Virtual machines on this server: [Virtual machines](servers.md#virtual-machines). After a
change: `systemctl restart hostrix-machines hostrixd`.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether this server makes machines |
| `cpus` | `2` | The processors its machines have, all together; `0`: none here, only at the providers |
| `memory_mib` | `4096` | Their memory, all together |
| `disk_mib` | `40960` | Their disk, all together |
| `listen` | `127.0.0.1` | Where their SSH answers: from the server only; `0.0.0.0`: from everywhere |
| `ssh_port_start`, `ssh_port_end` | `42000`, `42099` | The ports of their SSH, one for each machine |
| `entrances` | none | Where the [private networks](servers.md#private-networks) may have entrances from outside: addresses of this server, with ports or not (`203.0.113.5`, `0.0.0.0:20000-29999`) |
| `vpn` | none | Where phones, computers and other networks find this server to come in a [private network](servers.md#from-a-phone-or-from-another-region) by WireGuard: a name or an address, and a port in UDP (`cloud.example.com:51820`) |
| `emulate` | `false` | Run them without KVM too: many times slower, for a try |
| `microvm` | `false` | Run them as microVMs: no PCI bus nor screen, so less of QEMU for a machine to attack. On x86_64 with KVM, and not with every image; from their next start on |
| `[[compute.images]]` | none | Images of your own, with cloud-init: `name`, `url` (HTTPS), `checksum` (SHA-256 or SHA-512), `user`, `arch` (`x86_64` by default) |
| `[compute.providers.NAME]` | none | A [provider](servers.md#machines-at-a-provider) machines are asked from by this name, and paid to: `kind` (`hetzner`), `token` (better in `hostrix.env`), `location`, `arch` (`x86_64` by default), and at most, all together, `cpus`, `memory_mib`, `disk_mib` |

## `[databases]`

The databases of the applications: [Databases](storage.md#databases). Not `[database]`, which is
the one of HOSTRIX itself. Needs Docker. After a change: `systemctl restart hostrixd`, and
`hostrix-agent` too when applications are kept apart.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether this server runs databases |
| `cpus` | `2` | The processors they have, all together |
| `memory_mib` | `2048` | Their memory, all together |
| `disk_mib` | `20480` | Their disk, all together |
| `keep_days` | `7` | For how many days each can be put back [as it was at any second](storage.md#as-it-was-at-any-second), 365 at most |
| `port_start`, `port_end` | `43000`, `43099` | The ports of the loopback they listen on, one for each |

## `[objects]`

The buckets, for the programs that speak S3: [Buckets](storage.md#buckets).

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `false` | Whether this server has buckets |
| `listen` | `127.0.0.1:9000` | Where they answer, on this server |
| `domain` | none | The name they are published at, in HTTPS (`s3.example.com`): its DNS points here, and it needs `proxy.acme_email`; without it, they are on this server only |
| `check_days` | `30` | After how many days an object is read again, to find what was altered |

## `[copies]`

The disks of the virtual machines, the disks apart and the buckets, copied elsewhere:
[Copies elsewhere](storage.md#copies-elsewhere).

| Key | Default | Meaning |
| --- | --- | --- |
| `to` | none | The destinations of `[backups]` they go to, by name (`folder`, `bucket`, or yours); empty: nothing is copied |
| `buckets_every_minutes` | `15` | After how many minutes a bucket or a database is looked at again |
| `disks_every_hours` | `24` | After how many hours a disk is |
| `keep`, `keep_daily`, `keep_weekly` | `3`, `7`, `4` | Those kept of each: the newest, then the last one of each day, of each week |
| `keep_removed_days` | `30` | For how many days those of what was removed are kept |

## `[quorum]`

When the same HOSTRIX is on several servers, of which one leads:
[The Control Plane on several servers](servers.md#the-control-plane-on-several-servers).

| Key | Default | Meaning |
| --- | --- | --- |
| `listen` | none | Where the other servers connect (`0.0.0.0:7444`); none: this server is alone |
| `name` | none | Its name among them (`cloud-1`) |
| `address` | none | Where the others reach it (`cloud-1.example.com:7444`) |
| `ticket` | none | The file given to join them (`hostrix quorum --add NAME --address ADDRESS --save FILE`); none: the first server |

## `[autoscaling]`

The limits of automatic scaling for the whole server; each environment's
policy says when (`PUT /v1/apps/:id/autoscaling`). On one server, more
instances share its CPU and memory: they help an application that cannot use
several cores by itself, they never make it highly available.

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | Follow the policies at all |
| `every_secs` | `30` | How often the load is looked at |
| `max_instances` | `32` | The most instances of all the applications together |
| `memory_reserve_mib` | `512` | Never scale out when less memory would stay free |

## `[healing]`

What HOSTRIX may repair by itself, for each kind of fault of
`GET /v1/status`. **What may lose data is always asked to a person, whatever is
written here.**

| Key | Default | Meaning |
| --- | --- | --- |
| `enabled` | `true` | Repair, or ask; otherwise, only alert |
| `max_per_hour` | `10` | The most repairs started without a person in an hour, for the whole server: past it, something larger is wrong |
| `answer_hours` | `24` | How long a question waits; no answer is a no |
| `advice` | `true` | Look every hour for [what to recommend](advice.md) |
| `advice_days` | `7` | How many days a recommendation can be approved |

`[healing.policy.<fault>]` changes, for one kind, only what it says:

| Key | Meaning |
| --- | --- |
| `mode` | `off` (alert only), `ask` (a person each time), `auto` |
| `min_confidence` | Below this confidence in the diagnosis (percent), a person is asked |
| `after_secs` | How long the fault must last first |
| `attempts`, `within_secs` | How many times each repair is tried, within how long |
| `wait_secs` | Between two tries, doubled each time |

| Fault | Default |
| --- | --- |
| `process`, `proxy` | `auto` after 1 min, 3 tries in an hour |
| `tcp`, `http` | `auto` after 2 and 3 min, 2 tries in an hour |
| `certificate`, `backup` | `auto` after 1 h, 3 tries in a day |
| `disk`, `memory`, `corruption` | `ask` |
| `cpu`, `node` | `off` |

## `[keys]`

How long the [keys of the server](operations.md#the-keys-of-the-server) serve.

| Key | Default | Meaning |
| --- | --- | --- |
| `rotate_secrets_days` | `0` | The master key of the secrets is replaced once it is so many days old; `0`: only when it is asked |
| `keep_retired_days` | `400` | How long one that was replaced is kept, for the backups made with it |

## `[compliance]`

What the [installation asks of itself](operations.md#what-the-installation-asks-of-itself), checked each day.

| Key | Default | Meaning |
| --- | --- | --- |
| `second_factor` | `[]` | The roles whose people need a second factor |
| `token_days` | — | How old a token or a key of a program may be, in days |
| `backup_hours` | — | How old the last backup of what runs may be, in hours |
| `vulnerabilities` | — | The least rating of the vulnerabilities to fix or accept: `low`, `medium`, `high` or `critical` |
| `fix_days` | `30` | Within how many days |
| `block` | `false` | Refuses a build that would bring one, or keep one past its time |
| `audit_forwarded` | `false` | The audit log is to be sent outside (`[audit]`) |

## `[audit]`

Where the [audit log](operations.md#one-place-for-every-log) goes besides this server.

| Key | Default | Meaning |
| --- | --- | --- |
| `forward_url` | — | The address that takes it, as lines of JSON (`https://`); none: it stays here |
| `authorization_file` | — | The file that holds what is sent there as `Authorization` |
| `source` | its host | What this server is called there |

## `[security]`

What is known of [what runs](operations.md#what-runs-libraries-vulnerabilities-provenance).

| Key | Default | Meaning |
| --- | --- | --- |
| `vulnerabilities` | `off` | Who knows the vulnerabilities of the libraries: `off` (nobody is asked) or `osv` (osv.dev: their names and versions leave the server) |
| `osv_url` | `https://api.osv.dev` | The address of OSV, or of a mirror of it (`https://`) |
| `alert_from` | `high` | The least that is told: `low`, `medium`, `high` or `critical` |
| `anomalies` | `true` | Tells [what people and programs never do](operations.md#what-is-unusual), as the audit log says it |

## `[log]`

| Key | Default | Meaning |
| --- | --- | --- |
| `level` | `info` | `info`, `debug`, or per crate: `hostrix_deploy=debug,info` |
| `format` | `text` | `text` or `json` |

## `[database]`

| Key | Default | Meaning |
| --- | --- | --- |
| `encryption_key` | made at the first start | The key of the database (64 hexadecimal digits); otherwise in `data_dir/secrets/database.key`: keep a copy |
| `cache_mb` | `64` | Memory for the pages |
| `backup` | `true` | Snapshots of the database, restored by themselves into an empty database directory |
| `backup_dir` | `data_dir/backups/database` | Where, better on another disk |
| `snapshot_every_minutes`, `keep_snapshots` | `60`, `7` | How often, how many |
| `restore_required` | `false` | Refuse to start on an empty database when the backup holds nothing |

## `[oidc]`

The provider people may sign in with, beside their password: how, in
[Signing in with a provider](operations.md#signing-in-with-a-provider).

| Key | Default | Meaning |
| --- | --- | --- |
| `issuer` | none | Its issuer (`https://accounts.google.com`). None: passwords only. Needs `api.public_url` |
| `name` | `SSO` | What the button of the dashboard calls it |
| `client_id` | empty | The identifier it gave to HOSTRIX |
| `client_secret` | none | Its secret; better in `hostrix.env`, as `HOSTRIX_OIDC__CLIENT_SECRET` |
| `trust_unverified_email` | `false` | Whether an address counts when the provider does not say it verified it: only for one that knows nobody but your people |

## `[github]`

The GitHub App HOSTRIX acts as. The simplest is to give none here: the
**GitHub** page of the dashboard makes it and connects it
([how](install.md#connecting-github)). To give one of your own, `app_id`,
`private_key_path` and `webhook_secret` together; it then comes before that of
the dashboard.

| Key | Default | Meaning |
| --- | --- | --- |
| `url` | `https://github.com` | Where repositories are fetched: GitHub, a GitHub Enterprise Server, or a mirror (`file:///srv/git`) |
| `api_url` | `https://api.github.com` | Its API (`https://<server>/api/v3` for GitHub Enterprise) |
| `app_id` | none | Its number |
| `private_key_path` | none | Its private key (PEM) |
| `webhook_secret` | none | The secret of its webhook, pointing to `https://<public_url>/v1/webhooks/github` |
