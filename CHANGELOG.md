# Release notes

Each version of HOSTRIX has its section here. HOSTRIX is not free software
(`LICENSE`): its versions are published only when asked. To make one: raise `version` in `Cargo.toml`
(`[workspace.package]`) and add its section below, `## X.Y.Z — date`. The CI
builds and tests its archives (`hostrix-linux-x86_64.tar.gz` and
`hostrix-linux-aarch64.tar.gz`: `hostrixd`,
`hostrix-agent`, the dashboard, the example configuration, the systemd units,
with its `SHA256SUMS` and `VERSION`) and keeps it as an artifact of the run;
it publishes it as a GitHub release of this repository only when
`PUBLISH_RELEASES` is `true`, set by its owner on GitHub
(`tools/release_notes.ry`, `scripts/publish-release.sh`).

## Next

- **Notifications on the phone** (Web Push): in the dashboard, *My account → Notifications*. An
  alert, a deployment that fails, a budget passed or an approval awaited is shown even when the
  dashboard is closed, and opens the page it is about. No Apple or Google account, nor
  application, is needed: on an iPhone, the dashboard is added to the home screen first. Each
  person chooses how much they are told, for each device, and is told only what they may see;
  each message is encrypted for the device. It needs `api.public_url` in `https://`;
  `alerts.push = false` turns it off. `GET`, `POST` and `DELETE /v1/me/push`,
  `POST /v1/me/push/test`.
- **Installing without typing a password**: with `HOSTRIX_EMAIL` and no password, the installer
  ends with the link that makes the first account in a browser, on a phone too.
- **A backup is restored on a server just installed**, even started once: `--restore-backup`
  refused it, or found the wrong key after `--list-backups`. What the new server had is set
  aside; one that is used is refused, and says why.
- **A second server joins with one line**: *Nodes → Add a machine* gives it, to run once on the
  new machine, in the console of its provider or as its start-up script. The installer makes it a
  node (`HOSTRIX_JOIN`). Nothing to open: the nodes call the server on the port of HTTPS
  (`[cluster] enabled = true`, chosen from that page too). `POST /v1/nodes/invitations`,
  `POST /v1/nodes/join`.
- **An application goes on the nodes from its settings**, without changing its repository
  (*Where it runs*). `GET` and `PUT /v1/apps/:id/nodes`.
- **A node is removed from the dashboard**, and its name can be used again: once revoked, no
  other machine could have it.
- **The vulnerabilities are looked up as soon as asked for** on the page of an application,
  without editing the configuration of the server.
- **The domain of the applications** is chosen from the page Server: with a record `*` that leads to
  the server, each application has `<application>.example.com` at once, those that were there too.
  It took the configuration file, and an application made before it got nothing. `PUT` and
  `DELETE /v1/server/domain`.
- **GitHub follows the address of HOSTRIX**: when it changed, the pushes went on going to the old one
  and deployed nothing. On a server restored elsewhere, an alert says where they go, and the page GitHub
  has them sent here in one touch (`POST /v1/github/here`).
- The tests of a build (`[build] test`) take the time and the memory the project asks for its build.
- **Start again and Go back** are for every environment, not production alone: `?environment=staging`
  on `restart`, `rollback` and `releases`, and in the dashboard.
- **The page of an application opens it**: its addresses are links, each with its environment, as the
  deployments are; one without any says how to have one.
- **The previews of the pull requests** are turned on from the page GitHub.
- **Another environment, another branch, another repository** are chosen in the settings of an
  application, and a domain says which environment it is for. With a base domain, an environment has
  its own address at once, `<environment>-<application>.<base>`: only the previews had one.
- **A new phone**: the second factor is turned off, or its codes made again, from the page of one's
  account.
- **Who else works on an application, and which others it calls, are decided in its settings**, with
  how many instances it may have. An account linked to the wrong person at the provider is unlinked
  from the page Users. These asked for the API.
- **What an action answers is seen wherever the page is**: at the bottom of the screen while its
  place, at the top of the page, is out of sight. A touch takes it away.
- **What is typed goes on while the page changes**: a message that came or went above, a list
  that grew, and the field being typed in lost its cursor after a letter.
- **How an application runs, and how a new version takes the place of the one before, are chosen
  from its settings** (a program of the server or a container; without interruption, one after the
  other, at once, or little by little): no file to change, no terminal.
- **Signing in with Google, GitLab, Microsoft or one's own provider is chosen from the
  dashboard** (*Users → Signing in without a password*), by an owner: tried first, then used at
  once. `GET`, `PUT` and `DELETE /v1/server/sign-in`.
- **A node that stops answering no longer keeps the visitors waiting**: after five seconds, they
  go to the other instances, long before the node is said lost. A request that only reads
  (`GET`, `HEAD`, `OPTIONS`) goes once to another instance when the first one ends without a word.
- **Security**: the whole of HOSTRIX was read again for what someone who may deploy, a node, a
  visitor or a build could do beyond what they were given. **Update soon a server that runs the
  code of several people.** What changes:
  - each application has its own cache of dependencies, and each preview its own (the shared one
    is emptied at the first start: the next build of each downloads again);
  - a health check by command runs where the application runs, never with the rights of HOSTRIX;
    it is refused with `native_isolation = "systemd"`. An application deployed before whose command
    does not pass there goes on with a check of its port, and an alert says so;
  - a private repository is fetched with the GitHub App only for an application connected by who
    manages every application, or in an organisation that uses it; those connected already stay so.
    Private submodules in other repositories are no longer fetched;
  - a domain added to an application of an organisation is proved with a `TXT` record before it is
    served; those there already stay served. One that nobody proved no longer keeps the name;
  - an account made with an invitation goes to whoever proves its address with a sign-in
    provider; an invitation ends with the rights of who made it;
  - a node revoked is cut off at once, and is listened to for its own instances only;
  - the connections that ask nothing are closed after 75 seconds; only WebSockets are switched to;
  - builds of images are held within `[builds]`; repositories, logs and downloads have limits;
  - sign-ins tried at the same time are counted, IPv6 addresses by network, and a device already
    known is not locked out by the failures of others;
  - with the firewall on, applications and builds no longer reach the metadata of the provider
    (`firewall.cloud_metadata = true` lets them);
  - the installer checks the signature of the release, on every system, and installs none older
    than the one there.
- **A leading server that freezes is left** by its nodes: when its machine stopped without closing
  its connections, they went on waiting for it instead of going to the server that took over.
- **Applications no longer stop when HOSTRIX restarts or is updated**: containers, and native
  applications that are services of their own (`native_isolation = "systemd"`), are taken back as
  they run. Before, containers were removed and made again, and services were started again
  while **the old ones went on beside, never stopped**; so did those of a server that no longer
  leads. The first start of this version stops what was left so, and starts each application once
  more; from then on nothing is noticed. With `native_isolation = "process"` (the default),
  native applications are processes of hostrixd: they stop and start again with it.
- **While HOSTRIX starts**, a visitor waits a moment for the application instead of being told that
  there is nothing at its address (404), then is asked to come again (503, `Retry-After`).
- **A database of a node is stopped, resized or removed while it is backed up**: the node refused
  until the backup, that may take hours, was over, and the database was said not to run.
- **The first containers of a server can start together**: one of them could fail, "network
  already exists".
- **An application in a container goes online once it listens.** Its port is held open by Docker
  even when the application stopped at once, or listens on `127.0.0.1` inside the container: the
  release was taken for a good one, and visitors got an error (502). Now the deployment fails, says
  why, and the release before stays. An application with a `health.path` was never concerned.
- **What is written for Docker runs as it is written**: a container is reached on the port its
  Dockerfile says (`EXPOSE`, or `run.port`), when it does not read `$PORT` (nginx on 80); it runs
  as the user of its image, when that is not root; otherwise the application may write to its own
  folder, that belonged to root: Laravel answered an error (500) in a container, and nginx did not
  start. `HEALTHCHECK` is used for a project of any language that has a Dockerfile. The containers
  there are made again once, at the first start of this version.
- **Two images can be built at the same time**: the cleaning at the end of a deployment broke the
  build of another ("lease does not exist").
- **Dockerfiles that need BuildKit are built**: `RUN --mount`, `COPY --chmod`, here-documents,
  `# syntax=`, `TARGETARCH`… were refused. They are held within `[builds]` like the others, and
  what `--mount=type=cache` keeps is never shared between applications. The installer adds the
  client of Docker and `buildx`; on a server that has Docker already, run it again with
  `HOSTRIX_DOCKER=1`.
