# Architecture

What runs on a server, who may do what, and what happens to a push. For the
crates and the rules of the code, see [ARCHITECTURE.md](../ARCHITECTURE.md).

```
 GitHub ──push──▶ hostrixd ───────────────────────────────┐
                  │ detect → build (sandbox) → artifact    │
 visitor ─443──▶  │ proxy ─▶ instances (native or Docker)  │
                  │ database · secrets · backups           │
 dashboard,       │ monitor → repair → alerts ─▶ plugins   │
 CLI, SDK ─API─▶  └───────┬───────────────────────┬────────┘
                          │ socket                │ mutual TLS
                    hostrix-agent (root)     hostrix-node (others)
```

## The programs

| Program | Runs as | What it does |
| --- | --- | --- |
| `hostrixd` | `hostrix`, no privilege | All of HOSTRIX: the API, the dashboard, the proxy, the builds, the deployments, the watch, the backups |
| `hostrix-agent` | root, few capabilities | Only what needs root: the firewall, the bans, the systemd services of the applications, the updates |
| `hostrix-node` | `hostrix`, no privilege | On [another machine](servers.md): it dials out to hostrixd, and listens on nothing |
| `hostrix` | you | The [command line](cli.md), on your computer |

Two parts in hostrixd, which speak only through an interface: the **Control
Plane** decides (API, database, deployments), the **Data Plane** runs the
instances (ports, processes, containers, health).

## The six planes

| Plane | What it does |
| --- | --- |
| Global Control | The organisations, the projects, the regions, the quotas: what is true everywhere |
| Regional Control | The deployments, the nodes, the repairs of one region |
| Security | The accounts, the rights, the secrets, the isolation |
| Compute | What builds and runs the applications |
| Data | The database, the volumes, the backups |
| Network & Edge | The proxy, the domains, the certificates, the firewall |

**One server is enough**: the six run together on it. It is by itself the region
`local`, with the zone `local-a`, made at the first start: there is nothing to
set, and the applications already there have nothing to change.

One rule holds them, checked at every change of the code: nothing that serves
depends on what decides. Losing a control plane therefore does not stop a deployed
application.

## Regions, zones and resources

A **region** is a place, a **zone** a part of it that fails on its own. They are
made on the **Regions** page of the dashboard or by the [API](api.md)
(`/v1/regions`), and `PUT /v1/nodes/:name/zone` says where a node is. An application
[chooses its regions, its countries and what keeps its instances
apart](servers.md#choosing-the-region-and-the-country-and-keeping-instances-apart).

HOSTRIX follows a region through its nodes: `degraded` when some no longer answer,
`unreachable` when none does, `active` as soon as they are back. Each change is an
event (`region_changed`).

## What the database guarantees

All HOSTRIX knows is in NUAGE, an encrypted database inside `hostrixd`. Tests check
this at every change of the code:

- **All or nothing**: what a transaction writes is seen whole or not at all, even when
  the server is cut in the middle.
- **One after the other**: a transaction that read a table changed since is refused,
  then done again. Two decisions that contradict each other never both pass.
- **Confirmed means kept**: nothing is confirmed, nor even shown, before it is on the
  disk.
- **A backup is a moment of the database**: it may be behind, never inconsistent.
- **One `hostrixd` at a time** opens the database; a second one is refused.

One limit: by itself, NUAGE does not tell two copies of the same database apart. A
server restored elsewhere **while the old one
still runs** would lose, without a word, what one of the two confirmed. Always stop the
old server before restoring its backup on another.

## The Control Plane on several servers

NUAGE writes on one server only. On several ([how
to](servers.md#the-control-plane-on-several-servers)), the servers elect the one that
opens the database (Raft, over mutual TLS); its log and its keys go to all of them, and a
change is confirmed once a majority has it.

- **Never two that lead**: one that no longer hears a majority stops at once, at least a
  second before another can be elected. All its tasks stop with it.
- **Each one has a number**, greater than those before. The nodes and the regions
  remember it on their disk, and do not obey a server with a lower one, even back from a
  long pause.
- **The one elected starts from what the majority has**, never from its own copy: what a
  former one had not confirmed does not come back.
- **The builds** go beside, copied by the servers that wait and checked against their
  SHA-256: large files do not hold back what is confirmed.
- Tests cut, delay, lose and restart servers at random and check these rules; three real
  `hostrixd` and a node do the whole path at every change of the code.

## The regions that live on their own

A region can be a whole HOSTRIX, joined to a **global** server ([how
to](servers.md#a-whole-server-for-each-region)). It is the one that connects, with
mutual TLS 1.3; each message is signed, numbered and dated as well, so neither changed
nor played again. Its certificate is of no use to a node, nor that of a node to a
region; it is renewed over the link before it ends.

What the region runs is the truth: the global server keeps what it said last, and
never corrects it by itself. An order says the commit that served when it was decided;
when the region changed in between, it refuses the order and says so. It sends no
secret, no variable and no line of log.

Everything the cloud manages follows one model: an identifier (UUID v7) that says
what it is (`reg_…`, `vol_…`), an organisation, a state, a version, and who made and
changed it.

- **Trying again is safe**: with an `Idempotency-Key` header, a request sent
  twice is done once. The key is kept seven days.
- **A conflict shows**: with `version`, a request is refused (409) when someone
  changed the resource in the meantime.
- **A quota holds**, even when several requests come at once:
  `PUT /v1/organizations/:org/capacity` limits the processor, the memory, the disk
  and the number of each resource of the cloud. The limits of applications,
  projects and members stay in `/quotas`.

## From a push to a release

1. GitHub calls `/webhooks/github`; its signature is checked, the deployment is
   queued.
2. The commit is fetched, the kind of project detected, its needs compared with
   what is set.
3. It is built in a sandbox: no secret but those of the builds, its processor,
   memory and time limited.
4. The result is an artifact, kept with its checksum: the same commit is not
   built twice, and a rollback builds nothing.
5. New instances start beside the ones that serve, and must answer.
6. The proxy goes from one to the other at once, or by steps (canary); the
   former finish their requests, then stop.
7. At the first failure, nothing changes for the visitors.

## What is kept, and where

| Where | What |
| --- | --- |
| `/etc/hostrix` | The configuration and its secrets: yours, never rewritten |
| `/var/lib/hostrix/db` | The database, encrypted: applications, users, releases, audit log |
| `/var/lib/hostrix/secrets` | The keys: without them, neither the database nor the secrets read |
| `/var/lib/hostrix/volumes` | The files of the applications |
| `/var/lib/hostrix/backups` | The backups of this server, to be sent elsewhere too |
| `/var/lib/hostrix/plugins` | The packages of the plugins, and what was approved |

Builds, repositories and artifacts can be made again from the commits.

## What is trusted

- **The applications** are not: each is limited, kept from the files of HOSTRIX
  and, if asked, from the others ([how](operations.md#applications-kept-apart)).
- **A build** is not: it runs the code of its dependencies, in a sandbox.
- **A plugin** is not: signed, approved, in a sandbox without a network
  ([how](operations.md#plugins)).
- **A node** is known by its certificate, and can be revoked; it takes only
  updates signed by a key of the releases.
- **A user** has a role, on the server, an organisation or one application
  ([which](operations.md#users-and-security)); what they do is in the audit log.
