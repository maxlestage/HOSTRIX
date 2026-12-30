# Storage

What the applications keep, and where: their [volumes](apps.md) are folders of the server,
backed up with it; the databases, below, are run and watched for them; the buckets hold files
by name for any program that speaks S3.

## Databases

PostgreSQL, MariaDB, MySQL, Valkey and Redis, as their publishers make them, on your server.
HOSTRIX makes them, gives them to your applications, starts them again and watches them.

The installer turns them on in a new configuration when [Docker](install.md) is
there. Otherwise, the **Databases** page offers it to an administrator: *Run databases here*,
with the memory and the disk they have all together. HOSTRIX starts again with it, a few seconds;
when it does not start with that choice, it takes it back at the next start. They are turned off at
the same place, once the last one is deleted. This choice goes before the file. Or, in
`/etc/hostrix/hostrix.toml`:

```toml
[databases]
enabled = true
memory_mib = 2048   # what they have, all together
```

then `systemctl restart hostrixd`.

The simplest: in the settings of an application that asks for one, *Make its PostgreSQL
database* (or MariaDB, or Valkey) makes it, gives it to the application and says when it is
ready; all that is left is to deploy. A database is of an organisation: an application of none
is put in the one you choose, or in `home`, made for it, when there is none.
`POST /v1/apps/:id/needs/database` does the same. Then, from the **Databases** page or a terminal:

```bash
hostrix databases create shop-db postgresql --app shop   # made, and given to the application shop
hostrix deploy shop                                      # which reads DATABASE_URL from now on
hostrix databases                                        # how each is, and who has it
hostrix databases engines                                # what there is, and at which versions
hostrix databases create cache valkey:8.1 --memory 256
hostrix databases show shop-db                           # what it takes
```

### Given to an application

- **Its address is a secret of the application**: `DATABASE_URL` for PostgreSQL, MariaDB and
  MySQL, `REDIS_URL` for Valkey and Redis, or the name you say (`--secret`). Nobody has to
  copy a password, and it is hidden in the logs. The application reads it from its next
  deployment on; its builds do not have it.
- **A secret you wrote is never replaced**: if the application has one of this name already,
  the database is not given, and it is said.
- **Another password** (`hostrix databases new-password shop-db`): the one before opens nothing
  any more, the secret is changed, and the applications in production start again with it.
  The other environments have it from their next deployment.
- **Taken back** (`take-back`), its secret goes away. What still runs knows the address:
  change the password too.
- For a person, `hostrix databases address shop-db` gives an address that works from the server;
  from your computer, through `ssh -L`. It is written in the audit log.

### A copy, to try things on

An environment other than production is given the database of production, like its other secrets:
what is tried in `staging` is then done to the real data. *Make a copy* on the dashboard, or:

```bash
hostrix databases copy shop-db shop-staging-db
hostrix databases give shop-staging-db shop --environment staging
```

- The copy holds what the other one holds when it begins, on the same server, with the same version
  and the same size; the other one goes on meanwhile. What is written in one after is not in the
  other.
- **Given to one environment**, it is its `DATABASE_URL` alone, from its next deployment on;
  production keeps its own. An application has the same database once: in all of its
  environments, or in one.
- It holds the real data, people's included: remove it once it is no longer needed.
- PostgreSQL, MariaDB and MySQL. What Valkey and Redis keep is written again by the applications.

### Brought from elsewhere

A PostgreSQL, a MariaDB or a MySQL hosted elsewhere comes here by its address, whole: tables,
views, functions, counters. On the dashboard, *Databases*, then **Bring data from elsewhere**; or:

```bash
hostrix databases create shop-db postgresql
hostrix databases import shop-db   # the address is asked: postgresql://user:password@host/name
```

- **The other one is only read**, and this one has to be empty: nothing is ever written over.
  When it does not go to its end, this one is empty again, and it is said why.
- **What is written there meanwhile does not follow**: close the site for works first
  (`hostrix close shop`), bring the data, give the database to the application, open again.
- PostgreSQL reads one of its version or of an earlier one; MariaDB and MySQL read both. An
  extension that this PostgreSQL does not know is left out, and it is said which.
