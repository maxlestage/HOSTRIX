# Applications

[Documentation](README.md) · [Français](../fr/apps.md) · [Español](../es/apps.md)

## From a push to a running application

1. **Create** the application in the dashboard (or `POST /v1/apps` with
   `{"name": "shop"}`): a name of lower-case letters, digits and dashes.
2. **Link** its repository and branch (`PUT /v1/apps/:id/repository`). The
   **GitHub** page of the dashboard does both at once, and deploys: a repository
   of your GitHub App ([connecting it](install.md#connecting-github)), or any
   repository [by its address](install.md#a-repository-elsewhere).
3. **Push**. GitHub calls `/v1/webhooks/github` (the delivery is checked with
   the webhook secret, and played only once); HOSTRIX fetches the commit and:
   - **detects** the stack (Rust, Node, Deno, Python, Go, PHP, Ruby, Elixir, Java, .NET,
     Rythme, a static site or a Dockerfile), or reads `hostrix.toml`;
   - **checks** the server can take it: the free disk (`deployments.min_free_disk_mib`), the memory of the new instances (`run.memory_mib` × `run.instances`, 128 MiB each when not said), the ports; if not, it stops there and says what is missing;
   - **builds** it, isolated, within the limits of `[builds]`, and runs the
     tests if the manifest asks for it (a failure stops the deployment); at
     most `builds.max_parallel` builds at once, the others wait. The same
     files (the same git tree) with the same settings are built once: a
     redeployment, or a revert, reuses the artifact, once checked. What it
     downloaded is kept for the next one, for this application only, and apart
     for each preview;
   - **starts** the new release next to the old one, waits for it to be
     healthy, **switches** the traffic, then stops the old one: no request is
     lost;
   - **routes** `<name>.<domains.base>` and the custom domains to it, with a
     certificate when `proxy.acme_email` is given.
4. Follow it live in the dashboard: each step, its logs, its outcome.

A release that never becomes healthy is not switched to. A release crashing in
a loop once live is replaced by the previous one (`deployments.auto_rollback`).
Any release can be put back by hand: `POST /v1/apps/:id/rollback` with
`{"version": 3}`.

## Templates

Projects ready to deploy: an API in Rust (axum), Node.js, Python (Flask and
gunicorn) or Go, a PHP site, a static site, a Facile application and a function in Rust. Each
listens on `$PORT`, answers `/health` and stops cleanly.
`hostrixd --template list` lists them, `hostrixd --template rust-api ./api`
writes one into an empty folder; `GET /v1/templates` and
`GET /v1/templates/:name` give them with their files. Push one to a
repository, link the repository to an application: it deploys as it is.

## Native or container

Each application runs natively (a process of the server, as `hostrix`, with
limits) or in a Docker container (`HOSTRIX_DOCKER=1` at installation). The
detection chooses; `[app] mode` in the manifest or `POST /v1/apps/:id/mode`
decides.

A Dockerfile is looked for at the root of the project, then where its
`compose.yaml` says when nothing else is recognized; `build.dockerfile` names
another. It is built as it is, within the limits of `[builds]`. When it needs
BuildKit (`RUN --mount`, `COPY --chmod`, `<<EOF`, `TARGETARCH`…), the client of
Docker and its `buildx` plugin are needed too: the installer puts them with
Docker. What `--mount=type=cache` keeps is the application's own, and `# syntax=`
may only name `docker/dockerfile`, read with the BuildKit of the server.

A change of runtime is checked first and refused, with every reason, when the
application could not run (no container engine; a Dockerfile of its own going
native) or its data would be at risk: volumes never go native, nothing is
migrated, and an application keeping data needs `[backups]`. The server is
backed up, then the running commit is deployed again in the new mode; the
release before runs until the new one is healthy, and the mode comes back if
anything fails.

## Runtimes

A native application runs with the runtime versions it asks for
(`.nvmrc`, `.python-version`, `go.mod`, `.facile-version`,
`.rythme-version`…). The server's own are used when they fit; otherwise
HOSTRIX installs Node.js, Python, Go, Rust, Java (Amazon Corretto), Maven and
Gradle, .NET, Bun, Deno, Rythme and Facile itself, from where they are published, the checksum checked before
anything is unpacked (and, for Node.js, its list of checksums signed by one of
its releasers, whose keys HOSTRIX carries), in `data_dir/runtimes`, then
reused. A release keeps them first in its `PATH`; restored on a new server, it
is built again. Another runtime missing (PHP, Ruby, Elixir): a container
([`[runtimes]`](configuration.md#runtimes)), from the official image of the
language. That of PHP is given what reaches MySQL and, with a `composer.json`,
PostgreSQL, `bcmath`, `intl`, `pcntl` and `zip`, and the extensions that it or
its packages ask for (`"ext-redis": "*"`).

An older JavaScript project often asks for no version, and its tools do not run
on the newest Node.js: webpack before 4.47 (and 5 before 5.61), node-sass, and
Next.js before 13. The lock file says which ones it has: HOSTRIX then takes the
last Node.js they run on, and says why in the log of the build. These versions
(16, 14…) get no more corrections: update the project when you can. A version
that the project asks for wins (`.nvmrc`, `engines`). In the same way, pnpm is
the one that reads the lock file of the project.

The same goes for Python: a package written in C or in Rust (numpy, pandas,
Pillow, psycopg2-binary…), pinned at an older version, has nothing ready for a
newer Python. HOSTRIX reads the lock file, or `requirements.txt`, and takes the
last Python that all of them go with, unless the project asks for one
(`.python-version`, `runtime.txt`, `requires-python`). `pkg_resources`, that
Gunicorn 20 and others of its time start with, is brought when it is asked for.

And for the others, when the project asks for no exact version: Ruby is the last
that the ready-made gems of `Gemfile.lock` accept (nokogiri, ffi, grpc…) and that
Rails was made for; PHP, the last that every package of `composer.lock` accepts
and that Laravel was made for; Rust, 1.79 with a `time` before 0.3.35; Java, the
last long-term version that the Gradle of the project runs on.

An application may call programs of the system (FFmpeg, Chromium, Tesseract…) or be
compiled with its libraries (OpenSSL, PostgreSQL, MySQL). HOSTRIX knows what the
usual dependencies need (Puppeteer, Playwright, `fluent-ffmpeg`, WeasyPrint,
`mysqlclient`, `image_processing`, `openssl-sys`…); name the others in `app.packages`
of `hostrix.toml`, or in an `Aptfile`, as packages of Debian; `nixpacks.toml` and
`railpack.json` are read too. They are installed in the image. HOSTRIX installs
nothing on the server itself: when it lacks one, the application goes in a
container, or, without a container engine, the log says what to type
(`apt-get install ffmpeg`). `packages = []` turns this off. In a container, Chromium
cannot isolate its own pages: Puppeteer has to be started with `--no-sandbox`, and
only for pages you trust.

An application may do work that no visitor waits for: Sidekiq, Celery, the queues of
Laravel, a scheduler. Name these processes in a `Procfile`, or in `[workers.NAME]` of
`hostrix.toml`. Those of the `Procfile` whose name says so (`worker`, `queue`, `clock`,
`scheduler`, `sidekiq`, `celery`…) start by themselves; the log of the deployment lists
the others. They run the same release as the web instances, with the same variables
and `HOSTRIX_PROCESS`, their name. A deployment stops the old ones, once the new
release takes the visitors, before it starts the new ones: a scheduler never runs
twice at once, and each has 30 seconds to end its task. One that stops is started
again; one that keeps stopping raises an alert, and the site stays up. They always run
on the server of `hostrixd`, even in a cluster, and go on while the application sleeps.

A command may run once with each new release, before its instances start and while those
of the release before serve: a migration. It is the `release` process of the
`Procfile`, or `command` of `[deploy]`. When it fails, or takes more than
`command_timeout_secs`, the deployment stops there and nothing changes for the
visitors. It does not run when a release is started again, scaled or gone back to.

The preview of a pull request runs neither this command nor the background processes,
since it often has the database and the queues of production: once it has its own
(`DATABASE_URL@preview-42`), `[deploy] in_previews = true` runs them.

In a container, PHP 8.2 or later is served by [FrankenPHP](https://frankenphp.dev),
several visitors at a time, and Laravel Octane uses it; errors go to the log,
not to the visitors; hidden files (`.env`), `composer.json` and `hostrix.toml`
are never served. Natively, where PHP is installed on the server, it is served
by the small server of PHP: for a site with many visitors, prefer the container
(`mode = "container"`).

Rust links its programs with the C compiler of the server: without one, a Rust
project goes in a container, and without a container engine either, HOSTRIX says
what to install (`apt install gcc libc6-dev` on Debian and Ubuntu, `dnf install
gcc` on Red Hat and Fedora). So does one that asks for a nightly version. A Java
project brings Maven or Gradle with its wrapper (`mvnw`, `gradlew`); without it,
HOSTRIX installs them. Of its modules, the one that makes the application is
built, with those it uses. .NET
writes dates and numbers as every language does with the library ICU, and all of
them in one way on a server without it.

Without a version asked, Node.js, Java and .NET are their latest long-term one, and
Python the latest that has been corrected a few times. Node.js needs the
library `libatomic` from its version 25: the installer adds it, and a server
without it gets the version before.

The package manager is the one of the project: npm, pnpm, Yarn (at the version
of `packageManager`, else of the lock file) or Bun; pip, uv, Poetry or Pipenv.
None has to be on the server. The packages of Python go in `.python`, in the
folder of the project, as `pip install --user` would put them: a command of
yours installs others there the same way. When a Python framework comes with no
server for production, Gunicorn (Flask, Django) or Uvicorn (FastAPI, Starlette)
is added; a `Procfile` or `run.command` decides otherwise. A `package.json`
beside a Laravel, Django, Flask or Go application builds its assets.

A repository of several Node.js packages installed together (the `workspaces` of
npm, Yarn and Bun, `pnpm-workspace.yaml`, Turborepo) is built from its root: what
the application uses is built before it, then it starts in its folder. The
application is the one that the `start` script of the root starts, else the one
that the others do not use; when there are several, `app.root` says which. A
`build.command` of yours runs in that folder, and then decides everything.

An Nx repository is read likewise: its applications are those of `project.json`
(or of the `nx` of their `package.json`), Nx builds them from the root, and what
they make (`dist/apps/shop`…) is read in their configuration: Angular with or
without a server, Next.js, Vite, NestJS, Express, Fastify.

A repository may hold several applications (`backend/` and `frontend/`, `apps/*`): make one
in HOSTRIX for each, with the same repository, and choose its folder in its settings (*What
it asks for*), from the phone; or `PUT /v1/apps/:id/needs/app.root` with
`{"choice": "modified", "value": "frontend"}`, before the first deployment too. This choice
comes before `app.root`. Each folder may have its own `hostrix.toml`: the nearest to the
application is read; that of the root is for the folders that have none, unless it names
another folder. A push that only changes the folders of the other applications does not
deploy this one again; it does when the repository installs its packages together, or when a
file of its folder leads to those beside it (`../shared`). Its audit log says why a push
deployed nothing (`push.left_aside`).

A project of plain files, written so or made by a build (Vite, Astro, Hugo…),
is served by HOSTRIX itself, natively:

- `/about` finds `about.html` or `about/index.html`. A folder is never listed;
- what is not found shows your `404.html`. When `index.html` is the only page,
  the site is an application that reads the address itself (React, Vue,
  Svelte…): it gets that page, with the status 200;
- names that start with a dot (but `.well-known`) and `hostrix.toml` are not
  shown;
- a browser asks whether a file changed before it shows the one it kept, but for
  those named after their content (`assets/index-DiwrgTda.js`), kept a year.

In a container, [Caddy](https://caddyserver.com) does the same.

**What it says of its addresses** is read as Netlify, Cloudflare Pages and Vercel have it written:
`_redirects` and `_headers` in the folder of the site, `netlify.toml` or `vercel.json` beside it.
A site that comes from there has nothing to change.

```text
/old-page        /new-page             # 301; a page of the site always comes before
/blog/:year/*    /news/:splat  302
/shop/*          /shop.html    200     # shown, without changing the address
/api/*           https://api.example.com/:splat  200   # another server answers
/                /fr/          302  Language=fr
/*               https://www.example.com/:splat  301!  # even when there is a page
```

The headers of `_headers` go with each answer of the site, and win over those of HOSTRIX
(`Cache-Control` too). What another server is asked carries neither who comes in nor their
[identity](#reserved-to-its-people). What is not understood (a condition on a country, a regular
expression, `has`) is left aside, and the logs of the application say it when it starts. In a
container, these files are not read.

An instance is told that it serves the public: `NODE_ENV=production` for
Node.js, `RAILS_ENV` and `RACK_ENV` for Ruby, `MIX_ENV` for Elixir, `APP_ENV=prod` for Symfony, `GIN_MODE=release` for Gin, and
`PHP_CLI_SERVER_WORKERS=4` for the server of PHP (how many visitors it answers
at once). A [variable](#variables) of yours wins. In production,
Rails does not start without its key: put `RAILS_MASTER_KEY` (the content of
`config/master.key`) or `SECRET_KEY_BASE` in the [secrets](#secrets).

**Phoenix** (Elixir) asks for `SECRET_KEY_BASE` too (`mix phx.gen.secret`) and,
with a database, for `DATABASE_URL`. It is given its domain in `PHX_HOST`,
without which it sends its visitors to `example.com`: the one that has a
certificate, else the oldest; a `PHX_HOST` of yours wins. Deploy again after
changing the domain. Its migrations run when you ask for
them: `[deploy] command = "mix ecto.migrate"`. An umbrella is built and
started from its root. The version of Elixir comes from `.tool-versions`,
`mise.toml` or `elixir_buildpack.config`, else the newest that `mix.exs` accepts.

It is also told to believe the proxy of HOSTRIX, which says who asks, for which
name and whether over HTTPS, and removes what a visitor claims of it: Angular,
Auth.js, Spring Boot, .NET, and in a container Uvicorn and Gunicorn, then write
the right addresses. Laravel, Django and Express are told in their own code
(`trustProxies`, `SECURE_PROXY_SSL_HEADER`, `trust proxy`).

### An application that answers nobody

A bot (Discord, Telegram…) opens no port: it only has to run, and go on. HOSTRIX recognizes it by
its library when nothing says that the project serves pages too, or when the project names
background processes only; otherwise say so: `[health] running = true`. No domain leads to it, it
never sleeps, and the old version stops before the new one starts (`strategy = "standard"`), so
that nothing is answered twice. It is started again when it stops. The preview of a pull
request is built and not started, unless `[deploy] in_previews = true`. If it serves pages too,
give it `health.path`, or `health.tcp = true`.

Without `health.path`, opening the port is what counts. A new release is also asked something
(`GET /`), whatever it answers: a server that opens its port and then stops, because it lacks a
variable or its database, is not put online.

## `hostrix.toml` of a repository

Optional, at the root of the repository, to say what detection cannot guess.
Every part is optional; an unknown key is an error, reported with where it is.

```toml
[app]
stack = "rust"            # rust, node, python, go, php, ruby, elixir, java, dotnet, rythme, static, docker
mode = "native"           # or "container"
root = "services/api"     # where the project is, in a monorepo
packages = ["ffmpeg"]     # programs of the system it needs, as packages of Debian

[build]
command = "cargo build --release --locked"
test = "cargo test --release --locked"   # a failure stops the deployment
dockerfile = "docker/Dockerfile"         # when it is not at the root of the project
target = "production"                    # its stage, when it is not the last one
output = "target/release/api"
memory_mib = 4096        # the least of this and builds.memory_mib
timeout_secs = 1800      # the same with the time limit of the server
env = { RUSTFLAGS = "-C target-cpu=native" }

[run]
command = "./target/release/api --port $PORT"
port = 8080
instances = 2
memory_mib = 512
cpu_millis = 500
volumes = { data = "/var/lib/data" }   # kept across deployments (containers)

[workers.queue]           # a process beside the site; its command may be in the Procfile
command = "bundle exec sidekiq"
instances = 1             # 0: not started
memory_mib = 512          # those of [run] otherwise
cpu_millis = 500

[health]
path = "/health"          # or tcp = true, or command = "./healthcheck", run where the
                          # application runs (not with native_isolation = "systemd")
                          # running = true: it answers nobody, it only has to run
interval_secs = 10
timeout_secs = 3
grace_secs = 30
healthy_threshold = 1
unhealthy_threshold = 3

[deploy]
branch = "main"            # a push to another branch is not deployed
auto = true                # false: only when asked
strategy = "zero_downtime" # standard, zero_downtime (default)
command = "npx prisma migrate deploy"   # once, before the instances of a new release
command_timeout_secs = 900
in_previews = false        # true: the previews run it, and [workers]

[routing]
balance = "round_robin"     # or "least_connections", "latency"
sticky = false

[placement]               # in a cluster only
nodes = false             # true: on its nodes; here when none can take it
labels = {}               # { disk = "nvme" }: on the nodes labelled so
regions = []              # ["paris", "lyon"]: there only, the preferred first
countries = []            # ["FR"]: its data stays there (without a cluster too)
spread = "node"           # node, zone, region: what keeps its instances apart

[edge]                    # before the instances: see "Before the application"
cache = false             # true: keeps the answers that may be shared
block = []                # ["203.0.113.0/24"]: refused
nodes = false             # true: the edges of the cluster answer for it
regions = []              # ["paris"]: those of these regions only
countries = []            # ["FR"]: those of these countries only

[edge.limit]              # requests of one address; without it, no limit
per_second = 20
burst = 60

[[edge.rules]]            # with cache = true
path = "/assets/*"
seconds = 86400
stale_seconds = 3600

[access]                  # who may enter: see "Reserved to its people"
people = "members"        # or "signed-in"; without it, everybody
public = ["/health"]      # these paths stay open to everybody: "/hooks/*"
session_hours = 12        # asked again after

[env]                     # plain settings; secrets go in the dashboard
RUST_LOG = "info"
```

## How a release replaces the one before

`[deploy] strategy`, or `PUT /v1/apps/:id/strategy` over it (`null`: as the
manifest says), for each deployment, rollback and scale:

- `zero_downtime` (the default): the new instances start and become healthy,
  the traffic moves to them, then the old ones stop after the drain period;
- `standard`: the old instances stop, then the new ones start: a short
  interruption, for an application that cannot run twice at once (a lock, a
  single writer, little memory). If the new release fails, the one before is
  started again;
- `blue_green`: the new release is prepared beside the one serving, every
  instance checked healthy, then all of them checked again together; the routes
  of every domain move in one change; the release before keeps running, ready,
  for `[deployments] blue_green_keep_mins` (30): a rollback in that time is a
  switch of the routes back, nothing started. After a restart of the server,
  nothing is kept ready;
- `canary`, for the deployments of production: the new release takes a share of
  the traffic, watched, then more (see below). The other environments deploy as
  `zero_downtime`, and so do a rollback and a scale, which must not wait.

## Canary deployments

```toml
[deploy]
strategy = "canary"

[canary]                  # the defaults
initial_percent = 10      # the first share of the traffic
steps = [25, 50]          # the next ones, then 100
observe_secs = 300        # how long each is watched
max_error_percent = 2     # back above: 5xx, or no answer
max_p95_ms = 2000         # back when one request in twenty is slower
min_requests = 50         # fewer at a share: not judged
```

The proxy counts what the new instances answer. As soon as a share has
`min_requests`, too many failures or too slow answers send all the traffic back
to the release before, which never stopped, without waiting for the end of the
share; so does an instance that stops. **A share that gets fewer requests is not
judged and goes on**: with little traffic, watch longer or lower `min_requests`.
Latency is measured up to the headers of the answer, and `max_p95_ms` is one of
the bounds the proxy counts by (5, 10, 25, 50, 100, 200, 300, 500, 750, 1000,
1500, 2000, 3000, 5000, 7500, 10000).

`GET /v1/apps/:id/canary` says how far it is; `POST` with
`{"decision": "promote"}` gives it all the traffic at once, `"back"` sends it
back, as a rollback does meanwhile. The next deployments of the application wait
for the end; those of the others do not. Without a domain, or with nothing
running before, there is no traffic to share: the release takes it all.

## A change of the proxy, checked first

Each change of the routes (a deployment, a rollback, a domain added) is checked
whole before anything moves: the domains and addresses, a certificate for each
domain that forces HTTPS, and at least one instance that accepts a connection for
each domain. One mistake and nothing changes: the routes of before serve on, and
the deployment says why. Then all of it applies at once, and if the release cannot
be recorded right after, the routes of before come back while its instances still
run.

A domain whose certificate is not on the server (just restored from a backup) is
served over HTTP until it is issued again, rather than sending visitors to a page
that cannot open.

The configuration is read again on `SIGHUP`
(`systemctl kill --signal=HUP hostrixd`): the settings and every certificate are
checked first, and one that is wrong leaves everything as it was, with the reason
in the journal.

## Database migrations and going back

HOSTRIX runs the migrations of an application only when told how (`[deploy]
command`, or `release` in a `Procfile`), and always reads them: at each deployment, those that are new since the release running. One that drops or
renames a table or a column, changes the type of a column, or deletes rows is
**destructive**: the release before could not live with it. The release that
makes it is marked `"reversible": false`, an alert says so, and:

- a rollback over it is refused (409) with the names of the migrations;
  `{"force": true}` goes back all the same, for a person who knows the earlier
  release still works;
- the automatic rollback of a release that crashes in a loop does not go over it:
  it alerts instead;
- `GET /v1/apps/:id/releases` says for each release why it can no longer be gone
  back to (`blocked`).

They are found in the folders `migrations`, `migration`, `migrate` and
`alembic/versions`, in SQL (Prisma, sqlx, Diesel, goose, dbmate, Flyway…) or in
the code of Rails, Django, Alembic, Laravel, Knex, Sequelize, TypeORM, Entity
Framework and Ecto; what undoes them (`down`) does not count.

```toml
[migrations]
paths = ["sql/changes"]   # other folders to read
destructive = true        # this one is, though its files do not show it
```

It is a reading, not a proof: a migration the application makes in its own code
is not seen (say it with `destructive`), and one that is judged wrongly is
excused by the comment `hostrix: reversible` in its file. The first deployment
after this version of HOSTRIX is installed only takes note of the migrations
already there. With `zero_downtime`, `blue_green` and `canary`, the old release
also serves for a while after the migration: drop a column only once no release
running reads it.

## How the proxy spreads the requests

`[routing] balance`: `round_robin` (the default, each instance in turn) or
`least_connections` (the one with the fewest requests under way, its body
included), or `latency` (the one that answered fastest lately, for instances in
several regions; the others are still asked now and then, to know). `[routing] sticky = true` keeps each client on its instance: a
`hostrix_affinity` cookie (HttpOnly, SameSite=Lax, Secure over HTTPS) names it
by a hash, never its address; when that instance is gone, the client moves and
gets a new cookie. The proxy also takes weights per instance (an instance at 0
gets nothing) and paths sent elsewhere (the longest prefix wins, `/api` covers
`/api/…` but not `/apis`); the canary deployments use the weights.

## Before the application

`[edge]` in `hostrix.toml` says what the proxy does before it asks an instance.
Without it, nothing is kept, slowed down or refused.

**The cache** (`cache = true`) gives again the answers that may be shared, as
their headers say (`Cache-Control`, `Expires`, `Vary`, `ETag`: RFC 9111). What is
`private` or `no-store`, what sets a cookie and what is asked with
`Authorization` is never kept. For an application that says nothing,
`[[edge.rules]]` says how long: `/logo.svg`, or `/assets/*` for all that starts
so. Under a rule, cookies are neither sent to the application nor given back:
give one to public files only. Ten visitors asking for the same thing at once
make one request. During `stale_seconds`, what is past its time is still given
while it is asked again, or when the application does not answer. The header
`Cache-Status` says what was done with each request; `[proxy] cache_mib` is the
memory for all the applications.

**Emptying it.** Each deployment and each step back does it. In between:

```sh
hostrix purge shop                      # all of it
hostrix purge shop --path '/news?page=2'
hostrix purge shop --prefix /news/
hostrix purge shop --tag product-42     # answered with Cache-Tag: product-42
hostrix edge shop                       # what is asked for, and what it does
```

The button **Empty the cache** is on the Monitoring tab.

**The limits.** `[edge.limit]` gives each address so many requests a second, and
`burst` at once; past it, 429 with `Retry-After`. An IPv6 visitor counts by
their /64. `block` refuses addresses and networks (403). Whatever the
application asks for, an address opens at most `[proxy]
connections_per_address` connections. This stops one insistent visitor, not a
flood that fills the link of the server: that is stopped by its provider.

**Near the visitors.** With `nodes = true`, the [edges](servers.md#edges) of the
cluster answer for it too.

## Reserved to its people

An internal tool, a preview, an administration: `[access]` in `hostrix.toml`
reserves the application to those signed in to HOSTRIX. The proxy asks who comes
at each request, from whatever network; the application has nothing to write.

```toml
[access]
people = "members"        # who sees the application in HOSTRIX
public = ["/health", "/hooks/*"]
```

- `members`: those whose role lets them see the application, given on the whole
  server, its organization, its project or itself. `signed-in`: whoever has an
  account.
- **A person** is sent to the dashboard to sign in (password, second factor,
  passkey or your identity provider), then back to the page they asked for. The
  link back is good for a minute, for their browser only.
- **A program** shows an API token, or the key of a
  [service account](operations.md#programs-limited-tokens-rules-of-access), in the header
  `X-Hostrix-Token`. `Authorization` stays that of the application.
- A session closed, a token revoked, a role taken away or a rule of access: the
  application is closed to them within seconds. A WebSocket already open stays
  open until it ends.

The application receives who came in, and nothing they could come back with:

| Header | What it says |
|---|---|
| `X-Hostrix-User` | Their identifier |
| `X-Hostrix-Email` | Their address |
| `X-Hostrix-Identity` | The same, signed (a JWT of five minutes, Ed25519): its `aud` is the address of the application, its keys are at `/.well-known/jwks.json` of HOSTRIX |

What a visitor writes in these headers is taken away first. An instance listens
on an address other programs of the server may reach: one that must be sure of
who comes checks the signature.

What to know:

- HOSTRIX needs its own address, in HTTPS (`[api] public_url`). Without it, the
  application is closed to everybody but on its public paths.
- What one person receives is never kept in the cache for another, and the
  [edges](servers.md#edges) ask the server at each request.
- `[access]` goes with each release: going back to one that had none opens the
  application again.
- The calls between applications by the internal network do not pass by the
  proxy: `[network] between_apps` decides for them.

### A password for its visitors

To show a site to a customer before it is ready, without an account for them: *A password for its
visitors*, in the “Settings” tab of the application, `hostrix lock shop`, or
`PUT /v1/apps/:id/environments/:env/password`. Everybody else reads a page that asks for it, in
their language; whoever types it comes in for thirty days (`access.session_hours`, when the
project says it). `hostrix unlock shop` opens the site again.

- It is for one environment: production before its opening, a trial. The previews of its pull
  requests ask for that of production, unless they are given their own.
- Its people still come in as themselves, by the link under the page, and programs with a key.
- Another password: everybody is asked again, within seconds. It is kept hashed: nobody reads it
  again, not even you. Ten wrong ones from an address, and it waits.
- With `[access]` too, whoever has the password comes in **besides** the people it names, and the
  application is told of nobody (no `X-Hostrix-User`).

## Closed for works

*Close the site*, in the “Settings” tab of the application, `hostrix close shop --message "Back at
noon."` or `PUT /v1/apps/:id/environments/:env/closed`: every address of the environment answers
503 at once, with a page that says your message, or one that HOSTRIX writes in the language of the
visitor. The instances go on running, a deployment changes nothing to it, and the search engines
know that it is for a while. Its people still come in, by the link under the message (it needs the
[public address of HOSTRIX](#reserved-to-its-people)), and programs with a key in
`x-hostrix-token`. *Open it again*, or `hostrix open shop`, when the works are over.

When HOSTRIX answers in the place of an application (nobody there, too slow, stopped, too many
requests), a browser gets such a page too, in English, French or Spanish; a program gets a line of
text, as before.

## What an instance receives

- `PORT`: the port to listen on (on `127.0.0.1`); the proxy brings the traffic.
  In a container, it is the one its Dockerfile says (`EXPOSE`), or `run.port`:
  an image that listens on its own port alone (nginx on 80) is reached there. It
  must listen on `0.0.0.0`.
- In a container, a user that is not root: that of its image (`USER`), or
  `10001`, to whom HOSTRIX gives the folder of the application. What it writes
  outside a [volume](#volumes) goes with the container.
- The variables of `[env]`, then the secrets of the application given to its
  instances (see [Secrets](#secrets)).
- `HOSTRIX_SERVICE_<NAME>`: where each other application is
  (`127.0.0.1:<port>`, stable across releases), to call it without the proxy.
  Where applications are kept apart (`[network] between_apps = "restricted"`),
  only the applications it was given to reach
  (`PUT /v1/apps/:id/network/reaches/:other`), and itself.

- With each request, from the proxy: `X-Forwarded-For`, `X-Forwarded-Proto`,
  `X-Forwarded-Host`, `X-Request-Id`, and `traceparent`, the place of the
  request in its trace (see [Following a request](#following-a-request-traces)).

## Environments

Each application has `production`, and as many other environments as wanted
(`development`, `staging`, `preview-42`…): `POST /v1/apps/:id/environments`
with `{"name": "staging", "branch": "develop", "auto_deploy": true}`; with
`"from": "production"`, it has its variables and its size where you say nothing. Each has
its own releases and instances (deploying one never stops another), its
domains (`"environment": "staging"` when adding one), its secrets
(`API_KEY@staging` replaces `API_KEY` there), its volumes (outside production,
`staging_data` for `data`) and its settings: `instances`, `memory_mib`,
`cpu_millis` and `env`, over those of `hostrix.toml`. A push to its branch
deploys it when `auto_deploy` says so; `POST
/v1/apps/:id/environments/:env/deploy` deploys a commit, or the tip of its
branch. `DELETE` removes one but production: its instances stop, its domains
and settings go. With a base domain, it answers at
`<environment>-<application>.<base>` without adding anything. All of this is
done from the dashboard too: the “Settings” tab of the application. Every environment but
`production` answers `X-Robots-Tag: noindex`, unless the application sends its own: the search
engines do not show it.

`POST /v1/apps/:id/environments/:env/scale` scales an environment by hand:
`instances` (horizontal), `memory_mib` and `cpu_millis` each (vertical); what
is not said stays. The release running is made again with these, a new version
of the same build: nothing is rebuilt, the one before runs until the new one is
healthy, and it can be rolled back. The next deployments keep the scale. `PUT
/v1/apps/:id/environments/:env/bounds` sets the fewest and the most instances
(`min_instances`, `max_instances`, from 1 to 64): a scale outside is refused,
and a deployment asking for more or fewer runs within.

`PUT /v1/apps/:id/autoscaling` lets production scale by itself, within its
bounds: one instance more once each stays above `cpu_high_percent` (default
70) of the CPU it may use for `out_after_secs` (120), one less once below
`cpu_low_percent` (20) for `in_after_secs` (600), nothing for `cooldown_secs`
(300) after a change, and never past the `[autoscaling]` limits of the server
(instances together, free memory kept). Each change is a scale as above, and an
alert says it. On one server, more instances share its CPU and memory: they
help an application that cannot use several cores by itself, they never make it
highly available.

With `[deployments] previews`, each pull request gets its environment
`preview-<number>`, deployed at each push to it, at
`preview-<number>-<app>.<domains.base>`; `GET /v1/apps/:id/previews` shows
its address and health. It goes when the pull request is closed, or
`preview_ttl_hours` after its last push. The code of a fork is never deployed.
With the GitHub App, its address is said in the pull request, in one comment
kept up to date.

### An address that deploys it

A site whose texts are written elsewhere (Contentful, Strapi, Sanity, WordPress…) reads them when
it is built: nothing in its repository says that they changed. Give it an address that deploys it,
in the “Settings” tab of the application or with `hostrix hook shop`, and paste it where the other
service has its *webhooks*: at each `POST`, the site is built again from the tip of its branch and
put online.

The address is shown once: another one replaces it, `hostrix hook shop --remove` takes it back.
Whoever has it can only have this environment built again; what is sent with the call is not read.
Called ten times while a deployment runs, one follows it.

Such a build starts over: neither the artifact of the same files, nor what the compiler or the
bundler kept, nor the layers of the image are used again. “Build everything again”, next to
*Deploy*, or `hostrix deploy shop --rebuild`, does the same by hand.

## What the project needs

At each deployment, HOSTRIX reads what the project seems to need and proposes
it, with why: the variables it expects (from `.env.example` and the code:
`process.env.X`, `os.getenv("X")`, `env::var("X")`…; required when read
without a fallback, a secret when the name says so), the data it keeps
(SQLite, uploads, the `VOLUME`s of a Dockerfile), the services it talks to
(PostgreSQL, MySQL, Redis, MongoDB, RabbitMQ, SMTP) and the memory and CPU an
instance usually takes. What `hostrix.toml` already says is not proposed.

It also proposes what nothing starts yet: the command of the migrations found in the project
(Django, Rails, Laravel, Doctrine, Prisma, Alembic, Flask-Migrate, Drizzle, Knex, Sequelize), as
`deploy.command`, and the background process of its libraries (Sidekiq, GoodJob, Solid Queue,
Delayed Job, Resque, Celery, the queues of Laravel, Horizon), as `workers.jobs`. A migration that
a script of the start or of the build runs already is not proposed; `[deploy] command = ""` and
`instances = 0` say no in the repository.

A `compose.yaml` (or `docker-compose.yml`) is read for this: the variables, the
named volumes and the port of the service that is built from the project, and
the databases beside it. It is not run: the application goes as any other, and
its database is one HOSTRIX keeps and backs up ([databases](storage.md#databases)). What
points to another service of the file (`postgres://…@db/…`) is asked again,
without that value; a folder of the machine (`./src:/app`) is left out. Of
several services that are built, each is an application, with its folder in
`app.root`; but those of the same folder that open no port and have their `command` are proposed
as background processes (`workers.NAME`), and the one that runs the migrations as
`deploy.command`.

A project that comes from another host has told it most of this: `render.yaml`, `railway.toml` (or
`.json`), `fly.toml`, and the `app.json` of Heroku and of Dokku are read. The command that starts
it (Node.js, Python and Ruby, when the `Procfile` says nothing) and the health path are followed;
the command before each release, the background processes, the tasks at an hour (`hours.NAME`, a
line of `cron` in UTC), the variables, the disks and the databases are proposed. What only stands
in the image of that host (`/app/bin/…`) is left out. The scheduler of Laravel is proposed too,
every minute, when the project gives it tasks.

Nothing applies before a decision: `GET /v1/apps/:id/needs` shows the
proposal; `PUT /v1/apps/:id/needs/:key` with `{"choice": "accepted"}`,
`{"choice": "modified", "value": "…"}` or `{"choice": "refused"}` decides,
from the next deployment (`DELETE` forgets the decision). A variable accepted
with a value is set; a required one, or a secret, accepted is checked: the
deployment stops before building, naming what is missing, until it is in the
secrets or in `[env]`. A secret is never given a value here.

The keys that only the application uses (`APP_KEYS`, `JWT_SECRET`, `SECRET_KEY_BASE`…, that
sign its sessions or encrypt its data) come from nobody: *Make its keys*, in its settings, or
`POST /v1/apps/:id/needs/keys`, draws them at random, keeps them in the secrets and accepts
them. An example value that only holds the place (`tobemodified`, `changeme`) is asked for. An
application that stops at its start says, in the error of the deployment, what it still
expects. **Strapi** keeps its files in `public/uploads` and its SQLite database in `.tmp`: both
volumes are proposed.

The dashboard shows all this in the settings of the application: accept, change, refuse or decide
again, then deploy.

## Domains and certificates

- With `domains.base = "apps.example.com"`, each application is at
  `<name>.apps.example.com` (the wildcard `*.apps.example.com` pointing to the
  server).
- A custom domain: add it (`POST /v1/apps/:id/domains`, `{"hostname":
  "shop.example.com"}`), point it to the server, then verify it
  (`POST /v1/apps/:id/domains/:hostname/verify`): it must resolve only to the
  addresses of the server (found by itself, or `domains.server_addresses`). For an application of an
  organisation, it is also proved to be the organisation's, once: a record
  `TXT _hostrix.shop.example.com` (or of a domain above, `_hostrix.example.com`)
  with the value that the answer gives. Until then it is not served; once it
  is, it stays so, even when its visitors come through a network in front of
  the server. A domain nobody proved keeps out nobody: who proves it takes it.
- With `proxy.acme_email`, each domain gets a Let's Encrypt certificate (HTTP-01)
  once verified, renewed by itself; HTTP redirects to HTTPS.
- `www.shop.com` leads to `shop.com`, or the other way round: one touch adds it on the *Domains &
  SSL* tab, `hostrix domains shop add www.shop.com --forward-to shop.com`, or `PUT
  /v1/apps/:id/domains/:hostname/forward` for a domain that is there. Its visitors go to the same
  page (308), and the search engines keep one address.

## Functions

A function is an application whose program is a WebAssembly component
(`wasi:http/proxy`): HOSTRIX hosts it, so it needs no server of its own and no
container. `hostrixd --template rust-function ./hello` writes one in Rust. It
is deployed, released, watched and rolled back as any other. An instance
compiles it when it starts: a third of a second for a small one, more for a
large one.

Each request has an instance of its own: nothing remains of the one before,
and one that fails or loops harms no other. A function sees its variables and
its secrets; it has no file, no process and no network but the hosts written
in `outbound`, over HTTP.

```toml
[function]
memory_mib = 64            # of a request, 128 by default, 4096 at most
timeout_secs = 10          # for a request, 30 by default, 3600 at most
concurrency = 64           # requests at once in an instance; the others wait
outbound = ["api.example.com"]  # nothing by default; `*` for anything
```

## Calls without a visitor

An application, a function or not, can be called by HOSTRIX itself: a message
of a queue, an event, an hour, a workflow, or a call one does not wait for.
The release in production says which:

```toml
[queues.emails]            # messages given one by one, or a few at a time
path = "/emails"
concurrency = 2            # at once, 1 to 10
attempts = 5
timeout_secs = 60
backoff_secs = 10          # before the second attempt, then doubled, up to an hour

[[triggers]]
event = "order.paid"       # of the applications of the project, or of HOSTRIX
path = "/stock"

[[triggers]]
schedule = "0 3 * * *"     # in UTC
path = "/clean"

[[triggers]]
schedule = "* * * * *"
command = "php artisan schedule:run"   # a command, in place of a path

[[workflows.order.steps]]
name = "pay"
path = "/pay"

[[workflows.order.steps]]
name = "ship"
path = "/ship"
after = ["pay"]            # the steps before it; those that wait for nothing go together

[run]
sleep_after_secs = 600     # asleep after 10 minutes without a request
```

Each call is a `POST` on the service port of the application, never from
outside, with:

- `X-Hostrix-Token`: the value of the variable `HOSTRIX_CALL_TOKEN` that each
  instance receives. Compare them: the path is on the site too, and only this
  says that HOSTRIX calls;
- `X-Hostrix-Execution`, the id, the same at each attempt;
  `X-Hostrix-Attempt`, `X-Hostrix-Source` and `X-Hostrix-Name`.

An answer in 2xx ends it. No answer, 408, 425, 429 or 5xx: it is tried again,
later and later, as many times as `attempts` says; another answer is a failure
at once. **A call is made at least once**: when a server stops in the middle,
it is made again, so keep the id of what is done. The body goes up to 256 KiB.

- **Commands**: in place of `path`, `command` runs at an hour or at an event in an instance of
  its own, with the release, the variables and the volumes of production, and
  `HOSTRIX_PROCESS=task`. It has 15 minutes (`timeout_secs`, one hour at most) and is tried once,
  unless `attempts` says more; an error raises an alert. It is not started while the one before
  still runs, and a deployment lets it end. Its log is in that of the application, and its
  executions are with the others, each with the last lines it wrote.
- **A command by hand**, once (make an administrator, fill the database): *Run a command once*, on
  the *Executions* tab, or `hostrix run`, that waits for its end and says what it wrote. It runs as
  the others do. It needs the right to deploy and the one over the secrets, that a command can
  read. What is typed is kept in the audit log: give a password by a [secret](#secrets), not in
  the command.
- **Events**: a name with a dot (`order.paid`) belongs to the applications of
  the project, and is given to all those that ask for it. Those of HOSTRIX:
  `deployment_succeeded`, `deployment_failed`, `release_published`,
  `git_pushed`, `backup_completed`, `incident_changed` and `alert`.
- **Hours**: one missed while the server was off is made up once, when it is
  less than an hour late.
- **Workflows**: a step receives `workflow`, `run`, `step`, `input` and the
  `results` of the steps before. A step that fails for good stops the
  workflow; `retry` goes on from that step. A run keeps the steps it began
  with, whatever is deployed meanwhile.

```sh
hostrix call shop --queue emails --data '{"to":7}'
hostrix call shop --workflow order --data '{"order":7}' --key order-7
hostrix call shop --event order.paid --data '{"order":7}'
hostrix call shop /report --delay 3600
hostrix triggers shop
hostrix executions shop --state failed
hostrix executions shop retry exe_…
```

The same is on the *Executions* tab of the dashboard and in the
[API](api.md): what was sent, what was answered, each attempt that failed. An
execution that is over is kept 14 days. From an application, call the API with
a token.

### Asleep when nobody uses it

With `[run] sleep_after_secs` (60 to 86400), the instances in production stop
after that long without a request, and use no memory. The next request, by a
domain or by the service port, starts them and waits for them; so does an
execution. A sleeping application is not a fault: it is not repaired, nor
alerted on. What does its work without being asked does not suit it.

## Variables

The variables of an application are written in HOSTRIX itself, with no file to
commit: in the dashboard (the **Variables** tab of the application, one by one
or a whole `.env` pasted), in a terminal or by the API.

```sh
hostrix env shop                              # those of production; --env staging for others
hostrix env shop set LOG_LEVEL=info REGION=eu
hostrix env shop set API_TOKEN                # asked, never on the command line
hostrix env shop import .env --apply          # a whole file, then deployed again with it
hostrix env shop unset REGION
curl -X PATCH …/v1/apps/shop/environments/production/variables -d '{"set": {"LOG_LEVEL": "info"}, "apply": true}'
```

- **A secret is recognised** by its name (`API_TOKEN`, `DATABASE_PASSWORD`) or
  its value (a private key, a URL with a password) and goes to the
  [secrets](#secrets), encrypted, never shown again; `secret` and `plain` decide
  otherwise. It takes the permission to manage secrets, the others that to
  manage the application.
- **Who wins**: `[env]` of `hostrix.toml`, then the variables written here, then
  the secrets.
- **Each environment has its own** plain variables; a secret set in production is
  given to the others too, unless they have one of the same name.
- **Shared by a project**: what several applications need (the address of an API,
  the key of a mail service) is written once for the project, and given to all of
  its applications, those to come too: *the whole project* in the same tab,
  `hostrix env shop --project set API_URL=https://api.shop.com` or
  `PATCH /v1/organizations/:org/projects/:project/variables`. What an application
  has of its own, in `hostrix.toml` or here, is given in its place. With `--apply`,
  all those that run are deployed again. An application that leaves the project
  keeps those it runs with.
- **When**: at the next deployment, or at once with `--apply` ("Save and
  apply"): the commit that runs is deployed again.
- `PORT`, `HOST` and `HOSTRIX_*` are set by HOSTRIX: refused, or left aside in a
  file.

## Secrets

`PUT /v1/apps/:id/secrets/:name` with `{"value": "…"}`, or the dashboard. They
are encrypted (XChaCha20-Poly1305, each value under its own key, under a master
key of the server) and never shown again: the list gives their names only. A
change applies at the next deployment.

```sh
curl -X PUT …/v1/apps/shop/secrets/API_TOKEN -d '{"value": "…"}'
curl -X PUT …/v1/apps/shop/secrets/NPM_TOKEN -d '{"value": "…", "at": ["build"]}'
curl …/v1/apps/shop/secrets/API_TOKEN
curl -X POST …/v1/apps/shop/secrets/API_TOKEN/revoke -d '{"older": true}'
curl -X POST …/v1/apps/shop/secrets/API_TOKEN/restore -d '{"version": 2}'
```

- **Given only where needed.** A secret goes to the instances, and is decrypted
  when they start, not before. The commands of a build get none unless you say
  so, by ticking *the builds* or with `"at": ["build"]` (the token of a private registry), or
  `["build", "run"]` for both. A secret of the instances alone changes nothing
  to what is built: the artifact is reused. `NAME@staging` replaces `NAME` in
  that environment.
- **Shared by a project** (written in *Variables*, *the whole project*): the
  same, in *Secrets*, *the whole project*, or at
  `/v1/organizations/:org/projects/:project/secrets`. The environments that hold
  one are those of all its applications (`shop/production`).
- **Never in what is built.** An artifact
  that holds the value of a secret its build was given is refused, naming the
  secret and the file. So is an image whose Dockerfile HOSTRIX writes: the
  secrets are files that exist while its commands run, in no layer. Your own
  Dockerfile asks for one where it needs it, and nowhere else:
  `RUN --mount=type=secret,id=NPM_TOKEN NPM_TOKEN=$(cat /run/secrets/NPM_TOKEN) npm ci`
  (what this command writes stays in the image; an `ARG` would too, and is
  given nothing). This takes the `buildx` plugin of Docker. A release records the names of its secrets, never their
  values.
- **Never in the logs.** The build log replaces the values by `***`; so do the
  logs of the application, for what its instances were given (values of 4
  characters or more).
- **Never in `hostrix.toml`.** A value of `[env]` that is plainly a credential
  (a private key, an address with its password, a token of GitHub, GitLab,
  Slack, Stripe, npm, AWS, a JWT) is refused: set it as a secret.
- **Never in a dump.** The database holds ciphertexts; the master key is in a
  file of its own, outside the database (a backup carries it only sealed under
  the passphrase of the backups, when there is one); hostrixd and the
  instances write no core dump; what HOSTRIX prints of an instance names its
  secrets without their values.
- **History.** `GET /v1/apps/:id/secrets/:name` gives its versions (the last 5
  are kept), the environments whose instances hold it, and what happened to it
  (set, restored, revoked, deleted, by whom): it stays when the versions are
  gone. `POST …/restore` `{"version": 2}` sets an earlier value again, as a new
  version, without it leaving the server; `{}`, or **Back to its value before** in the tab
  *Secrets*, the one before.
- **Revocation.** In the tab *Secrets*, or `POST …/revoke`. It erases versions for good: `{"version": 2}`,
  `{"older": true}` (all that was replaced), or `{"all": true}` (the current
  one too). A revoked value is given to nothing and cannot be restored; a
  secret whose current version is revoked is given to nothing until it is set
  again, and a deployment or a restart that needs it fails saying so. The
  instances that run keep what they were given: the answer names the
  environments to start again (`held_by`). After a leak: set the new value,
  revoke the older ones, deploy or restart, and revoke the credential where it
  was issued.

A container gets them as variables and as files too, `/run/secrets/NAME`
(read-only, out of any image, deleted with the container). A container
built by HOSTRIX also takes the updates of its base images at each build
(pulled again); its `HEALTHCHECK`, if any, makes an instance unhealthy; the
images no release keeps (beyond the last of each environment) and those
without a tag are removed after each deployment.

## Logs and metrics

- `GET /v1/apps/:id/logs` with `q` (search), `instance`, `since`, `until`,
  `after`, `limit`; `GET /v1/apps/:id/logs/follow` follows them live.
- `GET /v1/apps/:id/metrics`: processor and memory, by instance.
- `GET /v1/apps/:id/traffic`: the requests for the application, as the proxy
  counted them (see below).
- `GET /v1/apps/:id/usage`: what the application used over the last days
  (see below).
- In the dashboard, the same, on a phone too.

### Logs sent elsewhere

The journals of the server are rotated, and go with it. To keep them longer, or search them
with the rest, HOSTRIX sends each line as it is written to a service of logs that takes
OpenTelemetry over HTTP: Grafana, Datadog, a collector of your own…

- Those of an application: *Logs → Send them elsewhere*, `hostrix logs-to ADDRESS --app APP
  --header NAME=VALUE`, or `PUT /v1/apps/:id/logs/destination` with
  `{"address": "https://…", "headers": {"authorization": "…"}}`. Its address is on the Internet, in `https://`.
- Those of all the applications: the page *The server*, `hostrix logs-to ADDRESS`, or `PUT
  /v1/server/logs`; this one may be on the network of the server. A line goes to both.
- The service gives the address (`/v1/logs` is added when it is missing) and the header that opens
  it (`authorization`, `dd-api-key` for Datadog…). A test line is sent first: nothing is kept if it is refused.
- Each line comes with the name of the application (`service.name`), its instance
  (`service.instance.id`) and its time. The secrets are hidden in it as they are here.
- A service that no longer answers is asked again, at most every five minutes: what it misses waits
  in the journals, as long as they are kept, and goes in order. The page says since when nothing goes, and why.
- The headers are never shown again; they are kept in `secrets/log-places.json`, for `hostrixd`
  alone, and go in the sealed backups.

### Requests, as the proxy sees them

The proxy counts every request it is the application's to answer: those of
its domains, and of the paths routed to it. Nothing is added to the
application. Every 15 seconds HOSTRIX keeps what was counted, for a day;
`GET /v1/apps/:id/traffic?window=1h` (`15m` to `24h`) answers the last sample
(`latest`), the whole window as one (`window`) and the window in at most 120
points (`points`). Each says:

| Field | What it says |
| --- | --- |
| `requests`, `requests_per_sec` | The requests answered or failed, and per second |
| `by_class` | Those answered 1xx, 2xx, 3xx, 4xx, 5xx |
| `errors`, `error_percent` | Those that failed on the side of the application: answered 5xx, or not answered |
| `unanswered` | Among them, those no instance answered: none running (503), none reached (502), none in time (504) |
| `availability_percent` | The share of requests that did not fail; empty without requests, nothing says then whether the application was there |
| `p50_ms`, `p95_ms`, `p99_ms` | Half, 95 % and 99 % of the requests had the headers of their answer within this time |
| `under_way` | The requests asked whose answer is not yet sent whole |
| `upgraded` | The upgraded connections (WebSockets) open |

The times are counted in steps (5, 10, 25, 50, 100, 200, 300, 500, 750 ms, 1,
1.5, 2, 3, 5, 7.5, 10 s): a percentile is the upper bound of its step, and
`10001` means over 10 seconds. A 4xx is the client's mistake, not counted
against the availability. What is counted is what the proxy of this server
saw since it started: a restart of HOSTRIX starts the history again, and the
requests that reach an application without going through the proxy (the
internal network between applications) are not counted.

### What an application used over the days

The measures above live a day, in memory. HOSTRIX also adds them up hour by
hour and writes them in its database, kept `[metrics] keep_days` (90 by
default): they survive a restart, are saved with the backups, and go with the
application when it is deleted. `GET /v1/apps/:id/usage?days=7` answers the
last days (`days`, 1 to 730), a point by `hour` (the default up to two days)
or by `day` (`by=day`, days in UTC), and `total` for everything as one:

| Field | What it says |
| --- | --- |
| `samples`, `hours` | How many times its instances were measured (every 15 seconds while some run), over how many hours |
| `cpu_percent_avg`, `cpu_percent_max` | Its processor, in percent of one CPU: on average over the measures, and the highest |
| `memory_bytes_avg`, `memory_bytes_max` | Its memory, the same way |
| `instances_avg`, `instances_max` | Its live instances |
| `disk_bytes` | Its volumes, at the last measure |
| `net_rx_bytes`, `net_tx_bytes` | The bytes its containers received and sent (not known for processes) |
| `requests`, `errors`, `unanswered`, `availability_percent`, `p50_ms`, `p95_ms`, `p99_ms` | Its requests, as above |

Only the hours and the days something was kept of have a point: an
application that was stopped, with no request, leaves a gap. The averages are
over the measures taken, that is, while instances ran. Up to five minutes of
measures are in memory before they are written; they are written when
HOSTRIX stops, and lost only if it is killed.

### What an environment is given, against what it takes

An instance is given so much memory and CPU, and an environment so many
instances. HOSTRIX also keeps, hour by hour, what **each instance took by
itself** in every environment (the highest of one, and the average), for as
long as the usage above. From it,
`GET /v1/apps/:id/environments/:env/advice?days=7` says where the environment
is given more than it needs, what to give it instead, and what that frees on
the server:

```json
{
  "id": "3x1024m/1000c>3x192m/350c",
  "enough": true,
  "over_allocated": true,
  "observed": { "hours": 168, "memory_peak_mib": 141, "memory_avg_mib": 80, "cpu_peak_millis": 260, "cpu_avg_millis": 40, "instances_max": 3 },
  "current": { "instances": 3, "memory_mib": 1024, "cpu_millis": 1000 },
  "proposed": { "instances": 3, "memory_mib": 192, "cpu_millis": 350 },
  "changes": [
    { "setting": "memory_mib", "finding": "over_allocated", "current": 1024, "proposed": 192,
      "why": "no instance took more than 141 MiB of the 1024 it may take: 192 keeps a margin of 30 %" }
  ],
  "saving": { "memory_mib": 2496, "cpu_millis": 1950 }
}
```

The rules are simple, and the same for everyone:

- nothing is advised before **24 hours** were measured over the period
  (`enough`); `note` says why when nothing is advised;
- a limit is sized on the **highest** one instance took, plus 30 %, rounded
  up (to 16 MiB, to 50 thousandths of a CPU), never under 32 MiB or 50
  thousandths;
- lowering is advised only when it frees a fifth of the limit or more
  (`over_allocated`); raising, once the highest reached nine tenths of it
  (`tight`: the saving is then negative);
- one instance fewer is advised only when several run, each uses less than
  a tenth of its CPU on average and less than four tenths at its highest,
  never under the bounds of the environment, never together with a change of
  its CPU, and never when it scales by itself (`autoscaled`);
- what has no limit is left without one.

`saving` counts every instance: it is what the server gets back for other
applications, in MiB and thousandths of a CPU. HOSTRIX puts no price on it:
what a MiB costs depends on your server.

**Nothing is applied by itself.** To apply an advice, send back the one you
read: `POST /v1/apps/:id/environments/:env/advice/apply` with
`{"advice": "<its id>"}` (who may deploy the environment). HOSTRIX works the
advice out again; if it is no longer the one named (the environment was
scaled since, or took more), it answers 409 and changes nothing: read it
again. Otherwise it is applied as a [scale by hand](#environments): a new
version of the same build, the one before running until the new one is
healthy, and an entry in the audit log with the changes and what they free.
`GET /v1/advice` lists every environment you may see where something is
advised, with what lowering frees together.

The measures say what an instance took while it was measured (every 15
seconds): a peak shorter than that can be missed, and a period without its
busiest day says nothing of that day. Look over a period that holds one
(`days`, up to 90) before lowering.

### Following a request: traces

Every request the proxy forwards is in a **trace**, as the
[W3C Trace Context](https://www.w3.org/TR/trace-context/) says it: one
identifier for everything the request causes, through every service it
crosses.

- A request that comes with a `traceparent` header stays in its trace; one
  that comes without starts a trace here.
- The application receives `traceparent: 00-<trace id>-<span id>-<flags>`,
  where the span is the proxy's. A tracing library (OpenTelemetry and the
  others) reads it by itself: what the application calls in turn is in the
  same trace. `tracestate` is passed on as it came.
- The answer says its trace in `traceresponse`, next to `X-Request-Id`: the
  two things to give when asking "what happened to my request?".

What the proxy did of each request recorded is a **span**: method, host,
path (without what follows `?`), status, time until the answer started, the
instance that answered. The newest are kept in memory (`[tracing] keep`,
10000 by default, for the whole server); the tab *Requests* of the application shows them, the
failed and the slow ones apart, each with what the application wrote about it:

- `GET /v1/apps/:id/traces` answers the newest of an application, the newest
  first; `?failed=true` only those answered 5xx or not answered,
  `?min_ms=500` the slow ones, `?path=/cart` those of a path;
- `GET /v1/apps/:id/traces/<trace id>` answers one trace: its requests to
  the application, and **the lines of its logs that name it**.

A line of the logs is found when it holds the trace id (the second field of
`traceparent`) or the `X-Request-Id` of the request: HOSTRIX does not guess
which line belongs to which request, the application says it by writing one
of the two. Most logging libraries do it once a tracing library is set up;
by hand, it is one field to add to each line.

**To an OpenTelemetry collector.** With `[tracing] otlp_endpoint`
(`http://127.0.0.1:4318`), the spans are also sent, every few seconds, in the
OpenTelemetry protocol (OTLP over HTTP, in JSON, to `/v1/traces`), as server
spans of the service `hostrix-proxy` with the usual HTTP attributes and
`hostrix.app`. Point the tracing library of the application at the same
collector, and each trace shows the proxy and the application together. A
collector that does not answer loses nothing at first: the spans wait in
memory, and those that leave it before the collector is back are counted and
said in the journal.

What to know: `[tracing] sample_percent` is the share of the traces started
here that are recorded (100 by default); a request that comes with a trace
says itself whether it is recorded, so on a server whose visitors should not
decide, set `continue_incoming = false`. The spans in memory do not survive a
restart; the time of a span stops when the answer starts, not when its body
is sent; requests between applications over the internal network do not go
through the proxy and have no span of it. The collector is reached without
credentials: run one next to HOSTRIX and let it forward.

## Volumes

What an application in a container declares in `[run] volumes` is kept across its releases, in
`data_dir`, within `storage.volume_quota_mib`. `GET /v1/apps/:id/volumes` lists
them; `DELETE /v1/apps/:id/volumes/:name` removes one (and what it holds), and
is kept to the roles allowed to delete applications.

All that one holds leaves with you in one file: **Download**, beside it in the settings of the
application, from a phone too, or `hostrix volumes shop take data`. It is an archive (`.tar.gz`)
made as you take it: the application goes on, and what it writes meanwhile is there or not (stop
it first for a file that has to be of one moment, such as SQLite). The address of the file works
for an hour: whoever has it reads everything.

Deleting an application removes its built versions and its images. Its volumes are set
aside for `storage.keep_deleted_days` (30 days), then deleted: a deletion one regrets loses
nothing. Create the application again, then touch *Take them back* in its settings, or choose
who gets them on the page *Backups* of the dashboard (`GET /v1/volumes/deleted`,
`POST /v1/volumes/deleted/:id/give`). What the application had under the same names is set
aside in turn. `DELETE /v1/volumes/deleted/:id` deletes them at once. On a [node](servers.md),
the volumes stay in its data, to be deleted by hand.

A container with a volume runs as the user the volume is of, not root: that of
hostrixd, which can then measure it, back it up and remove it. An image that
needs a user of its own to exist cannot keep data here.

A native application has no volume. What it writes in its own folder (a cache, a log)
stays when it starts again, and goes with the next deployment: keep what matters in a
database, or run the application in a container. With `native_isolation = "systemd"`, that
folder is read-only.

## HOSTRIX's own site

HOSTRIX hosts its own site: the `hostrix.toml` at the root of its repository
points at `site/` (Rythme served by Facile). On a server, create the
application from `maxlestage/HOSTRIX`, branch `master`, and give it its domain:

```sh
curl -X POST https://hostrix.example.com/v1/apps -H "authorization: Bearer $TOKEN" -H "content-type: application/json" \
  -d '{"name":"hostrix","repository":"maxlestage/HOSTRIX","branch":"master"}'
```

Each push to `master` then deploys it, Rythme and Facile installed by HOSTRIX.
