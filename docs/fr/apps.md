# Applications

[Documentation](README.md) · [English](../en/apps.md) · [Español](../es/apps.md)

## D'un push à une application en ligne

1. **Créez** l'application dans le tableau de bord (ou `POST /v1/apps` avec
   `{"name": "boutique"}`) : un nom en lettres minuscules, chiffres et tirets.
2. **Liez** son dépôt GitHub et sa branche (`PUT /v1/apps/:id/repository`).
   Il faut l'application GitHub de `[github]`, installée sur le dépôt.
3. **Poussez**. GitHub appelle `/v1/webhooks/github` (la livraison est vérifiée
   avec le secret du webhook, et jouée une seule fois) ; HOSTRIX récupère le
   commit et :
   - **détecte** la pile (Rust, Node, Python, Go, PHP, Ruby, Java, .NET,
     Rythme, un site statique ou un Dockerfile), ou lit `hostrix.toml` ;
   - **vérifie** que le serveur peut l'accueillir : le disque libre (`deployments.min_free_disk_mib`), la mémoire des nouvelles instances (`run.memory_mib` × `run.instances`, 128 Mio chacune si rien n'est dit), les ports ; sinon, il s'arrête là et dit ce qui manque ;
   - la **construit**, isolée, dans les limites de `[builds]`, et lance les
     tests si le manifeste le demande (un échec arrête le déploiement) ;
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

## Natif ou conteneur

Chaque application tourne en natif (un processus du serveur, en `hostrix`, avec
des limites) ou dans un conteneur Docker (`HOSTRIX_DOCKER=1` à l'installation).
La détection choisit ; `[app] mode` dans le manifeste ou
`POST /v1/apps/:id/mode` décide.

## Le `hostrix.toml` d'un dépôt

Facultatif, à la racine du dépôt, pour dire ce que la détection ne peut
deviner. Chaque partie est facultative ; une clé inconnue est une erreur,
signalée avec son emplacement.

```toml
[app]
stack = "rust"            # rust, node, python, go, php, ruby, java, dotnet, rythme, static, docker
mode = "native"           # ou "container"
root = "services/api"     # où est le projet, dans un monodépôt

[build]
command = "cargo build --release --locked"
test = "cargo test --release --locked"   # un échec arrête le déploiement
output = "target/release/api"
memory_mib = 4096
timeout_secs = 1800
env = { RUSTFLAGS = "-C target-cpu=native" }

[run]
command = "./target/release/api --port $PORT"
port = 8080
instances = 2
memory_mib = 512
cpu_millis = 500
volumes = { data = "/var/lib/data" }   # gardés d'un déploiement à l'autre (conteneurs)

[health]
path = "/health"          # ou command = "./healthcheck", ou tcp = true
interval_secs = 10
timeout_secs = 3
grace_secs = 30
healthy_threshold = 1
unhealthy_threshold = 3

[deploy]
branch = "main"
auto = true

[env]                     # réglages en clair ; les secrets vont dans le tableau de bord
RUST_LOG = "info"
```

## Ce que reçoit une instance

- `PORT` : le port d'écoute (sur `127.0.0.1`) ; le proxy amène le trafic.
- Les variables de `[env]`, puis les secrets de l'application.
- `HOSTRIX_SERVICE_<NOM>` : où se trouve chaque autre application
  (`127.0.0.1:<port>`, stable d'une version à l'autre), pour l'appeler sans
  passer par le proxy.

## Domaines et certificats

- Avec `domains.base = "apps.example.com"`, chaque application est à
  `<nom>.apps.example.com` (le joker `*.apps.example.com` pointant vers le
  serveur).
- Un domaine personnalisé : ajoutez-le (`POST /v1/apps/:id/domains`,
  `{"hostname": "boutique.example.com"}`), faites-le pointer vers le serveur,
  puis vérifiez-le (`POST /v1/apps/:id/domains/:hostname/verify`) : il ne doit
  résoudre que vers les adresses de `domains.server_addresses`.
- Avec `proxy.acme_email`, chaque domaine reçoit un certificat Let's Encrypt
  (HTTP-01) une fois vérifié, renouvelé tout seul ; HTTP redirige vers HTTPS.

## Secrets

`PUT /v1/apps/:id/secrets/:name` avec `{"value": "…"}`, ou le tableau de bord.
Ils sont chiffrés (XChaCha20-Poly1305, sous une clé maîtresse du serveur),
donnés aux constructions et aux instances, masqués dans les journaux, et jamais
réaffichés : la liste ne donne que leurs noms. Un changement s'applique au
déploiement suivant.

## Journaux et métriques

- `GET /v1/apps/:id/logs` avec `q` (recherche), `instance`, `since`, `until`,
  `after`, `limit` ; `GET /v1/apps/:id/logs/follow` les suit en direct.
- `GET /v1/apps/:id/metrics` : processeur et mémoire, par instance.
- Dans le tableau de bord, la même chose, sur téléphone aussi.

## Volumes

Ce qu'une application en conteneur déclare dans `[run] volumes` est gardé d'une
version à l'autre, dans `data_dir`, dans la limite de
`storage.volume_quota_mib`. `GET /v1/apps/:id/volumes` les liste ;
`DELETE /v1/apps/:id/volumes/:name` en supprime un (et son contenu), réservé
aux rôles qui peuvent supprimer des applications.
