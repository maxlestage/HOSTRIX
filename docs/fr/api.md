# API

[Documentation](README.md) · [English](../en/api.md) · [Español](../es/api.md)

Le tableau de bord utilise la même API que vous. Son contrat complet, schémas
des requêtes et des réponses compris, est [openapi.json](../openapi.json), aussi
servi sur `GET /v1/openapi.json`.

## Principes

- Du JSON en entrée et en sortie, sous `/v1` ; chaque réponse porte
  `Hostrix-Api-Version: v1`.
- Les erreurs sont des *problem details* (`application/problem+json`) :
  `status`, `detail`, un `code` stable (`not_found`, `conflict`,
  `limit_exceeded`, `storage_full`…) et `retryable`. Une erreur interne (`500`)
  ne montre jamais ses détails : ils sont dans le journal de hostrixd.
- Les requêtes sont limitées par adresse (`[api] rate_limit_*`) : au-delà,
  `429`.

## Se connecter

```sh
curl -s http://127.0.0.1:7070/v1/auth/sign-in \
  -H 'content-type: application/json' \
  -d '{"email":"vous@example.com","password":"…"}'
# {"token":"…","session":{"id":"ses_…","expires_at":"…"}}
```

Avec l'authentification à deux facteurs, ajoutez `"code"` : le code TOTP, ou un
code de secours. Envoyez ensuite `Authorization: Bearer <jeton>`. Pour des
scripts, créez plutôt un jeton d'API : `POST /v1/tokens` avec
`{"name":"ci","valid_for_days":90}`.

Avec un fournisseur (`sign_in_with` de `GET /v1/info` le nomme), depuis un
navigateur : `POST /v1/auth/oidc/start` donne `{url, ticket}` ; le fournisseur
renvoie le navigateur au tableau de bord avec `state` et `code` ;
`POST /v1/auth/oidc/finish` prend `{ticket, state, authorization_code}` et répond
la même chose.