- The other one has to accept this server. Add `?sslmode=require` for all to be encrypted on the
  way; its certificate is not verified. Its address, with its password, is in no log, and is
  written nowhere once it is done.
- What Valkey and Redis keep is not brought: the applications write it again.

### Taken away

What a database holds leaves with you, whole, in one file: *Take its data away*, then **Download**,
from a phone too; or:

```bash
hostrix databases export shop-db                # writes shop-db.sql.gz here
gzip -dc shop-db.sql.gz | psql "postgresql://…"   # anywhere else
```

- Compressed SQL for PostgreSQL, MariaDB and MySQL, without its name nor its account: any server
  of its engine reads it. For Valkey and Redis, an RDB file that they start on.
- It goes on meanwhile, and the file is what it held when it began.
- The file stays a day on the server, which needs the room for it. The address that gives it works
  for an hour: whoever has it reads everything. Each is written in the audit log.

### As it was at any second

Each database is copied whole every day, while it is used, and all it writes is kept as it
writes it. It can be put back as it was at any second of the last seven days
(`[databases] keep_days`):

```bash
hostrix databases backups shop-db                                          # since when
hostrix databases restore shop-db --at "2026-12-24 03:15" --confirm shop-db   # UTC
hostrix databases restore shop-db --confirm shop-db                        # as it was last kept
hostrix databases backup shop-db                                           # one more whole copy, now
```

- **It is what it was at the end of that second**, on its server, for the applications that have
  it: same address, same password. It stops meanwhile, from a few seconds to the time its data
  takes to be read again.
- **One can go back and forth**: what it held before being put back is kept too, for as long.
- **Nothing is lost by trying**: what cannot be put back leaves the database as it was, and it is
  said why.
