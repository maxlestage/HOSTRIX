# Configuración

[Documentación](README.md) · [English](../en/configuration.md) · [Français](../fr/configuration.md)

hostrixd y hostrix-agent leen `/etc/hostrix/hostrix.toml` (o el archivo dado con
`--config`, o en `HOSTRIX_CONFIG`). Cada ajuste tiene un valor por defecto: un
archivo vacío funciona. El ejemplo comentado es
[config/hostrix.example.toml](../../config/hostrix.example.toml).

- Cualquier ajuste puede darse también como variable:
  `HOSTRIX_<SECCIÓN>__<CLAVE>`, dos guiones bajos entre sección y clave
  (`HOSTRIX_API__LISTEN=127.0.0.1:9000`,
  `HOSTRIX_BACKUPS__S3__SECRET_ACCESS_KEY=…`). Los secretos se dan mejor
  así.
- **Lo que se elige desde el panel**: las bases de datos y los buckets de este servidor
  (`PUT /v1/server/services/:service`). La elección se guarda en `/var/lib/hostrix/chosen.toml`, va
  antes que `hostrix.toml` y sigue al servidor en sus copias. La variable
  `HOSTRIX_DATABASES__ENABLED` (o `HOSTRIX_OBJECTS__ENABLED`) la reserva a quien administra el
  sistema. También el destino de las copias (`PUT /v1/server/backups`), cuando `[backups]` no tiene
  ninguno: se guarda con sus claves en `secrets/backups.toml`.
- `hostrix.env`, junto a `hostrix.toml`, admite los mismos ajustes, uno por
  línea: es el lugar de los secretos. Las variables del proceso tienen prioridad
  sobre él. Para crearlo:
  `sudo install -m 0640 -g hostrix /dev/null /etc/hostrix/hostrix.env`.
- Una clave desconocida es un error, y todos los problemas se indican a la vez:
  `hostrixd --check-config` (código de salida 2 si algo va mal).
- `hostrixd --print-config` muestra la configuración vigente, con los secretos
  ocultos.
- `systemctl reload hostrixd` aplica los límites del proxy;
  `systemctl reload hostrix-agent` el cortafuegos. Lo demás: reiniciar.

## `[paths]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `data_dir` | `/var/lib/hostrix` | La base de datos, repositorios, construcciones, artefactos, registros, volúmenes y copias |