Un programme a son propre compte (`POST /v1/service-accounts`) avec ses clés, ou
sans : `POST /v1/auth/workload` avec `{"service_account":"ci","token":"…"}`, le
jeton signé par sa CI, répond une clé d'une heure. Voir
[Programmes](operations.md#programmes-jetons-limités-règles-daccès).

## Versions

L'API est servie deux fois, côte à côte : `/v1/…`, et `/api/v2/…`, qui répond
à chaque route de v1 de la même façon (`/api/v2/apps` est `/v1/apps`), avec
l'en-tête `hostrix-api-version: v2` ; son document est sur
`GET /api/v2/openapi.json`. Quand v2 s'écartera de v1, elle aura ses propres
routes ; d'ici là, un test vérifie que les deux répondent pareil. Une autre
version (`/v3/…`, `/api/v3/…`) reçoit une 404 `unsupported_version` avec les
versions servies (`supported`) ; `GET /v1/info` les donne aussi.

## Événements en direct

`GET /v1/events` ouvre un WebSocket sur lequel chaque événement arrive quand il
se produit (déploiements, leurs étapes, instances, santé, plantages, alertes,
domaines…), filtré avec `app=`, `kinds=`, et `replay=` pour les plus récents. Il
est signé avec `Authorization: Bearer`, ou, depuis un navigateur, qui ne peut
pas envoyer cet en-tête sur un WebSocket, avec `?ticket=` obtenu par
`POST /v1/events/ticket` (de courte durée, à usage unique).

Les journaux et les mesures arrivent en direct de la même façon, chacun sur
son WebSocket, signé comme les événements (en-tête ou ticket) et revérifié
chaque minute :

| Quoi | Où | Chaque message |
| --- | --- | --- |
| Builds, déploiements, instances, alertes, incidents, nœuds d'un cluster | `GET /v1/events` (`kinds=build_step,build_log`, `deployment_step`, `alert`, `incident_changed`, `node_changed`, `region_changed`, `budget_alert`…) | Un événement |
| Les journaux d'une application | `GET /v1/apps/:id/logs/live` | Une ligne : `{"seq", "at", "instance", "line"}` |
| Les mesures du serveur | `GET /v1/metrics/live` | `{"type": "host", "sample": {…}}` |
| Les mesures d'une application | `GET /v1/apps/:id/metrics/live` | `{"type": "app", "sample": {…}}`, et `"traffic"` pour ses requêtes |

- Journaux : `tail=` envoie d'abord les dernières lignes (1000 au plus),
  `q=` garde les lignes contenant un texte, `instance=` celles d'une
  instance. Après une déconnexion, rouvrez-le avec `after=` et le `seq` de la
  dernière ligne lue : rien n'est perdu et rien n'arrive deux fois.
- Mesures : un message par mesure prise (toutes les 15 secondes), la dernière
  dès l'ouverture du socket.
- Un socket se ferme avec le code `4401` quand son identifiant ne donne plus
  accès, ou quand l'application est supprimée.

## Un client Rust

La crate `hostrix-sdk` (dans `crates/hostrix-sdk`) est cette API sous forme
de fonctions Rust : connexion et jetons, applications, déploiements, releases
et retours en arrière, journaux, état, incidents et rapports, domaines,
nœuds.

```rust
use hostrix_sdk::{Client, models::{LogQuery, NewApp}};

let mut hostrix = Client::new("https://hostrix.example.com")?;
hostrix.sign_in("you@example.com", "…", None).await?;   // ou .with_token("…")
let app = hostrix.create_app(&NewApp::named("shop")).await?;
hostrix.deploy("shop", "production", None, false).await?;
for line in hostrix.logs("shop", &LogQuery::default()).await? {
    println!("{}", line.line);
}
```

- Chaque méthode est une route et répond une valeur typée ; un champ que
  l'API ajoute plus tard est ignoré, donc un client construit aujourd'hui
  fonctionne avec un serveur plus récent. Les tests de la crate lisent chaque
  modèle face à `openapi.json`.
- Un refus est `Error::Api` avec le `status`, le `code`, ce qui a été dit,
  `retryable` et le numéro de la requête ; un serveur injoignable est
  `Error::Transport`.
- Le jeton va au serveur pour lequel le client a été créé et nulle part
  ailleurs : les redirections ne sont pas suivies, et `http://` est refusé
  sauf vers cette machine (`Client::insecure` l'accepte sur un réseau privé).
  Les jetons et les clés privées ne sont pas affichés par `{:?}`.
- Une route sans méthode s'appelle avec
  `hostrix.request("GET", "/v1/apps/shop/secrets", &[], None)`.
- Les sauvegardes n'ont pas de route : elles se gèrent sur le serveur. Leur
  état est dans `hostrix.status()` (`status.of("backup")`).

## Le cœur des clients mobiles

La crate `hostrix-mobile-core` contient ce que partagent les clients iOS et
Android, sans leurs écrans (qui n'existent pas encore). Elle s'appuie sur
`hostrix-sdk` :

- **Un seul état** (`State`) est tout ce qu'un écran montre : les serveurs
  connus, le compte et ce qu'il peut faire, l'état, les applications, les
  incidents, les nœuds, l'application ouverte avec ses déploiements, ses
  releases et ses journaux. `Core::watch` dit quand il change.
- **Des actions** (`Action`) sont tout ce qu'une personne peut faire : se
  connecter et se déconnecter, passer à un autre serveur, actualiser, ouvrir,
  déployer, redémarrer, revenir en arrière. `Core::act` les fait ; ce qu'il en
  est advenu est dans l'état.
- **L'appareil** est derrière un trait (`Device`) : un coffre pour les jetons
  (Keychain, Keystore), des réglages sans aucun secret, une horloge.
  `MemoryDevice` le remplace dans les tests.
- Le mot de passe est envoyé une fois et jamais gardé. L'appareil tient un
  jeton à son nom, valable 90 jours et remplacé tant qu'il sert : le révoquer
  ne déconnecte que cet appareil. Sans réseau, les dernières réponses restent
  à l'écran, et une action est refusée plutôt que faite plus tard.
- Un client en Swift ou en Kotlin lui parle en JSON : `Core::act_json`,
  `Core::state_json`.

## Routes

Ce que demande chaque route : **public**, **connecté**, ou une permission
(détenue par les rôles décrits dans [Exploitation](operations.md#utilisateurs-et-sécurité)).
Pour une route d'une application (`/v1/apps/:id/…`), la permission vient du rôle
sur l'installation, ou d'un rôle donné sur cette application ou sur
l'environnement concerné. Sans elle, la réponse est 403, que l'application
existe ou non.

| Route | Demande |
| --- | --- |
| `GET /health` | public |
| `GET /health/leader` | public |
| `GET /v1/info` | public |
| `GET /v1/openapi.json` | public |
| `POST /v1/auth/sign-in` | public |
| `POST /v1/auth/workload` | public |
| `POST /v1/doors` | connecté |
| `GET /.well-known/jwks.json` | public |
| `GET /.well-known/openid-configuration` | public |
| `POST /v1/auth/oidc/start` | public |
| `POST /v1/auth/oidc/finish` | public |
| `POST /v1/auth/sign-out` | connecté |
| `GET /v1/me` | connecté |
| `POST /v1/me/totp/setup` | connecté |
| `POST /v1/me/totp/enable` | connecté |
| `POST /v1/me/totp/disable` | connecté |
| `POST /v1/me/recovery-codes` | connecté |
| `POST /v1/me/password` | connecté |
| `GET /v1/me/sessions` | connecté |
| `POST /v1/me/sessions/end-others` | connecté |
| `DELETE /v1/me/sessions/:id` | connecté |
| `GET /v1/me/devices` | connecté |
| `DELETE /v1/me/devices/:id` | connecté |
| `GET /v1/me/push` | connecté |
| `POST /v1/me/push` | connecté |
| `POST /v1/me/push/test` | connecté |
| `DELETE /v1/me/push/:id` | connecté |
| `GET /v1/tokens` | manage_own_tokens |
| `POST /v1/tokens` | manage_own_tokens |
| `DELETE /v1/tokens/:id` | manage_own_tokens |
| `GET /v1/service-accounts` | view_users |
| `POST /v1/service-accounts` | manage_users |
| `GET /v1/service-accounts/:name` | view_users |
| `PATCH /v1/service-accounts/:name` | manage_users |
| `DELETE /v1/service-accounts/:name` | manage_users |
| `POST /v1/service-accounts/:name/keys` | manage_users |
| `DELETE /v1/service-accounts/:name/keys/:id` | manage_users |
| `POST /v1/service-accounts/:name/trusts` | manage_users |
| `DELETE /v1/service-accounts/:name/trusts/:id` | manage_users |
| `GET /v1/access-rules` | view_users |
| `PUT /v1/access-rules/:name` | manage_users |
| `DELETE /v1/access-rules/:name` | manage_users |
| `GET /v1/anomalies` | view_audit |
| `PUT /v1/anomalies/:id` | lock_users |
| `GET /v1/security-incidents` | view_audit |
| `POST /v1/security-incidents` | lock_users |
| `GET /v1/security-incidents/:id` | view_audit |
| `POST /v1/security-incidents/:id/close` | lock_users |
| `POST /v1/security-incidents/:id/measures/:measure` | lock_users |
| `GET /v1/consumption` | view_metrics |
| `GET /v1/billing/settings` | view_metrics |
| `PUT /v1/billing/settings` | manage_organizations |
| `GET /v1/billing/tariffs` | view_metrics |
| `POST /v1/billing/tariffs` | manage_organizations |
| `DELETE /v1/billing/tariffs/:tariff` | manage_organizations |
| `GET /v1/billing/plans` | view_metrics |
| `PUT /v1/billing/plans/:plan` | manage_organizations |
| `DELETE /v1/billing/plans/:plan` | manage_organizations |
| `POST /v1/billing/close` | manage_organizations |
| `GET /v1/billing/reconciliation` | manage_organizations |
| `GET /v1/billing/invoices` | manage_organizations |
| `GET /v1/billing/invoices/:number` | manage_organizations |
| `GET /v1/compliance` | view_audit |
| `POST /v1/compliance/look` | view_audit |
| `GET /v1/audit/collection` | view_audit |
| `GET /v1/audit/regions` | view_audit |
| `GET /v1/vulnerabilities` | view_apps |
| `GET /v1/apps/:id/vulnerabilities` | view_apps |
| `POST /v1/apps/:id/vulnerabilities/look` | deploy |
| `PUT /v1/apps/:id/vulnerabilities/waivers/:advisory` | manage_apps |
| `DELETE /v1/apps/:id/vulnerabilities/waivers/:advisory` | manage_apps |
| `GET /v1/apps/:id/builds/:build/sbom` | view_apps |
| `GET /v1/apps/:id/builds/:build/provenance` | view_apps |
| `GET /v1/provenance-key` | view_apps |
| `GET /v1/keys` | view_audit |
| `POST /v1/keys/rotate` | manage_settings |
| `DELETE /v1/keys/retired` | manage_settings |
| `GET /v1/users` | view_users |
| `POST /v1/users` | manage_users |
| `PATCH /v1/users/:id` | manage_users |
| `POST /v1/users/:id/totp/reset` | manage_users |
| `DELETE /v1/users/:id/identity` | manage_users |
| `GET /v1/users/:id/access` | view_users |
| `POST /v1/users/:id/lock` | lock_users |
| `GET /v1/audit` | view_audit |
| `GET /v1/audit/integrity` | view_audit |
| `GET /v1/roles` | connecté |
| `GET /v1/apps/:id/access` | manage_access |
| `PUT /v1/apps/:id/access/:user` | manage_access |
| `DELETE /v1/apps/:id/access/:user` | manage_access |
| `GET /v1/apps/:id/network` | view_apps |
| `PUT /v1/apps/:id/network/reaches/:other` | manage_apps |
| `DELETE /v1/apps/:id/network/reaches/:other` | manage_apps |
| `DELETE /v1/apps/:id/network/reached-by/:other` | manage_apps |
| `GET /v1/organizations` | view_apps |
| `POST /v1/organizations` | manage_organizations |
| `GET /v1/organizations/:org` | view_apps |
| `PATCH /v1/organizations/:org` | manage_access |
| `DELETE /v1/organizations/:org` | manage_organizations |
| `PUT /v1/organizations/:org/quotas` | manage_organizations |
| `GET /v1/organizations/:org/capacity` | view_apps |
| `PUT /v1/organizations/:org/capacity` | manage_organizations |
| `GET /v1/organizations/:org/consumption` | view_metrics |
| `GET /v1/organizations/:org/billing` | view_metrics |
| `GET /v1/organizations/:org/bill` | view_metrics |
| `GET /v1/organizations/:org/bills` | view_metrics |
| `GET /v1/organizations/:org/invoices/:number` | view_metrics |
| `PUT /v1/organizations/:org/plan` | manage_organizations |
| `PUT /v1/organizations/:org/discount` | manage_organizations |
| `PUT /v1/organizations/:org/budget` | manage_apps |
| `POST /v1/organizations/:org/credits` | manage_organizations |
| `DELETE /v1/organizations/:org/credits/:credit` | manage_organizations |
| `GET /v1/organizations/:org/members` | manage_access |
| `PUT /v1/organizations/:org/members/:user` | manage_access |
| `DELETE /v1/organizations/:org/members/:user` | manage_access |
| `GET /v1/organizations/:org/invitations` | manage_access |
| `POST /v1/organizations/:org/invitations` | manage_access |
| `DELETE /v1/organizations/:org/invitations/:invitation` | manage_access |
| `POST /v1/invitations/look` | public |
| `POST /v1/invitations/accept` | public |
| `POST /v1/setup/look` | public |
| `POST /v1/setup` | public |
| `GET /v1/organizations/:org/projects` | view_apps |
| `POST /v1/organizations/:org/projects` | manage_apps |
| `GET /v1/organizations/:org/projects/:project` | view_apps |
| `DELETE /v1/organizations/:org/projects/:project` | delete_apps |
| `GET /v1/organizations/:org/projects/:project/variables` | view_apps |
| `PATCH /v1/organizations/:org/projects/:project/variables` | manage_apps |
| `GET /v1/organizations/:org/status-pages` | view_apps |
| `PUT /v1/organizations/:org/status-pages/:page` | manage_apps |
| `DELETE /v1/organizations/:org/status-pages/:page` | manage_apps |
| `GET /v1/organizations/:org/projects/:project/secrets` | view_apps |
| `GET /v1/organizations/:org/projects/:project/secrets/:name` | manage_secrets |
| `PUT /v1/organizations/:org/projects/:project/secrets/:name` | manage_secrets |
| `POST /v1/organizations/:org/projects/:project/secrets/:name/revoke` | manage_secrets |
| `POST /v1/organizations/:org/projects/:project/secrets/:name/restore` | manage_secrets |
| `DELETE /v1/organizations/:org/projects/:project/secrets/:name` | manage_secrets |
| `GET /v1/organizations/:org/projects/:project/access` | manage_access |
| `PUT /v1/organizations/:org/projects/:project/access/:user` | manage_access |
| `DELETE /v1/organizations/:org/projects/:project/access/:user` | manage_access |
| `PUT /v1/apps/:id/project` | manage_access |
| `DELETE /v1/apps/:id/project` | manage_access |
| `GET /v1/apps` | view_apps |
| `POST /v1/apps` | manage_apps |
| `GET /v1/apps/:id` | view_apps |
| `PATCH /v1/apps/:id` | manage_apps |
| `DELETE /v1/apps/:id` | delete_apps |
| `GET /v1/apps/:id/mode` | view_apps |
| `POST /v1/apps/:id/mode` | manage_apps |
| `PUT /v1/apps/:id/repository` | manage_apps |
| `DELETE /v1/apps/:id/repository` | manage_apps |
| `PUT /v1/apps/:id/image` | manage_apps |
| `POST /v1/files/:id` | manage_apps |
| `GET /v1/apps/:id/releases` | view_apps |
| `GET /v1/apps/:id/deployments` | view_apps |
| `POST /v1/apps/:id/rollback` | deploy |
| `POST /v1/apps/:id/restart` | deploy |
| `GET /v1/apps/:id/domains` | view_apps |
| `POST /v1/apps/:id/domains` | manage_domains |
| `POST /v1/apps/:id/domains/:hostname/verify` | manage_domains |
| `DELETE /v1/apps/:id/domains/:hostname` | manage_domains |
| `PUT /v1/apps/:id/domains/:hostname/forward` | manage_domains |
| `DELETE /v1/apps/:id/domains/:hostname/forward` | manage_domains |
| `GET /v1/apps/:id/environments/:env/variables` | view_apps |
| `PATCH /v1/apps/:id/environments/:env/variables` | manage_apps |
| `GET /v1/apps/:id/secrets` | view_apps |
| `GET /v1/apps/:id/secrets/:name` | manage_secrets |
| `PUT /v1/apps/:id/secrets/:name` | manage_secrets |
| `POST /v1/apps/:id/secrets/:name/revoke` | manage_secrets |
| `POST /v1/apps/:id/secrets/:name/restore` | manage_secrets |
| `DELETE /v1/apps/:id/secrets/:name` | manage_secrets |
| `GET /v1/apps/:id/logs` | view_logs |
| `GET /v1/apps/:id/logs/follow` | view_logs |
| `GET /v1/apps/:id/logs/live` | view_logs |
| `GET /v1/apps/:id/logs/destination` | view_logs |
| `PUT /v1/apps/:id/logs/destination` | manage_apps |
| `DELETE /v1/apps/:id/logs/destination` | manage_apps |
| `GET /v1/server/logs` | manage_settings |
| `PUT /v1/server/logs` | manage_settings |
| `DELETE /v1/server/logs` | manage_settings |
| `GET /v1/apps/:id/traces` | view_logs |
| `GET /v1/apps/:id/traces/:trace` | view_logs |
| `GET /v1/apps/:id/metrics` | view_metrics |
| `GET /v1/apps/:id/metrics/live` | view_metrics |
| `GET /v1/apps/:id/traffic` | view_metrics |
| `GET /v1/apps/:id/usage` | view_metrics |
| `GET /v1/report` | view_metrics |
| `GET /v1/advice` | view_metrics |
| `GET /v1/apps/:id/environments/:env/advice` | view_metrics |
| `POST /v1/apps/:id/environments/:env/advice/apply` | deploy |
| `GET /v1/apps/:id/environments/:env/forecast` | view_metrics |
| `GET /v1/apps/:id/environments/:env/estimate` | view_metrics |
| `GET /v1/apps/:id/volumes` | view_apps |
| `DELETE /v1/apps/:id/volumes/:name` | delete_apps |
| `POST /v1/apps/:id/volumes/:name/link` | manage_secrets |
| `GET /v1/volumes/deleted` | delete_apps |
| `POST /v1/volumes/deleted/:id/give` | delete_apps |
| `DELETE /v1/volumes/deleted/:id` | delete_apps |
| `GET /v1/apps/:id/backups` | view_apps |
| `PUT /v1/apps/:id/backups` | manage_apps |
| `POST /v1/apps/:id/backups` | deploy |
| `POST /v1/apps/:id/backups/check` | deploy |
| `GET /v1/apps/:id/triggers` | view_apps |
| `GET /v1/apps/:id/executions` | view_logs |
| `POST /v1/apps/:id/executions` | deploy |
| `GET /v1/apps/:id/executions/:execution` | view_logs |
| `POST /v1/apps/:id/executions/:execution` | deploy |
| `GET /v1/apps/:id/backups/restorable` | view_apps |
| `POST /v1/apps/:id/backups/restore` | delete_apps |
| `GET /v1/recovery` | view_apps |
| `GET /v1/apps/:id/recovery` | view_apps |
| `PUT /v1/apps/:id/recovery` | manage_apps |
| `GET /v1/apps/:id/environments` | view_apps |
| `POST /v1/apps/:id/environments` | manage_apps |
| `PUT /v1/apps/:id/environments/:env` | manage_apps |
| `DELETE /v1/apps/:id/environments/:env` | delete_apps |
| `POST /v1/apps/:id/environments/:env/deploy` | deploy |
| `POST /v1/apps/:id/environments/:env/scale` | deploy |
| `PUT /v1/apps/:id/environments/:env/bounds` | deploy |
| `PUT /v1/apps/:id/environments/:env/closed` | deploy |
| `DELETE /v1/apps/:id/environments/:env/closed` | deploy |
| `PUT /v1/apps/:id/environments/:env/password` | deploy |
| `DELETE /v1/apps/:id/environments/:env/password` | deploy |
| `PUT /v1/apps/:id/environments/:env/hook` | deploy |
| `DELETE /v1/apps/:id/environments/:env/hook` | deploy |
| `GET /v1/apps/:id/autoscaling` | view_apps |
| `PUT /v1/apps/:id/autoscaling` | deploy |
| `GET /v1/apps/:id/nodes` | view_apps |
| `PUT /v1/apps/:id/nodes` | manage_apps |
| `GET /v1/apps/:id/strategy` | view_apps |
| `PUT /v1/apps/:id/strategy` | manage_apps |
| `GET /v1/apps/:id/canary` | view_apps |
| `POST /v1/apps/:id/canary` | deploy |
| `GET /v1/apps/:id/previews` | view_apps |
| `GET /v1/templates` | view_apps |
| `GET /v1/templates/:name` | view_apps |
| `GET /v1/edges` | manage_settings |
| `GET /v1/apps/:id/edge` | view_apps |
| `POST /v1/apps/:id/edge/purge` | deploy |
| `GET /v1/nodes` | manage_settings |
| `POST /v1/nodes` | manage_settings |
| `POST /v1/nodes/invitations` | manage_settings |
| `POST /v1/nodes/join` | public |
| `DELETE /v1/nodes/:name` | manage_settings |
| `POST /v1/nodes/:name/drain` | manage_settings |
| `POST /v1/nodes/:name/reintegrate` | manage_settings |
| `PUT /v1/nodes/:name/labels` | manage_settings |
| `PUT /v1/nodes/:name/zone` | manage_settings |
| `GET /v1/regions` | manage_settings |
| `POST /v1/regions` | manage_settings |
| `PUT /v1/regions/:region` | manage_settings |
| `DELETE /v1/regions/:region` | manage_settings |
| `POST /v1/regions/:region/drain` | manage_settings |
| `POST /v1/regions/:region/reintegrate` | manage_settings |
| `POST /v1/regions/:region/zones` | manage_settings |
| `DELETE /v1/regions/:region/zones/:zone` | manage_settings |
| `GET /v1/clusters` | manage_settings |
| `POST /v1/clusters` | manage_settings |
| `GET /v1/clusters/:cluster` | manage_settings |
| `DELETE /v1/clusters/:cluster` | manage_settings |
| `POST /v1/clusters/:cluster/orders` | manage_settings |
| `DELETE /v1/clusters/:cluster/orders/:order` | manage_settings |
| `GET /v1/uplink` | manage_settings |
| `GET /v1/machine-images` | connecté |
| `GET /v1/machine-hosts` | manage_settings |
| `GET /v1/organizations/:org/machines` | view_apps |
| `POST /v1/organizations/:org/machines` | manage_apps |
| `GET /v1/organizations/:org/machines/:machine` | view_apps |
| `PUT /v1/organizations/:org/machines/:machine` | manage_apps |
| `DELETE /v1/organizations/:org/machines/:machine` | delete_apps |
| `POST /v1/organizations/:org/machines/:machine/start` | manage_apps |
| `POST /v1/organizations/:org/machines/:machine/stop` | manage_apps |
| `POST /v1/organizations/:org/machines/:machine/restart` | manage_apps |
| `POST /v1/organizations/:org/machines/:machine/retry` | manage_apps |
| `GET /v1/organizations/:org/machines/:machine/usage` | view_apps |
| `GET /v1/organizations/:org/machines/:machine/console` | manage_apps |
| `POST /v1/organizations/:org/machines/:machine/console` | manage_apps |
| `GET /v1/organizations/:org/machines/:machine/snapshots` | view_apps |
| `POST /v1/organizations/:org/machines/:machine/snapshots` | manage_apps |
| `DELETE /v1/organizations/:org/machines/:machine/snapshots/:snapshot` | delete_apps |
| `POST /v1/organizations/:org/machines/:machine/snapshots/:snapshot/restore` | delete_apps |
| `GET /v1/database-engines` | connecté |
| `GET /v1/catalog` | view_apps |
| `GET /v1/catalog/:service` | view_apps |
| `GET /v1/organizations/:org/installations` | view_apps |
| `POST /v1/organizations/:org/installations` | manage_apps |
| `GET /v1/organizations/:org/installations/:installation` | view_apps |
| `DELETE /v1/organizations/:org/installations/:installation` | delete_apps |
| `POST /v1/organizations/:org/installations/:installation/update` | manage_apps |
| `POST /v1/organizations/:org/installations/:installation/rollback` | delete_apps |
| `POST /v1/organizations/:org/installations/:installation/retry` | manage_apps |
| `GET /v1/organizations/:org/databases` | view_apps |
| `POST /v1/organizations/:org/databases` | manage_apps |
| `GET /v1/organizations/:org/databases/:database` | view_apps |
| `PUT /v1/organizations/:org/databases/:database` | manage_apps |
| `DELETE /v1/organizations/:org/databases/:database` | delete_apps |
| `POST /v1/organizations/:org/databases/:database/start` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/stop` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/restart` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/retry` | manage_apps |
| `PUT /v1/organizations/:org/databases/:database/apps/:app` | manage_secrets |
| `DELETE /v1/organizations/:org/databases/:database/apps/:app` | manage_secrets |
| `POST /v1/organizations/:org/databases/:database/password` | manage_secrets |
| `POST /v1/organizations/:org/databases/:database/address` | manage_secrets |
| `GET /v1/organizations/:org/databases/:database/usage` | view_apps |
| `GET /v1/organizations/:org/databases/:database/backups` | view_apps |
| `POST /v1/organizations/:org/databases/:database/backups` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/restore` | delete_apps |
| `POST /v1/organizations/:org/databases/:database/copy` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/import` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/export` | manage_secrets |
| `POST /v1/organizations/:org/databases/:database/export/link` | manage_secrets |
| `POST /v1/organizations/:org/databases/:database/update` | manage_apps |
| `PUT /v1/organizations/:org/databases/:database/standbys` | manage_apps |
| `POST /v1/organizations/:org/databases/:database/switch` | manage_apps |
| `GET /v1/organizations/:org/disks` | view_apps |
| `POST /v1/organizations/:org/disks` | manage_apps |
| `GET /v1/organizations/:org/disks/:disk` | view_apps |
| `PUT /v1/organizations/:org/disks/:disk` | manage_apps |
| `DELETE /v1/organizations/:org/disks/:disk` | delete_apps |
| `POST /v1/organizations/:org/disks/:disk/attach` | manage_apps |
| `POST /v1/organizations/:org/disks/:disk/detach` | manage_apps |
| `POST /v1/organizations/:org/disks/:disk/retry` | manage_apps |
| `GET /v1/organizations/:org/disks/:disk/snapshots` | view_apps |
| `POST /v1/organizations/:org/disks/:disk/snapshots` | manage_apps |
| `DELETE /v1/organizations/:org/disks/:disk/snapshots/:snapshot` | delete_apps |
| `POST /v1/organizations/:org/disks/:disk/snapshots/:snapshot/restore` | delete_apps |
| `GET /v1/organizations/:org/networks` | view_apps |
| `POST /v1/organizations/:org/networks` | manage_apps |
| `GET /v1/organizations/:org/networks/:network` | view_apps |
| `PUT /v1/organizations/:org/networks/:network` | manage_apps |
| `DELETE /v1/organizations/:org/networks/:network` | delete_apps |
| `GET /v1/organizations/:org/networks/:network/check` | view_apps |
| `PUT /v1/organizations/:org/networks/:network/members/:machine` | manage_apps |
| `DELETE /v1/organizations/:org/networks/:network/members/:machine` | manage_apps |
| `POST /v1/organizations/:org/networks/:network/peers` | manage_apps |
| `DELETE /v1/organizations/:org/networks/:network/peers/:peer` | manage_apps |
| `GET /v1/organizations/:org/copies` | view_apps |
| `POST /v1/organizations/:org/copies/:copy` | manage_apps |
| `POST /v1/organizations/:org/copies/:copy/restore` | delete_apps |
| `GET /v1/organizations/:org/buckets` | view_apps |
| `POST /v1/organizations/:org/buckets` | manage_apps |
| `GET /v1/organizations/:org/buckets/:bucket` | view_apps |
| `PUT /v1/organizations/:org/buckets/:bucket` | manage_apps |
| `DELETE /v1/organizations/:org/buckets/:bucket` | delete_apps |
| `GET /v1/organizations/:org/buckets/:bucket/objects` | view_apps |
| `DELETE /v1/organizations/:org/buckets/:bucket/objects` | manage_apps |
| `POST /v1/organizations/:org/buckets/:bucket/links` | manage_apps |
| `GET /v1/organizations/:org/object-keys` | manage_secrets |
| `POST /v1/organizations/:org/object-keys` | manage_secrets |
| `DELETE /v1/organizations/:org/object-keys/:key` | manage_secrets |
| `GET /v1/quorum` | manage_settings |
| `POST /v1/quorum/servers` | manage_settings |
| `DELETE /v1/quorum/servers/:server` | manage_settings |
| `POST /v1/quorum/servers/:server/lead` | manage_settings |
| `GET /v1/server/sign-in` | manage_owners |
| `PUT /v1/server/sign-in` | manage_owners |
| `DELETE /v1/server/sign-in` | manage_owners |
| `GET /v1/server/address` | manage_settings |
| `PUT /v1/server/address` | manage_settings |
| `DELETE /v1/server/address` | manage_settings |
| `PUT /v1/server/domain` | manage_settings |
| `DELETE /v1/server/domain` | manage_settings |
| `GET /v1/server/backups` | manage_settings |
| `PUT /v1/server/backups` | manage_owners |
| `DELETE /v1/server/backups` | manage_owners |
| `POST /v1/server/backups` | manage_settings |
| `GET /v1/server/services` | manage_settings |
| `PUT /v1/server/services/:service` | manage_settings |
| `GET /v1/updates` | manage_settings |
| `POST /v1/updates` | manage_settings |
| `GET /v1/plugins` | manage_settings |
| `POST /v1/plugins` | manage_plugins |
| `POST /v1/plugins/:name/enable` | manage_plugins |
| `POST /v1/plugins/:name/disable` | manage_settings |
| `DELETE /v1/plugins/:name` | manage_plugins |
| `GET /v1/plugin-offers` | manage_settings |
| `POST /v1/plugin-offers/:name` | manage_plugins |
| `POST /v1/plugin-revocations` | manage_plugins |
| `POST /v1/apps/:id/placement` | deploy |
| `POST /v1/capacity/simulate` | manage_settings |
| `GET /v1/apps/:id/needs` | view_apps |
| `POST /v1/apps/:id/needs/keys` | manage_secrets |
| `POST /v1/apps/:id/needs/database` | manage_secrets |
| `PUT /v1/apps/:id/needs/:key` | manage_apps |
| `DELETE /v1/apps/:id/needs/:key` | manage_apps |
| `GET /v1/metrics` | view_metrics |
| `GET /v1/metrics/live` | view_metrics |
| `GET /v1/runtimes` | view_metrics |
| `GET /v1/database` | view_metrics |
| `GET /v1/status` | view_apps |
| `GET /v1/incidents` | view_apps |
| `GET /v1/incidents/:id` | view_apps |
| `POST /v1/incidents/:id` | deploy |
| `GET /v1/approvals` | connecté |
| `GET /v1/repairs` | view_apps |
| `POST /v1/repairs/:id` | deploy, manage_settings ou manage_owners, selon ce que coûte la réparation |
| `GET /v1/recommendations` | view_metrics |
| `GET /v1/recommendations/:id` | view_metrics |
| `POST /v1/recommendations/:id` | deploy, manage_apps ou manage_settings, selon ce dont il s'agit |
| `GET /v1/alerts` | manage_settings |
| `POST /v1/alerts/test` | manage_settings |
| `PUT /v1/alerts/channels/:channel` | manage_settings |
| `DELETE /v1/alerts/channels/:channel` | manage_settings |
| `POST /v1/events/ticket` | view_apps |
| `GET /v1/events` | view_apps |
| `POST /v1/hooks/:key` | public (qui a l'adresse) |
| `GET /v1/downloads/:key` | public (qui a l'adresse) |
| `GET /status/:page` | public |
| `POST /v1/webhooks/github` | public (signé par GitHub) |
| `GET /v1/github` | manage_apps |
| `POST /v1/github/connect` | manage_settings |
| `POST /v1/github/finish` | manage_settings |
| `POST /v1/github/here` | manage_settings |
| `DELETE /v1/github` | manage_settings |
| `GET /v1/github/repositories` | manage_apps |
| `GET /v1/repositories/look` | manage_apps |
| `PUT /v1/repositories/token` | manage_settings |
| `GET /v1/repositories/servers` | manage_settings |
| `DELETE /v1/repositories/servers/:server` | manage_settings |
| `GET /v1/registries` | manage_settings |
| `PUT /v1/registries` | manage_settings |
| `DELETE /v1/registries/:registry` | manage_settings |