- **The projects of the usual frameworks deploy as they are made**, on a server that has nothing
  of their language: Flask, Django, FastAPI, Express, Next.js, Nuxt, SvelteKit, Astro, Vite, Gin,
  Spring Boot and Laravel were tried as their own tools write them. What changes:
  - HOSTRIX installs Python, Java and Bun too, and brings pnpm, Yarn, uv, Poetry and Pipenv;
  - **Node.js 26, the long-term version now, did not start on a new server** of Debian or Red
    Hat, that lack `libatomic`: the installer adds it, and a server without it gets Node.js 24.
    On a server already there: `apt install libatomic1` or `dnf install libatomic`;
  - what a Python project installs is found when it runs, on another server too; Gunicorn or
    Uvicorn is added when it has no server for production;
  - Laravel, or Django with styles of its own, is no longer taken for a site made with Vite;
    SvelteKit is told to make a server for Node.js;
  - a container has the version asked for (`^22` gave the newest, and a .NET project always got
    the newest too), Composer, Maven or Gradle, and Node.js for the assets;
  - in a container, the libraries of Python, Ruby and Rust that must be compiled are (PostgreSQL,
    MySQL, Puma…), and PHP reaches MySQL and PostgreSQL. These images are larger;
  - **Node.js, Rails and Symfony are told they are in production** (`NODE_ENV`, `RAILS_ENV`,
    `APP_ENV`): they took themselves to be on the machine of a developer, and could show their
    errors to the visitors. A variable of yours wins. From the next deployment, Rails asks for
    its key (`RAILS_MASTER_KEY` or `SECRET_KEY_BASE`): add it to the secrets before;
  - **Angular, Docusaurus, VitePress, Eleventy, Hexo, Vue CLI**, and the exports of Next.js, Nuxt
    and React Router are served as the plain files they are, from where their tool puts them. An
    Express or Fastify server that also builds its pages with Vite is started, not left out;
  - the `web:` line of a **`Procfile`** says how Rust and Node.js projects start too; when it
    starts what `cargo build` does not make at the root (a site beside a tool), the `Dockerfile` of
    the project is used rather than the tool;
  - **Hugo** is brought when the server has none (`HUGO_VERSION` in `[build.env]` says which), and
    Jekyll gets Ruby;
  - **the frameworks believe the proxy of HOSTRIX**, that removes what a visitor claims in
    `Forwarded` or `X-Forwarded-…`: Angular's server refused every visitor (400), Auth.js every
    sign-in, and Spring Boot, .NET and, in a container, Uvicorn and Gunicorn sent back to `http`;
  - the server of PHP answers four visitors at once instead of one, and a PHP project without a
    `public/` folder no longer shows its `.env` or its `hostrix.toml` to those who ask.
- **Sites of plain files are served by HOSTRIX itself**, without Python on the server. The address
  of a page inside a React, Vue or Svelte application no longer answers 404; `/about` finds
  `about.html`; the `404.html` of the site is shown. A release, or the return to the one before,
  is seen at once by those who had come already, and films can be read from the middle. **A folder
  is no longer listed, nor `.env` and `hostrix.toml` shown.** Update the nodes before you deploy a
  site on them; sites already online change at their next deployment.
- **Rust and .NET are installed by HOSTRIX**, as Node.js, Python, Go and Java are, each archive
  checked: their projects, and the functions in Rust, need no container engine any more (Rust
  needs the C compiler of the server: `apt install gcc libc6-dev`). What one user of the server
  installed for themself alone (rustup, nvm) is no longer taken for a runtime of the server.
- **A `compose.yaml` is read**: the variables, the volumes and the port of the project, and the
  databases beside it, are proposed as what it needs. It is not run itself.
- **More projects are understood as they are**: sites made with VuePress, webpack, Middleman,
  nanoc, Pelican and Sphinx; a Rust workspace whose other programs are tools (`xtask`, or
  `default-members`). A `start` script that serves the developer alone (`webpack-dev-server`) is
  no longer what the public gets: the files it builds are served. Nuxt 2 starts with its own
  server; Laravel Mix is built; a PHP project is served from its `web`, `webroot` or `htdocs`; a
  .NET solution starts its program, not its tests; Flask, the application of `wsgi.py` or `run.py`;
  Django, with its `requirements/production.txt`.
- **Java projects of several modules**: the module that makes the application is found and built
  with those it uses. **Maven and Gradle** are installed by HOSTRIX for a project without its
  wrapper, their checksums verified.
- **Elixir and Phoenix** are recognized, umbrellas too, and deployed in a container: the assets
  made, the domain given to Phoenix (without it, it sends its visitors to `example.com`), its
  variables and its database proposed, and its migrations read before going back.
- **Background processes**: Sidekiq, Celery, the queues of Laravel, a scheduler… named in the
  `Procfile` or in `[workers.NAME]` of `hostrix.toml`, run beside the web instances, with the
  release that serves. They are replaced after the switch, never twice at once, started again
  when they stop, and found again by a `hostrixd` that restarts. One that keeps stopping raises an
  alert and leaves the site up. The `Procfile` was read for its `web` process only.
- **A command before each release**, a migration for instance: `[deploy] command`, or `release` in
  the `Procfile`, that was not read before. It runs once, before the new instances start; when it
  fails, what runs goes on. The previews of pull requests run neither it nor the background
  processes, unless `[deploy] in_previews = true`.
- **An application that answers nobody**, a Discord or Telegram bot, a project made of background
  processes only: it was refused for not opening its port. It is recognized by its library, or
  with `[health] running = true`: it only has to go on running, no domain leads to it, and two
  versions of it never run at once. An application that opens no port is told so.
- **Migrations and background work that nothing runs are proposed**: with migrations of Django,
  Rails, Laravel, Doctrine, Prisma, Alembic, Drizzle, Knex or Sequelize, or with Sidekiq, Celery,
  the queues of Laravel…, the needs of the application show the command; accepted, it runs from
  the next deployment. Nothing said so before: the pages failed for a table that did not exist,
  or the work waited for ever. The services of a `compose.yaml` that work beside the project are
  proposed too, and the one that is reached is the one read for its variables and its port,
  whatever the order of their names.
- **Commands at an hour**: a `[[triggers]]` of `hostrix.toml` runs a `command` in place of calling a
  `path`: `php artisan schedule:run`, `python manage.py clearsessions`… It runs in an instance of
  its own with what is in production, never twice at once.
- **Projects made for another host** come with what they told it: `render.yaml`, `railway.toml`,
  `fly.toml` and `app.json` say how they start, the path that tells they are well, and what is
  proposed: migrations, background processes, tasks at an hour, variables, disks, databases.
- **What a project asks for** can be changed or decided again from the dashboard, not only accepted
  or refused, and deployed from there.
- **A dashboard without a browser**, `hostrix-app`: the same screens in a window, on a computer. It
  asks for the address of the server, keeps the session for the person alone, and is built from the
  sources for now.
- **Scaling by itself** counts the web instances of an application alone. An instance of another
  environment that waits to start again is no longer forgotten by a deployment.
- **A native application that writes in its own folder** (a cache, a log, a small database) could
  not be started again, scaled or gone back to, and was reported as damaged: *the artifact changed
  since it was built*. It starts again with what it wrote. Files that change by themselves, a disk
  going bad, are still found, and built again.
- **An instance that ends without an error**, or whose container is removed by hand, is started
  again. It stayed shown as running, and nothing answered.
- **Programs and libraries of the system**: FFmpeg, Chromium for Puppeteer and Playwright,
  Tesseract, ImageMagick, OpenSSL, the clients of MySQL and PostgreSQL… HOSTRIX knows which
  dependencies need them, or reads them in `app.packages`, an `Aptfile`, `nixpacks.toml` or
  `railpack.json`. They are in the image; an application that ran natively on a server without
  them now goes in a container.
- **Older JavaScript projects are built**: those with webpack 4, node-sass or Next.js 9 to 12, and
  that ask for no version, get the last Node.js that these run on, and the pnpm that reads their
  lock file. So do the assets of Phoenix before 1.6.
- **Older Python projects are built**: their pinned packages say the last Python they go with
  (numpy, pandas, Pillow, psycopg2-binary, Django 3…), and `pkg_resources`, that setuptools no
  longer has, is brought to Gunicorn 20. Django without `staticfiles` is no longer asked to collect
  its files.
- **Older Ruby, PHP, Rust and Java projects are built**: Ruby is the last that the gems of the lock
  file accept (many refuse Ruby 4.1, that has just come out), PHP the last that `composer.lock`
  accepts, Rust 1.79 with an older `time`, Java the last that the Gradle of the project runs on.
- **PHP constraints with a single bar (`^7.3|^8.0`), as Laravel 6 to 8 write them, are read**: they
  stopped the deployment.
- Java is read in `jvmToolchain(17)` and `JavaVersion.VERSION_1_8`.
- **A Java project that does not say its version** is built in a container: the image asked for
  did not exist; nor did that of an exact version of Java (`21.0.5`), of Deno `2.5` or of .NET `10`.
- **The database of an application, in one tap**: when the project talks to PostgreSQL, MySQL or
  Redis, its settings offer to make it, give it and follow it until it is ready, from the phone;
  an application of no organisation is put in one. `POST /v1/apps/:id/needs/database`. The
  installer turns the databases on when Docker is there.
- **Backups sent to a bucket from the phone**: the new page Backups takes a bucket of any S3
  provider, tries it, gives the passphrase that brings the server back, shows what is kept there and
  makes one now. `GET`, `PUT`, `DELETE`, `POST /v1/server/backups`. A backup is due from the last one
  kept, no longer from the last start: a server started again every day was never backed up; one
  that failed is tried again within the hour.
