# API

[Documentación](README.md) · [English](../en/api.md) · [Français](../fr/api.md)

El panel usa la misma API que usted. Su contrato completo, con los esquemas de
peticiones y respuestas, es [openapi.json](../openapi.json), servido también en
`GET /v1/openapi.json`.

## Principios

- JSON de entrada y de salida, bajo `/v1`; cada respuesta lleva
  `Hostrix-Api-Version: v1`.
- Los errores son *problem details* (`application/problem+json`): `status`,
  `detail`, un `code` estable (`not_found`, `conflict`, `limit_exceeded`,
  `storage_full`…) y `retryable`. Un error interno (`500`) nunca muestra sus
  detalles: están en el registro de hostrixd.
- Las peticiones están limitadas por dirección (`[api] rate_limit_*`): por
  encima del límite, `429`.

## Iniciar sesión

```sh
curl -s http://127.0.0.1:7070/v1/auth/sign-in \
  -H 'content-type: application/json' \
  -d '{"email":"usted@example.com","password":"…"}'
# {"token":"…","session":{"id":"ses_…","expires_at":"…"}}
```

Con la autenticación en dos pasos, añada `"code"`: el código TOTP, o un código
de recuperación. Después envíe `Authorization: Bearer <token>`. Para scripts,
cree mejor un token de API: `POST /v1/tokens` con
`{"name":"ci","valid_for_days":90}`.

Con un proveedor (`sign_in_with` de `GET /v1/info` lo nombra), desde un navegador:
`POST /v1/auth/oidc/start` da `{url, ticket}`; el proveedor devuelve el navegador al
panel con `state` y `code`; `POST /v1/auth/oidc/finish` toma
`{ticket, state, authorization_code}` y responde lo mismo.