## `[api]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `listen` | `127.0.0.1:7070` | Dónde escuchan la API y el panel |
| `dashboard_dir` | `/usr/share/hostrix/dashboard` | El panel servido en `/` |
| `public_url` | ninguna | La dirección del panel. En `https://`, en cuanto hay certificados (`proxy.acme_email`), HOSTRIX lo publica allí por sí mismo, en un nombre o en la dirección IPv4 pública del servidor, con la API y los webhooks ([cómo](install.md#el-panel)). Un nombre elegido desde la página Servidor va delante, sin sustituirla |
| `rate_limit_per_second`, `rate_limit_burst` | `20`, `50` | Peticiones permitidas por dirección |
| `trust_proxy` | `false` | Leer la dirección del cliente en `X-Forwarded-For` (solo cuando otro proxy, que la escribe, publica la API en lugar de HOSTRIX) |

## `[proxy]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `http_port`, `https_port` | `80`, `443` | Los puertos del proxy (también en `hostrixd.socket`) |
| `certificates` | `acme` | `acme`: Let's Encrypt (con `acme_email`); `local`: una autoridad del servidor (servidores internos o de preproducción), su raíz a aceptar en `data_dir/ssl/local-authority.pem` |
| `acme_email` | ninguna | Con ella, cada dominio de una aplicación recibe un certificado de Let's Encrypt, renovado 30 días antes de caducar (antes en su vida si es corto); HTTP redirige entonces a HTTPS |
| `app_port_start`, `app_port_end` | `41000`, `41999` | Los puertos locales dados a las instancias |
| `max_body_mib` | `100` | El cuerpo de petición más grande |
| `max_connections` | `10000` | Conexiones de clientes simultáneas; las siguientes esperan |
| `header_timeout_secs` | `10` | Tiempo de un cliente para enviar sus cabeceras |
| `upstream_timeout_secs` | `60` | Tiempo de una instancia para responder |
| `cache_mib` | `128` | La memoria para las respuestas guardadas, de todas las aplicaciones ([`[edge]`](apps.md#delante-de-la-aplicación)); `0`: ninguna |
| `cache_object_mib` | `8` | La respuesta más grande guardada |
| `connections_per_address` | `1000` | Conexiones simultáneas de una dirección; las siguientes se cierran (`0`: sin límite) |

## `[builds]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `max_parallel` | `2` | Construcciones simultáneas |
| `timeout_secs` | `1800` | Construcción más larga |
| `memory_mib` | `4096` | Memoria de una construcción; por encima, se detiene y el registro lo dice |
| `cpu_millis` | todos | Procesador de una construcción, en milésimas de CPU (`1500`: uno y medio) |
| `disk_mib` | `10240` | Lo que una construcción puede escribir en su carpeta; por encima, se detiene |
| `sandbox` | `true` | Ejecutar las órdenes de construcción en un entorno aislado (bubblewrap): vea [Operaciones](operations.md#usuarios-y-seguridad) |
| `network` | `open` | `open`: la red del servidor, para descargar dependencias; `none`: cortada |

## `[deployments]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `auto_rollback` | `true` | Una versión que cae en bucle una vez en línea (5 caídas en 5 minutos) se sustituye por la última versión que estuvo en línea |
| `min_free_disk_mib` | `1024` | El disco libre reservado para construir; por debajo, un despliegue se rechaza antes de construir nada |
| `artifacts_kept` | `5` | Los artefactos más recientes que se guardan por aplicación |
| `artifacts_max_age_days` | `0` | Los artefactos más antiguos se van (`0`: sin límite) |
| `artifacts_max_mib` | `0` | Lo que pueden pesar los artefactos de una aplicación, los más antiguos primero (`0`: sin límite); el más reciente y los de las versiones en servicio se quedan siempre |
| `previews` | `false` | Cada pull request (nunca la de un fork) tiene su vista previa: un entorno `preview-<número>`, desplegado en cada push, en `preview-<número>-<app>.<domains.base>` |
| `preview_ttl_hours` | `72` | Una vista previa sin push desde hace este tiempo se elimina (también se va al cerrarse su pull request) |
| `look_every_secs` | `120` | Cada repositorio que sigue una aplicación se mira con este intervalo, por los commits que nadie anunció: un repositorio fuera de GitHub, sin la App de GitHub, o un push hecho durante una parada. `0`: nunca |
| `blue_green_keep_mins` | `30` | Con la estrategia blue-green, la versión anterior sigue lista este tiempo para volver atrás |
| `native_isolation` | `process` | Cómo se ejecutan las aplicaciones nativas: `process` (procesos de hostrixd) o `systemd`: cada una un servicio propio creado por hostrix-agent, con un usuario Linux propio (`DynamicUser` de systemd), su artefacto de solo lectura en `/app`, una carpeta donde escribir (`$STATE_DIRECTORY`), un `/tmp` propio, los datos y la configuración de HOSTRIX fuera de su vista, ninguna capacidad. Como servicios siguen mientras HOSTRIX se reinicia o se actualiza, y se retoman tal como están; como procesos se paran y arrancan de nuevo con él |

## `[runtimes]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `install` | `true` | HOSTRIX instala las versiones de entorno de ejecución que le faltan al servidor (Node.js, Python, Go, Rust, Java, Maven, Gradle, .NET, Bun, Deno, Rythme, Facile), con sumas de comprobación verificadas, en `data_dir/runtimes`; `false`: solo las del servidor |
| `rythme_facile_url` | `https://pub-557c67d3ac8344c8a14acaf22f106562.r2.dev` | Dónde se publican Rythme y Facile (`https://`) |

## `[domains]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `base` | ninguna | Cada aplicación recibe `<nombre>.<base>`; el comodín `*.<base>` debe apuntar al servidor. Se elige también desde la página «Servidor» del panel, cuando el archivo no dice nada |
| `server_addresses` | halladas solas | Las direcciones públicas del servidor, a decir cuando está detrás de un router que las traduce: un dominio propio se verifica cuando solo resuelve hacia ellas |

## `[network]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `service_port_start`, `service_port_end` | `40000`, `40999` | Un puerto estable por aplicación, para las demás: `HOSTRIX_SERVICE_<NOMBRE>` |
| `listen` | `["127.0.0.1"]` | Dónde escuchan los puertos de servicio; añada `172.17.0.1` para los contenedores |
| `between_apps` | `open` | Lo que las aplicaciones alcanzan unas de otras: `open` (todas) o `restricted` (solo lo que se dio a cada una). Vea [Operación](operations.md#aplicaciones-separadas) |

## `[firewall]`

Aplicado por hostrix-agent. Vea [Operaciones](operations.md#cortafuegos).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `false` | Si el agente lo aplica |
| `ssh_ports` | `[22]` | Los puertos SSH (nunca vacío: el servidor debe seguir accesible) |
| `open_tcp`, `open_udp` | `[]` | Otros puertos abiertos a todos (los del proxy lo están de todos modos) |
| `trusted` | `[]` | Direcciones o redes admitidas en todo y nunca bloqueadas |
| `trusted_interfaces` | `["docker0"]` | Interfaces admitidas en todo (`br-*` para todas las `br-…`) |
| `cloud_metadata` | `false` | Si las aplicaciones y las compilaciones pueden preguntar al proveedor por este servidor (`169.254.169.254`): en algunos, responde sus claves. Root siempre puede |
| `ping` | `true` | Responder al ping (10 por segundo como máximo) |
| `ssh_connections_per_minute` | `6` | Nuevas conexiones SSH por dirección y minuto |
| `ban_after_failures`, `failure_window_secs` | `5`, `600` | Inicios de sesión fallidos que bloquean una dirección, y en cuánto tiempo |
| `ban_secs`, `max_ban_secs` | `3600`, `604800` | Primer bloqueo; cada siguiente dura el doble, hasta el máximo |
| `nft` | `nft` | El programa nftables |
| `confirm_secs` | `0` | Tras una recarga que cambia lo que entra, los segundos que las reglas nuevas esperan `hostrix-agent --confirm-firewall` antes de que vuelvan las anteriores (0: no espera nunca; 3600 como máximo) |

## `[updates]`

Usado por hostrix-agent. Vea [Operaciones](operations.md#actualizaciones).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `auto` | `false` | Actualizarse solo |
| `url` | la última versión en GitHub | Dónde están `VERSION`, `RELEASE`, su firma y el archivo (o `file:///carpeta`) |
| `check_every_hours` | `24` | Cada cuánto mirar |
| `health_timeout_secs` | `60` | Tiempo del nuevo hostrixd para responder antes de volver atrás |
| `public_keys` | `[]` | Las claves que firman las versiones (64 cifras hexadecimales cada una); necesarias para `auto` y para actualizar los nodos, dadas a cada nodo en su inscripción |
| `node_timeout_secs` | `300` | Tiempo de cada nodo para volver con su nuevo programa y sus instancias (al menos 30) |

## `[storage]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `volume_quota_mib` | `10240` | Lo que pueden contener todos los volúmenes de una aplicación; una alerta al 90 % |
| `keep_deleted_days` | `30` | Días que se guardan aparte los volúmenes de una aplicación eliminada; `0`: se borran con ella |

## `[metrics]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `keep_days` | `90` | Días que se conservan en la base las horas de uso de cada aplicación (1 a 730); ver [Aplicaciones](apps.md#lo-que-una-aplicación-usó-a-lo-largo-de-los-días) |

## `[tracing]`

Cómo se siguen las peticiones a través del proxy; vea
[Aplicaciones](apps.md#seguir-una-petición-las-trazas). Se lee al arrancar
HOSTRIX.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `sample_percent` | `100` | De cien trazas que el proxy empieza, cuántas se registran (0 a 100) |
| `continue_incoming` | `true` | Una petición que llega con un `traceparent` sigue en su traza, registrada o no según ella diga; `false`: cada petición empieza la suya |
| `keep` | `10000` | Los spans guardados en memoria, los más recientes (100 a 1000000) |
| `otlp_endpoint` | `""` | Un colector OpenTelemetry al que se envían los spans (OTLP sobre HTTP, `http://127.0.0.1:4318`); vacío: no se envían |
| `export_every_secs` | `5` | Segundos entre dos envíos (1 a 300) |

## `[backups]`

Vea [Operaciones](operations.md#copias-de-seguridad).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `every_hours` | `24` | Frecuencia |
| `keep` | `7` | Copias conservadas en cada destino: las más recientes |
| `keep_daily`, `keep_weekly`, `keep_monthly` | `0` | Además, la última de cada uno de estos días, semanas y meses |
| `check_every_hours` | `168` | Cada cuánto se restaura aparte una copia de cada destino, para saber que se puede; `0`: nunca |
| `rpo_hours`, `rto_minutes` | `0` | Las horas de datos que pueden perderse y los minutos que puede tardar una restauración, como máximo, para el servidor y las aplicaciones sin objetivos propios: medidos, y alertados cuando se superan; `0`: sin objetivo |
| `dir` | ninguno | Un destino carpeta (otro disco) |
| `s3.endpoint`, `s3.bucket`, `s3.prefix`, `s3.access_key_id`, `s3.secret_access_key` | ninguno | Un destino compatible con S3 (Cloudflare R2, Scaleway, OVHcloud, AWS…) |
| `[[backups.destinations]]` | ninguno | Más destinos: un `name`, y `dir` o `s3.…` como arriba. `dir` y `s3` de `[backups]` se llaman `folder` y `bucket` |
| `country` | ninguno | El país de `dir` y de `s3`, en dos letras (`FR`); cada destino de `[[backups.destinations]]` tiene el suyo. Cuenta para las aplicaciones cuyos [datos se quedan en un país](servers.md#elegir-la-región-y-el-país-y-separar-las-instancias) |
| `passphrase` | ninguna | Sella las claves del servidor junto a cada copia: las copias y ella bastan a un servidor nuevo (mejor `HOSTRIX_BACKUPS__PASSPHRASE`; 12 caracteres o más) |

## `[alerts]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `server_name` | `hostrix` | Nombrado en cada alerta |
| `cooldown_minutes` | `15` | La misma alerta no se vuelve a enviar dentro de este plazo |
| `push` | `true` | Cada persona puede recibir avisos en sus propios dispositivos (*Mi cuenta → Notificaciones*); necesita `api.public_url` en `https://` |
| `push_services` | ninguno | Servicios de notificación de navegadores además de los de Apple, Google, Mozilla y Microsoft (`push.example.com`, `*.example.com`) |
| `smtp.host`, `smtp.port`, `smtp.security`, `smtp.username`, `smtp.password`, `smtp.from` | ninguno | El servidor de correo de los canales de e-mail (`starttls`, `tls` o `none`) |
| `[[alerts.channels]]` | ninguno | `name`, `kind` (`email`, `slack`, `discord`, `ntfy`, `telegram`, `webhook`, `plugin`), `to` (las direcciones, o el identificador del chat de Telegram), `url` o `plugin` (el nombre de un [plugin](#plugins) instalado), `secret` para los webhooks firmados, el token de ntfy o el del bot de Telegram. Otros se añaden sin reiniciar desde la página [Alertas](operations.md#vigilancia-y-alertas) |
| `[[alerts.rules]]` | ninguna | `min_severity` y `channels`; sin reglas, avisos y alertas críticas van a todos |
| `[[alerts.thresholds]]` | ninguna | Sus propias alertas sobre una duración: `name`, `on` (`server` por defecto, `apps`, o el nombre de una aplicación), `metric`, `above`, `for_minutes` (1 a 1440), `severity` (`warning` por defecto, o `critical`); vea [Operaciones](operations.md) |

## `[plugins]`

Canales de alertas escritos por otros: ver [Plugins](operations.md#plugins).
Lo que se cambia aquí cuenta al reiniciar hostrixd.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `false` | Si los plugins externos funcionan; `false` los para todos |
| `timeout_secs` | `20` | Lo que puede durar una ejecución (5 a 60) |
| `memory_mib` | `128` | La memoria de una ejecución, sin contar los archivos del plugin (32 a 1024) |
| `private_hosts` | ninguno | Los nombres que pueden llevar a una dirección privada (un ntfy en casa): rechazada en los demás |
| `[[plugins.publishers]]` | ninguno | En quién se confía: `name`, `keys` (claves públicas, dos durante un cambio), `plugins` y `services` (los únicos nombres que puede firmar), `url` (dónde se leen, necesario para `services`: una dirección en https, o una carpeta del servidor). Ver [Servicios](services.md#los-servicios-que-otros-publican) |
| `[plugins.given.<plugin>]` | ninguno | Lo que recibe un plugin: `settings` (los lee: nunca un secreto), `secrets` (nunca los ve; mejor con `HOSTRIX_PLUGINS__GIVEN__<PLUGIN>__SECRETS__<NOMBRE>`), `hosts` (lo que es `$server` en su manifiesto) |

## `[repositories]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `keep_unused_days` | `14` | Un repositorio sin usar durante este tiempo se borra |
| `max_cache_mib` | `10240` | Por encima de este tamaño, los usados hace más tiempo se van primero |

## `[cluster]`

Cómo añadir un nodo, y qué aplicaciones van ahí: [Varios servidores](servers.md).

Los nodos del clúster se conectan al Control Plane con TLS mutuo: cada uno
se registra (`POST /v1/nodes`), recibe una vez su certificado y sus claves, y
puede revocarse (`DELETE /v1/nodes/:name`). Los nodos no escuchan en nada.

En la máquina de un nodo, `hostrix-node` (en el archivo, con
`hostrix-node.service`) se ejecuta con la inscripción guardada en
`/etc/hostrix/node.json` y `/etc/hostrix/node.env` que contiene
`HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json` y
`HOSTRIX_NODE_CONTROL=<host>:443`. Ejecuta las instancias con el mismo
runtime que hostrixd, envía un latido cada 10 segundos, se reconecta solo, y
se detiene (código 3) cuando el Control Plane lo rechaza.
Solo, un nodo sigue: las instancias validadas por el Control Plane se guardan
en `<data-dir>/state` (legible solo por su usuario: sus variables contienen los
secretos) y se relanzan si se reinicia; sus eventos se ponen en cola allí
(10 000 como máximo, una alerta dice cuántos se perdieron más allá).
Reconectado, dice lo que ejecuta y envía sus eventos, cada uno publicado una
vez y retirado una vez confirmado.

Una instancia solo va a un nodo que lleva cada etiqueta pedida
(`PUT /v1/nodes/:name/labels`), tiene la memoria, la CPU y los puertos, está en
línea y no está apartado; entre ellos, al que tiene menos de su aplicación, y
luego más memoria libre. `POST /v1/nodes/:name/drain` aparta un nodo, `…/reintegrate` lo
recupera; un nodo perdido y luego de vuelta queda apartado hasta su
reintegración. `POST /v1/apps/:id/placement` dice adónde irían las instancias,
o todas las razones por las que no pueden.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `false` | Se conectan nodos, por el puerto HTTPS de HOSTRIX: necesita una dirección `https://`. También se elige en la página *Nodos* |
| `listen` | ninguna | Un puerto propio, además (`0.0.0.0:7443`), para un servidor sin esa dirección |
| `heartbeat_timeout_secs` | `30` | Un nodo sin noticias desde este tiempo se da por perdido |

## `[region]`

Cuando este servidor es el de una región de un HOSTRIX global:
[Un servidor completo por región](servers.md#un-servidor-completo-por-región).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enrollment` | ninguna | El archivo dado por el servidor global (`hostrix clusters NOMBRE --register REGIÓN --save ARCHIVO`); ninguna: este servidor está solo |
| `control` | ninguna | Dónde está el servidor global (`cloud.example.com:7443`); va con `enrollment`. Varias, separadas por comas, cuando está en [varios servidores](servers.md#el-control-plane-en-varios-servidores) |
| `orders` | `true` | Si puede desplegar, reiniciar y escalar las aplicaciones de este servidor; si no, solo las ve |
| `audit` | `false` | Si se le da su [registro de auditoría](operations.md#un-solo-lugar-para-todos-los-registros): quién hizo qué aquí, desde dónde |

## `[compute]`

Máquinas virtuales en este servidor: [Máquinas virtuales](servers.md#máquinas-virtuales).
Tras un cambio: `systemctl restart hostrix-machines hostrixd`.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `false` | Si este servidor crea máquinas |
| `cpus` | `2` | Los procesadores de sus máquinas, todas juntas; `0`: ninguna aquí, solo en los proveedores |
| `memory_mib` | `4096` | Su memoria, todas juntas |
| `disk_mib` | `40960` | Su disco, todas juntas |
| `listen` | `127.0.0.1` | Dónde responde su SSH: solo desde el servidor; `0.0.0.0`: desde todas partes |
| `ssh_port_start`, `ssh_port_end` | `42000`, `42099` | Los puertos de su SSH, uno por máquina |
| `entrances` | ninguna | Dónde las [redes privadas](servers.md#redes-privadas) pueden tener entradas desde fuera: direcciones de este servidor, con puertos o sin ellos (`203.0.113.5`, `0.0.0.0:20000-29999`) |
| `vpn` | ninguno | Dónde teléfonos, ordenadores y otras redes encuentran este servidor para entrar en una [red privada](servers.md#desde-un-teléfono-o-desde-otra-región) por WireGuard: un nombre o una dirección, y un puerto en UDP (`cloud.example.com:51820`) |
| `emulate` | `false` | Ejecutarlas también sin KVM: mucho más lento, para una prueba |
| `microvm` | `false` | Hacer de ellas microVM: ni bus PCI ni pantalla, así que menos QEMU que atacar para una máquina. En x86_64 con KVM, y no con todas las imágenes; a partir de su próximo arranque |
| `[[compute.images]]` | ninguna | Imágenes propias, con cloud-init: `name`, `url` (HTTPS), `checksum` (SHA-256 o SHA-512), `user`, `arch` (`x86_64` por defecto) |
| `[compute.providers.NOMBRE]` | ninguno | Un [proveedor](servers.md#máquinas-en-un-proveedor) al que pedir máquinas con este nombre, y al que se paga: `kind` (`hetzner`), `token` (mejor en `hostrix.env`), `location`, `arch` (`x86_64` por defecto), y como máximo, todas juntas, `cpus`, `memory_mib`, `disk_mib` |

## `[databases]`

Las bases de datos de las aplicaciones: [Bases de datos](storage.md#bases-de-datos). No
`[database]`, que es la del propio HOSTRIX. Necesita Docker. Tras un cambio:
`systemctl restart hostrixd`, y `hostrix-agent` también cuando las aplicaciones están separadas.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `false` | Si este servidor tiene bases de datos |
| `cpus` | `2` | Los procesadores que tienen, todas juntas |
| `memory_mib` | `2048` | Su memoria, todas juntas |
| `disk_mib` | `20480` | Su disco, todas juntas |
| `keep_days` | `7` | Durante cuántos días cada una puede volver a ser [lo que era en cualquier segundo](storage.md#como-estaba-en-cualquier-segundo), 365 como máximo |
| `port_start`, `port_end` | `43000`, `43099` | Los puertos del bucle local donde escuchan, uno para cada una |

## `[objects]`

Los buckets, para los programas que hablan S3: [Buckets](storage.md#buckets).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `false` | Si este servidor tiene buckets |
| `listen` | `127.0.0.1:9000` | Dónde responden, en este servidor |
| `domain` | ninguno | El nombre donde se publican, en HTTPS (`s3.example.com`): su DNS lleva aquí, y necesita `proxy.acme_email`; sin él, solo están en este servidor |
| `check_days` | `30` | Tras cuántos días se vuelve a leer un objeto, para encontrar lo alterado |

## `[copies]`

Los discos de las máquinas virtuales, los discos aparte y los buckets, copiados en otro lugar:
[Copias en otro lugar](storage.md#copias-en-otro-lugar).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `to` | ninguno | Los destinos de `[backups]` a los que van, por su nombre (`folder`, `bucket`, o los suyos); vacío: no se copia nada |
| `buckets_every_minutes` | `15` | Tras cuántos minutos se vuelve a mirar un bucket o una base |
| `disks_every_hours` | `24` | Tras cuántas horas se mira un disco |
| `keep`, `keep_daily`, `keep_weekly` | `3`, `7`, `4` | Las que se guardan de cada uno: las más recientes, luego la última de cada día, de cada semana |
| `keep_removed_days` | `30` | Durante cuántos días se guardan las de lo eliminado |

## `[quorum]`

Cuando el mismo HOSTRIX está en varios servidores, de los que uno solo dirige:
[El Control Plane en varios servidores](servers.md#el-control-plane-en-varios-servidores).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `listen` | ninguna | Dónde se conectan los demás servidores (`0.0.0.0:7444`); ninguna: este servidor está solo |
| `name` | ninguno | Su nombre entre ellos (`cloud-1`) |
| `address` | ninguna | Dónde lo alcanzan los demás (`cloud-1.example.com:7444`) |
| `ticket` | ninguno | El archivo dado para unirse a ellos (`hostrix quorum --add NOMBRE --address DIRECCIÓN --save ARCHIVO`); ninguno: el primer servidor |

## `[autoscaling]`

Los límites del escalado automático para todo el servidor; la política de cada
entorno dice cuándo (`PUT /v1/apps/:id/autoscaling`). En un solo servidor, más
instancias comparten su CPU y su memoria: ayudan a una aplicación que no sabe
usar varios núcleos, nunca la hacen altamente disponible.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `true` | Seguir las políticas |
| `every_secs` | `30` | Cada cuánto se mira la carga |
| `max_instances` | `32` | El máximo de instancias de todas las aplicaciones juntas |
| `memory_reserve_mib` | `512` | Nunca una instancia más si quedaría menos memoria libre |

## `[healing]`

Lo que HOSTRIX puede reparar solo, para cada tipo de fallo de
`GET /v1/status`. **Lo que puede perder datos se pregunta siempre a una persona,
se escriba lo que se escriba aquí.**

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `enabled` | `true` | Reparar, o preguntar; si no, solo alertar |
| `max_per_hour` | `10` | El máximo de reparaciones iniciadas sin nadie en una hora, para todo el servidor: más allá, pasa algo mayor |
| `answer_hours` | `24` | Cuánto espera una pregunta; sin respuesta, es un no |
| `advice` | `true` | Buscar cada hora [qué recomendar](advice.md) |
| `advice_days` | `7` | Cuántos días puede aprobarse una recomendación |

`[healing.policy.<tipo>]` cambia, para un tipo, solo lo que dice:

| Clave | Significado |
| --- | --- |
| `mode` | `off` (solo alertar), `ask` (una persona cada vez), `auto` |
| `min_confidence` | Por debajo de esta confianza en el diagnóstico (en por ciento), se pregunta a una persona |
| `after_secs` | Cuánto debe durar primero el fallo |
| `attempts`, `within_secs` | Cuántas veces se intenta cada reparación, en cuánto tiempo |
| `wait_secs` | Entre dos intentos, doblado cada vez |

| Fallo | Por defecto |
| --- | --- |
| `process`, `proxy` | `auto` tras 1 min, 3 intentos en una hora |
| `tcp`, `http` | `auto` tras 2 y 3 min, 2 intentos en una hora |
| `certificate`, `backup` | `auto` tras 1 h, 3 intentos en un día |
| `disk`, `memory`, `corruption` | `ask` |
| `cpu`, `node` | `off` |

## `[keys]`

Cuánto tiempo sirven las [claves del servidor](operations.md#las-claves-del-servidor).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `rotate_secrets_days` | `0` | La clave maestra de los secretos se reemplaza cuando tiene tantos días; `0`: solo cuando se pide |
| `keep_retired_days` | `400` | Cuánto tiempo se guarda una que fue reemplazada, para las copias hechas con ella |

## `[compliance]`

Lo que [la instalación se exige](operations.md#lo-que-la-instalación-se-exige), comprobado cada día.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `second_factor` | `[]` | Los roles cuyas personas necesitan un segundo factor |
| `token_days` | — | La edad que puede tener un token o una clave de programa, en días |
| `backup_hours` | — | La edad que puede tener la última copia de lo que se ejecuta, en horas |
| `vulnerabilities` | — | La nota mínima de las vulnerabilidades por corregir o aceptar: `low`, `medium`, `high` o `critical` |
| `fix_days` | `30` | En cuántos días |
| `block` | `false` | Rechaza un build que traería una, o mantendría una más allá de su plazo |
| `audit_forwarded` | `false` | El registro de auditoría debe enviarse fuera (`[audit]`) |

## `[audit]`

A dónde va el [registro de auditoría](operations.md#un-solo-lugar-para-todos-los-registros) además de este servidor.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `forward_url` | — | La dirección que lo toma, en líneas de JSON (`https://`); ninguna: se queda aquí |
| `authorization_file` | — | El archivo que contiene lo que se envía allí como `Authorization` |
| `source` | su host | El nombre de este servidor allí |

## `[security]`

Lo que se sabe de [lo que se ejecuta](operations.md#lo-que-se-ejecuta-bibliotecas-vulnerabilidades-procedencia).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `vulnerabilities` | `off` | Quién conoce las vulnerabilidades de las bibliotecas: `off` (no se pregunta a nadie) u `osv` (osv.dev: sus nombres y versiones salen del servidor) |
| `osv_url` | `https://api.osv.dev` | La dirección de OSV, o de un espejo (`https://`) |
| `alert_from` | `high` | Lo mínimo que se anuncia: `low`, `medium`, `high` o `critical` |
| `anomalies` | `true` | Anuncia [lo que las personas y los programas nunca hacen](operations.md#lo-que-es-inusual), según el registro de auditoría |

## `[log]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `level` | `info` | `info`, `debug`, o por crate: `hostrix_deploy=debug,info` |
| `format` | `text` | `text` o `json` |

## `[database]`

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `encryption_key` | creada en el primer arranque | La clave de la base (64 dígitos hexadecimales); si no, en `data_dir/secrets/database.key`: guarde una copia |
| `cache_mb` | `64` | Memoria para las páginas |
| `backup` | `true` | Instantáneas de la base, restauradas por sí solas en una carpeta de base vacía |
| `backup_dir` | `data_dir/backups/database` | Dónde, mejor en otro disco |
| `snapshot_every_minutes`, `keep_snapshots` | `60`, `7` | Frecuencia, cuántas |
| `restore_required` | `false` | Negarse a arrancar con una base vacía cuando la copia no contiene nada |

## `[oidc]`

El proveedor con el que se puede iniciar sesión, además de la contraseña: cómo, en
[Iniciar sesión con un proveedor](operations.md#iniciar-sesión-con-un-proveedor).

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `issuer` | ninguno | Su emisor (`https://accounts.google.com`). Ninguno: solo contraseñas. Pide `api.public_url` |
| `name` | `SSO` | Su nombre en el botón del panel |
| `client_id` | vacío | El identificador que dio a HOSTRIX |
| `client_secret` | ninguno | Su secreto; mejor en `hostrix.env`, como `HOSTRIX_OIDC__CLIENT_SECRET` |
| `trust_unverified_email` | `false` | Si una dirección cuenta cuando el proveedor no dice haberla verificado: solo para uno que no conoce más que a los suyos |

## `[github]`

La aplicación de GitHub en cuyo nombre actúa HOSTRIX. Lo más sencillo es no poner
ninguna aquí: la página **GitHub** del panel la crea y la conecta
([cómo](install.md#conectar-github)). Para dar una propia, `app_id`,
`private_key_path` y `webhook_secret` juntas; entonces va antes que la del panel.

| Clave | Por defecto | Significado |
| --- | --- | --- |
| `url` | `https://github.com` | De dónde vienen los repositorios: GitHub, un GitHub Enterprise Server, o un espejo (`file:///srv/git`) |
| `api_url` | `https://api.github.com` | Su API (`https://<servidor>/api/v3` para GitHub Enterprise) |
| `app_id` | ninguno | Su número |
| `private_key_path` | ninguna | Su clave privada (PEM) |
| `webhook_secret` | ninguno | El secreto de su webhook, que apunta a `https://<public_url>/v1/webhooks/github` |