- **A server without a domain is reached from a phone**: with `HOSTRIX_DOMAIN=ip` and
  `HOSTRIX_EMAIL`, the installer publishes the dashboard at the address of the server, in HTTPS,
  with a real certificate for that address (Let's Encrypt, six days, renewed by itself); on a server already
  installed without an address too, and a server that moves follows its new one. Certificates are
  renewed by the share of their life that is left, ready for the shorter ones to come.
- **The data of an application brought back from the phone**: its page of the backups restores
  one, of its own or of the whole server, and says how often it is backed up and for how long.
  Both needed the command line.
- **The name of HOSTRIX, chosen from the phone**: the page Server puts the dashboard at a name of
  one's own, once it leads there and has its certificate, and keeps the address before too.
  `GET`, `PUT`, `DELETE /v1/server/address`.
- **A domain is verified on a server just installed**: it knows its own addresses;
  `domains.server_addresses` had to be written first.
- **Who is told, chosen from the phone**: the page Alerts adds a channel, tried before it is
  kept, without a restart: Slack, Discord, e-mail, a webhook, and now ntfy and Telegram, which
  the configuration knows too. `PUT`, `DELETE /v1/alerts/channels/:channel`. The alerts of the
  budgets, and what is recommended, now reach the channels: they never did.
- **Databases and buckets turned on from the phone**: their pages do it, with the memory and the
  disk databases have; HOSTRIX starts again by itself, and takes the choice back when it could not
  start with it. `GET`, `PUT /v1/server/services`. Without Docker, a server that had databases
  starts all the same, and says it.
- **More databases recognised**: Prisma 7 and 8 (`prisma db migrate`), the addresses given in
  `.env.example`, `DB_CONNECTION` of Laravel, the usual libraries of each language, and the
  variable the code really reads. A Django project that starts is proposed `migrate` too.
- **A release that opens its port and stops is no longer put online**: when only its port is
  checked, a new release is also asked something; one that stops instead of answering fails its
  deployment, and the one before goes on.
- **The keys of an application, made for you**: *Make its keys*, in its settings, draws at random
  those that only it uses (`APP_KEYS`, `JWT_SECRET`, `SECRET_KEY_BASE`…) and keeps them in its
  secrets, from the phone; `POST /v1/apps/:id/needs/keys`. A deployment that fails because the
  application stops at its start says what it still asks for. Strapi is known: its keys, its
  uploads and its SQLite database.
- **Nothing is built twice for a setting that changes nothing to it**: a key or a volume accepted,
  another instance, a worker or the sleep of an application no longer build it again; its
  artifact is reused, and the deployment takes seconds.
- **Several applications in one repository** (`backend/` and `frontend/`): the folder of each is
  chosen in its settings, from the phone, or with `PUT /v1/apps/:id/needs/app.root`. Before, only
  one `app.root` could be said for all of them. A folder may have its own `hostrix.toml`, read
  rather than that of the root. A push that only changes the folders of the others does not
  deploy it again.
- **Settings of `hostrix.toml` that did nothing** now do what the documentation says:
  `[deploy] auto = false` (a push is not deployed) and `branch` (nor is one to another branch),
  `[build] memory_mib` and `timeout_secs`, within what the server allows.
- **Nx repositories**: an application described by its `project.json`, or by the `nx` of its
  `package.json`, is built by Nx from the root and started from what it makes, though it has no
  script: Angular with or without a server, Next.js, Vite, NestJS, Express, Fastify.
- **A recent Next.js in a workspace** (npm, pnpm, Turborepo, Nx) is built natively again: it took
  the root of the project for the home folder of the server, and did not find itself there.
- **Workspaces of Node.js** (npm, pnpm, Yarn, Bun, Turborepo): an application of the repository is
  built from the root, after the packages it uses, and starts in its folder. The packages used by
  others, the documentation and the tests are no longer taken for the application, which the
  `start` script of the root may name.
- **A site in a container** answers as it does natively: an application of one page no longer
  says `404` for its own addresses, `/about` finds `about.html`, and files named after their
  content are kept by browsers. Caddy serves it.
- **A Dockerfile anywhere in the project**: `build.dockerfile` and `build.target` in
  `hostrix.toml`, or those of its `compose.yaml` when nothing else is recognized.
- **PHP is served by FrankenPHP** in its containers (PHP 8.2 and later), in place of the server
  that PHP keeps for development, with the settings of production: errors no longer reach the
  visitors. The extensions asked for by `composer.json` or a package are installed.
- **Deno** is recognized: its `start` task, or the file it starts from, on the port HOSTRIX
  gives, with its packages kept in the release; Fresh too. HOSTRIX installs it.
- **A program compiled from Rust or Go runs without its compiler**: a node no longer downloads
  it to start one.
- A secret read at the very moment the master key is replaced no longer fails.
- **A `.dockerignore` that lists the `Dockerfile`**, as many do, no longer breaks the build; and
  `[builds] network = "none"` holds for images too.
- **Deleting an application frees the disk**: what was built of it and its images stayed there for
  ever, on the server and on its nodes. Those left by the deletions before go with the next
  cleaning of the server, but the images.
- **Any Git repository**: GitLab, Codeberg, Bitbucket or a server of your own, and GitHub without
  its App. Its address is pasted on the page *GitHub*; a private one is read with a token of its
  server. HOSTRIX looks at the branches every two minutes, which also catches up on a push missed
  while it was away (`deployments.look_every_secs`). `GET /v1/repositories/look`,
  `PUT /v1/repositories/token`, `GET /v1/repositories/servers`,
  `DELETE /v1/repositories/servers/:server`.
- **What failed, and why, from the phone**: the tab *Requests* of an application shows its last
  requests, the failed and the slow ones apart, each with the lines its logs have about it.
- **An application is an image already built** (`ghost:5`, `ghcr.io/…`), without a repository: from the
  page GitHub, or `hostrix create blog --image ghost:5`. The port and the folders it keeps are those
  it says; each deployment pins its digest. It may be updated by itself when a new one is published.
- **An application from files, without a repository**: a `.zip`, a `.tar.gz` or a page alone chosen on
  the phone, in the page GitHub, or a folder of the computer with `hostrix send shop --create`.
  Going back puts online again the files of before; secrets files (`.env`) are left out.
- **Dockerfiles start from private images** (`ghcr.io`, GitLab, Docker Hub…): an account for each
  registry, tried first, given from the page GitHub.
- **A new environment starts like production**: its variables and its size, unless you say otherwise.
- **A copy of a database**, to try things on: `staging` has the data of production without touching
  it. A database is given to one environment alone too (`--environment staging`).
- **A status page for everybody**, without an account: the applications chosen, their last 30 days,
  their incidents and a word to visitors, made in *Organisations*.
- **A secret goes back to its value before** from the dashboard, without coming out of the server.
- **When a secret is given** (the builds, the instances, or both) is ticked in the dashboard; those
  shared by a project have it too, and are revoked and set back as those of an application.
- **The secrets of the builds reach the images too** (`NPM_TOKEN` of a private registry…): a
  Dockerfile asks for one with `RUN --mount=type=secret`, that of HOSTRIX does it by itself. In no
  layer; an image that holds one all the same is refused.
- **The previews ask for the password of production**: a site shown to its customer only was open
  to anybody at the address of a pull request.
- **All a volume holds, taken away** in one file: *Download*, beside it in the settings of the
  application, `hostrix volumes shop take data`, `POST /v1/apps/:id/volumes/:name/link`.
- **All a database holds, taken away** in one file, from a phone too: *Take its data away*,
  `hostrix databases export`, `POST /v1/organizations/:org/databases/:database/export`. Compressed
  SQL that any server of its engine reads; an RDB file for Valkey and Redis.
- **On a phone, a field no longer begins with what was typed in the one before**, when a page was
  being placed as it was touched: a password could be refused, or an address kept in a secret.
- **The logs sent elsewhere** as they are written, to any service that takes OpenTelemetry over
  HTTP (Grafana, Datadog, a collector…): those of an application, from its tab *Logs*, or of all of
  them, from the page of the server; `hostrix logs-to`, `PUT /v1/apps/:id/logs/destination`, `PUT
  /v1/server/logs`. In order, each at least once; what a service misses while it does not answer is
  sent when it does.
- **Reading the logs no longer reads the whole journals**: the last lines, and those that follow
  live, are found at once however much was written.
- **Variables shared by a project**: written once, found by all its applications, below what each
  has of its own: *the whole project* in the tab *Variables*, `hostrix env APP --project` or
  `PATCH /v1/organizations/:org/projects/:project/variables`.
- **A site whose texts are written elsewhere** (Contentful, Strapi, Sanity…) is built again when
  they change: that service calls an address given in the settings of the application, by
  `hostrix hook` or `PUT /v1/apps/:id/environments/:env/hook`. *Build everything again*, by hand,
  from the phone or with `hostrix deploy --rebuild`.
- **A site that comes from Netlify, Cloudflare Pages or Vercel has nothing to change**: its
  `_redirects`, `_headers`, `netlify.toml` and `vercel.json` are read: addresses that lead
  elsewhere, pages shown at another address, another server that answers for `/api/*`, headers.
- **A site is shown to whoever has its password**, without an account: from the phone,
  `hostrix lock` or `PUT /v1/apps/:id/environments/:env/password`. A page asks for it in the
  language of the visitor; the people of the application still come in as themselves.
- **A database hosted elsewhere comes here by its address**: PostgreSQL, MariaDB and MySQL, whole,
  in an empty database, from the phone, `hostrix databases import` or
  `POST /v1/organizations/:org/databases/:database/import`. The other one is only read, and what
  does not go to its end leaves nothing.
- **`www.shop.com` leads to `shop.com`**, or the other way round: added in one touch from the
  phone, `hostrix domains shop add … --forward-to …`, `forward_to` in
  `POST /v1/apps/:id/domains`, `PUT` and `DELETE /v1/apps/:id/domains/:hostname/forward`.
- **A site closed for works** from the phone, with one's own message or one that HOSTRIX writes in
  the language of the visitor; its people still come in, and it goes on running behind.
  `hostrix close` and `hostrix open`; `PUT` and `DELETE /v1/apps/:id/environments/:env/closed`.
- **Pages that a visitor understands** when an application does not answer, is stopped or starts:
  in their language, on a phone too, instead of a line of technical English.
- **A command run once, from the phone** (make an administrator, fill the database): *Run a
  command once*, on the *Executions* tab, with the release in production, its variables and its
  volumes; what it wrote is shown. `hostrix run shop …` waits for its end; `command` in
  `POST /v1/apps/:id/executions`. The commands that run at an hour say what they wrote too.
- **What HOSTRIX repaired by itself** is on the page *To approve*, the last ones first.
- **Previews and trials stay out of the search engines**: every environment but production answers
  `X-Robots-Tag: noindex`, unless the application says its own.
- **A secret that leaked is revoked from the phone**: once its new value is set, the old ones are
  erased for good, and the environments that still hold one are named. `GET /v1/apps/:id/secrets`
  says how many replaced values remain (`replaced`).
- **More room on a phone**: one line is above the pages of the dashboard; the search, the
  language, the colours and one's account are under *Menu*.
- **A deletion one regrets loses nothing**: the volumes of a deleted application, erased at once
  until now, are set aside for 30 days (`storage.keep_deleted_days`) and given back from its page
  once made again, or to another application from the page *Backups*. A service uninstalled with
  its data kept lost its volumes all the same: they stay until somebody deletes them.
  `GET /v1/volumes/deleted`, `POST /v1/volumes/deleted/:id/give`,
  `DELETE /v1/volumes/deleted/:id`. A volume nothing uses any more is deleted from the settings of
  its application; one of an environment other than production is refused while it is used.
- **A stop always ends**: what does not finish within 40 seconds (an engine that no longer
  answers) is left there, and taken up again at the next start, instead of having the system kill
  HOSTRIX before its last backup. An image that no longer arrives for five minutes is asked for
  again.
- **Every button of the dashboard is high enough for a finger**: *Refresh*, *Change*, *Remove* and a
  few others were not.
- **The first organisation is made from the page that needs one** (Databases, Buckets, Services,
  Billing), not from Machines only.
- **Nx 24.2 is built on the server again**: it refused every folder for its sockets, for the root
  of the system had an owner unknown in the sandbox of the builds. The build has a root of its
  own now; the system is still read-only in it.
- **Many pushes at once** no longer fetch every repository at the same time: the memory of
  `hostrixd` stays low.
- **Demonstrated at each change**, on servers of Debian in virtual machines, with a visitor who
  never stops asking for the site: everything from a phone, a push online without a gap, a node
  lost, a new server from a backup, the whole cloud, and three servers of which the one that
  leads is lost (`scripts/demonstrate*.py`; what was measured is in the summary of each run).

## 0.2.0 — 2026-12-27

The first version one can run on several servers, with databases, virtual machines and
storage of its own, and use whole from a phone. The applications of 0.1.0 go on as they are.

What it brings, in short:

- **Applications**: previews, environments, canary and blue-green deployments, scaling by itself,
  functions, queues, applications that sleep, variables written in the dashboard.
- **Services**: databases, buckets, virtual machines, private networks, and ten services
  installed in one click.
- **Several servers**: nodes, regions, edges near the visitors, and a HOSTRIX that goes on when
  one of its three servers is lost.
- **Any provider**: twelve Linux systems, x86_64 and ARM64, and a whole server moved to
  another VPS in one folder.
- **Security and money**: rules of access, vulnerabilities, compliance, incidents;
  consumption, invoices, budgets, recommendations.
- **The phone**: GitHub connected, applications deployed, approvals answered, from the dashboard
  or `hostrix`, the command line.

It has not run on a rented VPS yet: its installation, its updates and its applications are
tried in virtual machines and containers. Machines at a provider (Hetzner) were tried with a
simulated one only. The iOS and Android clients are not made.

### Before updating

- From 0.1.0, back up first (`hostrixd --backup-now`, hostrixd stopped) and keep that backup:
  the database gains tables that 0.1.0 does not know, and going back means restoring it. Then
  run the installer again. `docs/en/install.md` says it step by step.
- An update must be signed now. A new server knows the key of the releases. To one installed
  with 0.1.0, give it once the backup is made, before the installer, under the line
  `[updates]` of `/etc/hostrix/hostrix.toml` (`auto = true` is refused without it, and a
  release nobody signed needs `--allow-unsigned`):

  ```toml
  public_keys = ["fae65c8fca77dc253d7c2d83e65c216562b593b71a3a7abf481cf9ee580b0f04"]
  ```

- A secret is given to the instances only, and decrypted when they
  start. The commands of a build get a secret only when it says so
  (`PUT /v1/apps/:id/secrets/:name` with `"at": ["build"]` or
  `["build", "run"]`); a secret of the instances alone no longer makes a new
  build. Deleting an application deletes its secrets.
- The logs ask `view_logs` and the metrics `view_metrics` (a
  `viewer` has both); a user shows `disabled`; who may not see an application
  is answered 403 whether it exists or not.
- `POST /v1/me/totp/enable` asks the password, and
  `/v1/me/totp/disable` and `/v1/me/recovery-codes` ask a code too; turning
  two-factor authentication on ends the other sessions.

### Applications

- GitHub is connected from the dashboard, on a phone too: a few touches make the
  GitHub App and choose its repositories, with no key to copy, no file to change
  and no restart. The same page makes an application from a repository and
  deploys it. `[github]` in `hostrix.toml` still gives an App instead.
- The variables of an application are written in HOSTRIX: in the dashboard (its
  Variables tab, one by one or a whole `.env` pasted), with `hostrix env`, or by
  the API, for each environment, and applied at once if asked. What is a secret
  is recognised and kept encrypted.
- Environments per application (`development`, `staging`, custom), each with
  its releases, instances, domains, secrets (`NAME@environment`), volumes and
  settings (branch, deployment on push, instances, memory, CPU, variables);
  deploying one never stops another. `/v1/apps/:id/environments` adds,
  changes, deploys and deletes them.
- A preview per pull request (`[deployments] previews`, never for a fork):
  its environment `preview-<number>`, deployed at each push, at
  `preview-<number>-<app>.<base>`, its health in `GET /v1/apps/:id/previews`;
  deleted when the pull request is closed or after `preview_ttl_hours`.
- The address of a preview is said in its pull request, in one comment kept up to date.
- One deployment strategy per application (`[deploy] strategy`, or
  `PUT /v1/apps/:id/strategy`): `zero_downtime` (the default, as before) or
  `standard` (the old instances stop first; the release before started again
  if the new one fails), `blue_green` or `canary`.
- Blue-green deployments (`strategy = "blue_green"`): the new release
  prepared beside, checked, the routes of every domain switched in one change
  (`Proxy::set_routes`, atomic in the HOSTRIX proxy); the release before kept
  ready for `blue_green_keep_mins`, a rollback then switching back at once.
- Canary deployments of production (`strategy = "canary"`, `[canary]`): a share
  of the traffic, watched, then more; back as soon as too many requests fail or
  are too slow; `GET`/`POST /v1/apps/:id/canary` to follow it and decide; the
  proxy counts requests, errors and latency per instance.
- Automatic scaling (`PUT /v1/apps/:id/autoscaling`): CPU thresholds per
  instance, sustained for a time before acting, a cooldown after each change,
  within the bounds and the `[autoscaling]` limits of the server (instances
  together, free memory kept); an alert for each change. Said plainly: on one
  server it is never high availability.
- Scaling by hand (`POST /v1/apps/:id/environments/:env/scale`): instances,
  memory and CPU; the running release made again from the same build,
  nothing rebuilt, kept by the next deployments; bounds per environment
  (`PUT …/bounds`, from 1 to 64), deployments run within them.
- An application nobody uses can sleep (`[run] sleep_after_secs`): the next request starts
  it and waits for it.
- Functions: a WebAssembly component deployed as any application, each request in an
  instance of its own, with its limits (`[function]`), no file, no process, and no network
  but the hosts written. `hostrixd --template rust-function` writes one in Rust.
- Calls without a visitor: queues (`[queues]`), events and hours (`[[triggers]]`),
  workflows (`[[workflows.<name>.steps]]`) and calls one does not wait for (`hostrix call`).
  Tried again later and later, kept 14 days with what was sent and answered
  (`hostrix executions`, the Executions tab), tried again or stopped by hand.
- Nothing done twice: the plan of a git tree is read once; a build made
  from the same files with the same settings (plan, mode, runtimes, versions
  of the secrets, HOSTRIX) is reused, its artifact checked first, instead of
  built again; at most `builds.max_parallel` builds at once on the server.
- What a project needs, proposed before it applies: the variables it expects
  (example files and the code of eight languages; required, secret), the data
  it keeps (SQLite, uploads, `VOLUME`s), the services it talks to and the
  resources an instance takes, each with why. `GET /v1/apps/:id/needs` shows
  them; each is accepted, modified or refused (`PUT …/needs/:key`), from the
  next deployment; a required variable accepted and not given stops the
  deployment before the build, saying which. Fuzzed.
- Templates ready to deploy (`templates/`, built into HOSTRIX): an API in
  Rust, Node.js, Python or Go, a PHP site, a static site and a Facile
  application, each answering `/health`; `hostrixd --template` writes one,
  `GET /v1/templates` gives them.
- The artifacts kept as `[deployments]` says: the newest ones
  (`artifacts_kept`), younger than `artifacts_max_age_days`, within
  `artifacts_max_mib` per application, the one running always kept. Shared
  between nodes behind an interface (`ArtifactPeer`): a node that lacks an
  artifact obtains it from another as a bundle, refused unless its record,
  its links, its size and its SHA-256 are those expected.
- Applications no longer wait for each other: pushes, scales, rollbacks and
  switches of mode are done in order for each application, side by side
  between them.
- The proxy: weights per instance (0: no traffic), paths sent to other
  instances (the longest prefix), `least_connections` beside round robin
  (requests counted until their body is sent), and session affinity by an
  HttpOnly cookie that never gives the address away; `[routing] balance` and
  `sticky` in `hostrix.toml`, frozen with each release.
- `[routing] balance = "latency"`: the instance that answers fastest.
- Containers: secrets given as read-only files too (`/run/secrets/NAME`,
  never in an image, deleted with the container); base images pulled again
  at each build; the `HEALTHCHECK` of an image makes its instance unhealthy;
  old images (beyond those of the last releases) and untagged ones removed
  after each deployment.
- Destructive database migrations (a table or column dropped or renamed, a type
  changed, rows deleted) are found in the files of a project at each deployment:
  the release that makes one is no longer reversible, a rollback over it is
  refused unless forced, and the automatic rollback alerts instead.
- A deleted application takes its scale bounds and autoscaling policy along.
- hostrixd now installs the runtimes a server lacks (`[runtimes]`): Node.js
  and Go, and Rythme and Facile too, checksums verified, readable in the
  build sandbox, first in the `PATH` of the instances; `.facile-version` and
  `.rythme-version` pin them. A runtime the server has is not installed again.
- The runtimes over time: a dated history (`history.jsonl`), an update that
  installs the newest version beside the others, going back to the previous
  version (the newest held back, kept for the releases using it), and an
  uninstall that refuses a version a running release uses.
- Signed runtimes: the list of checksums of Node.js is trusted only when one
  of its releasers signed it (their 30 keys are in the repository, checked
  with OpenPGP); nothing is installed without a published checksum; the
  runtimes in place have their software bill of materials (CycloneDX).
- Offline: a runtime already installed is used only if its files are still
  those installed (each installation keeps their SHA-256); otherwise, or with
  nothing fitting, the refusal says what was asked, what cannot be reached,
  what is installed and why it does not do.
- Native applications isolated by systemd (`native_isolation = "systemd"`):
  each a service of its own, a Linux user of its own, its artifact read-only,
  one folder to write in, its own `/tmp`, the data of HOSTRIX out of sight, no
  capability, the system calls of a service only. hostrixd stays without
  privilege: hostrix-agent makes the units on its socket (its user only),
  from the instance asked, by its own rules.
- A change of runtime checked first (refused with every reason: no engine,
  a Dockerfile going native, volumes going native, data without backups),
  the server backed up before, nothing migrated, the mode back if anything
  fails.

### Before the application

- Before the application (`[edge]`): the proxy keeps the answers that may be shared, as
  their headers or its rules say, and gives them again, even while the application does not
  answer. Each deployment empties it; `hostrix purge` does it by path, by tag or whole.
- Limits by address and networks refused, for each application; so many connections at once
  for one address, whatever it asks.
- Edges (`hostrix-node --edge-http --edge-https`): nodes that answer the visitors near them
  with their cache or the instances they run, else ask the server. Domains, limits and
  certificates come to them; purges too, and those they missed; they go on without the
  server. `hostrix edges`: what each region answered, and how fast.
- Each change of the proxy is checked whole first (addresses, certificates,
  destinations that answer), applied at once, and what was there before comes
  back when what follows fails. A reload with one wrong certificate or setting
  changes nothing.
- Weighted routing spreads its requests instead of sending long runs to the
  same instance.

### Data and services

- Databases (`[databases]`, `hostrix databases`, the Databases page): PostgreSQL, MariaDB,
  MySQL, Valkey and Redis, as their publishers make them, each in a container without any
  privilege. Given to an application, whose secret `DATABASE_URL` or `REDIS_URL` has the
  address: nobody copies a password, and another one is given in one command. Of one
  organisation, on the loopback of the server; where applications are kept apart, the
  kernel refuses them to those they were not given to. Started again when they end,
  watched, and said when they fill up. Each can be put back as it was at any second of the
  last seven days (`hostrix databases restore`), and goes elsewhere with that (`[copies]`).
  A later version is one command, a copy made first; the one before comes back when it fails.
  They go with the server to another VPS (`--move-out`). A copy follows a database on a node
  that gives room to databases (`HOSTRIX_NODE_DATABASES`): it takes its place when its server
  is lost, or when asked, at the same address (`hostrix databases standbys`, `switch`).
  Off by default.
- Buckets (`[objects]`, `hostrix buckets`, the Buckets page): files kept by name, for the
  programs that speak S3. On your server, encrypted with a key for each bucket, at a name
  of your own in HTTPS. Older versions kept, objects nobody can remove before a date,
  a limit for each bucket, keys that only read or reach one bucket, links good for a while,
  and every object read again each month: what was altered is said. Tried with boto3, the
  AWS command line and s3cmd. Off by default; they follow the server to another VPS
  (`--move-out`).
- Virtual machines (`[compute]`, `hostrix machines`, the Machines page): a Linux of one's own
  beside the applications, opened by SSH, made from the images of Debian, Ubuntu,
  AlmaLinux, Rocky Linux and Arch Linux, checked. Run by QEMU with KVM, without any
  privilege, in a service of their own: an update of HOSTRIX stops none. Off by default.
  Their disks follow the server to another VPS (`--move-out`). Their console, for the one SSH does not open; snapshots, to go back to;
  what each takes; and microVMs, if wanted (`microvm = true`).
- Disks apart from the machines (`hostrix disks`, the Machines page): given to one, then to
  another, without stopping them; they grow while they are used, are kept as they are and
  put back, and outlive their machine.
- Private networks of the machines (`hostrix networks`, the Machines page): they reach each
  other by address and by name (`db.internal`), away from the internet. Subnets, groups that
  say who may talk to whom, routes through a machine, and `check`, which says what refuses.
  Two networks never meet. HOSTRIX carries the packets itself, without any privilege.
  An entrance lets the outside in, on a port or an address of the server where
  `[compute] entrances` allows it, each machine of a group having its turn while it answers;
  and names of one's own for the machines. Phones and computers come in from anywhere by
  WireGuard (`[compute] vpn`, `hostrix networks device`, a code to scan), and the networks of
  two servers or two regions are linked the same way (`hostrix networks link`).
- Machines at a provider (`[compute.providers.NAME]`, `--host NAME`): a server of Hetzner
  Cloud, made, resized and removed like the others. Never without being named, nor beyond
  what the section allows. Not yet tried with a real account.
- Services installed in one click (`hostrix services`, the Services page): ten to start
  with (Gitea, Grafana, Meilisearch, Memos, Miniflux, ntfy, Umami, Uptime Kuma,
  Vaultwarden, WordPress) and four infrastructures, with their settings, their secrets and
  their databases. Later versions with the data copied first, back to the version before
  with its data, and taken away without anything left.
- Services and plugins of others: signed, by the publishers named in `hostrix.toml`, read
  before they are accepted (`hostrix service publish`, `hostrix plugin publish`,
  `hostrix plugins bring`).
- Plugins: a channel of alerts can be a program written by others. Its package
  is signed by a publisher named in the configuration, what it may do is read
  then approved by an administrator, and it runs in a sandbox with no network:
  hostrixd makes its requests, only to the hosts approved, and adds the secrets
  it never sees. A key, a plugin or a version can be revoked, and all of it is
  audited. `hostrix plugins` installs them, `hostrix plugin` helps to write one
  (`examples/plugins/ntfy`). None runs until `[plugins] enabled = true`.

### Several servers

- Applications run on the nodes of a cluster: `[placement] nodes = true` in
  their `hostrix.toml`, with labels if needed. What was built is sent and
  checked, the instances are spread, watched and measured there, the proxy
  reaches them through the connections the nodes open. They move when their node
  is lost, at the same address. Containers stay on the server.
- Nodes (`[cluster] listen`, `/v1/nodes`): registered with their certificate
  and protocol key given once, welcomed when they speak a common version and
  are not revoked, their capacity and instances followed by heartbeats, lost
  when silent past `heartbeat_timeout_secs` and back at their next heartbeat
  (`node_changed` events), revoked at once.
- `hostrix-node`, the program of the remote nodes (in the archive, with its
  systemd unit and its software bill of materials): it dials out to the
  Control Plane with its enrollment, sends its heartbeats with what the
  machine has free, runs what it is asked with the same runtime as hostrixd
  (shared, not copied), connects again by itself, stops when refused.
- Placement over the nodes, every check made before a node is asked
  anything: secrets set, volumes kept on their node, labels matched, room
  for memory, CPU and ports; otherwise spread to the roomiest nodes, every
  reason given when nowhere fits. Nodes drained, held out after an incident
  until reintegrated, labelled (`/v1/nodes/:name/…`);
  `POST /v1/apps/:id/placement` says where instances would go.
- A node goes on without the Control Plane: the instances it was told to
  keep are journaled on its disk and started again if it restarts alone; its
  events are queued (append-only, bounded, losses said); connected again it
  sends what it runs and its events, published once and acknowledged.
- Mutual TLS between the Control Plane and its nodes (TLS 1.3): an
  authority per cluster issues each node a certificate of its own and can
  revoke it (a signed revocation list, checked at each connection); each side
  proves who it is, a node speaks only for itself, and dials out (no
  administration port on the nodes).
- The Control Plane sends its commands to a node through the connection the
  node opened (`Registry::command`, answered or timed out); a cluster
  simulated on one machine (three `hostrix-node` programs) is tested: spread,
  one killed and lost, the others untouched, back and held out, reintegrated.
- The protocol between the Control Plane and its nodes
  (`hostrix-agent-protocol`): length-prefixed frames, each message numbered
  in its session and authenticated (HMAC-SHA256, checked before its body is
  read), never taken twice nor out of time, versions agreed at the hello,
  messages of a newer peer read as unknown. Fuzzed.
- Several regions: the page **Regions** of the dashboard and `hostrix regions`
  (the machines, what they are made of, what they have free, a region drained
  for a maintenance); an application chooses its regions, the countries its
  data stays in, and what keeps its instances apart (`[placement] regions`,
  `countries`, `spread`); a region none of whose nodes answers is said lost, and
  its instances start in another one allowed.
- The base of HOSTRIX Ultimate Cloud: regions and availability zones
  (`/v1/regions`), one model for every resource of the cloud with a version,
  requests sent twice done once (`Idempotency-Key`), conflicts said (409), and
  quotas by organisation (`/v1/organizations/:org/capacity`). One server is the
  region `local` by itself: nothing to set, nothing changes for what runs on it.
- A region can be a whole HOSTRIX of its own, joined to a global server
  (`[region]`, `hostrix clusters`, the Regions page). The global one sees what it
  runs and what happens there, and has it deploy, restart or scale. Cut off, the
  region goes on alone, then says what happened; an order is done at most once, and
  refused when the region changed in between. The link is mutual TLS 1.3, opened by
  the region: no port to open on its side.
- HOSTRIX itself can be on three servers, or five (`[quorum]`, `hostrix quorum`, the
  Regions page): one leads, the others have the same state, and one of them goes on
  within about ten seconds when it is lost. What the API confirmed is never lost. Never
  two lead at once, and the nodes and the regions do not obey one that led before.
  The applications of the nodes go on meanwhile, and nothing is built again: the
  builds are copied to every server.
  `hostrixd --quorum-alone` goes on with the last one left.

### Installing and moving

- HOSTRIX installs on a VPS of any provider: Debian, Ubuntu, AlmaLinux, Rocky
  Linux, RHEL, Fedora, Amazon Linux, openSUSE, Arch Linux… Its programs start
  from glibc 2.28 on, the installer uses the packages of the system, and
  `HOSTRIX_ANY_OS` is no longer needed.
- HOSTRIX runs on Linux ARM64 too: `hostrix-linux-aarch64.tar.gz`, built and
  tested on a machine of that architecture, with the same filter of system
  calls around the builds. One signed `RELEASE` covers both archives. A cluster
  has only one architecture: a node of another one is refused.
- `hostrixd --move-out` and `HOSTRIX_MOVE_IN` move a whole server to another VPS,
  in one folder sealed under a passphrase, with `hostrix.env` and the key of the
  GitHub App.
- HOSTRIX publishes its own dashboard, its API and the webhooks of GitHub at
  `api.public_url`, in HTTPS, through its proxy (`HOSTRIX_DOMAIN` at
  installation): no tunnel, no other proxy, a phone is enough. Each client is
  counted by its own address there, and no application can take that name.
- `hostrix`, the command line, is installed on the server and updated with it.
- `/etc/hostrix/hostrix.env`: the secrets of the configuration, kept out of
  `hostrix.toml`. The service, the agent, `--doctor` and the updates read it.
- An update of HOSTRIX is signed (Ed25519, `[updates] public_keys`), and done in
  order: what does not go together is refused first, the server is backed up,
  the nodes of the cluster are updated one after the other, then this server. A
  node goes back to its program when the new one does not work, and the update
  stops there. `hostrix updates` and `GET /v1/updates` say how it went.
  **Before updating**: `[updates] auto = true` now needs `public_keys`, and a
  release nobody signed needs `--allow-unsigned`.
- `hostrixd --doctor` examines the server and says what is wrong with what
  to do about it: configuration, permissions, ports, systemd, Docker, disk,
  database, certificates, backups, the agent and the nodes, versions. It
  works with hostrixd stopped, changes nothing, holds no secret (`--json`
  for a program; exits 1 on a problem).
- After a restart of the server, the applications start again two for each
  processor at once, instead of four.

### Backups and restores

- The backups that are kept are proved to restore, not only the one just made:
  every week (`[backups] check_every_hours`), one backup of the server and one
  of each application is restored aside from each destination, all of them in
  turn. One that does not restore is an alert before the day it is needed.
- One application, or one of its volumes, is restored without touching the
  others, from its own backups or those of the server: `hostrix backups <app>
  restore`, `POST /v1/apps/:id/backups/restore`, or, hostrixd stopped,
  `hostrixd --restore-backup <name> --into <app>`. What is replaced is backed
  up first, and what runs of the application is started again.
- An application may have a backup policy of its own: how often, a short
  retention (the newest) and a long one (the last of each day, week and
  month), and the destinations it names. `hostrix backups <app>`,
  `GET/PUT/POST /v1/apps/:id/backups`; late or failed ones are alerted and
  made again. `[backups]` takes `keep_daily`, `keep_weekly`, `keep_monthly`
  for the backups of the server, and more destinations
  (`[[backups.destinations]]`).
- What may be lost (RPO) and how long a restore may take (RTO) are objectives,
  of the server (`[backups] rpo_hours`, `rto_minutes`) and of each application
  (`hostrix recovery <app> --rpo --rto`). They are measured on the backups and
  the restores that really happened, held in the report and in
  `GET /v1/recovery`, and a check of the health when they are not met.
- The dashboard has a *Backups* tab for each application: how they go, what
  would be lost, making or checking one now.
- Copies elsewhere (`[copies]`, `hostrix copies`): the disks of the machines, the disks apart
  and the buckets, sent to the destinations of the backups, another HOSTRIX among them. Only
  what changed leaves, encrypted; the newest copy is read again, whole, on its own; what is
  altered is mended from it. One command, or a page, puts one back, on a new server too.
- Migrations in two steps, expand then contract: a new version only adds to
  the database, so going back to the previous one stays possible; only a
  later change that removes keeps an older HOSTRIX from starting.

### The dashboard, the command line, the API

- The whole cloud from a phone: the first account is made in the browser, with the link
  the installation ends with (`hostrixd --setup-link`); one page for all that waits for an
  answer (`hostrix approvals`); an application deployed, brought back, scaled and set; an
  incident taken by someone, with what they say of it (`hostrix incident`); the
  organisations, the journal, the plugins, the updates, one's own account; every region in
  one view, down to the server of each. Without the network, for who asks for it, what was
  read stays readable a week on their device, and nothing is done.
- The dashboard has pages for the nodes (drain, reintegrate), the alerts
  (incidents, channels, a test), the runtimes and NUAGE; one search field for
  everything; favorites; restart or deploy of several applications at once; a
  light mode; English, French and Spanish; and it can be installed like an
  application, opening without the network (nothing the API answers is kept).
  New routes: `GET /v1/runtimes`, `GET /v1/database`.
- `hostrix`, the command line (`apps/hostrix-cli`, in the release archive):
  `login` and `logout` (a token of its own per computer, the password never
  kept), several servers (`servers`, `use`, `--server`), applications,
  `deploy --wait`, `rollback`, `logs -f`, domains, `status`, `incidents`,
  `nodes`, `report`, `doctor`, `api` for any route; `--json`, an exit code
  per kind of failure, completion for bash, zsh, fish, elvish and powershell.
  `hostrixd` no longer takes `HOSTRIX_API_URL`, `HOSTRIX_API_TOKEN` and
  `HOSTRIX_PASSWORD` for settings.
- Live over WebSocket, beside the events (builds, deployments, alerts, the
  nodes of a cluster): the logs of an application as it writes them
  (`GET /v1/apps/:id/logs/live`, with `tail`, `q`, `instance`, and `after` to
  go on after a disconnection without losing a line), the measures of the
  server (`GET /v1/metrics/live`) and of an application
  (`GET /v1/apps/:id/metrics/live`). Signed with the header or a ticket,
  checked again every minute, closed when the access ends.
- `hostrix-sdk`, the Rust client of the API: sign-in and tokens,
  applications, deployments, releases and rollbacks, logs, status, incidents
  and reports, domains, nodes. Typed answers checked against `openapi.json`,
  refusals with their code, no redirect followed with the token, no plain
  HTTP beyond this machine unless asked.
- The API under `/api/v2/` too, beside `/v1/`: the same routes, checked to
  answer the same, with its own OpenAPI document (`/api/v2/openapi.json`).

### Watching

- One detection for every kind of trouble (`GET /v1/status`): beside the
  processes, certificates, backups and disk, now the answers of the
  applications, the connections, memory, processors, the proxy and its routes,
  corruption (read again every day) and lost nodes; each check says its kind and
  since when.
- The history of incidents (`GET /v1/incidents`, `GET /v1/incidents/:id`): what was
  seen, measured and logged, the diagnosis, the repairs, how each one ended and
  how long it took; even a crash loop taken back within seconds.
- Policies for repairs (`[healing]`): for each kind of fault, whether HOSTRIX
  repairs by itself, asks a person (`GET /v1/repairs`, `POST /v1/repairs/:id`) or
  only alerts, with how sure, how long, how many times. What may lose data is
  always asked.
- The repairs themselves: an application started again (also by hand,
  `POST /v1/apps/:id/restart`), taken back, built again, or left in quarantine;
  certificates, backups and routes made again; old builds deleted once allowed; a
  damaged database put back from its snapshot, once an owner agrees.
- Alerts of your own over a duration (`[[alerts.thresholds]]`): a measure of
  the server (`cpu_percent`, `memory_percent`, `disk_percent`) or of an
  application (`cpu_percent`, `memory_mib`, `error_percent`, `p95_ms`) that
  stays at a level for so many minutes alerts once, and says when it is over.
  A report of the last days to take away (`GET /v1/report`), as JSON,
  Markdown or CSV: what each application used, and the incidents.
- An alert goes to every channel at once: one that does not answer no longer
  holds the others back. The address of a webhook, which is a secret, is no
  longer in the error of a delivery.
- Distributed tracing: every request the proxy forwards is in a trace (W3C
  Trace Context). A request that comes with a `traceparent` stays in its
  trace, the application receives one naming the span of the proxy, and the
  answer says the trace in `traceresponse`. The spans recorded are kept in
  memory (`GET /v1/apps/:id/traces`), a trace is answered with the lines of
  the logs that name it (`GET /v1/apps/:id/traces/:trace`), and they are
  exported to an OpenTelemetry collector (`[tracing] otlp_endpoint`, OTLP
  over HTTP).
- The proxy counts the requests for each application, with nothing added to
  the application: requests per second, time to answer (p50, p95, p99), share
  of errors (5xx, and those no instance answered), availability, requests
  under way and upgraded connections. Kept every 15 seconds for a day
  (`GET /v1/apps/:id/traffic`), shown in the Metrics tab of the dashboard.
- What each application uses is kept over the days: its CPU, memory,
  instances, volumes, network and requests are added up hour by hour in the
  database (`[metrics] keep_days`, 90 by default), survive a restart, and are
  answered by the hour or by the day (`GET /v1/apps/:id/usage`); the last 7
  days are shown in the Metrics tab of the dashboard.
- A push is never forgotten: past a thousand events waiting (some hundreds of
  repositories pushed at once), those a deployment was to be made of could be
  lost without a word. What has work to do now gets every event.

### Costs and advice

- What each application, machine, database, disk and bucket uses, day by day, for the server
  and each organisation, kept once it is gone (`hostrix consumption`): the backups too, and
  the bytes exchanged with the visitors.
- What it costs (`hostrix billing`, and the page Billing): prices from a day on, by kind of
  thing; plans, credits and discounts; invoices that no longer change, as CSV, Markdown or a
  page to print; where the month is going, budgets that are told of; and a check that what
  was counted adds up.
- What could be better is recommended (`hostrix recommendations`, and the page
  Recommendations): what is given too much, what will soon lack, instances all in one place,
  a day that cost far more, what keeps breaking, what nobody uses. Each says why, how sure it
  is, what it risks and costs, how to go back. Nothing is done before a person approves it,
  as they read it; then it is said whether it held.
- Resource intelligence: HOSTRIX keeps what each instance took by itself,
  by environment and hour, and says where an environment is given more than
  it needs (or nearly reaches what it is given), what to give it instead and
  what that frees on the server (`GET /v1/apps/:id/environments/:env/advice`,
  `GET /v1/advice` for everything at once). Nothing is applied by itself:
  `POST …/advice/apply` applies the advice named, as a scale by hand, and
  refuses when it is no longer the one that was read. Audited.
- Before deploying: where the needs are going (`hostrix forecast`), what it would cost
  (`hostrix estimate`), what a node lost or added would change (`hostrix simulate`).

### Accounts and access

- Organisations (`/v1/organizations`): projects that group applications,
  members and roles on an organisation or a project, invitations accepted
  with a token (by an account, or by making one), and quotas: applications,
  projects, members, and the instances of an environment. An application is
  made in a project (`POST /v1/apps` with `organization` and `project`) or
  moved into one (`PUT /v1/apps/:id/project`).
- Three more roles, `operator`, `security` and `billing`, and `guest` for who
  holds nothing by themselves. A role can be given on one application or on
  one of its environments (`/v1/apps/:id/access`); every route of an
  application checks the permission there, and the lists (applications,
  status, incidents, repairs, live events) show what one may see.
  `GET /v1/roles` lists the roles and the permissions, each one an action on
  a resource; `POST /v1/users/:id/lock` locks a user out.
- Signing in with a provider (OpenID Connect: Google, GitLab, Keycloak,
  Microsoft Entra…), beside the password: `[oidc]`. The account must exist; its
  second factor is still asked. The dashboard shows the button.
- Programs have accounts of their own (`hostrix service-accounts`): keys that always end,
  or none at all, for a CI that proves who it is (`hostrix exchange`, GitHub Actions, GitLab…).
- API tokens limited to a role, to an application, an environment, a project.
- Rules of access (`hostrix access-rules`): from where, at which hours, with a second factor,
  from a session just opened. `hostrixd --suspend-access-rules` for whoever locked themselves out.
- An application reserved to its people (`[access]` in `hostrix.toml`): the proxy asks at each
  request who comes, sends them to sign in to HOSTRIX, and tells the application who it is,
  signed. Programs show a key; what is said public stays open.
- Sessions and devices are listed and ended one by one (`/v1/me/sessions`,
  `/v1/me/devices`), the password changes through the API (`/v1/me/password`),
  and a lost second factor is reset by an admin or with
  `hostrixd --reset-two-factor`.

### Security

- **Security**: the sandbox of the builds no longer shows the sockets of the
  system. The command of a build could reach that of Docker, which is as good
  as root, even with the network cut.
- The keys of the server (`hostrix keys`): what each protects and how old it is; the master
  key of the secrets replaced without stopping anything, by itself if asked (`[keys]`), the one
  before kept for the backups made with it.
- The certificates of the nodes are renewed over their connection (they ended after a year),
  and the authority that signs them, and those of the regions, is replaced with nobody left
  out (`hostrix keys rotate nodes`), by itself a year before it ends.
- What the applications are made of: at each build the libraries of the lock files are kept;
  the vulnerabilities known in what runs are looked up each night if asked
  (`[security] vulnerabilities = "osv"`), told once, accepted for a reason and a time
  (`hostrix vulnerabilities`, the Security tab).
- The bill of materials of a build (`hostrix sbom`, CycloneDX) and its signed provenance
  (`hostrix provenance`, SLSA).
- One place for every audit log: sent as it is written, signed, to an address of yours
  (`[audit] forward_url`), with those of the regions that give theirs (`[region] audit`).
  `hostrix audit` reads them.
- What the installation asks of itself (`[compliance]`): second factor, age of the keys,
  backups, vulnerabilities, audit log sent outside; checked each night, kept in the audit
  log (`hostrix compliance`). A build that would bring a vulnerability can be refused.
- What people and programs never do is told, as the audit log says it: guessed passwords,
  sign-ins from a new place, many things removed, a program that does something new
  (`hostrix anomalies`). Nothing is stopped, nothing leaves the server.
- Security incidents: opened by what is critical or by hand, with what could contain them
  (sign out, revoke the tokens, lock the account), done once someone allows it
  (`hostrix security-incidents`).
- The audit log is copied apart from the database: files of their own next
  to the backups, only ever added to, sent to every backup destination
  encrypted and never deleted with the old backups
  (`hostrixd --audit-copies`, `--fetch-audit-copy`). The log is checked
  against its copy at each start, every day, by `--check-integrity` and by
  `GET /v1/audit/integrity`: entries removed, a log rewritten or a database
  put back from an older backup are found, and the copy is kept whole aside.
- Every route of the API that changes something leaves an entry in the audit
  log, said for each in the API description (`x-hostrix-audit`); a route
  that forgot would get one all the same (`api.change`). New entries:
  `github.push`, `github.pull_request` and `github.release` for each
  application concerned (a deployment is traced back to who pushed),
  `alerts.test`, `audit.copy.restart`.
- Secrets: a history that outlives the versions
  (`GET /v1/apps/:id/secrets/:name`), an earlier value set again without
  leaving the server (`…/restore`), and revocation (`…/revoke`): the value
  of a version is erased for good, a secret whose current version is revoked
  is given to nothing, and the answer names the environments whose instances
  still hold it. The logs of an application hide the secrets its instances
  were given; a credential written in `[env]` of `hostrix.toml` is refused;
  an artifact that holds a secret of its build is refused; hostrixd and the
  instances write no core dump.
- Applications can be kept apart on the internal network
  (`[network] between_apps = "restricted"`): an application learns and reaches
  only its own instances and the applications it was given
  (`/v1/apps/:id/network`, a link takes managing both applications, either
  side takes it back; audited). With the firewall on, `hostrix-agent` has the
  kernel refuse the rest, in a table of its own (`inet hostrix_apps`): a
  native application is known by the Linux user of its instances
  (`native_isolation = "systemd"`), a container by its address, and containers
  join a network where they do not reach each other directly.
- The firewall changes without ever leaving the server worse than it was: the
  kernel checks the new rules first, they are applied in one transaction, read
  back, and the rules before are put back when they do not hold. With
  `[firewall] confirm_secs`, a reload that changes what comes in waits for
  `hostrix-agent --confirm-firewall`, and returns to the rules before when
  nobody confirms.
- The ports of the applications, of their services, of the databases and of the
  SSH of the machines are set aside in the kernel: no outgoing connection of the
  server can take the port of one starting again. Those of the databases of a
  node are below the ones Linux gives (`--database-ports`, 22000-22099).

### Fixed

- An application in a container could not write in its volumes when hostrixd has
  no privilege, as it is installed. The container now runs as the user of its volume.
- An application deleted stops at once, and is routed no more: until now what ran went on
  until the next start of `hostrixd`. What the applications in containers write is in their
  logs, as for the others, and Docker keeps 30 MiB of it for each at most.
- A restore no longer empties a volume before it is sure of what takes its
  place: each one is unpacked beside, then exchanged at once; its files keep
  their owner when hostrixd may give them.
- Two backups never freeze the same application at the same time any more.
- For five minutes after an update, a browser could open the dashboard with files of
  two versions; and a page said the network failed until it was opened again, once the
  network was back.
- After a restart of a server with cloud-init (Ubuntu), hostrix-agent, and with it the
  applications kept apart by systemd, might not start: a circle in the order of the services.
- With `native_isolation = "systemd"`, the logs of the applications are read
  (systemd made their files for root alone), from a folder hostrixd cannot
  change, and the user of each has a name for
  the programs that ask (`libnss-systemd`, on Debian and Ubuntu).
- The folder of the keys is for hostrixd alone from the first start; at most
  sixteen repositories are fetched at once (half the memory at the peak of a
  hundred deployments); a repository that cannot be read says why.
- The certificates of the local authority say whose key signed them and that they
  are for a server: strict clients (iPhones, recent versions of Python) take them.
- The service of hostrixd no longer takes back what the sandbox and the limits
  of the builds need (`ProtectControlGroups=`, `ProtectKernelTunables=`): the CI
  now tries them under systemd with what the unit says.
- The digest of a release changed with the version of HOSTRIX that showed it.
- The HTTP health check reads the whole answer: an application that writes it in
  several parts no longer finds its connection cut, nor says so in its logs.
- An instance that stops at its start fails the deployment at once, instead of at
  the end of its grace.
- An application that speaks HTTP/1.0 no longer closes the connection of
  its visitors at each request.
- The deployments of production no longer delete the artifact another
  environment runs; `--restore-snapshot` puts the database back as it was when the
  snapshot is damaged too; one instance crashing in a loop beside others that work
  is a warning, not a failure of the whole application.
- An application whose instances are all unhealthy is critical, not a
  warning; a restart of HOSTRIX no longer alerts for applications still starting
  again.
- A domain whose certificate is missing no longer redirects to a page
  that cannot open; one wrong certificate no longer keeps the others from being
  served at start; switching a route to HTTPS no longer undoes a deployment made
  at the same moment.
- Opening the database waits up to two seconds for the one who just had it.
- The shield of the API no longer takes, once in some twenty thousand, the
  random key of a WebSocket for an attack.
- A stop asked at the very moment hostrixd said it was ready ended it
  at once, without its clean stop; the signals are now listened for first.
- On a new server, the first build in the sandbox failed (a folder of
  the caches not made yet).

### How it is made

- Proved every night or at every change: a global server and its regions under load and
  losses, a server lost with all it had put back elsewhere, the data of each published
  version opened by this one, every route tried on the things of another organisation, and a
  year of invoices compared to the cent with an accountant's.
- The whole recovery is proved on real processes behind the real proxy: a release
  that hangs taken back alone, or once a person agrees, and a crash loop with
  nothing behind left to a person.
- The database through a whole life, in one test: encrypted, migrated,
  written, a failed transaction leaving nothing, a backup, the process killed
  while it writes, every acknowledged write found again with sound pages, then
  the backup restored on a new server.
- Load tests: a hundred, then a thousand applications on one server, their
  measures against limits, every night (`tools/load.py`,
  `tools/load_report.ry`).
- At startup, what HOSTRIX relies on in NUAGE and MEMOIRE (encryption, a
  wrong key refused, durability, transactions, integrity check, encrypted
  backups) is checked on a database of its own; an engine that lacks it is
  refused, saying what is missing, and the versions are in the journal.
- A stronger CI: the documentation built with every warning an error (four
  broken links fixed), a scan for secrets, the software bill of materials of
  `hostrixd` and `hostrix-agent` (CycloneDX), and every night ten minutes of
  fuzzing per target and the new RustSec advisories.
- A version is published only when it meets its conditions
  (`tools/release_check.ry`): newer, its notes and its tasks complete, the last
  night green, its files signed, no secret found in the repository.
- Runtimes asked through an interface (`RuntimeProvider`): a structured
  request (runtime, versions, tools, platform, isolation) and a structured
  report (version, place, checksum, installed now or already there, what
  does not fit), written in the build log.
- Control Plane and Data Plane apart: the deployment engine reaches the
  instances only through the `DataPlane` interface, this machine being the
  node of the single-node mode (`LocalNode`).
- `hostrix-contracts`: the model, the events and the interfaces between the
  layers leave `hostrix-core`, which keeps the errors, the identifiers, the
  clock and the secrets; two unused interfaces removed.
- The architecture checked on every run: no crate uses a layer below its
  own, and no dependency, tests included, forms a cycle.
- The crates reviewed (`docs/architecture/crates.md`): each one's layer,
  dependencies and dependents, checked by a test; an unused configuration
  type removed from `hostrix-core`, outdated descriptions rewritten.
- The documentation has three more subjects, in each language: the architecture,
  several servers, and how to come from 0.1.0.
- `hostrix-mobile-core`, what the iOS and Android clients will share: one
  state, its actions, several servers, a token of its own per device kept in
  the safe of the device and replaced before it ends, the last answers kept
  on the screen without the network. The clients themselves are not made yet.
- HOSTRIX hosts its own site: the `hostrix.toml` at the root of its
  repository deploys `site/` (Rythme served by Facile).
- HOSTRIX is private: a proprietary license (`LICENSE`), all rights reserved.

## 0.1.0 — 2026-12-21

The first published version: the whole journey of an application, from a
GitHub repository to HTTPS, on one Linux server. Not 1.0 yet: it has not run on
a real VPS (roadmap 18.4).

### Applications

- Push to GitHub, and HOSTRIX deploys: the GitHub App, its webhooks checked,
  the repository fetched in pure Rust (branches, commits, submodules, LFS,
  private repositories), its `hostrix.toml` read.
- Detection of the project and an explained choice: Rust, Node.js, Python, Go,
  PHP, Ruby, Java, .NET, static sites, Rythme and Facile, Dockerfiles,
  monorepos.
- Runtimes installed at the version the project asks for, checksums verified;
  dependencies cached by lockfile.
- Builds in steps with a live log, one buildpack per language, a queue,
  cancellation, versioned artifacts.
- Native processes or containers (the Docker API over its socket), chosen per
  application, explainable, switched without losing the configuration.
- Deployments in 19 observable steps, without interruption: the new instance
  passes its health checks before it replaces the old one; numbered releases,
  rollback in one action, automatic return to the last healthy release.
- Before building, the server is checked: free disk, memory of the new
  instances, ports. A deployment that cannot fit is refused and says why.
- Secrets sealed by envelope encryption, rotated, masked in logs.

### Traffic

- A reverse proxy (HTTP/1.1, HTTP/2, WebSockets, compression, limits),
  reloaded without dropping a connection.
- Let's Encrypt certificates (ACME), renewed on their own; custom domains with a
  DNS check, automatic subdomains.

### Data

- Persistent volumes with quotas, consistent snapshots.
- Scheduled, encrypted backups with retention, on disk or on Cloudflare R2;
  each backup holds the configuration and the keys (sealed by a passphrase)
  and a SHA-256 manifest checked before any restore; a restore onto a new
  server needs only the passphrase.
- Damaged data detected at startup (database, audit log, volumes);
  `hostrixd --check-integrity`, `--restore-snapshot`.

### Operations

- Logs (search, rotation, live), metrics of the server and of each
  application, monitoring, alerts by e-mail or webhook.
- The dashboard: Egui compiled to WebAssembly, served by `hostrixd`, usable on
  a phone.
- One-command installation on Debian 13 and Ubuntu 26.04 LTS.
- `hostrix-agent`: an nftables firewall (22/80/443, SSH protection with
  escalating bans) and the update of HOSTRIX itself, without interruption,
  put back if the new version does not answer.

### Security

- Builds jailed: Linux namespaces, seccomp, a read-only system, the network
  cut on demand, limits of processor, memory, processes and disk in cgroups
  delegated by systemd.
- Dependencies audited (`cargo audit`, `cargo deny`), inputs fuzzed (webhooks,
  manifests, API), load and failure tests (power cut, full disk, crash).
- Documentation in English, French and Spanish (`docs/`).