Un programa tiene su propia cuenta (`POST /v1/service-accounts`) con sus claves,
o sin ellas: `POST /v1/auth/workload` con `{"service_account":"ci","token":"…"}`,
el token firmado por su CI, responde una clave de una hora. Véase
[Programas](operations.md#programas-tokens-limitados-reglas-de-acceso).

## Versiones

La API se sirve dos veces, una junto a otra: `/v1/…`, y `/api/v2/…`, que
responde a cada ruta de v1 de la misma forma (`/api/v2/apps` es `/v1/apps`),
con la cabecera `hostrix-api-version: v2`; su documento está en
`GET /api/v2/openapi.json`. Cuando v2 se aparte de v1, tendrá rutas propias;
hasta entonces, una prueba comprueba que ambas responden igual. Otra versión
(`/v3/…`, `/api/v3/…`) recibe un 404 `unsupported_version` con las versiones
servidas (`supported`); `GET /v1/info` también las da.

## Eventos en directo

`GET /v1/events` abre un WebSocket por el que llega cada evento en cuanto ocurre
(despliegues, sus pasos, instancias, salud, caídas, alertas, dominios…),
filtrado con `app=`, `kinds=`, y `replay=` para los más recientes. Se firma con
`Authorization: Bearer`, o, desde un navegador, que no puede enviar esa cabecera
en un WebSocket, con `?ticket=` obtenido de `POST /v1/events/ticket` (de corta
duración, de un solo uso).

Los registros y las medidas llegan en directo del mismo modo, cada uno por su
WebSocket, firmado como los eventos (cabecera o ticket) y comprobado de nuevo
cada minuto:

| Qué | Dónde | Cada mensaje |
| --- | --- | --- |
| Builds, despliegues, instancias, alertas, incidentes, nodos de un clúster | `GET /v1/events` (`kinds=build_step,build_log`, `deployment_step`, `alert`, `incident_changed`, `node_changed`, `region_changed`, `budget_alert`…) | Un evento |
| Los registros de una aplicación | `GET /v1/apps/:id/logs/live` | Una línea: `{"seq", "at", "instance", "line"}` |
| Las medidas del servidor | `GET /v1/metrics/live` | `{"type": "host", "sample": {…}}` |
| Las medidas de una aplicación | `GET /v1/apps/:id/metrics/live` | `{"type": "app", "sample": {…}}`, y `"traffic"` para sus peticiones |

- Registros: `tail=` envía primero las últimas líneas (1000 como máximo),
  `q=` conserva las líneas que contienen un texto, `instance=` las de una
  instancia. Tras una desconexión, ábralo de nuevo con `after=` y el `seq` de
  la última línea leída: nada se pierde y nada llega dos veces.
- Medidas: un mensaje por cada medida tomada (cada 15 segundos), la última
  en cuanto se abre el socket.
- Un socket se cierra con el código `4401` cuando su credencial ya no da
  acceso, o cuando la aplicación se elimina.

## Un cliente Rust

La crate `hostrix-sdk` (en `crates/hostrix-sdk`) es esta API en forma de
funciones Rust: inicio de sesión y tokens, aplicaciones, despliegues,
releases y vueltas atrás, registros, estado, incidentes e informes, dominios,
nodos.

```rust
use hostrix_sdk::{Client, models::{LogQuery, NewApp}};

let mut hostrix = Client::new("https://hostrix.example.com")?;
hostrix.sign_in("you@example.com", "…", None).await?;   // o .with_token("…")
let app = hostrix.create_app(&NewApp::named("shop")).await?;
hostrix.deploy("shop", "production", None, false).await?;
for line in hostrix.logs("shop", &LogQuery::default()).await? {
    println!("{}", line.line);
}
```

- Cada método es una ruta y responde un valor tipado; un campo que la API
  añada más tarde se ignora, así que un cliente construido hoy funciona con
  un servidor más reciente. Las pruebas de la crate leen cada modelo frente a
  `openapi.json`.
- Un rechazo es `Error::Api` con el `status`, el `code`, lo que se dijo,
  `retryable` y el número de la petición; un servidor inalcanzable es
  `Error::Transport`.
- El token va al servidor para el que se creó el cliente y a ningún otro
  sitio: las redirecciones no se siguen, y `http://` se rechaza salvo hacia
  esta máquina (`Client::insecure` lo acepta en una red privada). Los tokens
  y las claves privadas no se muestran con `{:?}`.
- Una ruta sin método se llama con
  `hostrix.request("GET", "/v1/apps/shop/secrets", &[], None)`.
- Las copias de seguridad no tienen ruta: se gestionan en el servidor. Su
  estado está en `hostrix.status()` (`status.of("backup")`).

## El núcleo de los clientes móviles

La crate `hostrix-mobile-core` contiene lo que comparten los clientes iOS y
Android, sin sus pantallas (que aún no existen). Se apoya en `hostrix-sdk`:

- **Un solo estado** (`State`) es todo lo que muestra una pantalla: los
  servidores conocidos, la cuenta y lo que puede hacer, el estado, las
  aplicaciones, los incidentes, los nodos, la aplicación abierta con sus
  despliegues, sus releases y sus registros. `Core::watch` dice cuándo cambia.
- **Las acciones** (`Action`) son todo lo que una persona puede hacer: iniciar
  y cerrar sesión, pasar a otro servidor, actualizar, abrir, desplegar,
  reiniciar, volver atrás. `Core::act` las hace; lo que resultó está en el
  estado.
- **El dispositivo** está detrás de un trait (`Device`): una caja fuerte para
  los tokens (Keychain, Keystore), ajustes sin ningún secreto, un reloj.
  `MemoryDevice` lo sustituye en las pruebas.
- La contraseña se envía una vez y nunca se guarda. El dispositivo tiene un
  token con su nombre, válido 90 días y reemplazado mientras se usa: revocarlo
  solo cierra la sesión de ese dispositivo. Sin red, las últimas respuestas
  siguen en pantalla, y una acción se rechaza en vez de hacerse más tarde.
- Un cliente en Swift o en Kotlin le habla en JSON: `Core::act_json`,
  `Core::state_json`.

## Rutas

Lo que pide cada ruta: **público**, **con sesión**, o un permiso (que tienen los
roles descritos en [Operaciones](operations.md#usuarios-y-seguridad)). Para una
ruta de una aplicación (`/v1/apps/:id/…`), el permiso viene del rol en la
instalación, o de un rol dado en esa aplicación o en el entorno en cuestión.
Sin él, la respuesta es 403, exista o no la aplicación.

| Ruta | Pide |
| --- | --- |
| `GET /health` | público |
| `GET /health/leader` | público |
| `GET /v1/info` | público |
| `GET /v1/openapi.json` | público |
| `POST /v1/auth/sign-in` | público |
| `POST /v1/auth/workload` | público |
| `POST /v1/doors` | con sesión |
| `GET /.well-known/jwks.json` | público |
| `GET /.well-known/openid-configuration` | público |
| `POST /v1/auth/oidc/start` | público |
| `POST /v1/auth/oidc/finish` | público |
| `POST /v1/auth/sign-out` | con sesión |
| `GET /v1/me` | con sesión |
| `POST /v1/me/totp/setup` | con sesión |
| `POST /v1/me/totp/enable` | con sesión |
| `POST /v1/me/totp/disable` | con sesión |
| `POST /v1/me/recovery-codes` | con sesión |
| `POST /v1/me/password` | con sesión |
| `GET /v1/me/sessions` | con sesión |
| `POST /v1/me/sessions/end-others` | con sesión |
| `DELETE /v1/me/sessions/:id` | con sesión |
| `GET /v1/me/devices` | con sesión |
| `DELETE /v1/me/devices/:id` | con sesión |
| `GET /v1/me/push` | con sesión |
| `POST /v1/me/push` | con sesión |
| `POST /v1/me/push/test` | con sesión |
| `DELETE /v1/me/push/:id` | con sesión |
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
| `GET /v1/roles` | con sesión |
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
| `POST /v1/invitations/look` | público |
| `POST /v1/invitations/accept` | público |
| `POST /v1/setup/look` | público |
| `POST /v1/setup` | público |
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
| `POST /v1/nodes/join` | público |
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
| `GET /v1/machine-images` | con sesión |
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
| `GET /v1/database-engines` | con sesión |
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
| `GET /v1/approvals` | con sesión |
| `GET /v1/repairs` | view_apps |
| `POST /v1/repairs/:id` | deploy, manage_settings o manage_owners, según lo que cuesta la reparación |
| `GET /v1/recommendations` | view_metrics |
| `GET /v1/recommendations/:id` | view_metrics |
| `POST /v1/recommendations/:id` | deploy, manage_apps o manage_settings, según de qué se trate |
| `GET /v1/alerts` | manage_settings |
| `POST /v1/alerts/test` | manage_settings |
| `PUT /v1/alerts/channels/:channel` | manage_settings |
| `DELETE /v1/alerts/channels/:channel` | manage_settings |
| `POST /v1/events/ticket` | view_apps |
| `GET /v1/events` | view_apps |
| `POST /v1/hooks/:key` | público (quien tiene la dirección) |
| `GET /v1/downloads/:key` | público (quien tiene la dirección) |
| `GET /status/:page` | público |
| `POST /v1/webhooks/github` | público (firmado por GitHub) |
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