- **On the same server**: this repairs a mistake, not a lost disk. For that, name a destination in
  [`[copies]`](#copies-elsewhere): the databases go there with all they can go back to.
- It takes room besides the size of the database: `hostrix databases backups` says how much.
- With Valkey and Redis, a second is that of the command; with the others, that of the
  transaction.

### A standby on another server

A copy of a database follows it on another machine, and takes its place when it is lost. The
other machine is a [node of a cluster](servers.md#a-cluster) that gives room to databases.
There, as root:

```sh
usermod -aG docker hostrix   # the databases run in Docker
echo 'HOSTRIX_NODE_DATABASES=cpus=2,memory-mib=4096,disk-mib=20480' >> /etc/hostrix/node.env
systemctl restart hostrix-node
```

Then, from the **Databases** page or a terminal:

```bash
hostrix databases standbys shop-db 1   # one copy; 2 at most, 0 for none
hostrix databases show shop-db         # Followed on node-1: 0 s behind
hostrix databases switch shop-db       # it goes there; nothing is lost
```

- **Lost with its server for 30 seconds**, the database goes on from its copy, at the same
  address, and you are told. What was written in the last instants may be missing: the copy
  follows, the database does not wait for it.
- **More than 30 seconds behind**, a copy does not take over by itself, for too much would be
  lost: `switch` decides.
- **Asked**, the database writes nothing more, its copy has all of it, then takes over: a few
  seconds. If it cannot, the database goes on where it is, and says why.
- **The one before follows** as soon as its server is back. What it had is replaced, but for what
  it can go back to.
- **They open no port**: the two machines speak through the connection of the node, over mutual
  TLS, and the applications through this server. If this server is the one that is lost, another
  has to [take over the Control Plane](servers.md#the-control-plane-on-several-servers).
- A copy also follows a mistake: that is what going back to a second is for. While a database is
  on a node, the node keeps what it can go back to: it is not in `[copies]` nor in `--move-out`.
  Have it come back first.

### Of one organisation

A database is of one organisation, counts in what it may have, and is given to its
applications only: one that leaves the organisation loses it. Each database runs in a
container of its own, without any privilege and as the user of HOSTRIX, never as root; it
listens on the loopback of the server and on the bridge of its containers, not on the
Internet, and does not reach the others. With `[network] between_apps = "restricted"`, the kernel refuses it to the
applications that were not given it, before any password.

### What to know

- **A version changes only when you ask.** `postgresql` takes the version advised,
  `postgresql:17` the newest known of the series 17, `postgresql:17.12` that very one.
- **A later version**: `hostrix databases update shop-db` goes to the newest of its series,
  `hostrix databases update shop-db 18` to another. A whole copy is made first, then the database
  stops until it is done: a moment within a series; the time to write all it holds anew
  otherwise, which takes as much disk again meanwhile. If the new version does not start, the one
  before comes back with its data. One can still go back to before the update.
  Read what the publisher says of a new series: your application may have to change.
- **Watched**: one that ends is started again, and said; so is one that uses 90 % of its disk or
  of its connections. The disk is watched, not cut: a database without room for its writing
  would be damaged.
- **Its data is never made again in silence**: a database whose files are gone fails, and says so.
- An application on [another node](servers.md) does not reach them: this server alone does.
- The data is in `/var/lib/hostrix/databases`, one folder for each. It is not encrypted by
  HOSTRIX: encrypt the disk of the server if you need it.

## Buckets

A bucket is a store of files (*objects*), each with its key: `photos/2026/cat.jpg`. The
programs that write to Amazon S3 write to it the same way, with another address: nothing
leaves your server.

From the **Buckets** page, an administrator chooses *Have buckets here*, as for the
[databases](#databases): they then answer on this server. To publish them at a name of their own
too, in `/etc/hostrix/hostrix.toml`:

```toml
[objects]
enabled = true
domain = "s3.example.com"   # its DNS points to this server; without it, this server only
```

then `systemctl restart hostrixd`. The proxy publishes this name in HTTPS, with its own
certificate. Then, from the **Buckets** page or a terminal:

```bash
hostrix buckets create photos --limit 51200 --versions true   # 50 GiB at most
hostrix buckets put cat.jpg photos 2026/                      # sends a file
hostrix buckets list photos 2026/
hostrix buckets get photos 2026/cat.jpg
hostrix buckets link photos 2026/cat.jpg --seconds 600        # an address that reads it, 10 minutes
hostrix buckets add-key website --bucket photos --write       # for a program
hostrix buckets                                               # what each holds and does
```

### From a program

`add-key` gives what every S3 program asks for: the endpoint, the region (`us-east-1`), the
access key ID and the secret, shown this once and kept nowhere. A key reads only unless
`--write` is said, and reaches one bucket with `--bucket`. Revoked, it opens nothing any
more, the addresses signed with it included.

```bash
export AWS_ACCESS_KEY_ID=HXK… AWS_SECRET_ACCESS_KEY=…
aws configure set default.s3.addressing_style path
aws --endpoint-url https://s3.example.com --region us-east-1 s3 sync ./photos s3://photos/2026
```

Give them to an application as secrets: `hostrix secrets`.

What to know:

- **The bucket goes in the path** (`https://s3.example.com/photos/…`), never in the name of
  the server: ask the program for *path-style*.
- **The signature is version 4** (`s3v4`). boto3 still signs its *links* the old way: give it
  `Config(signature_version="s3v4")`.
- **What is there**: reading, by ranges and under conditions; writing, copying, in parts
  (*multipart*) too; listings, versions, deletions by groups, signed links, CORS, the checks
  by CRC32, SHA-256 and MD5 (the other sums are taken, and not checked). 5 GiB at most at
  once, more in parts.
- **What is not** answers `NotImplemented` rather than pretending: ACLs, policies, tags,
  website hosting, notifications, legal holds, encryption with a key of the client.
- Tried with boto3, the AWS command line and s3cmd.

### What a bucket does

| Setting | Effect |
| --- | --- |
| `--limit MIB` | The most it holds, every version counted; 10 GiB unless said. What does not fit is refused before it is written. It counts in what the organisation may have |
| `--versions true` | What is replaced or deleted is kept, as an older version. `hostrix buckets list photos --versions` shows them |
| `--old DAYS` | An older version goes away this many days after it was replaced |
| `--expire DAYS` | An object is deleted this many days after it was written |
| `--keep DAYS` | Until then no version can be removed, by anyone, owner included. It only grows. Needs the versions |
| `--public true` | Anyone reads its objects, without a key, if they know the address; nobody lists them |

A bucket is removed once it is empty. The rights are those of the organisation: seeing its
applications lets one see its buckets, managing them lets one write there; the keys take
`manage_secrets`.

### How they are kept

- **Encrypted**: the files are in `data_dir/objects`, each bucket under its own key
  (XChaCha20-Poly1305), itself sealed by the master key of the server. A stolen disk without
  `data_dir/secrets` reads nothing. Changing the master key does not rewrite the files.
  Removing a bucket destroys its key: a copy of its files is unreadable.
- **Whole or not at all**: an object appears once all of it is on the disk. A power cut leaves
  the one there was. What is sent and never finished goes away after seven days.
- **Checked**: each object is read again every `check_days` (30). One that was altered is
  never answered as if it were good: the reading stops, an alert is raised, and the page and
  `hostrix buckets` say which. Send it again, or take an older version back.
- **On one server, copied elsewhere if you say where**: see right below. As they are on one server
  only, `[objects]` and `[quorum]` are refused together.

## Copies elsewhere

The backups of the server hold the database of HOSTRIX and the volumes of the applications. The
buckets, the [databases](#databases) of the applications, the disks of the virtual machines and the
disks apart, much heavier, are copied beside them, to the
destinations of `[backups]` you name:

```toml
[[backups.destinations]]
name = "offsite"
s3.endpoint = "https://s3.example.com"
s3.bucket = "hostrix"

[copies]
to = ["offsite"]
```

That destination can be another HOSTRIX server, with [buckets](#buckets) of its own: each can keep
the copies of the other. Take a key made for that bucket alone there (`hostrix buckets add-key copies --bucket copies --write`).

- **Only what changes leaves.** A bucket or a database is looked at every 15 minutes, a disk every 24 hours. The
  content is cut in pieces, and one that is there already is not sent again.
- **Encrypted** with `data_dir/secrets/backup.key`, like the backups: the destination reads neither
  the content nor the names. Without that key, they cannot be read.
- **Disks are taken while they are used**, as if the power were cut at that moment. For a database
  in a machine, keep its export too.
- **Read again.** The newest one of each destination is read again, whole, every
  `backups.check_every_hours`. A piece lost or altered is sent again, and an alert says so.
- **An object altered on this server is mended by itself** from its copy.
- **Kept**: the last 3, then the last one of each of 7 days and of 4 weeks. Those of what you
  removed stay 30 days. All of this is set in [`[copies]`](configuration.md#copies).
- **Not the machines of a provider**: their disks are there.

```sh
hostrix copies                              # all that is copied, and of when
hostrix copies show data                    # each copy, and where it is
hostrix copies now data                     # one copy now
hostrix copies restore data --confirm data  # the newest, back in its place
hostrix copies restore data --at 2026-12-20T03:00:00Z --into trial --confirm trial
```

The **Machines**, **Buckets** and **Databases** pages show them too, and put back the one you choose.

- **In a bucket**, what is missing comes back, what is there stays. A removed bucket does not come
  back: its key was destroyed with it.
- **A database is replaced**, as it was at its last copy; `hostrix databases restore` then goes to
  any second its copy has. One that was removed goes `--into` another, made with the same name and
  the same engine.
- **A disk is replaced**: what it holds since is lost, its snapshots too. Its copy is first brought
  back whole and checked; if anything is missing, nothing changes. A machine that runs is stopped
  for it, then started again. A disk apart is detached first, or its machine stopped.
- **`--into`** puts the content in another disk apart, at least as large: to look before you
  replace, or to take back what was in a removed machine.

**The server is lost?** On the new one, restore the
[backup of the server](operations.md#backups): its keys, and the list of what there was. Write the
same `[copies]` section, start, then `hostrix copies` says what can come back, and
`hostrix copies restore` puts back each machine, each disk, each bucket and each database.
