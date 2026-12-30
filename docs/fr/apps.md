# Applications

[Documentation](README.md) · [English](../en/apps.md) · [Español](../es/apps.md)

## D'un push à une application en ligne

1. **Créez** l'application dans le tableau de bord (ou `POST /v1/apps` avec
   `{"name": "boutique"}`) : un nom en lettres minuscules, chiffres et tirets.
2. **Liez** son dépôt et sa branche (`PUT /v1/apps/:id/repository`). La page
   **GitHub** du tableau de bord fait les deux d'un coup, et déploie : un dépôt
   de votre App GitHub ([la relier](install.md#relier-github)), ou n'importe quel
   dépôt [par son adresse](install.md#un-dépôt-dailleurs).
3. **Poussez**. GitHub appelle `/v1/webhooks/github` (la livraison est vérifiée
   avec le secret du webhook, et jouée une seule fois) ; HOSTRIX récupère le
   commit et :
   - **détecte** la pile (Rust, Node, Deno, Python, Go, PHP, Ruby, Elixir, Java, .NET,
     Rythme, un site statique ou un Dockerfile), ou lit `hostrix.toml` ;
   - **vérifie** que le serveur peut l'accueillir : le disque libre (`deployments.min_free_disk_mib`), la mémoire des nouvelles instances (`run.memory_mib` × `run.instances`, 128 Mio chacune si rien n'est dit), les ports ; sinon, il s'arrête là et dit ce qui manque ;
   - la **construit**, isolée, dans les limites de `[builds]`, et lance les
     tests si le manifeste le demande (un échec arrête le déploiement) ; au
     plus `builds.max_parallel` constructions à la fois, les autres attendent.
     Les mêmes fichiers (le même arbre git) avec les mêmes réglages ne sont
     construits qu'une fois : un redéploiement, ou un retour en arrière,
     réutilise l'artefact, une fois vérifié. Ce qu'elle a téléchargé est gardé
     pour la suivante, pour cette application seulement, et à part pour chaque
     aperçu ;
   - **démarre** la nouvelle version à côté de l'ancienne, attend qu'elle soit
     en bonne santé, **bascule** le trafic, puis arrête l'ancienne : aucune
     requête n'est perdue ;
   - **route** `<nom>.<domains.base>` et les domaines personnalisés vers elle,
     avec un certificat quand `proxy.acme_email` est donné.
4. Suivez-le en direct dans le tableau de bord : chaque étape, ses journaux,
   son issue.

Une version qui ne devient jamais saine ne reçoit pas le trafic. Une version qui
plante en boucle une fois en ligne est remplacée par la précédente
(`deployments.auto_rollback`). Toute version peut être remise à la main :
`POST /v1/apps/:id/rollback` avec `{"version": 3}`.

## Modèles

Des projets prêts à déployer : une API en Rust (axum), Node.js, Python (Flask
et gunicorn) ou Go, un site PHP, un site statique, une application Facile et une fonction en Rust.
Chacun écoute sur `$PORT`, répond à `/health` et s'arrête proprement.
`hostrixd --template list` les liste, `hostrixd --template rust-api ./api` en
écrit un dans un dossier vide ; `GET /v1/templates` et
`GET /v1/templates/:name` les donnent avec leurs fichiers. Poussez-en un dans
un dépôt, liez le dépôt à une application : il se déploie tel quel.

## Natif ou conteneur

Chaque application tourne en natif (un processus du serveur, en `hostrix`, avec
des limites) ou dans un conteneur Docker (`HOSTRIX_DOCKER=1` à l'installation).
La détection choisit ; `[app] mode` dans le manifeste ou
`POST /v1/apps/:id/mode` décide.

Un Dockerfile est cherché à la racine du projet, puis là où le dit son
`compose.yaml` si rien d'autre n'est reconnu ; `build.dockerfile` en nomme un
autre. Il est construit tel quel, avec les limites de `[builds]`. S'il a besoin
de BuildKit (`RUN --mount`, `COPY --chmod`, `<<EOF`, `TARGETARCH`…), il faut aussi
le client de Docker et son module `buildx`, que l'installation met avec Docker. Ce
que `--mount=type=cache` garde est propre à l'application, et `# syntax=` ne peut
nommer que `docker/dockerfile`, lu avec le BuildKit du serveur.

Un changement de runtime est vérifié d'abord et refusé, avec toutes les
raisons, quand l'application ne pourrait pas tourner (pas de moteur de
conteneurs ; un Dockerfile à elle passant en natif) ou que ses données seraient
en danger : des volumes ne passent jamais en natif, rien n'est migré, et une
application qui garde des données demande `[backups]`. Le serveur est
sauvegardé, puis le commit en service est redéployé dans le nouveau mode ; la
version d'avant tourne jusqu'à ce que la nouvelle soit en bonne santé, et le
mode revient si quoi que ce soit échoue.

## Environnements d'exécution

Une application native tourne avec les versions d'environnement qu'elle
demande (`.nvmrc`, `.python-version`, `go.mod`, `.facile-version`,
`.rythme-version`…). Celles du serveur servent quand elles conviennent ;
sinon HOSTRIX installe lui-même Node.js, Python, Go, Rust, Java (Amazon
Corretto), Maven et Gradle, .NET, Bun, Deno, Rythme et Facile, depuis là où ils sont
publiés, la somme de contrôle vérifiée avant toute extraction (et, pour Node.js, sa liste de sommes signée par
l'un de ses publieurs, dont HOSTRIX porte les clés), dans `data_dir/runtimes`,
puis les réutilise. Une version les garde en tête de son `PATH` ; restaurée sur
un serveur neuf, elle est reconstruite. Un autre environnement manque (PHP,
Ruby, Elixir) : un conteneur ([`[runtimes]`](configuration.md#runtimes)), depuis
l'image officielle du langage. Celle de PHP reçoit de quoi joindre MySQL et,
avec un `composer.json`, PostgreSQL, `bcmath`, `intl`, `pcntl` et `zip`, ainsi
que les extensions que lui ou ses paquets demandent (`"ext-redis": "*"`).

Un projet JavaScript plus ancien ne demande souvent aucune version, et ses outils
ne marchent pas avec le Node.js le plus récent : webpack avant 4.47 (et 5 avant
5.61), node-sass, et Next.js avant 13. Le fichier de verrou dit lesquels il a :
HOSTRIX prend alors le dernier Node.js avec lequel ils marchent, et dit pourquoi
dans le journal de la construction. Ces versions (16, 14…) ne reçoivent plus de
corrections : mettez le projet à jour quand vous le pouvez. Une version que le
projet demande l'emporte (`.nvmrc`, `engines`). De même, pnpm est celui qui lit le
fichier de verrou du projet.

De même pour Python : un paquet écrit en C ou en Rust (numpy, pandas, Pillow,
psycopg2-binary…), figé à une version plus ancienne, n'a rien de prêt pour un
Python plus récent. HOSTRIX lit le fichier de verrou, ou `requirements.txt`, et
prend le dernier Python avec lequel ils marchent tous, sauf si le projet en
demande un (`.python-version`, `runtime.txt`, `requires-python`).
`pkg_resources`, avec lequel démarrent Gunicorn 20 et d'autres de son époque, est
apporté quand il est demandé.

Et pour les autres, quand le projet ne demande pas de version exacte : Ruby est le
dernier qu'acceptent les gems toutes prêtes de `Gemfile.lock` (nokogiri, ffi,
grpc…) et pour lequel Rails a été fait ; PHP, le dernier qu'acceptent tous les
paquets de `composer.lock` et pour lequel Laravel a été fait ; Rust, 1.79 avec un
`time` d'avant 0.3.35 ; Java, la dernière version à long terme sur laquelle marche
le Gradle du projet.

Une application peut appeler des programmes du système (FFmpeg, Chromium,
Tesseract…) ou être compilée avec ses bibliothèques (OpenSSL, PostgreSQL, MySQL).
HOSTRIX sait ce que demandent les dépendances courantes (Puppeteer, Playwright,
`fluent-ffmpeg`, WeasyPrint, `mysqlclient`, `image_processing`, `openssl-sys`…) ;
nommez les autres dans `app.packages` de `hostrix.toml`, ou dans un `Aptfile`, par leur
nom de paquet Debian ; `nixpacks.toml` et `railpack.json` sont lus aussi. Ils sont
installés dans l'image. HOSTRIX n'installe rien sur le serveur lui-même : s'il lui
en manque un, l'application va dans un conteneur, ou, sans moteur de conteneurs, le
journal dit quoi taper (`apt-get install ffmpeg`). `packages = []` arrête tout cela.
Dans un conteneur, Chromium ne peut pas isoler ses propres pages : Puppeteer doit
être lancé avec `--no-sandbox`, et seulement pour des pages de confiance.

Une application peut faire un travail qu'aucun visiteur n'attend : Sidekiq, Celery, les
files de Laravel, un planificateur. Nommez ces processus dans un `Procfile`, ou dans
`[workers.NOM]` de `hostrix.toml`. Ceux du `Procfile` dont le nom le dit (`worker`,
`queue`, `clock`, `scheduler`, `sidekiq`, `celery`…) démarrent seuls ; le journal du
déploiement cite les autres. Ils font tourner la même version que les instances web,
avec les mêmes variables et `HOSTRIX_PROCESS`, leur nom. Un déploiement arrête les
anciens, une fois les visiteurs passés à la nouvelle version, avant de démarrer les
nouveaux : un planificateur ne tourne jamais en double, et chacun a 30 secondes pour
finir sa tâche. Celui qui s'arrête est relancé ; celui qui s'arrête sans cesse
déclenche une alerte, et le site reste en ligne. Ils tournent toujours sur le serveur
de `hostrixd`, même dans un cluster, et continuent quand l'application dort.

Une commande peut s'exécuter une fois à chaque nouvelle version, avant le démarrage de
ses instances et pendant que celles de la version d'avant répondent : une migration.
C'est le processus `release` du `Procfile`, ou `command` de `[deploy]`. Si elle échoue,
ou dure plus que `command_timeout_secs`, le déploiement s'arrête là et rien ne change
pour les visiteurs. Elle ne s'exécute pas quand une version est relancée, mise à
l'échelle ou reprise.

La préversion d'une pull request n'exécute ni cette commande ni les processus de fond,
car elle a souvent la base et les files de la production : quand elle a les siennes
(`DATABASE_URL@preview-42`), `[deploy] in_previews = true` les exécute.

Dans un conteneur, PHP 8.2 ou plus récent est servi par
[FrankenPHP](https://frankenphp.dev), à plusieurs visiteurs à la fois, et
Laravel Octane l'utilise ; les erreurs vont dans le journal, pas aux visiteurs ;
les fichiers cachés (`.env`), `composer.json` et `hostrix.toml` ne sont jamais
servis. En natif, là où PHP est installé sur le serveur, c'est le petit serveur
de PHP qui répond : pour un site très visité, préférez le conteneur
(`mode = "container"`).

Rust lie ses programmes avec le compilateur C du serveur : sans lui, un projet
Rust va dans un conteneur, et sans moteur de conteneurs non plus, HOSTRIX dit
quoi installer (`apt install gcc libc6-dev` sur Debian et Ubuntu, `dnf install
gcc` sur Red Hat et Fedora). De même pour celui qui demande une version nightly.
Un projet Java apporte Maven ou Gradle avec son « wrapper » (`mvnw`, `gradlew`) ;
sans lui, HOSTRIX les installe. De ses modules, celui qui fait l'application est
construit, avec ceux qu'il utilise.
.NET écrit les dates et les nombres comme chaque langue le fait grâce à la
bibliothèque ICU, et tous d'une seule façon sur un serveur qui ne l'a pas.

Sans version demandée, Node.js, Java et .NET sont leur dernière version à long terme,
et Python la dernière déjà corrigée plusieurs fois. Node.js a besoin de la
bibliothèque `libatomic` à partir de sa version 25 : l'installateur l'ajoute, et
un serveur sans elle reçoit la version d'avant.

Le gestionnaire de paquets est celui du projet : npm, pnpm, Yarn (à la version
de `packageManager`, sinon du fichier de verrou) ou Bun ; pip, uv, Poetry ou
Pipenv. Aucun n'a besoin d'être sur le serveur. Les paquets de Python vont dans
`.python`, dans le dossier du projet, là où `pip install --user` les met : une
commande à vous en installe d'autres de la même façon. Quand un framework Python
vient sans serveur de production, Gunicorn (Flask, Django) ou Uvicorn (FastAPI,
Starlette) est ajouté ; un `Procfile` ou `run.command` en décide autrement. Un
`package.json` à côté d'une application Laravel, Django, Flask ou Go construit
ses fichiers statiques.

Un dépôt de plusieurs paquets Node.js installés ensemble (les `workspaces` de
npm, Yarn et Bun, `pnpm-workspace.yaml`, Turborepo) est construit depuis sa
racine : ce que l'application utilise est construit avant elle, puis elle démarre
dans son dossier. L'application est celle que lance le script `start` de la
racine, sinon celle que les autres n'utilisent pas ; quand il y en a plusieurs,
`app.root` dit laquelle. Un `build.command` à vous est lancé dans ce dossier, et
décide alors de tout.

Un dépôt Nx est lu de même : ses applications sont celles de `project.json` (ou du
`nx` de leur `package.json`), Nx les construit depuis la racine, et ce qu'elles
font (`dist/apps/boutique`…) est lu dans leur configuration : Angular avec ou sans
serveur, Next.js, Vite, NestJS, Express, Fastify.

Un dépôt peut porter plusieurs applications (`backend/` et `frontend/`, `apps/*`) : créez-en
une dans HOSTRIX pour chacune, avec le même dépôt, et choisissez son dossier dans ses
réglages (*Ce qu'elle demande*), depuis le téléphone ; ou `PUT /v1/apps/:id/needs/app.root`
avec `{"choice": "modified", "value": "frontend"}`, avant le premier déploiement aussi. Ce
choix passe avant `app.root`. Chaque dossier peut avoir son `hostrix.toml` : le plus proche
de l'application est lu ; celui de la racine l'est pour les dossiers qui n'en ont pas, sauf
s'il désigne un autre dossier. Un envoi qui ne change que les dossiers des autres
applications ne redéploie pas celle-ci ; il la redéploie si le dépôt installe ses paquets
ensemble, ou si un fichier de son dossier mène à ceux d'à côté (`../commun`). Son journal dit pourquoi un
envoi n'a rien déployé (`push.left_aside`).

Un projet de simples fichiers, écrits tels quels ou produits par une
construction (Vite, Astro, Hugo…), est servi par HOSTRIX lui-même, nativement :

- `/a-propos` trouve `a-propos.html` ou `a-propos/index.html`. Un dossier n'est
  jamais listé ;
- ce qui n'est pas trouvé montre votre `404.html`. Quand `index.html` est la
  seule page, le site est une application qui lit elle-même l'adresse (React,
  Vue, Svelte…) : elle reçoit cette page, avec le statut 200 ;
- les noms qui commencent par un point (sauf `.well-known`) et `hostrix.toml` ne
  sont pas montrés ;
- un navigateur demande si un fichier a changé avant de montrer celui qu'il a
  gardé, sauf pour ceux nommés d'après leur contenu
  (`assets/index-DiwrgTda.js`), gardés un an.

Dans un conteneur, [Caddy](https://caddyserver.com) fait de même.

**Ce qu'il dit de ses adresses** est lu comme Netlify, Cloudflare Pages et Vercel le font écrire :
`_redirects` et `_headers` dans le dossier du site, `netlify.toml` ou `vercel.json` à côté. Un site
qui vient de là n'a rien à changer.

```text
/ancienne-page   /nouvelle-page        # 301 ; une page du site passe toujours avant
/blog/:annee/*   /news/:splat  302
/shop/*          /shop.html    200     # montrée, sans changer l'adresse
/api/*           https://api.example.com/:splat  200   # un autre serveur répond
/                /fr/          302  Language=fr
/*               https://www.example.com/:splat  301!  # même quand il y a une page
```

Les en-têtes de `_headers` accompagnent chaque réponse du site, et l'emportent sur ceux de HOSTRIX
(`Cache-Control` aussi). Ce qui est demandé à un autre serveur ne dit ni qui entre ni son
[identité](#réservée-aux-siens). Ce qui n'est pas compris (une condition sur un pays, une expression
régulière, `has`) est laissé de côté, et les journaux de l'application le disent à son démarrage.
Dans un conteneur, ces fichiers ne sont pas lus.

Une instance est prévenue qu'elle sert le public : `NODE_ENV=production` pour
Node.js, `RAILS_ENV` et `RACK_ENV` pour Ruby, `MIX_ENV` pour Elixir, `APP_ENV=prod` pour Symfony, `GIN_MODE=release` pour Gin, et
`PHP_CLI_SERVER_WORKERS=4` pour le serveur de PHP (combien de visiteurs il sert
à la fois). Une [variable](#variables) à vous l'emporte. En production, Rails ne
démarre pas sans sa clé : mettez `RAILS_MASTER_KEY` (le contenu de
`config/master.key`) ou `SECRET_KEY_BASE` dans les [secrets](#secrets).

**Phoenix** (Elixir) demande aussi `SECRET_KEY_BASE` (`mix phx.gen.secret`) et,
avec une base de données, `DATABASE_URL`. Il reçoit son domaine dans `PHX_HOST`,
sans quoi il envoie ses visiteurs vers `example.com` : celui qui a un
certificat, sinon le plus ancien ; votre `PHX_HOST` l'emporte. Déployez de
nouveau après avoir changé de domaine. Ses migrations s'exécutent quand vous le
demandez : `[deploy] command = "mix ecto.migrate"`. Un projet
« umbrella » est construit et démarré depuis sa racine. La version d'Elixir vient
de `.tool-versions`, `mise.toml` ou `elixir_buildpack.config`, sinon c'est la plus
récente que `mix.exs` accepte.

Elle est aussi prévenue de croire le proxy de HOSTRIX, qui dit qui demande, pour
quel nom et si c'est en HTTPS, et retire ce qu'un visiteur en prétend : Angular,
Auth.js, Spring Boot, .NET, et dans un conteneur Uvicorn et Gunicorn, écrivent
alors les bonnes adresses. Laravel, Django et Express se règlent dans leur code
(`trustProxies`, `SECURE_PROXY_SSL_HEADER`, `trust proxy`).

### Une application qui ne répond à personne

Un robot (Discord, Telegram…) n'ouvre aucun port : il suffit qu'il tourne, et continue. HOSTRIX
le reconnaît à sa bibliothèque quand rien n'indique que le projet sert aussi des pages, ou quand
le projet ne nomme que des processus de fond ; sinon, dites-le : `[health] running = true`. Aucun
domaine n'y mène, il ne s'endort jamais, et l'ancienne version s'arrête avant que la nouvelle
démarre (`strategy = "standard"`), pour ne pas répondre deux fois. Il est relancé s'il s'arrête.
La préversion d'une pull request est construite sans être démarrée, sauf avec
`[deploy] in_previews = true`. S'il sert aussi des pages, donnez-lui `health.path`, ou `health.tcp = true`.

Sans `health.path`, c'est l'ouverture du port qui compte. Une nouvelle version reçoit en plus une
question (`GET /`), quelle que soit sa réponse : un serveur qui ouvre son port puis s'arrête, parce
qu'il lui manque une variable ou sa base, n'est pas mis en ligne.

## Le `hostrix.toml` d'un dépôt

Facultatif, à la racine du dépôt, pour dire ce que la détection ne peut
deviner. Chaque partie est facultative ; une clé inconnue est une erreur,
signalée avec son emplacement.

```toml
[app]
stack = "rust"            # rust, node, python, go, php, ruby, elixir, java, dotnet, rythme, static, docker
mode = "native"           # ou "container"
root = "services/api"     # où est le projet, dans un monodépôt
packages = ["ffmpeg"]     # programmes du système dont elle a besoin, en paquets Debian

[build]
command = "cargo build --release --locked"
test = "cargo test --release --locked"   # un échec arrête le déploiement
dockerfile = "docker/Dockerfile"         # quand il n'est pas à la racine du projet
target = "production"                    # son étape, quand ce n'est pas la dernière
output = "target/release/api"
memory_mib = 4096        # le plus petit de ce nombre et de builds.memory_mib
timeout_secs = 1800      # de même avec le délai du serveur
env = { RUSTFLAGS = "-C target-cpu=native" }

[run]
command = "./target/release/api --port $PORT"
port = 8080
instances = 2
memory_mib = 512
cpu_millis = 500
volumes = { data = "/var/lib/data" }   # gardés d'un déploiement à l'autre (conteneurs)

[workers.queue]           # un processus à côté du site ; sa commande peut être dans le Procfile
command = "bundle exec sidekiq"
instances = 1             # 0 : pas démarré
memory_mib = 512          # ceux de [run] sinon
cpu_millis = 500

[health]
path = "/health"          # ou tcp = true, ou command = "./healthcheck", lancée là où tourne
                          # l'application (pas avec native_isolation = "systemd")
                          # running = true : elle ne répond à personne, il suffit qu'elle tourne
interval_secs = 10
timeout_secs = 3
grace_secs = 30
healthy_threshold = 1
unhealthy_threshold = 3

[deploy]
branch = "main"            # un envoi à une autre branche n'est pas déployé
auto = true                # false : seulement à la demande
strategy = "zero_downtime" # standard, zero_downtime (défaut)
command = "npx prisma migrate deploy"   # une fois, avant les instances d'une nouvelle version
command_timeout_secs = 900
in_previews = false        # true : les préversions l'exécutent, et [workers]

[routing]
balance = "round_robin"     # ou "least_connections", "latency"
sticky = false

[placement]               # dans un cluster seulement
nodes = false             # true : sur ses nœuds ; ici quand aucun ne peut
labels = {}               # { disk = "nvme" } : sur les nœuds ainsi étiquetés
regions = []              # ["paris", "lyon"] : là seulement, la préférée d'abord
countries = []            # ["FR"] : ses données n'en sortent pas (sans cluster aussi)
spread = "node"           # node, zone, region : ce qui sépare ses instances

[edge]                    # devant les instances : voir « Devant l'application »
cache = false             # true : garde les réponses qui peuvent être partagées
block = []                # ["203.0.113.0/24"] : refusés
nodes = false             # true : les bordures du cluster répondent pour elle
regions = []              # ["paris"] : celles de ces régions seulement
countries = []            # ["FR"] : celles de ces pays seulement

[edge.limit]              # requêtes d'une adresse ; sans elle, pas de limite
per_second = 20
burst = 60

[[edge.rules]]            # avec cache = true
path = "/assets/*"
seconds = 86400
stale_seconds = 3600

[access]                  # qui peut entrer : voir « Réservée aux siens »
people = "members"        # ou "signed-in" ; sans elle, tout le monde
public = ["/health"]      # ces chemins restent ouverts à tous : "/hooks/*"
session_hours = 12        # redemandé ensuite

[env]                     # réglages en clair ; les secrets vont dans le tableau de bord
RUST_LOG = "info"
```

## Comment une version remplace la précédente

`[deploy] strategy`, ou `PUT /v1/apps/:id/strategy` par-dessus (`null` : comme
dit le manifeste), pour chaque déploiement, retour arrière et dimensionnement :

- `zero_downtime` (par défaut) : les nouvelles instances démarrent et sont en
  bonne santé, le trafic passe sur elles, puis les anciennes s'arrêtent après
  la période de drainage ;
- `standard` : les anciennes instances s'arrêtent, puis les nouvelles
  démarrent : une courte interruption, pour une application qui ne peut pas
  tourner deux fois en même temps (un verrou, un seul écrivain, peu de
  mémoire). Si la nouvelle version échoue, la précédente est redémarrée ;
- `blue_green` : la nouvelle version est préparée à côté de celle en service,
  chaque instance vérifiée en bonne santé, puis toutes vérifiées encore
  ensemble ; les routes de tous les domaines basculent en un seul changement ;
  la version d'avant continue de tourner, prête, pendant
  `[deployments] blue_green_keep_mins` (30) : un retour arrière pendant ce
  temps rebascule les routes, sans rien démarrer. Après un redémarrage du
  serveur, rien n'est gardé prêt ;
- `canary`, pour les déploiements de la production : la nouvelle version reçoit
  une part du trafic, observée, puis davantage (voir plus bas). Les autres
  environnements se déploient en `zero_downtime`, tout comme un retour arrière et
  un dimensionnement, qui ne doivent pas attendre.

## Déploiements canari

```toml
[deploy]
strategy = "canary"

[canary]                  # les valeurs par défaut
initial_percent = 10      # la première part du trafic
steps = [25, 50]          # les suivantes, puis 100
observe_secs = 300        # la durée d'observation de chacune
max_error_percent = 2     # retour au-delà : 5xx, ou pas de réponse
max_p95_ms = 2000         # retour si une requête sur vingt est plus lente
min_requests = 50         # moins sur une part : pas de jugement
```

Le proxy compte ce que répondent les nouvelles instances. Dès qu'une part a reçu
`min_requests` requêtes, trop d'échecs ou des réponses trop lentes renvoient tout
le trafic à la version d'avant, qui ne s'est jamais arrêtée, sans attendre la fin
du palier ; une instance qui s'arrête aussi. **Un palier qui reçoit moins de
requêtes n'est pas jugé et passe au suivant** : avec peu de trafic, observez plus
longtemps ou baissez `min_requests`. La latence est mesurée jusqu'aux en-têtes de
la réponse, et `max_p95_ms` est l'une des bornes avec lesquelles le proxy compte
(5, 10, 25, 50, 100, 200, 300, 500, 750, 1000, 1500, 2000, 3000, 5000, 7500,
10000).

`GET /v1/apps/:id/canary` dit où il en est ; `POST` avec
`{"decision": "promote"}` lui donne tout le trafic tout de suite, `"back"` le
renvoie, comme le fait un retour arrière pendant ce temps. Les déploiements
suivants de l'application attendent la fin ; ceux des autres n'attendent pas.
Sans domaine, ou si rien ne tournait avant, il n'y a pas de trafic à partager :
la version le reçoit en entier.

## Un changement du proxy, vérifié d'abord

Chaque changement des routes (un déploiement, un retour arrière, un domaine
ajouté) est vérifié en entier avant que quoi que ce soit ne bouge : les domaines et
les adresses, un certificat pour chaque domaine qui force HTTPS, et au moins une
instance qui accepte une connexion pour chaque domaine. À la moindre erreur, rien
ne change : les routes d'avant continuent de servir, et le déploiement dit
pourquoi. Ensuite tout s'applique d'un coup, et si la version ne peut pas être
enregistrée juste après, les routes d'avant reviennent pendant que ses instances
tournent encore.

Un domaine dont le certificat n'est pas sur le serveur (tout juste restauré d'une
sauvegarde) est servi en HTTP jusqu'à ce qu'il soit émis de nouveau, plutôt que
d'envoyer les visiteurs vers une page qui ne peut pas s'ouvrir.

La configuration est relue sur `SIGHUP`
(`systemctl kill --signal=HUP hostrixd`) : les réglages et tous les certificats
sont vérifiés d'abord, et une seule erreur laisse tout comme avant, avec la raison
dans le journal.

## Migrations de base de données et retour arrière

HOSTRIX n'exécute les migrations d'une application que si on lui dit comment
(`[deploy] command`, ou `release` dans un `Procfile`), et les lit toujours : à chaque
déploiement, celles qui sont nouvelles depuis la version en service. Une
migration qui supprime ou renomme une table ou une colonne, change le type d'une
colonne ou efface des lignes est **destructive** : la version d'avant ne pourrait
pas vivre avec. La version qui la fait est marquée `"reversible": false`, une
alerte le dit, et :

- un retour arrière par-dessus est refusé (409) avec le nom des migrations ;
  `{"force": true}` revient quand même, pour une personne qui sait que l'ancienne
  version marche encore ;
- le retour arrière automatique d'une version qui plante en boucle ne passe pas
  par-dessus : il alerte à la place ;
- `GET /v1/apps/:id/releases` dit pour chaque version pourquoi on ne peut plus y
  revenir (`blocked`).

Elles sont trouvées dans les dossiers `migrations`, `migration`, `migrate` et
`alembic/versions`, en SQL (Prisma, sqlx, Diesel, goose, dbmate, Flyway…) ou dans
le code de Rails, Django, Alembic, Laravel, Knex, Sequelize, TypeORM, Ecto et Entity
Framework ; ce qui les annule (`down`) ne compte pas.

```toml
[migrations]
paths = ["sql/changes"]   # d'autres dossiers à lire
destructive = true        # celle-ci l'est, même si ses fichiers ne le montrent pas
```

C'est une lecture, pas une preuve : une migration que l'application fait dans son
propre code n'est pas vue (dites-le avec `destructive`), et une migration mal
jugée est excusée par le commentaire `hostrix: reversible` dans son fichier. Le
premier déploiement après l'installation de cette version de HOSTRIX prend
seulement note des migrations déjà là. Avec `zero_downtime`, `blue_green` et
`canary`, l'ancienne version sert encore un moment après la migration : ne
supprimez une colonne que quand plus aucune version en service ne la lit.

## Comment le proxy répartit les requêtes

`[routing] balance` : `round_robin` (par défaut, chaque instance à son tour) ou
`least_connections` (celle qui a le moins de requêtes en cours, corps compris),
ou `latency` (celle qui a répondu le plus vite ces derniers temps, pour des
instances dans plusieurs régions ; les autres sont encore interrogées de temps en
temps, pour savoir).
`[routing] sticky = true` garde chaque client sur son instance : un cookie
`hostrix_affinity` (HttpOnly, SameSite=Lax, Secure en HTTPS) la désigne par une
empreinte, jamais par son adresse ; si cette instance disparaît, le client
change et reçoit un nouveau cookie. Le proxy sait aussi donner un poids à
chaque instance (une instance à 0 ne reçoit rien) et envoyer des chemins
ailleurs (le préfixe le plus long gagne, `/api` couvre `/api/…` mais pas
`/apis`) ; les déploiements canari utilisent les poids.

## Devant l'application

`[edge]` dans `hostrix.toml` dit ce que le proxy fait avant d'interroger une
instance. Sans elle, rien n'est gardé, ralenti ni refusé.

**Le cache** (`cache = true`) redonne les réponses qui peuvent être partagées,
comme leurs en-têtes le disent (`Cache-Control`, `Expires`, `Vary`, `ETag` :
RFC 9111). Ce qui est `private` ou `no-store`, ce qui pose un cookie et ce qui
est demandé avec `Authorization` n'est jamais gardé. Pour une application qui ne
dit rien, `[[edge.rules]]` donne la durée : `/logo.svg`, ou `/assets/*` pour tout
ce qui commence ainsi. Sous une règle, les cookies ne sont ni envoyés à
l'application ni rendus au visiteur : réservez-la aux fichiers publics. Dix
visiteurs qui demandent la même chose en même temps font une seule requête.
Pendant `stale_seconds`, une réponse périmée est encore donnée le temps d'en
redemander une, ou quand l'application ne répond pas. L'en-tête `Cache-Status`
dit ce qui a été fait de chaque requête ; `[proxy] cache_mib` est la mémoire pour
toutes les applications.

**Le vider.** Chaque déploiement et chaque retour en arrière le fait. Entre les
deux :

```sh
hostrix purge shop                      # tout
hostrix purge shop --path '/news?page=2'
hostrix purge shop --prefix /news/
hostrix purge shop --tag product-42     # répondu avec Cache-Tag: product-42
hostrix edge shop                       # ce qui est demandé, et ce que ça donne
```

Le bouton **Vider le cache** est dans l'onglet Supervision.

**Les limites.** `[edge.limit]` donne à chaque adresse tant de requêtes par
seconde, et `burst` d'un coup ; au-delà, 429 avec `Retry-After`. Un visiteur en
IPv6 est compté par son /64. `block` refuse des adresses et des réseaux (403).
Quoi que demande l'application, une adresse ouvre au plus `[proxy]
connections_per_address` connexions. Cela arrête un visiteur insistant, pas une
inondation qui remplit le lien du serveur : c'est à l'hébergeur de l'arrêter.

**Près des visiteurs.** Avec `nodes = true`, les [bordures](servers.md#des-bordures)
du cluster répondent aussi pour elle.

## Réservée aux siens

Un outil interne, un aperçu, une administration : `[access]` dans `hostrix.toml`
réserve l'application à ceux qui sont connectés à HOSTRIX. Le proxy demande qui
vient à chaque requête, de quelque réseau que ce soit ; l'application n'a rien à
écrire.

```toml
[access]
people = "members"        # qui voit l'application dans HOSTRIX
public = ["/health", "/hooks/*"]
```

- `members` : ceux que leur rôle laisse voir l'application, donné sur tout le
  serveur, son organisation, son projet ou elle-même. `signed-in` : quiconque a
  un compte.
- **Une personne** est envoyée au tableau de bord pour se connecter (mot de
  passe, second facteur, clé d'accès ou votre fournisseur d'identité), puis
  ramenée à la page demandée. Le lien de retour vaut une minute, pour son
  navigateur seulement.
- **Un programme** montre un jeton d'API, ou la clé d'un
  [compte de service](operations.md#programmes-jetons-limités-règles-daccès), dans l'en-tête
  `X-Hostrix-Token`. `Authorization` reste à l'application.
- Une session fermée, un jeton révoqué, un rôle retiré ou une règle d'accès :
  l'application leur est fermée en quelques secondes. Un WebSocket déjà ouvert le
  reste jusqu'à sa fin.

L'application reçoit qui est entré, et rien avec quoi revenir à sa place :

| En-tête | Ce qu'il dit |
|---|---|
| `X-Hostrix-User` | Son identifiant |
| `X-Hostrix-Email` | Son adresse |
| `X-Hostrix-Identity` | La même chose, signée (un JWT de cinq minutes, Ed25519) : son `aud` est l'adresse de l'application, ses clés sont à `/.well-known/jwks.json` de HOSTRIX |

Ce qu'un visiteur écrit dans ces en-têtes est d'abord retiré. Une instance écoute
à une adresse que d'autres programmes du serveur peuvent atteindre : celle qui
doit être sûre de qui vient vérifie la signature.

À savoir :

- HOSTRIX a besoin de sa propre adresse, en HTTPS (`[api] public_url`). Sans
  elle, l'application est fermée à tous, sauf sur ses chemins publics.
- Ce qu'une personne reçoit n'est jamais gardé dans le cache pour une autre, et
  les [bordures](servers.md#des-bordures) demandent au serveur à chaque requête.
- `[access]` va avec chaque version : revenir à une qui n'en avait pas rouvre
  l'application.
- Les appels entre applications par le réseau interne ne passent pas par le
  proxy : `[network] between_apps` décide pour eux.

### Un mot de passe pour ses visiteurs

Pour montrer un site à un client avant qu'il soit prêt, sans lui créer de compte : *Un mot de passe
pour ses visiteurs*, dans l'onglet « Réglages » de l'application, `hostrix lock shop`, ou
`PUT /v1/apps/:id/environments/:env/password`. Tous les autres lisent une page qui le demande, dans
leur langue ; qui le tape entre pour trente jours (`access.session_hours`, quand le projet le dit).
`hostrix unlock shop` rouvre le site.

- C'est pour un environnement : la production avant son ouverture, un essai. Les aperçus de ses
  demandes de fusion demandent celui de la production, sauf si vous leur donnez le leur.
- Les siens entrent toujours sous leur nom, par le lien sous la page, et les programmes avec une clé.
- Un autre mot de passe : il est redemandé à tout le monde, en quelques secondes. Il est gardé haché :
  personne ne le relit, même pas vous. Dix faux depuis une adresse, et elle attend.
- Avec `[access]` aussi, qui a le mot de passe entre **en plus** de ceux qu'il nomme, et
  l'application n'est informée de personne (pas de `X-Hostrix-User`).

## Fermée pour travaux

*Fermer le site*, dans l'onglet « Réglages » de l'application, `hostrix close shop --message "De
retour à midi."` ou `PUT /v1/apps/:id/environments/:env/closed` : toutes les adresses de
l'environnement répondent 503 aussitôt, avec une page qui dit votre message, ou celui que HOSTRIX
écrit dans la langue du visiteur. Les instances continuent de tourner, un déploiement n'y change
rien, et les moteurs de recherche savent que c'est passager. Les siens entrent toujours, par le
lien sous le message (il faut l'[adresse publique de HOSTRIX](#réservée-aux-siens)), et les
programmes avec une clé dans `x-hostrix-token`. *Le rouvrir*, ou `hostrix open shop`, à la fin des
travaux.

Quand HOSTRIX répond à la place d'une application (personne, trop lente, arrêtée, trop de
demandes), un navigateur reçoit aussi une telle page, en français, en anglais ou en espagnol ; un
programme reçoit une ligne de texte, comme avant.

## Ce que reçoit une instance

- `PORT` : le port d'écoute (sur `127.0.0.1`) ; le proxy amène le trafic. Dans un
  conteneur, c'est celui que dit son Dockerfile (`EXPOSE`), ou `run.port` : une
  image qui n'écoute que sur son port à elle (nginx sur 80) y est jointe. Elle
  doit écouter sur `0.0.0.0`.
- Dans un conteneur, un utilisateur qui n'est pas root : celui de son image
  (`USER`), ou `10001`, à qui HOSTRIX donne le dossier de l'application. Ce
  qu'elle écrit hors d'un [volume](#volumes) part avec le conteneur.
- Les variables de `[env]`, puis les secrets de l'application donnés à ses
  instances (voir [Secrets](#secrets)).
- `HOSTRIX_SERVICE_<NOM>` : où se trouve chaque autre application
  (`127.0.0.1:<port>`, stable d'une version à l'autre), pour l'appeler sans
  passer par le proxy. Là où les applications sont cloisonnées
  (`[network] between_apps = "restricted"`), seulement les applications
  qu'elle a le droit d'atteindre (`PUT /v1/apps/:id/network/reaches/:other`),
  et elle-même.

- Avec chaque requête, de la part du proxy : `X-Forwarded-For`,
  `X-Forwarded-Proto`, `X-Forwarded-Host`, `X-Request-Id`, et `traceparent`,
  la place de la requête dans sa trace (voir
  [Suivre une requête](#suivre-une-requête--les-traces)).

## Environnements

Chaque application a `production`, et autant d'autres environnements que voulu
(`development`, `staging`, `preview-42`…) : `POST /v1/apps/:id/environments`
avec `{"name": "staging", "branch": "develop", "auto_deploy": true}` ; avec
`"from": "production"`, il a ses variables et sa taille là où vous ne dites rien. Chacun a
ses versions et ses instances (en déployer un n'arrête jamais un autre), ses
domaines (`"environment": "staging"` à l'ajout), ses secrets (`API_KEY@staging`
y remplace `API_KEY`), ses volumes (hors production, `staging_data` pour
`data`) et ses réglages : `instances`, `memory_mib`, `cpu_millis` et `env`, par
dessus ceux de `hostrix.toml`. Un push sur sa branche le déploie quand
`auto_deploy` le dit ; `POST /v1/apps/:id/environments/:env/deploy` déploie un
commit, ou le dernier de sa branche. `DELETE` en supprime un, sauf production :
ses instances s'arrêtent, ses domaines et réglages partent. Avec un domaine de
base, il répond à `<environnement>-<application>.<base>` sans rien ajouter. Tout
cela se fait aussi depuis le tableau de bord : l'onglet « Réglages » de
l'application.
Tout environnement autre que `production` répond `X-Robots-Tag: noindex`, sauf si l'application
envoie le sien : les moteurs de recherche ne le montrent pas.

`POST /v1/apps/:id/environments/:env/scale` dimensionne un environnement à la
main : `instances` (horizontal), `memory_mib` et `cpu_millis` de chacune
(vertical) ; ce qui n'est pas dit reste. La version en service est refaite avec
ces valeurs, une nouvelle version de la même construction : rien n'est
reconstruit, celle d'avant tourne jusqu'à ce que la nouvelle soit en bonne
santé, et on peut revenir en arrière. Les déploiements suivants gardent ce
dimensionnement. `PUT /v1/apps/:id/environments/:env/bounds` fixe le minimum et
le maximum d'instances (`min_instances`, `max_instances`, de 1 à 64) : un
dimensionnement hors de ces bornes est refusé, et un déploiement qui en demande
plus ou moins tourne dans ces bornes.

`PUT /v1/apps/:id/autoscaling` laisse la production se dimensionner seule, dans
ses bornes : une instance de plus quand chacune reste au-dessus de
`cpu_high_percent` (70 par défaut) du CPU qu'elle peut utiliser pendant
`out_after_secs` (120), une de moins quand elle reste en dessous de
`cpu_low_percent` (20) pendant `in_after_secs` (600), rien pendant
`cooldown_secs` (300) après un changement, et jamais au-delà des limites
`[autoscaling]` du serveur (instances ensemble, mémoire libre gardée). Chaque
changement est un dimensionnement comme ci-dessus, et une alerte le dit. Sur un
seul serveur, plus d'instances se partagent son CPU et sa mémoire : elles aident
une application qui ne sait pas utiliser plusieurs cœurs, elles ne la rendent
jamais hautement disponible.

Avec `[deployments] previews`, chaque pull request a son environnement
`preview-<numéro>`, déployé à chaque push, à
`preview-<numéro>-<app>.<domains.base>` ; `GET /v1/apps/:id/previews` montre
son adresse et sa santé. Il part quand la pull request est fermée, ou
`preview_ttl_hours` après son dernier push. Le code d'un fork n'est jamais déployé.
Avec l'App GitHub, son adresse est dite dans la pull request, dans un seul
commentaire tenu à jour.

### Une adresse qui le déploie

Un site dont les textes s'écrivent ailleurs (Contentful, Strapi, Sanity, WordPress…) les lit quand
il est construit : rien, dans son dépôt, ne dit qu'ils ont changé. Donnez-lui une adresse qui le
déploie, dans l'onglet « Réglages » de l'application ou avec `hostrix hook shop`, et collez-la là où
l'autre service a ses *webhooks* : à chaque `POST`, le site est reconstruit depuis le bout de sa
branche, puis mis en ligne.

L'adresse n'est montrée qu'une fois : une autre la remplace, `hostrix hook shop --remove` la
reprend. Qui l'a peut seulement faire reconstruire cet environnement ; ce qui est envoyé avec
l'appel n'est pas lu. Appelée dix fois pendant un déploiement, un seul le suit.

Une telle construction repart de zéro : ni l'artefact des mêmes fichiers, ni ce que le compilateur
ou l'empaqueteur a gardé, ni les couches de l'image ne resservent. « Tout reconstruire », à côté de
*Déployer*, ou `hostrix deploy shop --rebuild`, fait de même à la main.

## Ce dont le projet a besoin

À chaque déploiement, HOSTRIX lit ce dont le projet semble avoir besoin et le
propose, avec la raison : les variables qu'il attend (dans `.env.example` et le
code : `process.env.X`, `os.getenv("X")`, `env::var("X")`… ; requises quand
elles sont lues sans valeur de repli, secrètes quand le nom le dit), les
données qu'il garde (SQLite, fichiers envoyés, les `VOLUME` d'un Dockerfile),
les services qu'il utilise (PostgreSQL, MySQL, Redis, MongoDB, RabbitMQ, SMTP)
et la mémoire et le processeur que prend d'ordinaire une instance. Ce que dit
déjà `hostrix.toml` n'est pas proposé.

Il propose aussi ce que rien ne lance encore : la commande des migrations trouvées dans le
projet (Django, Rails, Laravel, Doctrine, Prisma, Alembic, Flask-Migrate, Drizzle, Knex,
Sequelize), sous `deploy.command`, et le processus de fond de ses bibliothèques (Sidekiq,
GoodJob, Solid Queue, Delayed Job, Resque, Celery, les files de Laravel, Horizon), sous
`workers.jobs`. Une migration qu'un script de démarrage ou de compilation lance déjà n'est pas
proposée ; `[deploy] command = ""` et `instances = 0` disent non dans le dépôt.

Un `compose.yaml` (ou `docker-compose.yml`) est lu pour cela : les variables, les
volumes nommés et le port du service construit depuis le projet, et les bases à
côté de lui. Il n'est pas lancé : l'application est traitée comme toute autre, et
sa base est de celles que HOSTRIX garde et sauvegarde
([bases de données](storage.md#bases-de-données)). Ce qui désigne un autre service du fichier
(`postgres://…@db/…`) est redemandé, sans cette valeur ; un dossier de la machine
(`./src:/app`) est laissé de côté. De plusieurs services construits, chacun est
une application, avec son dossier dans `app.root` ; mais ceux du même dossier qui n'ouvrent aucun
port et ont leur `command` sont proposés comme processus de fond (`workers.NOM`), et celui qui
lance les migrations comme `deploy.command`.

Un projet qui vient d'un autre hébergeur lui a déjà dit l'essentiel : `render.yaml`,
`railway.toml` (ou `.json`), `fly.toml`, et l'`app.json` de Heroku et de Dokku sont lus. La
commande de démarrage (Node.js, Python et Ruby, quand le `Procfile` ne dit rien) et le chemin de
santé sont suivis ; la commande d'avant chaque version, les processus de fond, les tâches à heure
fixe (`hours.NOM`, une ligne de `cron` en UTC), les variables, les disques et les bases sont
proposés. Ce qui ne vaut que dans l'image de cet hébergeur (`/app/bin/…`) est laissé de côté. Le
planificateur de Laravel est proposé de même, chaque minute, quand le projet y inscrit des tâches.

Rien ne s'applique avant une décision : `GET /v1/apps/:id/needs` montre la
proposition ; `PUT /v1/apps/:id/needs/:key` avec `{"choice": "accepted"}`,
`{"choice": "modified", "value": "…"}` ou `{"choice": "refused"}` décide, dès
le déploiement suivant (`DELETE` oublie la décision). Une variable acceptée
avec une valeur est définie ; une variable requise, ou un secret, acceptée est
vérifiée : le déploiement s'arrête avant la compilation, en nommant ce qui
manque, tant qu'elle n'est pas dans les secrets ou dans `[env]`. Un secret ne
reçoit jamais de valeur ici.

Les clés que seule l'application utilise (`APP_KEYS`, `JWT_SECRET`, `SECRET_KEY_BASE`…, qui
signent ses sessions ou chiffrent ses données) ne viennent de personne : *Fabriquer ses clés*,
dans ses réglages, ou `POST /v1/apps/:id/needs/keys`, les tire au hasard, les range dans les
secrets et les accepte. Une valeur d'exemple qui ne fait que tenir la place (`tobemodified`,
`changeme`) est demandée. Une application qui s'arrête à son démarrage dit, dans l'erreur du
déploiement, ce qu'elle attend encore. **Strapi** garde ses fichiers dans `public/uploads` et sa
base SQLite dans `.tmp` : les deux volumes sont proposés.

Le tableau de bord montre tout cela dans les réglages de l'application : accepter, modifier,
refuser ou revenir dessus, puis déployer.

## Domaines et certificats

- Avec `domains.base = "apps.example.com"`, chaque application est à
  `<nom>.apps.example.com` (le joker `*.apps.example.com` pointant vers le
  serveur).
- Un domaine personnalisé : ajoutez-le (`POST /v1/apps/:id/domains`,
  `{"hostname": "boutique.example.com"}`), faites-le pointer vers le serveur,
  puis vérifiez-le (`POST /v1/apps/:id/domains/:hostname/verify`) : il ne doit
  résoudre que vers les adresses du serveur (trouvées seules, ou `domains.server_addresses`). Pour une
  application d'une organisation, il faut aussi prouver, une fois, qu'il est à
  elle : un enregistrement `TXT _hostrix.boutique.example.com` (ou d'un domaine
  au-dessus, `_hostrix.example.com`) avec la valeur que donne la réponse.
  Jusque-là il n'est pas servi ; ensuite il le reste, même quand ses visiteurs
  passent par un réseau placé devant le serveur. Un domaine que personne n'a
  prouvé ne bloque personne : qui le prouve le prend.
- Avec `proxy.acme_email`, chaque domaine reçoit un certificat Let's Encrypt
  (HTTP-01) une fois vérifié, renouvelé tout seul ; HTTP redirige vers HTTPS.
- `www.boutique.com` mène à `boutique.com`, ou l'inverse : un geste l'ajoute dans l'onglet
  *Domaines et SSL*, ou `hostrix domains shop add www.boutique.com --forward-to boutique.com`, ou
  `PUT /v1/apps/:id/domains/:hostname/forward` pour un domaine déjà là. Ses visiteurs arrivent sur
  la même page (308), et les moteurs de recherche gardent une seule adresse.

## Fonctions

Une fonction est une application dont le programme est un composant
WebAssembly (`wasi:http/proxy`) : HOSTRIX l'héberge, elle n'a donc besoin ni
d'un serveur à elle ni d'un conteneur. `hostrixd --template rust-function
./hello` en écrit une en Rust. Elle est déployée, publiée, surveillée et
remise en arrière comme les autres. Une instance la compile en démarrant : un
tiers de seconde pour une petite, davantage pour une grosse.

Chaque requête a son instance : rien ne reste de la précédente, et celle qui
échoue ou tourne en boucle ne gêne aucune autre. Une fonction voit ses
variables et ses secrets ; elle n'a ni fichier, ni processus, ni réseau hors
des hôtes écrits dans `outbound`, en HTTP.

```toml
[function]
memory_mib = 64            # pour une requête, 128 par défaut, 4096 au plus
timeout_secs = 10          # pour une requête, 30 par défaut, 3600 au plus
concurrency = 64           # requêtes à la fois par instance ; les autres attendent
outbound = ["api.example.com"]  # rien par défaut ; `*` pour tout
```

## Appels sans visiteur

Une application, fonction ou non, peut être appelée par HOSTRIX lui-même : un
message d'une file, un événement, une heure, un workflow, ou un appel que l'on
n'attend pas. La version en production dit lesquels :

```toml
[queues.emails]            # messages donnés un par un, ou quelques-uns à la fois
path = "/emails"
concurrency = 2            # à la fois, 1 à 10
attempts = 5
timeout_secs = 60
backoff_secs = 10          # avant le deuxième essai, puis doublé, jusqu'à une heure

[[triggers]]
event = "order.paid"       # des applications du projet, ou de HOSTRIX
path = "/stock"

[[triggers]]
schedule = "0 3 * * *"     # en UTC
path = "/clean"

[[triggers]]
schedule = "* * * * *"
command = "php artisan schedule:run"   # une commande, au lieu d'un chemin

[[workflows.order.steps]]
name = "pay"
path = "/pay"

[[workflows.order.steps]]
name = "ship"
path = "/ship"
after = ["pay"]            # les étapes d'avant ; celles qui n'attendent rien vont ensemble

[run]
sleep_after_secs = 600     # endormie après 10 minutes sans requête
```

Chaque appel est un `POST` sur le port de service de l'application, jamais
depuis l'extérieur, avec :

- `X-Hostrix-Token` : la valeur de la variable `HOSTRIX_CALL_TOKEN` que reçoit
  chaque instance. Comparez-les : le chemin est aussi sur le site, et cela seul
  dit que c'est HOSTRIX qui appelle ;
- `X-Hostrix-Execution`, l'identifiant, le même à chaque essai ;
  `X-Hostrix-Attempt`, `X-Hostrix-Source` et `X-Hostrix-Name`.

Une réponse en 2xx le termine. Pas de réponse, 408, 425, 429 ou 5xx : il est
réessayé, de plus en plus tard, autant de fois que le dit `attempts` ; une
autre réponse est un échec tout de suite. **Un appel est fait au moins une
fois** : quand un serveur s'arrête au milieu, il est refait, gardez donc
l'identifiant de ce qui est fait. Le corps va jusqu'à 256 Kio.

- **Commandes** : à la place de `path`, `command` s'exécute à une heure ou à un événement dans
  une instance à elle, avec la version, les variables et les volumes de la production, et
  `HOSTRIX_PROCESS=task`. Elle a 15 minutes (`timeout_secs`, une heure au plus) et n'est essayée
  qu'une fois, sauf si `attempts` en dit plus ; une erreur déclenche une alerte. Elle n'est pas
  lancée tant que la précédente tourne encore, et un déploiement la laisse finir. Son journal est
  dans celui de l'application, et ses exécutions sont avec les autres, chacune avec les dernières
  lignes qu'elle a écrites.
- **Une commande à la main**, une seule fois (créer un administrateur, remplir la base) : *Lancer
  une commande une fois*, dans l'onglet *Exécutions*, ou `hostrix run`, qui attend sa fin et dit ce
  qu'elle a écrit. Elle tourne comme les autres. Il faut le droit de déployer et celui sur les
  secrets, qu'une commande peut lire. Ce qui est tapé reste dans le journal d'audit : donnez un mot
  de passe par un [secret](#secrets), pas dans la commande.
- **Événements** : un nom avec un point (`order.paid`) appartient aux
  applications du projet, et est donné à toutes celles qui le demandent. Ceux
  de HOSTRIX : `deployment_succeeded`, `deployment_failed`,
  `release_published`, `git_pushed`, `backup_completed`, `incident_changed` et
  `alert`.
- **Heures** : une heure manquée pendant que le serveur était éteint est
  rattrapée une fois, si elle a moins d'une heure de retard.
- **Workflows** : une étape reçoit `workflow`, `run`, `step`, `input` et les
  `results` des étapes d'avant. Une étape qui échoue pour de bon arrête le
  workflow ; `retry` reprend à cette étape. Une exécution garde les étapes
  avec lesquelles elle a commencé, quoi qu'on déploie entre-temps.

```sh
hostrix call shop --queue emails --data '{"to":7}'
hostrix call shop --workflow order --data '{"order":7}' --key order-7
hostrix call shop --event order.paid --data '{"order":7}'
hostrix call shop /report --delay 3600
hostrix triggers shop
hostrix executions shop --state failed
hostrix executions shop retry exe_…
```

La même chose est dans l'onglet *Exécutions* du tableau de bord et dans
l'[API](api.md) : ce qui a été envoyé, ce qui a été répondu, chaque essai
raté. Une exécution terminée est gardée 14 jours. Depuis une application,
appelez l'API avec un jeton.

### Endormie quand personne ne s'en sert

Avec `[run] sleep_after_secs` (60 à 86400), les instances en production
s'arrêtent après ce temps sans requête, et n'utilisent plus de mémoire. La
requête suivante, par un domaine ou par le port de service, les démarre et les
attend ; une exécution aussi. Une application endormie n'est pas une panne :
elle n'est ni réparée ni signalée. Cela ne convient pas à ce qui travaille sans
qu'on le demande.

## Variables

Les variables d'une application s'écrivent dans HOSTRIX même, sans fichier à
commiter : dans le tableau de bord (l'onglet **Variables** de l'application, une
par une ou un `.env` entier collé), dans un terminal ou par l'API.

```sh
hostrix env shop                              # celles de production ; --env staging pour d'autres
hostrix env shop set LOG_LEVEL=info REGION=eu
hostrix env shop set API_TOKEN                # demandée, jamais sur la ligne de commande
hostrix env shop import .env --apply          # un fichier entier, puis redéployée avec
hostrix env shop unset REGION
curl -X PATCH …/v1/apps/shop/environments/production/variables -d '{"set": {"LOG_LEVEL": "info"}, "apply": true}'
```

- **Un secret est reconnu** à son nom (`API_TOKEN`, `DATABASE_PASSWORD`) ou à sa
  valeur (une clé privée, une URL avec un mot de passe) et va dans les
  [secrets](#secrets), chiffré, jamais réaffiché ; `secret` et `plain` en
  décident autrement. Il demande la permission de gérer les secrets, les autres
  celle de gérer l'application.
- **Qui l'emporte** : `[env]` de `hostrix.toml`, puis les variables écrites ici,
  puis les secrets.
- **Chaque environnement a les siennes** ; un secret défini en production est
  donné aux autres aussi, sauf s'ils en ont un du même nom.
- **Partagées par un projet** : ce dont plusieurs applications ont besoin
  (l'adresse d'une API, la clé d'un service d'e-mails) est écrit une fois pour le
  projet, et donné à toutes ses applications, celles à venir aussi : *tout le
  projet* dans le même onglet, `hostrix env shop --project set
  API_URL=https://api.shop.com` ou
  `PATCH /v1/organizations/:org/projects/:project/variables`. Ce qu'une
  application a en propre, dans `hostrix.toml` ou ici, est donné à la place. Avec
  `--apply`, toutes celles qui tournent sont redéployées. Une application qui
  quitte le projet garde celles avec lesquelles elle tourne.
- **Quand** : au déploiement suivant, ou tout de suite avec `--apply`
  (« Enregistrer et appliquer ») : le commit qui tourne est redéployé.
- `PORT`, `HOST` et `HOSTRIX_*` sont définies par HOSTRIX : refusées, ou laissées
  de côté dans un fichier.

## Secrets

`PUT /v1/apps/:id/secrets/:name` avec `{"value": "…"}`, ou le tableau de bord.
Ils sont chiffrés (XChaCha20-Poly1305, chaque valeur sous sa propre clé, sous
une clé maîtresse du serveur) et jamais réaffichés : la liste ne donne que
leurs noms. Un changement s'applique au déploiement suivant.

```sh
curl -X PUT …/v1/apps/shop/secrets/API_TOKEN -d '{"value": "…"}'
curl -X PUT …/v1/apps/shop/secrets/NPM_TOKEN -d '{"value": "…", "at": ["build"]}'
curl …/v1/apps/shop/secrets/API_TOKEN
curl -X POST …/v1/apps/shop/secrets/API_TOKEN/revoke -d '{"older": true}'
curl -X POST …/v1/apps/shop/secrets/API_TOKEN/restore -d '{"version": 2}'
```

- **Donnés seulement là où il faut.** Un secret va aux instances, et n'est
  déchiffré qu'à leur démarrage, pas avant. Les commandes d'une construction
  n'en reçoivent aucun sauf si vous le dites, en
  cochant *les constructions* ou par `"at": ["build"]` (le jeton d'un
  registre privé), ou `["build", "run"]` pour les deux. Un secret des seules
  instances ne change rien à ce qui est construit : l'artefact est réutilisé.
  `NOM@staging` remplace `NOM` dans cet environnement.
- **Partagés par un projet** (écrits dans *Variables*, *tout le projet*) : la
  même chose, dans *Secrets*, *tout le projet*, ou à
  `/v1/organizations/:org/projects/:project/secrets`. Les environnements qui en
  tiennent un sont ceux de toutes ses applications (`shop/production`).
- **Jamais dans ce qui est construit.** Un artefact qui
  contient la valeur d'un secret donné à sa construction est refusé, en
  nommant le secret et le fichier. Une image dont HOSTRIX écrit le Dockerfile
  aussi : les secrets sont des fichiers qui existent pendant que ses commandes
  tournent, dans aucune couche. Votre propre Dockerfile en demande un là où il
  en a besoin, et nulle part ailleurs :
  `RUN --mount=type=secret,id=NPM_TOKEN NPM_TOKEN=$(cat /run/secrets/NPM_TOKEN) npm ci`
  (ce que cette commande écrit reste dans l'image ; un `ARG` aussi, et il ne
  reçoit rien). Il y faut le greffon `buildx` de Docker. Une version
  enregistre les noms de ses secrets, jamais leurs valeurs.
- **Jamais dans les journaux.** Le journal de construction remplace les valeurs
  par `***` ; les journaux de l'application aussi, pour ce que ses instances
  ont reçu (valeurs de 4 caractères ou plus).
- **Jamais dans `hostrix.toml`.** Une valeur de `[env]` qui est clairement un
  identifiant (une clé privée, une adresse avec son mot de passe, un jeton
  GitHub, GitLab, Slack, Stripe, npm, AWS, un JWT) est refusée : définissez-la
  comme secret.
- **Jamais dans un dump.** La base contient des textes chiffrés ; la clé
  maîtresse est dans un fichier à part, hors de la base (une sauvegarde ne
  l'emporte que scellée sous la phrase de passe des sauvegardes, s'il y en a
  une) ; hostrixd et les instances n'écrivent aucun core dump ; ce que HOSTRIX
  affiche
  d'une instance nomme ses secrets sans leurs valeurs.
- **Historique.** `GET /v1/apps/:id/secrets/:name` donne ses versions (les 5
  dernières sont gardées), les environnements dont les instances le détiennent,
  et ce qui lui est arrivé (défini, restauré, révoqué, supprimé, par qui) : il
  reste quand les versions ont disparu. `POST …/restore` `{"version": 2}`
  redéfinit une valeur antérieure, comme nouvelle version, sans qu'elle quitte
  le serveur ; `{}`, ou **Revenir à sa valeur d'avant** dans l'onglet *Secrets*, celle
  d'avant.
- **Révocation.** Dans l'onglet *Secrets*, ou `POST …/revoke`. Elle efface des versions pour de bon :
  `{"version": 2}`, `{"older": true}` (tout ce qui a été remplacé), ou
  `{"all": true}` (la version courante aussi). Une valeur révoquée n'est donnée
  à rien et ne peut pas être restaurée ; un secret dont la version courante est
  révoquée n'est donné à rien tant qu'il n'est pas redéfini, et un déploiement
  ou un redémarrage qui en a besoin échoue en le disant. Les instances en
  marche gardent ce qu'elles ont reçu : la réponse nomme les environnements à
  redémarrer (`held_by`). Après une fuite : définissez la nouvelle valeur,
  révoquez les anciennes, déployez ou redémarrez, et révoquez l'identifiant là
  où il a été émis.

Un conteneur les reçoit en variables et aussi en fichiers, `/run/secrets/NOM`
(en lecture seule, dans aucune image, supprimés avec le conteneur). Un
conteneur construit par HOSTRIX prend aussi les mises à jour de ses images de
base à chaque construction (tirées de nouveau) ; son `HEALTHCHECK`, s'il en a
un, rend une instance malade ; les images qu'aucune version ne garde (au-delà
des dernières de chaque environnement) et celles sans étiquette sont
supprimées après chaque déploiement.

## Journaux et métriques

- `GET /v1/apps/:id/logs` avec `q` (recherche), `instance`, `since`, `until`,
  `after`, `limit` ; `GET /v1/apps/:id/logs/follow` les suit en direct.
- `GET /v1/apps/:id/metrics` : processeur et mémoire, par instance.
- `GET /v1/apps/:id/traffic` : les requêtes pour l'application, telles que le
  proxy les a comptées (voir ci-dessous).
- `GET /v1/apps/:id/usage` : ce que l'application a utilisé ces derniers jours
  (voir ci-dessous).
- Dans le tableau de bord, la même chose, sur téléphone aussi.

### Journaux envoyés ailleurs

Les journaux du serveur sont renouvelés, et disparaissent avec lui. Pour les garder plus
longtemps, ou les chercher avec le reste, HOSTRIX envoie chaque ligne dès qu'elle est écrite à un
service de journaux qui reçoit OpenTelemetry en HTTP : Grafana, Datadog, un collecteur à vous…

- Ceux d'une application : *Journaux → Les envoyer ailleurs*, `hostrix logs-to ADRESSE --app APP
  --header NOM=VALEUR`, ou `PUT /v1/apps/:id/logs/destination` avec
  `{"address": "https://…", "headers": {"authorization": "…"}}`. Son adresse est sur Internet, en `https://`.
- Ceux de toutes les applications : la page *Le serveur*, `hostrix logs-to ADRESSE`, ou `PUT
  /v1/server/logs` ; celle-ci peut être sur le réseau du serveur. Une ligne va aux deux.
- Le service donne l'adresse (`/v1/logs` est ajouté s'il manque) et l'en-tête qui l'ouvre
  (`authorization`, `dd-api-key` pour Datadog…). Une ligne d'essai part d'abord : rien n'est gardé si elle est refusée.
- Chaque ligne porte le nom de l'application (`service.name`), son instance
  (`service.instance.id`) et son heure. Les secrets y sont cachés comme ici.
- Un service qui ne répond plus est redemandé, toutes les cinq minutes au plus : ce qui lui manque
  attend dans les journaux, tant qu'ils sont gardés, et part dans l'ordre. La page dit depuis quand plus rien ne part, et pourquoi.
- Les en-têtes ne sont jamais réaffichés ; ils sont gardés dans `secrets/log-places.json`, pour
  `hostrixd` seul, et vont dans les sauvegardes scellées.

### Les requêtes, vues du proxy

Le proxy compte chaque requête à laquelle c'est à l'application de répondre :
celles de ses domaines, et des chemins routés vers elle. Rien n'est ajouté à
l'application. Toutes les 15 secondes, HOSTRIX garde ce qui a été compté,
pendant un jour ; `GET /v1/apps/:id/traffic?window=1h` (de `15m` à `24h`)
répond le dernier relevé (`latest`), toute la fenêtre en un seul (`window`) et
la fenêtre en 120 points au plus (`points`). Chacun dit :

| Champ | Ce qu'il dit |
| --- | --- |
| `requests`, `requests_per_sec` | Les requêtes répondues ou échouées, et par seconde |
| `by_class` | Celles répondues 1xx, 2xx, 3xx, 4xx, 5xx |
| `errors`, `error_percent` | Celles qui ont échoué du côté de l'application : répondues 5xx, ou sans réponse |
| `unanswered` | Parmi elles, celles auxquelles aucune instance n'a répondu : aucune en marche (503), aucune jointe (502), aucune à temps (504) |
| `availability_percent` | La part des requêtes qui n'ont pas échoué ; vide sans requête, rien ne dit alors si l'application était là |
| `p50_ms`, `p95_ms`, `p99_ms` | La moitié, 95 % et 99 % des requêtes ont eu les en-têtes de leur réponse dans ce délai |
| `under_way` | Les requêtes demandées dont la réponse n'est pas encore envoyée en entier |
| `upgraded` | Les connexions passées en WebSocket ouvertes |

Les temps sont comptés par paliers (5, 10, 25, 50, 100, 200, 300, 500, 750 ms,
1, 1,5, 2, 3, 5, 7,5, 10 s) : un centile est la borne haute de son palier, et
`10001` veut dire plus de 10 secondes. Un 4xx est l'erreur du client, il ne
compte pas contre la disponibilité. Ce qui est compté est ce que le proxy de
ce serveur a vu depuis son démarrage : un redémarrage de HOSTRIX recommence
l'historique, et les requêtes qui atteignent une application sans passer par
le proxy (le réseau interne entre applications) ne sont pas comptées.

### Ce qu'une application a utilisé au fil des jours

Les mesures ci-dessus vivent un jour, en mémoire. HOSTRIX les additionne aussi
heure par heure et les écrit dans sa base, gardées `[metrics] keep_days` (90
par défaut) : elles survivent à un redémarrage, sont sauvegardées avec le
reste, et partent avec l'application quand elle est supprimée.
`GET /v1/apps/:id/usage?days=7` répond les derniers jours (`days`, de 1 à
730), un point par heure (`hour`, par défaut jusqu'à deux jours) ou par jour
(`by=day`, jours en UTC), et `total` pour le tout en un seul :

| Champ | Ce qu'il dit |
| --- | --- |
| `samples`, `hours` | Combien de fois ses instances ont été mesurées (toutes les 15 secondes tant qu'il en tourne), sur combien d'heures |
| `cpu_percent_avg`, `cpu_percent_max` | Son processeur, en pourcentage d'un cœur : en moyenne sur les mesures, et le plus haut |
| `memory_bytes_avg`, `memory_bytes_max` | Sa mémoire, de la même façon |
| `instances_avg`, `instances_max` | Ses instances en marche |
| `disk_bytes` | Ses volumes, à la dernière mesure |
| `net_rx_bytes`, `net_tx_bytes` | Les octets reçus et envoyés par ses conteneurs (inconnus pour les processus) |
| `requests`, `errors`, `unanswered`, `availability_percent`, `p50_ms`, `p95_ms`, `p99_ms` | Ses requêtes, comme ci-dessus |

Seuls les heures et les jours dont quelque chose a été gardé ont un point :
une application arrêtée, sans requête, laisse un trou. Les moyennes portent
sur les mesures prises, c'est-à-dire pendant que des instances tournaient.
Jusqu'à cinq minutes de mesures sont en mémoire avant d'être écrites ; elles
sont écrites à l'arrêt de HOSTRIX, et perdues seulement s'il est tué.

### Ce qu'un environnement reçoit, face à ce qu'il prend

Une instance reçoit tant de mémoire et de processeur, et un environnement
tant d'instances. HOSTRIX garde aussi, heure par heure, ce que **chaque
instance a pris à elle seule** dans chaque environnement (le plus haut d'une
instance, et la moyenne), aussi longtemps que l'usage ci-dessus. À partir de
là, `GET /v1/apps/:id/environments/:env/advice?days=7` dit où l'environnement
reçoit plus qu'il ne lui faut, quoi lui donner à la place, et ce que cela
libère sur le serveur :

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

Les règles sont simples, et les mêmes pour tous :

- rien n'est conseillé avant **24 heures** mesurées sur la période
  (`enough`) ; `note` dit pourquoi quand rien n'est conseillé ;
- une limite est calculée sur le **plus haut** qu'une instance a pris, plus
  30 %, arrondi au-dessus (à 16 Mio, à 50 millièmes de processeur), jamais
  sous 32 Mio ni 50 millièmes ;
- une baisse n'est conseillée que si elle libère au moins un cinquième de la
  limite (`over_allocated`) ; une hausse, dès que le plus haut a atteint neuf
  dixièmes de la limite (`tight` : l'économie est alors négative) ;
- une instance de moins n'est conseillée que s'il y en a plusieurs, que
  chacune utilise en moyenne moins d'un dixième de son processeur et moins de
  quatre dixièmes au plus haut, jamais sous les bornes de l'environnement,
  jamais en même temps qu'un changement de son processeur, et jamais quand il
  s'ajuste tout seul (`autoscaled`) ;
- ce qui n'a pas de limite reste sans limite.

`saving` compte toutes les instances : c'est ce que le serveur récupère pour
d'autres applications, en Mio et en millièmes de processeur. HOSTRIX n'y met
pas de prix : ce que coûte un Mio dépend de votre serveur.

**Rien n'est appliqué tout seul.** Pour appliquer un conseil, renvoyez celui
que vous avez lu : `POST /v1/apps/:id/environments/:env/advice/apply` avec
`{"advice": "<son id>"}` (qui peut déployer l'environnement). HOSTRIX
recalcule le conseil ; s'il n'est plus celui nommé (l'environnement a été
redimensionné depuis, ou a pris plus), il répond 409 et ne change rien :
relisez-le. Sinon il est appliqué comme un
[redimensionnement à la main](#environnements) : une nouvelle version de la
même construction, la précédente tournant jusqu'à ce que la nouvelle soit
saine, et une entrée au journal d'audit avec les changements et ce qu'ils
libèrent. `GET /v1/advice` liste tous les environnements que vous pouvez voir
où quelque chose est conseillé, avec ce que les baisses libèrent ensemble.

Les mesures disent ce qu'une instance a pris quand elle a été mesurée
(toutes les 15 secondes) : un pic plus court peut passer inaperçu, et une
période sans son jour le plus chargé ne dit rien de ce jour. Regardez une
période qui en contient un (`days`, jusqu'à 90) avant de baisser.

### Suivre une requête : les traces

Chaque requête que le proxy transmet est dans une **trace**, comme le dit
[W3C Trace Context](https://www.w3.org/TR/trace-context/) : un identifiant
pour tout ce que la requête provoque, à travers tous les services qu'elle
traverse.

- Une requête qui arrive avec un en-tête `traceparent` reste dans sa trace ;
  une requête qui arrive sans en commence une ici.
- L'application reçoit `traceparent: 00-<id de trace>-<id de span>-<drapeaux>`,
  où le span est celui du proxy. Une bibliothèque de traçage (OpenTelemetry
  et les autres) le lit toute seule : ce que l'application appelle à son tour
  est dans la même trace. `tracestate` est transmis tel qu'il est arrivé.
- La réponse dit sa trace dans `traceresponse`, à côté de `X-Request-Id` : les
  deux choses à donner quand on demande « qu'est-il arrivé à ma requête ? ».

Ce que le proxy a fait de chaque requête enregistrée est un **span** :
méthode, hôte, chemin (sans ce qui suit `?`), statut, temps jusqu'au début de
la réponse, instance qui a répondu. Les plus récents sont gardés en mémoire
(`[tracing] keep`, 10000 par défaut, pour tout le serveur) ; l'onglet *Requêtes*
de l'application les montre, les échecs et les lentes à part, chacune avec ce que
l'application en a écrit :

- `GET /v1/apps/:id/traces` répond les plus récents d'une application, le
  plus récent d'abord ; `?failed=true` seulement ceux qui ont reçu un 5xx ou
  aucune réponse, `?min_ms=500` les lents, `?path=/cart` ceux d'un chemin ;
- `GET /v1/apps/:id/traces/<id de trace>` répond une trace : ses requêtes
  vers l'application, et **les lignes de ses journaux qui la nomment**.

Une ligne des journaux est trouvée quand elle contient l'identifiant de trace
(le deuxième champ de `traceparent`) ou le `X-Request-Id` de la requête :
HOSTRIX ne devine pas quelle ligne appartient à quelle requête, l'application
le dit en écrivant l'un des deux. La plupart des bibliothèques de journaux le
font dès qu'une bibliothèque de traçage est en place ; à la main, c'est un
champ à ajouter à chaque ligne.

**Vers un collecteur OpenTelemetry.** Avec `[tracing] otlp_endpoint`
(`http://127.0.0.1:4318`), les spans sont aussi envoyés, toutes les quelques
secondes, dans le protocole OpenTelemetry (OTLP sur HTTP, en JSON, vers
`/v1/traces`), comme des spans serveur du service `hostrix-proxy` avec les
attributs HTTP habituels et `hostrix.app`. Pointez la bibliothèque de traçage
de l'application vers le même collecteur, et chaque trace montre le proxy et
l'application ensemble. Un collecteur qui ne répond pas ne fait rien perdre
d'abord : les spans attendent en mémoire, et ceux qui en sortent avant son
retour sont comptés et dits dans le journal.

À savoir : `[tracing] sample_percent` est la part des traces commencées ici
qui sont enregistrées (100 par défaut) ; une requête qui arrive avec une
trace dit elle-même si elle est enregistrée, donc sur un serveur dont les
visiteurs ne doivent pas décider, mettez `continue_incoming = false`. Les
spans en mémoire ne survivent pas à un redémarrage ; le temps d'un span
s'arrête quand la réponse commence, pas quand son corps est envoyé ; les
requêtes entre applications par le réseau interne ne passent pas par le proxy
et n'ont pas de span de sa part. Le collecteur est joint sans identifiants :
faites-en tourner un à côté de HOSTRIX et laissez-le retransmettre.

## Volumes

Ce qu'une application en conteneur déclare dans `[run] volumes` est gardé d'une
version à l'autre, dans `data_dir`, dans la limite de
`storage.volume_quota_mib`. `GET /v1/apps/:id/volumes` les liste ;
`DELETE /v1/apps/:id/volumes/:name` en supprime un (et son contenu), réservé
aux rôles qui peuvent supprimer des applications.

Tout ce que l'un contient part avec vous dans un seul fichier : **Télécharger**, à côté de lui dans
les réglages de l'application, depuis un téléphone aussi, ou `hostrix volumes shop take data`.
C'est une archive (`.tar.gz`) faite pendant que vous la prenez : l'application continue, et ce
qu'elle écrit pendant ce temps y est ou non (arrêtez-la d'abord pour un fichier qui doit être d'un
seul instant, comme SQLite). L'adresse du fichier vaut une heure : qui l'a lit tout.

Supprimer une application retire ses versions construites et ses images. Ses volumes sont
mis de côté pendant `storage.keep_deleted_days` (30 jours), puis effacés : une suppression
regrettée ne perd rien. Créez l'application de nouveau, puis touchez *Les reprendre* dans ses
réglages, ou choisissez à qui les donner sur la page *Sauvegardes* du tableau de bord
(`GET /v1/volumes/deleted`, `POST /v1/volumes/deleted/:id/give`). Ce que l'application avait
sous les mêmes noms est mis de côté à son tour. `DELETE /v1/volumes/deleted/:id` les efface
tout de suite. Sur un [nœud](servers.md), les volumes restent dans ses données, à effacer à la
main.

Un conteneur avec un volume tourne sous l'utilisateur à qui est le volume, jamais
root : celui de hostrixd, qui peut alors le mesurer, le sauvegarder et le retirer.
Une image à qui il faut un utilisateur précis ne peut pas garder de données ici.

Une application native n'a pas de volume. Ce qu'elle écrit dans son propre dossier (un
cache, un journal) reste quand elle redémarre, et disparaît au déploiement suivant :
gardez ce qui compte dans une base de données, ou mettez l'application dans un
conteneur. Avec `native_isolation = "systemd"`, ce dossier est en lecture seule.

## Le site de HOSTRIX

HOSTRIX héberge son propre site : le `hostrix.toml` à la racine de son dépôt
désigne `site/` (Rythme servi par Facile). Sur un serveur, créez l'application
depuis `maxlestage/HOSTRIX`, branche `master`, et donnez-lui son domaine :

```sh
curl -X POST https://hostrix.example.com/v1/apps -H "authorization: Bearer $TOKEN" -H "content-type: application/json" \
  -d '{"name":"hostrix","repository":"maxlestage/HOSTRIX","branch":"master"}'
```

Chaque push sur `master` le déploie alors, Rythme et Facile installés par HOSTRIX.
