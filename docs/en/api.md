# API

[Documentation](README.md) · [Français](../fr/api.md) · [Español](../es/api.md)

The dashboard uses the same API as you. Its full contract, request and answer
schemas included, is [openapi.json](../openapi.json), also served at
`GET /v1/openapi.json`.

## Basics

- JSON in, JSON out, under `/v1`; every answer carries `Hostrix-Api-Version: v1`.
- Errors are *problem details* (`application/problem+json`): `status`,
  `detail`, a stable `code` (`not_found`, `conflict`, `limit_exceeded`,
  `storage_full`…) and `retryable`. An internal error (`500`) never shows its
  details: they are in the journal of hostrixd.
- Requests are limited per address (`[api] rate_limit_*`): past the limit,
  `429`.

## Signing in

```sh
curl -s http://127.0.0.1:7070/v1/auth/sign-in \
  -H 'content-type: application/json' \
  -d '{"email":"you@example.com","password":"…"}'
# {"token":"…","session":{"id":"ses_…","expires_at":"…"}}
```

With two-factor authentication, add `"code"`: the TOTP code, or a recovery
code. Then send `Authorization: Bearer <token>`. For scripts, make an API
token instead: `POST /v1/tokens` with `{"name":"ci","valid_for_days":90}`.

With a provider (`sign_in_with` of `GET /v1/info` names it), from a browser:
`POST /v1/auth/oidc/start` gives `{url, ticket}`; the provider sends the browser
back to the dashboard with `state` and `code`; `POST /v1/auth/oidc/finish` takes
`{ticket, state, authorization_code}` and answers the same.

A program has an account of its own (`POST /v1/service-accounts`) with its
keys, or none: `POST /v1/auth/workload` with `{"service_account":"ci",
"token":"…"}`, the token its CI signed, answers a key of an hour. See
[Programs](operations.md#programs-limited-tokens-rules-of-access).

## Versions

The API is served twice, side by side: `/v1/…`, and `/api/v2/…`, which
answers every route of v1 the same way (`/api/v2/apps` is `/v1/apps`), with
the header `hostrix-api-version: v2`; its document is at
`GET /api/v2/openapi.json`. When v2 parts from v1, it gets routes of its own;
until then, a test checks that both answer the same. Another version
(`/v3/…`, `/api/v3/…`) gets a 404 `unsupported_version` with the versions
served (`supported`); `GET /v1/info` lists them too.

## Live events

`GET /v1/events` opens a WebSocket on which every event arrives as it happens
(deployments, their steps, instances, health, crashes, alerts, domains…),
filtered with `app=`, `kinds=`, and `replay=` for the latest ones. It is
signed with `Authorization: Bearer`, or, from a browser, which cannot send that
header on a WebSocket, with `?ticket=` from `POST /v1/events/ticket` (short
lived, used once).

Logs and measures come live the same way, each on a WebSocket of its own,
signed like the events (header or ticket) and checked again every minute:

| What | Where | Each message |
| --- | --- | --- |
| Builds, deployments, instances, alerts, incidents, the nodes of a cluster | `GET /v1/events` (`kinds=build_step,build_log`, `deployment_step`, `alert`, `incident_changed`, `node_changed`, `region_changed`, `budget_alert`…) | An event |
| The logs of an application | `GET /v1/apps/:id/logs/live` | A line: `{"seq", "at", "instance", "line"}` |
| The measures of the server | `GET /v1/metrics/live` | `{"type": "host", "sample": {…}}` |
| The measures of an application | `GET /v1/apps/:id/metrics/live` | `{"type": "app", "sample": {…}}`, and `"traffic"` for its requests |

- Logs: `tail=` sends the last lines first (1000 at most), `q=` keeps the
  lines containing a text, `instance=` those of one instance. After a
  disconnection, open it again with `after=` and the `seq` of the last line
  read: nothing is lost and nothing comes twice.
- Measures: one message for each sample taken (every 15 seconds), the last
  one as soon as the socket opens.
- A socket closes with the code `4401` when its credential no longer gives
  access, or when the application is deleted.

## A Rust client

The crate `hostrix-sdk` (in `crates/hostrix-sdk`) is this API as Rust
functions: signing in and tokens, applications, deployments, releases and
rollbacks, logs, status, incidents and reports, domains, nodes.

```rust
use hostrix_sdk::{Client, models::{LogQuery, NewApp}};

let mut hostrix = Client::new("https://hostrix.example.com")?;
hostrix.sign_in("you@example.com", "…", None).await?;   // or .with_token("…")
let app = hostrix.create_app(&NewApp::named("shop")).await?;
hostrix.deploy("shop", "production", None, false).await?;
for line in hostrix.logs("shop", &LogQuery::default()).await? {
    println!("{}", line.line);
}
```

- Every method is one route and answers a typed value; a field the API adds
  later is ignored, so a client built today works with a newer server. The
  tests of the crate read every model against `openapi.json`.
- A refusal is `Error::Api` with the `status`, the `code`, what was said,
  `retryable` and the number of the request; a server not reached is
  `Error::Transport`.
- The token goes to the server the client was made for and nowhere else:
  redirects are not followed, and `http://` is refused except to this
  machine (`Client::insecure` accepts it on a private network). Tokens and
  private keys are not printed by `{:?}`.
- A route without a method is called with
  `hostrix.request("GET", "/v1/apps/shop/secrets", &[], None)`.
- Backups have no route: they are handled on the server. How they are is in
  `hostrix.status()` (`status.of("backup")`).

## The core of the mobile clients

The crate `hostrix-mobile-core` holds what the iOS and Android clients share,
without their screens (they are not made yet). It is written on `hostrix-sdk`:

- **One state** (`State`) is everything a screen shows: the servers known, the
  account and what it may do, the status, the applications, the incidents, the
  nodes, the application opened with its deployments, releases and logs.
  `Core::watch` tells when it changes.
- **Actions** (`Action`) are everything a person can do: sign in and out, go to
  another server, refresh, open, deploy, restart, roll back. `Core::act` does
  them; what came of it is in the state.
- **The device** is behind a trait (`Device`): a safe for the tokens (Keychain,
  Keystore), settings without any secret, a clock. `MemoryDevice` stands for
  it in the tests.
- The password is sent once and never kept. The device holds a token named
  after it, valid 90 days and replaced while it is used: revoking it signs out
  that device alone. Without the network, the last answers stay on the screen,
  and an action is refused rather than done later.
- A client in Swift or Kotlin speaks to it in JSON: `Core::act_json`,
  `Core::state_json`.

## Routes

What each route needs: **public**, **signed in**, or a permission (held by the
roles of [Operations](operations.md#users-and-security)). For a route of one
application (`/v1/apps/:id/…`), the permission is held through the role on
the installation, or through a role given on that application or on the
environment concerned. Who lacks it is answered 403 whether the application
exists or not.

| Route | Needs |
| --- | --- |
| `GET /health` | public |
| `GET /health/leader` | public |
| `GET /v1/info` | public |
| `GET /v1/openapi.json` | public |
| `POST /v1/auth/sign-in` | public |
| `POST /v1/auth/workload` | public |
| `POST /v1/doors` | signed in |
| `GET /.well-known/jwks.json` | public |
| `GET /.well-known/openid-configuration` | public |
| `POST /v1/auth/oidc/start` | public |
| `POST /v1/auth/oidc/finish` | public |
| `POST /v1/auth/sign-out` | signed in |
| `GET /v1/me` | signed in |
| `POST /v1/me/totp/setup` | signed in |
| `POST /v1/me/totp/enable` | signed in |
| `POST /v1/me/totp/disable` | signed in |
| `POST /v1/me/recovery-codes` | signed in |
| `POST /v1/me/password` | signed in |
| `GET /v1/me/sessions` | signed in |
| `POST /v1/me/sessions/end-others` | signed in |
| `DELETE /v1/me/sessions/:id` | signed in |
| `GET /v1/me/devices` | signed in |
| `DELETE /v1/me/devices/:id` | signed in |
| `GET /v1/me/push` | signed in |
| `POST /v1/me/push` | signed in |
| `POST /v1/me/push/test` | signed in |
| `DELETE /v1/me/push/:id` | signed in |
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
| `GET /v1/roles` | signed in |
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
| `GET /v1/machine-images` | signed in |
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
| `GET /v1/database-engines` | signed in |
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
| `GET /v1/approvals` | signed in |
| `GET /v1/repairs` | view_apps |
| `POST /v1/repairs/:id` | deploy, manage_settings or manage_owners, as the repair costs |
| `GET /v1/recommendations` | view_metrics |
| `GET /v1/recommendations/:id` | view_metrics |
| `POST /v1/recommendations/:id` | deploy, manage_apps or manage_settings, as what it is about |
| `GET /v1/alerts` | manage_settings |
| `POST /v1/alerts/test` | manage_settings |
| `PUT /v1/alerts/channels/:channel` | manage_settings |
| `DELETE /v1/alerts/channels/:channel` | manage_settings |
| `POST /v1/events/ticket` | view_apps |
| `GET /v1/events` | view_apps |
| `POST /v1/hooks/:key` | public (whoever has the address) |
| `GET /v1/downloads/:key` | public (whoever has the address) |
| `GET /status/:page` | public |
| `POST /v1/webhooks/github` | public (signed by GitHub) |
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
