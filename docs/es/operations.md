# Operaciones

[Documentación](README.md) · [English](../en/operations.md) · [Français](../fr/operations.md)

## Copias de seguridad

La página **Copias de seguridad** dice adónde van, qué guarda cada sitio y de cuándo es la más
reciente. Sin destino en `[backups]`, un propietario elige uno ahí, sin terminal: un bucket en
cualquier proveedor S3 (Cloudflare R2, OVHcloud, Scaleway, Backblaze, AWS), su dirección, el
identificador de su clave y la clave. HOSTRIX escribe primero allí un pequeño archivo, lo lee y lo
borra, y luego se reinicia con ello, unos segundos. Entonces se muestra una frase secreta, una sola
vez: **guárdela fuera de este servidor**; con el bucket, basta para traerlo todo de vuelta en uno
nuevo. Las bases, los buckets y los discos de las máquinas también se copian allí. Un bucket puede
recibir varios servidores, cada uno en su carpeta. *Copiar ahora* hace una enseguida.

Una copia contiene la base de datos y todos los volúmenes, cifrados con la clave
de `data_dir/secrets/backup.key` (**guarde una copia de ella en otro sitio**:
sin ella, una copia no se puede leer). Se envía a cada destino de `[backups]`
(una carpeta, un bucket compatible con S3), cada `every_hours` desde la última, aunque HOSTRIX se haya reiniciado entretanto; se conservan las
`keep` más recientes, y la última de cada uno de los `keep_daily` días,
`keep_weekly` semanas y `keep_monthly` meses. Cada copia programada se restaura aparte justo después de
hacerse, para probar que puede restaurarse (un simulacro).

```sh
hostrixd --list-backups                     # las copias, la más reciente primero
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --backup-now # una ahora (hostrixd detenido), con restauración probada
```

Una copia contiene también la configuración (`hostrix.toml`) y un manifiesto:
cada archivo con su tamaño y su SHA-256, comprobados justo después del
descifrado, antes de restaurar nada (un archivo que falta, cambiado o añadido
detiene la restauración).

Y lo que el servidor es para los demás: la autoridad de sus nodos y de sus
regiones, su enlace con el servidor global, sus certificados, las direcciones
internas y los plugins aprobados. Restaurado en otro sitio, sus nodos y sus
regiones lo reconocen y vuelven por sí mismos, si la dirección a la que llaman
lleva al nuevo. Un servidor nuevo ya iniciado una vez tiene los suyos: se apartan
(`….before-<fecha>`). Los logs no se guardan; las aplicaciones se construyen de
nuevo desde su repositorio. Las bases gestionadas, los buckets y las máquinas
tienen sus propias copias (`[copies]`), y van con `--move-out`.

Sus claves (`backup.key`, `database.key`, `master.key`) son necesarias para
leerla en otro sitio. Con `[backups] passphrase` (mejor
`HOSTRIX_BACKUPS__PASSPHRASE`, 12 caracteres o más), se sellan bajo esa frase
junto a cada copia (`<copia>.keys`, Argon2id y XChaCha20-Poly1305): un servidor
nuevo solo necesita las copias y la frase (**guárdela lejos del servidor**). Sin
ella, copie primero la carpeta `data_dir/secrets/` del servidor antiguo en el
nuevo; si falta algo, hostrixd lo dice.

Para cambiar de servidor, `--move-out` y `HOSTRIX_MOVE_IN` hacen todo esto en dos
comandos: [Cambiar de VPS](install.md#cambiar-de-vps).

Para restaurar todo el servidor, en uno nuevo: recién instalado, incluso ya
iniciado y con su primera cuenta. Lo que tenía se aparta (`db.before-<fecha>`,
`secrets.before-<fecha>`); un servidor con aplicaciones, varias cuentas o nodos
propios se rechaza.

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --restore-backup hostrix-20261220T030000Z-….hxb
systemctl start hostrixd
```

La configuración del servidor antiguo se deja aparte en
`data_dir/restored-hostrix.toml`, para compararla con la nueva, con
`hostrix.env` y la clave de la GitHub App (`restored-hostrix.env`,
`restored-github-app.pem`). Una vez
arrancado, hostrixd vuelve a poner cada aplicación: en un servidor
nuevo, donde lo construido no está, cada versión se reconstruye desde su commit
(su repositorio debe ser accesible), y los certificados se emiten de nuevo.

Además, la base guarda sus propias instantáneas (`[database] backup`); una
carpeta de base vacía se restaura desde ellas al arrancar.
`hostrixd --restore <carpeta>` restaura una a mano.

### Las copias de una aplicación

Las copias del servidor contienen todas las aplicaciones. La que escribe mucho,
o cuyos datos importan más, puede tener su propia política: la frecuencia, lo
que se conserva y dónde.

```sh
hostrix backups shop                       # su política, cómo va, sus copias
hostrix backups shop policy --every 6 --last 8 --daily 7 --weekly 4 --monthly 12
hostrix backups shop policy --to offsite   # solo estos destinos; `all` para todos
hostrix backups shop now                   # una ahora
hostrix backups shop off                   # de nuevo solo las copias del servidor
```

- La retención **corta** conserva las más recientes (`--last`), sea cual sea su
  edad; la **larga** conserva la última de cada día, semana (desde el lunes) y
  mes, en UTC. Se suman; solo cuentan los periodos que tienen una copia: un
  servidor parado un mes no pierde ninguna de las antiguas.
- Una copia así solo contiene los **volúmenes** de la aplicación, congelados
  mientras se archivan, cifrados con la misma clave. Lo que la base de HOSTRIX
  dice de ella (sus secretos, sus ajustes) está en las copias del servidor.
- Los destinos son los de `[backups]`, por su nombre (`folder`, `bucket` y
  `[[backups.destinations]]`). Los dos tipos de copias nunca se borran entre sí.
- La que falla se intenta de nuevo antes de una hora. El estado del servidor
  dice cuándo va con retraso, ha fallado o falta en un destino.
- Las copias de una aplicación eliminada se quedan en los destinos, hasta que
  alguien las borre allí.

### Restaurar una aplicación, o un volumen

Desde un teléfono: la página de la aplicación, *Copias de seguridad → Recuperar sus datos*, y
después el día. Allí se eligen también su frecuencia y cuánto se guardan. O,
mientras hostrixd funciona, sin tocar nada más:

```sh
hostrix backups shop restorable                          # sus copias y las del servidor
hostrix backups shop restore <nombre> --confirm shop     # todos los volúmenes que tiene de shop
hostrix backups shop restore <nombre> --volume data --confirm shop
hostrix backups shop                                     # cómo ha ido
```

1. La copia se trae, se descifra y se comprueba, aparte.
2. Lo que hay ahora se **copia primero**: si no se puede, no se cambia nada.
   Para volver atrás, restaure esa copia; se da su nombre.
3. Cada volumen se desempaqueta junto al que está en uso y luego se cambia de
   una vez: una restauración interrumpida deja el volumen como estaba.
4. Lo que funciona de la aplicación (todos sus entornos comparten sus volúmenes)
   se reinicia, para montar lo que ha vuelto. Lo que estaba parado sigue parado.

Lo que la aplicación escribe entre la copia del paso 2 y el cambio se pierde:
detenga antes sus escrituras cuando importe. Un volumen que la copia no tiene se
queda como está. Solo vuelven los volúmenes: los ajustes y los secretos están en
la base de datos, restaurada con el servidor entero. Hace falta el derecho de
eliminar la aplicación.

Sin la API, con hostrixd parado, `--into` hace lo mismo, y acepta también la
copia de una aplicación eliminada desde entonces:

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --restore-backup app_….hxb --into shop --volume data
systemctl start hostrixd
```

### Restauraciones de control

Una copia se prueba justo después de hacerla. Lo que se conserva se prueba otra
vez, porque un disco o un bucket puede dañarlo más tarde: cada
`check_every_hours` horas (una semana), en cada destino se restaura una copia
del servidor y una de cada aplicación — la más reciente nunca comprobada allí,
y luego por turnos, para que lo sean todas.

Ocurre aparte, en una carpeta de `paths.data_dir/backups` que después se borra:
traída de ese destino, descifrada, cada archivo comprobado, la base abierta, los
volúmenes desempaquetados. Nada de la producción se lee ni se escribe, y la
aplicación **no** se arranca sobre la copia, que podría escribir a sus clientes.
Las restauraciones se esperan unas a otras, y se aplazan cuando el disco no
tiene sitio.

Una copia que no se restaura es una alerta inmediata, y sigue crítica en la
salud del servidor hasta que se restaure de nuevo o deje de conservarse; la
siguiente se comprueba al día siguiente. Un destino que no responde no dice nada
de la copia: se vuelve a intentar una hora después.

```sh
hostrix backups shop check      # la última, ahora
hostrix backups shop            # cómo fue la última, y cuánto tardó
```

### Qué puede perderse, y en cuánto tiempo se vuelve

Dos objetivos, para el servidor y las aplicaciones que no dicen otra cosa:

```toml
[backups]
every_hours = 24
rpo_hours = 30      # como máximo 30 horas de datos perdidas (RPO)
rto_minutes = 20    # como máximo 20 minutos para restaurar (RTO)
```

o para una aplicación (`0`: sin objetivo; `--as-server` vuelve a los del
servidor):

```sh
hostrix recovery shop --rpo 6 --rto 10
hostrix recovery          # el servidor y cada aplicación, medidos
```

- **Perdido ahora**: la edad de la última copia que contiene sus datos, suya o
  del servidor; todo desde su creación cuando no hay ninguna. **En el peor
  momento**: el mayor tiempo sin copia en los últimos 30 días, contando las que
  se borraron después.
- **Última restauración**: lo que tardó de verdad la última, volúmenes traídos
  de vuelta o restauración de control; la de una copia del servidor cuando la
  aplicación nunca se restauró sola. Nada se estima: sin restauración, no está
  medido. Un servidor entero perdido necesita además el tiempo de tener otro.

Una pérdida posible por encima del objetivo es crítica en la salud del servidor,
y entonces se hace una copia, según lo que permite `[healing]`; una restauración
demasiado larga es una advertencia. Un objetivo pide copias más frecuentes que
él: cada 6 horas como mucho para 8 horas, porque una copia tiene la edad de su
periodo justo antes de la siguiente. `GET /v1/recovery` y el informe
(`hostrix report`) dicen lo mismo, y el panel lo muestra en la pestaña *Copias de
seguridad* de la aplicación.

## Datos dañados

En cada arranque, hostrixd lee cada página de su base (sumas de control, orden,
tamaños), comprueba la cadena de su registro de auditoría, y recorre los
volúmenes buscando lo que ya no se puede leer. Una base dañada no se modifica:
hostrixd se detiene y dice qué hacer. Un registro de auditoría roto o volúmenes
ilegibles lanzan una alerta crítica, y las aplicaciones siguen funcionando.

```sh
hostrixd --check-integrity     # la misma comprobación, hostrixd detenido; sale con 1 si algo va mal
hostrixd --restore-snapshot    # la última instantánea de la base vuelve a su sitio; la dañada se aparta
```

`--restore-snapshot` conserva la base dañada (`data_dir/db.damaged-<fecha>`),
comprueba la restaurada, y dice de cuándo es: lo escrito después se pierde. Sin
una instantánea sana, restaure una copia.

## El registro de auditoría

Cada cambio hecho en el servidor se escribe en su registro de auditoría:
quién (un usuario, GitHub, o una parte de HOSTRIX), qué (`app.create`,
`secret.revoke`, `github.push`…), sobre qué, desde qué dirección, y cuándo.
Léalo con `hostrix audit` o `GET /v1/audit` (`?app=` para una aplicación).

- **Encadenado.** Cada entrada lleva la huella SHA-256 de la anterior: una
  entrada modificada, borrada o añadida en medio rompe la cadena desde ahí, y
  la comprobación la nombra.
- **Copiado aparte de la base.** Cada cinco minutos, en cada parada y con
  `--backup-now`, las entradas nuevas se añaden a archivos propios,
  `data_dir/backups/audit/audit-<primera entrada>.jsonl` (una entrada por
  línea, diez mil por archivo, legibles solo por hostrixd), a los que solo se
  añade. Con `[backups]` configurado, cada archivo que cambió se envía a cada
  destino, cifrado como las copias de seguridad, junto a ellas y nunca
  borrado con las antiguas.
- **Comprobado contra su copia** en cada arranque, cada día, con
  `hostrixd --check-integrity` y con `GET /v1/audit/integrity`. Un registro
  coherente en sí mismo pero que ya no es el que se copió (sus últimas
  entradas borradas, todo reescrito, una base repuesta desde una copia de
  seguridad más antigua) se encuentra, y una alerta crítica dice desde qué
  entrada.
- **Nunca sobrescrito.** Cuando el registro ya no continúa su copia, hostrixd
  guarda la copia entera en `data_dir/backups/audit-until-<entrada>-<cuándo>/`
  (la prueba de lo que el registro contenía), escribe `audit.copy.restart` en
  el registro y empieza una copia nueva. Esto ocurre una vez tras restaurar
  una base desde una copia de seguridad: las entradas escritas desde esa
  copia están en la copia apartada.
- **Para cada cambio.** Cada ruta de la API que cambia algo deja una entrada
  cuando tiene éxito; la descripción de la API lo dice para cada una
  (`x-hostrix-audit`: `always`, `sometimes` o `never`, con la razón). Si una
  ruta olvidara su entrada, hostrixd escribiría una él mismo (`api.change`,
  con la ruta y la dirección). Un push, una pull request o una release
  llegados de GitHub se escriben para cada aplicación afectada
  (`github.push`…), con quién empujó: un despliegue se rastrea hasta su push.

```sh
hostrixd --audit-copies                # las copias guardadas junto a las copias de seguridad
hostrixd --fetch-audit-copy <nombre>   # una de ellas, descifrada, en data_dir/backups/audit-fetched/
```

La copia en el servidor protege de una base modificada o reemplazada; quien
es root en el servidor puede cambiar las dos. La copia enviada fuera es la que
queda fuera de su alcance: envíela a un bucket que guarde las versiones de lo
que recibe (el archivo en curso se reenvía a medida que crece).

### Un solo lugar para todos los registros

```toml
[audit]
forward_url = "https://logs.example.com/hostrix"
authorization_file = "/etc/hostrix/logs.token"   # enviado como `Authorization`, si pide uno
source = "paris-1"                               # el nombre de este servidor allí
```

- **Enviado según se escribe**, en orden, a una dirección que toma líneas de JSON
  (`POST`, `application/x-ndjson`): Vector, Fluent Bit, Loki a través de uno de ellos,
  o un programa suyo. Lo escrito antes sale primero.
- **Nada se pierde**: el avance solo se mueve cuando el lugar respondió 2xx. Se le pide
  otra vez el tiempo que haga falta, y una alerta lo dice al cabo de una hora. Una
  entrada puede llegar dos veces tras un corte: `source`, `series` y `seq` dicen cuál es.
- **Firmado**: `X-Hostrix-Signature: ed25519=…` firma el cuerpo tal cual, con la clave
  que muestra `hostrix audit --collection`. Cada entrada lleva también su número, su
  huella y la anterior.
- **Las regiones**: un servidor que está en una región de otro le da su registro con
  `[region] audit = true`. Es que no por defecto: quién hizo qué, y desde qué dirección,
  sale entonces de ese servidor, quizá de su país. `hostrix audit --region` lee lo
  recogido; se envía con lo demás, y se queda cuando se quita la región.
- Lo que da una región se comprueba entrada por entrada. Un registro que ya no continúa
  lo recogido levanta una alerta crítica, y se recoge aparte.

## Lo que aguanta un servidor

Medido en un servidor de 4 procesadores y 16 GiB (`tools/load.py`: un hostrixd
real, pequeñas aplicaciones nativas, todos los commits enviados a la vez):

| | 100 aplicaciones | 1000 aplicaciones |
| --- | ---: | ---: |
| Todas construidas y desplegadas | 8 s | 76 s |
| Peticiones por segundo a través del proxy | 34 000 | 37 000 |
| Peticiones perdidas mientras se redespliega una de cada diez | 0 | 0 |
| Memoria de hostrixd, como mucho | 450 MiB | 700 MiB |
| Todas responden tras reiniciar hostrixd | 6 s | menos de un minuto |

- Lo que ocupan sus aplicaciones se suma: su memoria suele ser el primer
  límite, luego sus construcciones.
- Tras un reinicio, las aplicaciones arrancan varias a la vez, dos por
  procesador: una lenta en arrancar no retiene a las demás.
- A partir de unas 900 instancias, amplíe `[proxy] app_port_start` y
  `app_port_end`, y `[network] service_port_start` y `service_port_end` (1000
  puertos cada uno por defecto): una versión reemplazada conserva su puerto
  hasta que la nueva sirve.
- La CI lo ejecuta cada noche con cien aplicaciones, frente a límites
  (`tools/lib/load.ry`). En una máquina suya, nunca la que sirve:
  `tools/load.py --apps 1000 --out load.json`, y luego
  `rythme tools/load_report.ry load.json`.

### Con regiones

Un servidor global y cuatro regiones de 25 aplicaciones cada una, todos en una misma
máquina de 4 procesadores (`tools/load_regions.py`), y luego el servidor global y una
región matados mientras los visitantes piden:

| | Medido |
| --- | ---: |
| Despliegues por minuto, ordenados por el servidor global | 1087 |
| Una respuesta de la API global mientras tanto, 99 veces de cada 100 | menos de 8 ms |
| Peticiones perdidas mientras el servidor global está parado | 0 |
| Todas las aplicaciones conocidas de nuevo, una vez que vuelve | 11 s |
| Una región perdida se señala | 20 s |
| Peticiones perdidas por las demás regiones | 0 |
| Memoria del servidor global, como mucho | 136 MiB |

`tools/load_regions.py --out regions.json`, y luego
`rythme tools/load_report.ry regions.json`, lo hace de nuevo; la CI lo hace cada noche.

## Vigilancia y alertas

- `GET /v1/status` (y el panel): todo lo que puede ir mal, comprobado cada
  minuto, con su tipo (`fault`) y desde cuándo:

  | `fault` | Lo que se mira | Aviso | Crítico |
  | --- | --- | --- | --- |
  | `process` | Las instancias de cada versión | Faltan algunas | Ninguna funciona, o cae en bucle |
  | `tcp` | Una instancia enferma no acepta conexiones | Algunas | Ninguna está bien |
  | `http` | Una instancia enferma que escucha; la parte de peticiones fallidas en 5 minutos (desde 20 peticiones) | Algunas; 10 % | Ninguna está bien; 50 % |
  | `memory` | El servidor en 3 minutos; las instancias frente a su límite | 90 % | 95 % (servidor) |
  | `cpu` | Los procesadores en 10 minutos | 95 % | nunca |
  | `disk` | El disco de los datos | 90 % | 95 % |
  | `proxy` | Sus puertos responden; cada dominio lleva a una instancia viva | | Si no |
  | `certificate` | Su fin; sus archivos están en el servidor | 21 días, fallo, ausente | 7 días |
  | `backup` | Su edad, su último ensayo de restauración; para cada aplicación con su política, su última copia | Ninguna configurada | Con retraso, fallida, no se restaura |
  | `corruption` | La base, el registro de auditoría, los artefactos en servicio, releídos cada día | | Dañado |
  | `node` | Cada nodo del clúster | De vuelta tras un incidente | Perdido |
- `GET /v1/metrics`: el servidor, procesador, memoria, disco, red.
- Las alertas (un despliegue que falla, una aplicación que cae en bucle, un
  certificado que caduca, una copia con retraso, un disco casi lleno, un volumen
  por encima del 90 % de su cuota, un presupuesto superado…) van a los canales
  de `[alerts]` y a los añadidos desde el panel: e-mail, Slack, Discord, ntfy,
  Telegram, un webhook firmado. `POST /v1/alerts/test` envía una prueba a cada
  canal.
- **Un canal sin terminal**: página *Alertas*, *Avisar también en otro lugar*.
  Primero sale una prueba: un canal al que no llega no se guarda. No se reinicia
  nada. La dirección empieza por `https://` y lleva a Internet; un servicio en
  su casa se nombra en `plugins.private_hosts`. Los correos salen siempre con
  TLS. Estos canales se guardan en `secrets/alerts.toml`, que solo lee HOSTRIX,
  y siguen a las copias de seguridad, cifrados. Los de la configuración se
  siguen cambiando allí.
- **En su teléfono**: en el panel, *Mi cuenta → Notificaciones → Mostrarlas en
  este dispositivo*. En un iPhone o un iPad, primero *Compartir → Añadir a
  pantalla de inicio*, y abra HOSTRIX desde ahí; en Android y en un ordenador
  basta el navegador. No hace falta cuenta de Apple o Google, ni aplicación. El
  panel debe tener una dirección `https://` propia (`api.public_url`).
  - Cada persona elige, para cada dispositivo: todo, lo que requiere su
    atención, o solo lo que es crítico. Se le avisa de lo que puede ver, nada
    más: las alertas y los despliegues de sus aplicaciones, los presupuestos a
    quien ve las facturas, y lo que espera la respuesta de quien puede darla.
  - Cada mensaje va cifrado para el dispositivo (Web Push, RFC 8291): Apple,
    Google, Mozilla o Microsoft lo llevan sin leerlo. Un despliegue que falla
    se anuncia sin el motivo: un teléfono lo mostraría a quien esté al lado.
  - ¿Ha perdido un teléfono? Termine su sesión (*Mi cuenta*, desde otro
    dispositivo): no recibe nada más. Cerrar la sesión hace lo mismo, hasta que
    vuelva a entrar.
  - `alerts.push = false` las desactiva para todos; `alerts.push_services`
    añade el servicio de otro navegador. El servidor solo escribe a esos
    servicios, en HTTPS.

- **Sus propias alertas**, sobre una duración: `[[alerts.thresholds]]` dice
  una medida que no debe quedarse en un nivel durante un tiempo, en el
  servidor (`cpu_percent`, `memory_percent`, `disk_percent`), en cada
  aplicación (`on = "apps"`) o en una sola (`on = "shop"`: `cpu_percent` de un
  procesador, `memory_mib`, `error_percent`, `p95_ms`):

  ```toml
  [[alerts.thresholds]]
  name = "cpu-high"
  metric = "cpu_percent"
  above = 90
  for_minutes = 5
  severity = "warning"      # o critical
  ```

  Se comprueba cada minuto con lo demás, sobre las medidas tomadas cada 15
  segundos: se cumple cuando **cada** medida de los últimos `for_minutes` está
  en el nivel o por encima, así que un pico nunca alerta. Se dice una vez
  cuando empieza a cumplirse y una vez cuando deja de hacerlo, a los canales
  que su gravedad alcanza, aparece en `GET /v1/status` como `rule cpu-high` (o
  `rule slow: shop`), y abre un incidente. Nada se repara por ella. Nada se
  dice de una regla hasta que las medidas cubren sus minutos: tras un
  reinicio, espere ese tiempo.
- **Un nodo del que ya no se sabe nada** es crítico (`node <nombre>`), se dice
  como lo demás, y sus instancias se arrancan en otro sitio (vea el clúster).
- **Un informe para llevar**: `GET /v1/report?days=30` responde, para cada
  aplicación que usted puede ver, lo que usó en el periodo (horas medidas,
  procesador, memoria, peticiones, errores, disponibilidad, p95) y sus
  incidentes, y después los incidentes mismos, los del servidor incluidos para
  quien lo ve todo. `format=markdown` responde un texto para leer,
  `format=csv` una tabla para una hoja de cálculo (`section=apps`, o
  `section=incidents`), ambos como archivo:

  ```sh
  curl -H "Authorization: Bearer $TOKEN" \
    "https://hostrix.example.com/v1/report?days=30&format=csv" -o apps.csv
  ```

  El uso viene de las horas guardadas (`[metrics] keep_days`); los incidentes
  son los que el monitor registró, guardados un año.

## Lo que se repara solo

Lo que encuentra la vigilancia se repara dentro de los límites de `[healing]`
(configuración), empezando por lo menos costoso, y cada reparación se guarda con
su razón (`GET /v1/repairs`):

| Lo que se ve | Lo que se hace |
| --- | --- |
| Ninguna instancia, o faltan algunas | La versión arranca de nuevo, y luego vuelta atrás |
| Una caída en bucle | Vuelve la última versión que funcionó; si no hay, **cuarentena** |
| Sin conexión, malas respuestas, peticiones fallidas | Arranque de nuevo; vuelta atrás primero si la versión tiene menos de una hora |
| Un dominio que no lleva a ninguna parte | Los dominios se enrutan de nuevo |
| Un certificado que termina, falló o falta | Se pide de nuevo |
| Una copia con retraso o fallida | Se hace ahora |
| Un disco casi lleno | Se borran artefactos, imágenes y cachés de repositorios antiguos, **si una persona está de acuerdo** (o `mode = "auto"`) |
| Un artefacto dañado | La versión se construye de nuevo desde su commit, si una persona está de acuerdo |
| Una base de datos dañada | Se repone su última instantánea, **si un propietario está de acuerdo**: HOSTRIX se reinicia para ello, lo escrito desde la instantánea se pierde, y la base dañada se guarda al lado (`db.damaged-…`) |

Una aplicación en **cuarentena** sigue detenida, incluso tras un reinicio de
HOSTRIX, hasta que alguien la despliegue, vuelva atrás o la arranque de nuevo
(`POST /v1/apps/:id/restart`). Una aplicación con una instancia que funciona nunca
se pone en cuarentena. Una vuelta atrás nunca pasa sola por encima de una migración
destructiva, y se pregunta cuando `deployments.auto_rollback` está desactivado.

## El historial de incidentes

`GET /v1/incidents` lista lo que fue mal (`?app=shop`, `?open=true`), y
`GET /v1/incidents/:id` cuenta uno entero: el nodo y la aplicación, desde cuándo, lo
peor que llegó a ser, el diagnóstico y su confianza, lo medido en el cuarto de hora
anterior, las últimas 50 líneas de la aplicación, cómo cambió, cada reparación
pedida o hecha, cómo terminó y en cuánto tiempo. El final se distingue: una
reparación de HOSTRIX (`repair`), una versión puesta en línea (`deployment`), o nada
hecho (`by_itself`). De vuelta en menos de cinco minutos, es el mismo incidente. Los
incidentes se guardan un año, o hasta que se borra su aplicación.

### Una página para todos

En *Organizaciones*, *Páginas de estado* hace una página que cualquiera lee sin cuenta, en
`/status/<nombre>` de la dirección de HOSTRIX: las aplicaciones elegidas, cómo va cada una, sus
últimos 30 días, sus incidentes pasados, y lo que usted quiera decir (obras que vienen, lo que se
está reparando). Está en inglés, francés o español según quien la lee, y dice cuándo hubo un
incidente y su gravedad, nunca lo que se vio. «En línea» es el tiempo sin incidente crítico, tal
como HOSTRIX lo ve desde este servidor: si cae todo el servidor, la página también. Con la API:
`PUT /v1/organizations/:org/status-pages/:page`
`{"apps": [{"app": "shop", "title": "La tienda"}]}`.

## Usuarios y seguridad

| Rol | Puede |
| --- | --- |
| `guest` | Nada por sí mismo: solo lo que permite un rol dado en una aplicación o un entorno |
| `viewer` | Ver las aplicaciones, sus registros y métricas |
| `billing` | Ver las aplicaciones y sus métricas, no sus registros |
| `developer` | Como viewer, y crear, configurar y desplegar aplicaciones, sus dominios y secretos; crear tokens de API |
| `operator` | Como viewer, y desplegar, reiniciar, escalar, gestionar los dominios, y llevar el servidor (nodos, alertas, limpiezas); ni los ajustes de las aplicaciones ni sus secretos |
| `security` | Como viewer, y gestionar los secretos, ver los usuarios y bloquearlos, leer el registro de auditoría |
| `admin` | Todo menos los propietarios: también borrar aplicaciones, gestionar usuarios, organizaciones, plugins y quién tiene acceso a qué |
| `owner` | Todo, propietarios incluidos |

`GET /v1/roles` lista cada rol con sus permisos, y cada permiso con el recurso y
la acción de que trata. `GET /v1/me` dice lo que usted tiene.

### Roles en una aplicación o un entorno

Además del rol en toda la instalación, se puede dar un rol en una aplicación, o
en uno solo de sus entornos (y en una organización o un proyecto: vea
[Organizaciones](#organizaciones)):

```sh
# developer en la tienda
curl -X PUT …/v1/apps/shop/access/ana@example.com -d '{"role": "developer"}'
# operator solo en su staging
curl -X PUT …/v1/apps/shop/access/ana@example.com \
  -d '{"role": "operator", "environment": "staging"}'
curl …/v1/apps/shop/access                       # quién tiene qué aquí
curl -X DELETE …/v1/apps/shop/access/ana@example.com?environment=staging
```

- Los roles se suman: lo que el rol en la instalación permite en todas partes,
  y lo que cada rol dado permite allí donde se da. Un `guest` con `developer`
  en la tienda trabaja en la tienda y no ve nada más.
- Un rol dado en una cosa lleva lo que trata de las aplicaciones: ver,
  registros, métricas, ajustes, despliegues, dominios, secretos, borrado,
  acceso, y las entradas de auditoría de esa aplicación
  (`GET /v1/audit?app=`). Nunca lleva los usuarios, el servidor (nodos,
  alertas) ni los propietarios; `owner` y `guest` son roles solo de la
  instalación. Crear una aplicación pide el rol en la instalación.
- En un entorno, un rol cubre ese entorno: sus ajustes, desplegarlo y
  escalarlo, sus límites, sus dominios. Reiniciar, volver atrás, el canario y
  el autoescalado actúan sobre producción. Los registros, los secretos y los
  ajustes de la aplicación piden un rol en la aplicación.
- El acceso lo da y lo retira quien lo gestiona en ese lugar: los admins de la
  instalación, de la aplicación o del entorno. Nadie da más de lo que tiene.
  Ambas cosas quedan en el registro de auditoría (`access.give`,
  `access.take`); los roles dados desaparecen con la aplicación o el entorno.
- Las listas muestran lo que usted puede ver: aplicaciones, estado,
  incidentes, reparaciones, eventos en directo. Lo que trata del servidor
  mismo se muestra a quien lo ve todo.
- `GET /v1/users/:id/access` dice todo lo que un usuario puede hacer.
- `POST /v1/users/:id/lock` bloquea a un usuario al momento (desactivado,
  sesiones terminadas): para `security` como para los admins; a un owner solo
  otro owner. Dejarle volver: `PATCH /v1/users/:id` `{"disabled": false}`.

### Organizaciones

Una organización agrupa personas y proyectos; un proyecto agrupa aplicaciones.
Un rol dado en una organización cuenta en todas sus aplicaciones, un rol dado
en un proyecto en las del proyecto.

```sh
curl -X POST …/v1/organizations -d '{"name": "acme", "title": "Acme Corp"}'
curl -X PUT …/v1/organizations/acme/members/ana@example.com -d '{"role": "admin"}'
curl -X POST …/v1/organizations/acme/projects -d '{"name": "web"}'
curl -X POST …/v1/apps -d '{"name": "shop", "organization": "acme", "project": "web"}'
curl -X PUT …/v1/apps/blog/project -d '{"organization": "acme", "project": "web"}'
```

- Una organización la crean y la borran los admins de la instalación
  (`manage_organizations`), que también fijan sus **cuotas**
  (`PUT /v1/organizations/:org/quotas`): el máximo de aplicaciones, proyectos
  y miembros (toda persona con un rol en ella o en uno de sus proyectos), y el
  máximo de instancias de un entorno de sus aplicaciones. Un límite por debajo
  de lo ya usado no quita nada: no se añade nada más.
  `GET /v1/organizations/:org` muestra lo que usa.
- Lo demás lo hacen sus propios admins: su nombre para las personas, sus
  proyectos, sus miembros, sus invitaciones. Sus desarrolladores crean en ella
  proyectos y aplicaciones; un desarrollador de un solo proyecto crea
  aplicaciones en ese proyecto.
- **Miembros**: `PUT /v1/organizations/:org/members/:user` da un rol en la
  organización, `…/projects/:project/access/:user` en un proyecto.
  `DELETE …/members/:user` saca a alguien de la organización: todo lo que se
  le había dado en ella desaparece, también en sus proyectos y aplicaciones.
- **Invitaciones**: `POST /v1/organizations/:org/invitations`
  `{"email", "role"}` responde un token, mostrado una sola vez. HOSTRIX no
  envía ningún correo: páselo usted. Quien lo tiene entra con
  `POST /v1/invitations/accept`: con sesión iniciada con la dirección
  invitada, o con `name` y `password` para crear su cuenta (`guest` de la
  instalación, miembro de la organización). Vale siete días y sirve una vez;
  invitar de nuevo la misma dirección lo sustituye, `DELETE` lo retira; no vale
  nada si quien lo hizo ya no puede dar ese rol. Una cuenta creada así no ha
  probado su dirección: la primera vez que un proveedor de inicio de sesión
  responde por ella, su dueño se queda con la cuenta, y su contraseña, sus
  claves y sus sesiones terminan.
- Una aplicación entra en un proyecto (`PUT /v1/apps/:id/project`) por quien
  gestiona su acceso y las aplicaciones del proyecto; `DELETE` la saca. Una
  organización o un proyecto con aplicaciones no se borra.
- Sin nada en una organización, la respuesta es 403, exista o no.

### Cuentas, sesiones y protecciones

- Las contraseñas se guardan con Argon2id; los intentos de inicio de sesión
  están limitados.
- Una aplicación solo se obtiene de un repositorio privado con los derechos de
  la GitHub App una vez conectada por quien gestiona todas las aplicaciones
  de la instalación, o en una organización que ya lo usa. Las demás
  se obtienen como cualquiera podría; igual los submódulos de otros
  repositorios.
- Autenticación en dos pasos (TOTP), con diez códigos de recuperación:
  `POST /v1/me/totp/setup` y después `/v1/me/totp/enable`. Cambiar la
  contraseña, el segundo factor o los códigos de recuperación pide de nuevo la
  contraseña, y un código si la autenticación en dos pasos está activa; las
  demás sesiones terminan al cambiar la contraseña o al activarla.
- Teléfono **y** códigos de recuperación perdidos: un admin la desactiva para
  alguien con `POST /v1/users/:id/totp/reset` (la de un owner: otro owner). El
  único owner, en el servidor, con hostrixd detenido:
  `hostrixd --reset-two-factor usted@example.com`. La contraseña se sigue
  pidiendo.
- Dónde tiene sesión abierta: `GET /v1/me/sessions` y `GET /v1/me/devices`.
  `DELETE` termina una sesión, u olvida un dispositivo y termina sus sesiones;
  `POST /v1/me/sessions/end-others` las termina todas menos esta. Un inicio de
  sesión desde otro dispositivo queda en el registro de auditoría
  (`new_device`).
- Tokens de API (`POST /v1/tokens`), cada uno con su caducidad, revocables, y
  [limitados](#programas-tokens-limitados-reglas-de-acceso) si usted lo dice.
- Cada cambio se escribe en un **registro de auditoría** encadenado por
  huellas y copiado aparte de la base: vea
  [El registro de auditoría](#el-registro-de-auditoría).
- Cada construcción está limitada en procesador, memoria y procesos (un cgroup
  propio, delegado por systemd a hostrixd) y en escritura (`[builds]`).
- Cada orden de construcción corre en un entorno aislado (bubblewrap,
  instalado con HOSTRIX): espacios de nombres propios, un sistema de solo
  lectura donde los datos y la configuración de HOSTRIX están ocultos, ningún
  socket del sistema (Docker, el agente), ninguna capacidad, 44 llamadas al
  sistema peligrosas rechazadas (seccomp), la red cortada si
  `[builds] network = "none"`.
- hostrixd corre sin ningún privilegio; la base y los secretos están cifrados;
  la API solo responde en `127.0.0.1` por defecto.

### Programas, tokens limitados, reglas de acceso

Un **token limitado** hace menos que su dueño: no más que un rol, en una
aplicación, un entorno, una organización o un proyecto, o ambas cosas.

```sh
hostrix tokens create telefono --role viewer --days 90
hostrix tokens create despliegue --role developer --app shop --env production --days 30
```

No crea ningún otro token, y no hace nada una vez desaparecido aquello para lo
que se creó.

Una **cuenta de servicio** es un programa que actúa solo: una CI, un script. No
tiene contraseña y nunca inicia sesión, no se va con la persona que la creó, y
recibe roles como una persona, por su dirección.

```sh
hostrix service-accounts create ci --description "Despliega la tienda"
curl -X PUT …/v1/apps/shop/access/ci@services.hostrix.internal -d '{"role": "developer"}'
hostrix service-accounts add-key ci principal    # mostrada una vez; 90 días, 365 como máximo
hostrix service-accounts set ci --disabled true  # sus claves ya no hacen nada
```

- Para sustituir una clave: cree la siguiente, póngala en su sitio y revoque la
  anterior; ambas funcionan mientras tanto. Nadie da a un programa más de lo que
  tiene; nunca es propietario y no crea claves.
- **Sin clave.** Un programa cuya CI o nube firma quién es (OpenID Connect) no
  necesita nada secreto: la cuenta confía en él, y recibe una clave de una hora
  a cambio de esa prueba. Para la rama principal de un repositorio en GitHub:

  ```sh
  hostrix service-accounts trust ci --github acme/shop --branch main
  ```

  y luego, en su workflow:

  ```yaml
  permissions:
    id-token: write
  steps:
    - run: |
        export HOSTRIX_API_URL=https://hostrix.example.com
        export HOSTRIX_API_TOKEN=$(hostrix exchange ci)
        hostrix deploy shop --wait
  ```

  En otra parte: `--issuer https://gitlab.com --subject 'project_path:acme/shop:*'
  --audience hostrix`, y el token de la CI en `HOSTRIX_ID_TOKEN`. Al emisor se
  llega por HTTPS, el token debe estar hecho para esa audiencia y durar un día
  como máximo. El repositorio de otra persona no prueba nada aquí.

Una **regla de acceso** pide a una petición más que un rol: desde dónde, a qué
horas, con un segundo factor, desde una sesión recién abierta, o nunca. Solo
rechaza; deben cumplirse todas las reglas que tratan de una petición.

```sh
# las aplicaciones solo se eliminan desde la oficina, sea quien sea
hostrix access-rules set oficina --to-do delete_apps --network 203.0.113.0/24
# los administradores tienen un segundo factor
hostrix access-rules set segundo --of admin --two-factor
# los programas solo trabajan en la tienda durante el día
hostrix access-rules set dia --kind service --app shop \
  --from 08:00 --to 19:00 --days mon,tue,wed,thu,fri --zone Europe/Paris
# cambiar los usuarios pide haber iniciado sesión hace menos de 15 minutos
hostrix access-rules set reciente --to-do manage_users --session-minutes 15
hostrix access-rules enable oficina --off         # suspendida, sigue escrita
```

- Sin una palabra sobre quién o qué, una regla trata de todos y de todo. Un
  rechazo dice el nombre de la regla y lo que pide. Una conexión ya abierta se
  vuelve a comprobar mientras dura.
- No se acepta una regla que rechazaría a quien la escribe cambiarla después.
  Una regla sobre los propietarios (la que no nombra ningún rol lo es) la
  escribe un propietario.
- **¿Fuera de todos modos** (una dirección que cambió)? En el servidor, con
  hostrixd detenido: `hostrixd --suspend-access-rules` suspende todas las
  reglas; siguen escritas.
- La dirección es la del visitante cuando HOSTRIX publica él mismo la API, o
  cuando otro proxy lo hace, con `api.trust_proxy = true`.

### Las claves del servidor

```sh
hostrix keys                     # lo que protege cada una, su huella, su edad
hostrix keys rotate secrets      # una nueva clave maestra: nada se detiene, ningún secreto cambia
hostrix keys rotate identities   # lo que firma quién entra en las aplicaciones protegidas
hostrix keys rotate nodes        # la autoridad de los nodos y de las regiones
hostrix keys forget --yes        # las claves maestras reemplazadas, enseguida
```

También están en la página Usuarios. Un valor no se muestra nunca: solo el
principio de un SHA-256, para comparar una copia guardada en otra parte con lo que
se usa.

- **`secrets`**, la clave maestra, envuelve la clave de cada secreto, de cada
  bucket y de cada base de datos. Reemplazarla las envuelve todas de nuevo.
  `[keys] rotate_secrets_days` lo hace solo. Si guarda una copia de
  `secrets/master.key`, hágala de nuevo; `<copia>.keys` siempre tiene las buenas.
- **La anterior se guarda** durante `keep_retired_days`, para las copias hechas
  con ella: lo que trae una restauración se envuelve con la clave del momento al
  arrancar. Si se filtró, `hostrix keys forget --yes` la borra: los secretos de
  esas copias ya no se abren.
- **`identities`** firma quién entra en las
  [aplicaciones reservadas a los suyos](apps.md#reservada-a-los-suyos).
  Reemplazada, quienes están dentro vuelven a pasar por HOSTRIX, enseguida.
- **`nodes`** es la autoridad que firma los certificados de los nodos y de las
  regiones. Un certificado se reemplaza solo, por la conexión, un mes antes de su
  fin; la autoridad también, un año antes (dura diez). Reemplazarla no deja a
  nadie fuera: se reconocen las dos hasta que cada nodo y cada región tiene su
  certificado siguiente, enseguida para los que están conectados. `hostrix keys`
  dice a quién se espera; `hostrix keys rotate nodes --leave` termina sin ellos,
  para revocarlos y registrarlos de nuevo. Si su clave se filtró, hágalo: la
  primera ya no se reconoce. Un nodo o una región anterior a esta versión se
  espera hasta que se actualiza.
- **`database` y `backups`** se hacen una vez: se listan, no se reemplazan.

Una clave maestra filtrada **con** una copia de la base de datos revela los
secretos de ese día: reemplace también los propios secretos.

### Lo que se ejecuta: bibliotecas, vulnerabilidades, procedencia

En cada build, HOSTRIX guarda la lista de las bibliotecas que nombran sus archivos
de bloqueo: `package-lock.json`, `pnpm-lock.yaml`, `yarn.lock`, `Cargo.lock`,
`go.mod`, `requirements.txt` (las versiones fijadas con `==`), `poetry.lock`,
`uv.lock` y `Pipfile.lock`. Los paquetes del sistema de una imagen no están en ella.

```sh
hostrix vulnerabilities                       # cuántas tiene cada aplicación
hostrix vulnerabilities shop                  # las de lo que ejecuta, las peores primero
hostrix vulnerabilities look shop             # buscarlas ahora
hostrix vulnerabilities accept shop CVE-2021-44906 --reason "nunca se alcanza" --days 30
hostrix sbom shop > shop.cdx.json             # de qué está hecho el build en producción
hostrix provenance shop > shop.intoto.json    # lo que lo hizo, firmado
hostrix provenance --key                      # la clave pública que lo comprueba
```

- **No se pregunta a nadie por defecto**: `[security] vulnerabilities = "osv"`
  pregunta a [osv.dev](https://osv.dev) cada noche y después de cada despliegue,
  por lo que se ejecuta ahora y no solo por lo que se construye. Los nombres y las
  versiones de las bibliotecas salen del servidor, nada más.
  También se elige en la página *Vulnerabilidades* de una aplicación, por quien gestiona el servidor.
- **Cada una se anuncia una vez** por aplicación, a partir de `alert_from`, con la
  versión que la corrige. A una aplicación que tiene la misma en otra versión de la
  biblioteca no se le avisa de nuevo.
- **Aceptada**, por una razón y un año como máximo, ni se anuncia ni se cuenta;
  vuelve a contar cuando termina. El registro de auditoría guarda quién la aceptó.
- Cuando osv.dev no responde, lo conocido se queda, y la noche siguiente vuelve a
  preguntar. Ningún despliegue lo espera ni falla por su causa.
- **El SBOM** es un documento CycloneDX 1.6. **La procedencia** es una declaración
  SLSA 1.0 (el repositorio, el commit, el SHA-256 del artefacto, las horas) en un
  sobre DSSE, firmada en Ed25519 con una clave que vive con los secretos del
  servidor. Dice lo que hizo este servidor: quien controla el servidor podría
  firmar cualquier cosa.
- Un build hecho antes de esta versión no tiene lista hasta el siguiente.

### Lo que la instalación se exige

```toml
[compliance]
second_factor = ["owner", "admin"]   # sus personas necesitan un segundo factor
token_days = 180                     # ningún token ni clave de programa más viejos
backup_hours = 48                    # lo que se ejecuta tiene una copia de menos que eso
vulnerabilities = "high"             # las de esa nota o peor se corrigen o se aceptan…
fix_days = 30                        # …en esos días
block = true                         # y un build no trae ninguna
audit_forwarded = true               # el registro de auditoría se envía fuera
```

- `hostrix compliance` comprueba cada regla ahora, y nombra a quién o qué no la cumple;
  sale con 1 cuando alguna no se cumple. La página Usuarios también lo muestra. Una
  regla que no está escrita no se exige.
- **Cada noche**, lo que cambió se anuncia con una alerta y se escribe en el registro de
  auditoría (`compliance.failing`, `compliance.ok`, `compliance.unknown`): lo que se
  enseña a un auditor.
- **Lo que no se sabe se dice así**: quien entra con un proveedor quizá tenga allí un
  segundo factor; HOSTRIX no lo ve.
- **`block`** rechaza, antes de construirlo, lo que traería una vulnerabilidad de esa
  nota o mantendría una más allá de `fix_days`; una que ya se ejecuta conserva su plazo
  para corregirse, para que otra corrección pueda salir. Una vuelta atrás nunca se
  rechaza. Cuando osv.dev no responde en 20 segundos el build sigue, y la noche siguiente
  mira.
- Es una ayuda para seguir sus propias reglas, no una certificación (ISO 27001, SOC 2…).

### Lo que es inusual

HOSTRIX lee el registro de auditoría a medida que se escribe y anuncia lo que las personas
y los programas nunca hacen; `hostrix anomalies` y la página Usuarios lo muestran:

| Qué | Cuándo |
| --- | --- |
| Se están probando contraseñas | cinco cuentas probadas desde una dirección en 15 minutos |
| Una contraseña quizá adivinada | una conexión tras cinco fallos desde allí en 30 minutos |
| Una conexión desde un lugar nuevo | otra red y un dispositivo nunca visto, una vez que la persona ha entrado cinco veces |
| Una conexión a una hora inusual | un dispositivo nunca visto, a una hora en que la persona nunca entra, tras 30 conexiones; se muestra, no se anuncia |
| Una cuenta quizá en otras manos | un nuevo token, programa, regla de acceso o contraseña menos de una hora después de una de las dos conexiones de arriba |
| Muchas cosas eliminadas | diez en diez minutos por la misma persona |
| Un programa hace algo nuevo | un tipo de cosa que nunca tocó, tras 30 acciones en una semana |

- Cada una nombra las entradas del registro de auditoría donde se leyó. Ningún modelo
  adivina: las reglas son estas.
- **No se detiene nada**: sale una alerta, y alguien dice que estaba previsto (`hostrix
  anomalies --expected 12`), o actúa. Lo mismo no se anuncia dos veces en un día. Lo que
  es crítico abre un [incidente de seguridad](#un-incidente-de-seguridad).
- Nada sale del servidor. `[security] anomalies = false` lo apaga.

### Un incidente de seguridad

Lo que es crítico arriba abre uno, y lo que sigue sobre la misma cuenta se le añade;
también se abre uno a mano: `hostrix security-incidents open "un portátil perdido"
--account ada@example.com`. La página Usuarios muestra los que no han terminado.

- **Lo que podría contenerlo se propone**: cerrar la sesión de la cuenta en todas partes,
  revocar sus tokens, bloquearla. Cada medida dice por qué, lo que interrumpe y cómo
  volver atrás.
- **Alguien lo autoriza**: `hostrix security-incidents approve 1 2`, o `refuse`. Hace
  falta el derecho de bloquear a los usuarios; a un propietario solo lo contiene un
  propietario, y nadie responde por su propia cuenta. El último propietario nunca se
  bloquea.
- **Comprobado de nuevo en ese momento**: una respuesta vale 24 horas; después, la medida
  se propone de nuevo. Si no queda nada por hacer, no se hace nada, y se dice.
- `undo` devuelve una cuenta bloqueada, para quien gestiona a los usuarios.
- `hostrix security-incidents close 1 "una contraseña usada en otro sitio"` dice lo que
  era. El incidente, su desarrollo y cada respuesta permanecen, también en el registro de
  auditoría.

### Iniciar sesión con un proveedor

Se puede iniciar sesión con la cuenta que se tiene en otra parte (Google, GitLab,
Keycloak, Microsoft Entra…: cualquier proveedor OpenID Connect; GitHub no lo es).

Desde el panel, por quien es propietario: página **Usuarios** → *Iniciar sesión sin
contraseña*. Elija el proveedor, dele la dirección de vuelta que se muestra, y escriba aquí
el identificador y el secreto que da. HOSTRIX lo prueba antes de guardarlo; cuenta enseguida,
sin reiniciarse.

O en la configuración, que pasa antes:

1. En el proveedor, declare una aplicación web cuya dirección de redirección sea
   `api.public_url` seguida de `/`: `https://hostrix.example.com/`.
2. En `hostrix.toml`:

   ```toml
   [oidc]
   issuer = "https://accounts.google.com"
   name = "Google"
   client_id = "…"
   ```

   y su secreto en `/etc/hostrix/hostrix.env`:
   `HOSTRIX_OIDC__CLIENT_SECRET=…`. Reinicie hostrixd.
3. El panel muestra «Iniciar sesión con Google».

- **La cuenta debe existir**, con la dirección que la persona tiene en el
  proveedor: nadie obtiene una al iniciar sesión. La primera vez queda enlazada a
  esa persona; después es ella, sea cual sea su dirección.
- La dirección debe ser de las que el proveedor dice haber verificado. Microsoft
  Entra no lo dice: `trust_unverified_email = true`, solo con el emisor de su
  propio inquilino.
- La autenticación en dos pasos, si la cuenta la tiene, se sigue pidiendo. La
  contraseña sigue sirviendo, y se pide para cambiar lo que protege la cuenta.
- Una cuenta enlazada a la persona equivocada, o dada a otra:
  `DELETE /v1/users/:id/identity` (un admin) la desenlaza y termina sus sesiones.
- Quien deja el proveedor conserva aquí su contraseña y sus sesiones abiertas:
  desactive también su cuenta.

## Plugins

Un plugin externo es un programa escrito por otra persona, que lleva las
alertas a donde HOSTRIX no sabe ir. (Correo, Slack, Discord y webhooks están
integrados: `hostrix plugins` lista todo lo que lo está.) Se confía en él lo
menos posible:

- **firmado**: solo por los editores nombrados en `[[plugins.publishers]]`,
  cada uno para los plugins nombrados allí. Solo se añaden en ese archivo;
- **aprobado**: un administrador lee lo que pide, y aprueba eso. Una versión que
  pide más debe aprobarse de nuevo;
- **encerrado**: cada alerta lo arranca de nuevo, en un entorno aislado
  (bubblewrap) sin red ni archivo alguno del servidor, con su memoria, su
  procesador y su tiempo limitados, sin guardar nada de una vez a otra. Sin ese
  aislamiento, no funciona;
- **sin los secretos**: pide sus peticiones HTTPS a hostrixd, que las hace, solo
  a los hosts aprobados, y pone él mismo los secretos.

### Instalar uno

De un editor que tiene una `url`, `hostrix plugins available` y `hostrix plugins
bring ntfy` hacen la copia del paso 2 ([cómo publicar](services.md#publicar-uno)).

1. En `hostrix.toml`, y luego reinicie hostrixd:

   ```toml
   [plugins]
   enabled = true

   [[plugins.publishers]]
   name = "acme"
   keys = ["<la clave pública que publica el editor>"]
   plugins = ["ntfy"]

   [plugins.given.ntfy]
   settings = { topic = "alertas" }
   hosts = { server = "ntfy.example.org" }

   [[alerts.channels]]
   name = "telefono"
   kind = "plugin"
   plugin = "ntfy"
   ```

   y el secreto en `/etc/hostrix/hostrix.env`:
   `HOSTRIX_PLUGINS__GIVEN__NTFY__SECRETS__TOKEN=…`
2. El paquete, en el servidor:

   ```sh
   sudo install -o hostrix -g hostrix -m 0600 ntfy-1.0.0.hostrix-plugin \
     /var/lib/hostrix/plugins/incoming/
   ```
3. Desde su ordenador, lea lo que podrá hacer, y luego apruébelo:

   ```sh
   hostrix plugins install ntfy                      # aún no instala nada
   hostrix plugins install ntfy --accept <huella>
   ```

Una versión nueva sigue el mismo camino; la anterior funciona hasta que se
aprueba. `admin` y `owner` instalan, activan, eliminan y revocan; `operator`
también puede parar uno (`hostrix plugins disable`). Todo queda en el registro
de auditoría.

| Estado | Qué significa | Qué hacer |
| --- | --- | --- |
| `enabled` | Funciona | |
| `disabled` | Alguien lo paró | `hostrix plugins enable` |
| `incomplete` | Falta un ajuste, un secreto o un host en `[plugins.given]` | Añadirlo, reiniciar hostrixd |
| `changed` | Lo que puede hacer ya no es lo aprobado, o ya no se confía en su editor | Leerlo y aprobarlo de nuevo |
| `damaged` | Su paquete ha desaparecido, o no es el que se firmó | Eliminarlo, instalarlo de nuevo |
| `revoked` | Su clave, su nombre o su versión está revocado | Eliminarlo |

Una clave filtrada: `hostrix plugins revoke key:<clave pública> --reason "…"
--confirm key:<clave pública>`, enseguida, y luego quítela de `publishers`: un
servidor reconstruido desde una copia no tiene ningún plugin aprobado, ni
ninguna revocación.

### Lo que da una aprobación

- **Lo que lee el plugin va a los hosts aprobados**: títulos, mensajes, nombres
  de aplicaciones, extractos de errores.
- Un host aprobado recibe el secreto y puede devolverlo: HOSTRIX lo oculta en lo
  que lee el plugin, pero no si vuelve escrito de otra forma.
- Un plugin puede decir que terminó sin haber enviado nada: conserve un canal
  integrado para lo crítico.
- Algunos sistemas niegan a bubblewrap sus espacios de nombres (AppArmor, en
  Ubuntu): `hostrix plugins` y `hostrixd --doctor` dicen entonces por qué no
  funciona ningún plugin.

### Escribir uno

En cualquier lenguaje: una carpeta con `plugin.json` y sus archivos. Uno
completo, en Python, está en
[`examples/plugins/ntfy`](../../examples/plugins/ntfy).

```sh
hostrix plugin key acme.key                        # una vez; guárdela en secreto
hostrix plugin try ntfy --setting topic=alertas    # aquí, sin su aislamiento
PLUGIN_KEY=$(cat acme.key) hostrix plugin pack ntfy
hostrix plugin read ntfy-1.0.0.hostrix-plugin --key <clave pública>
```

Lee una línea de JSON en su entrada y escribe una por cada cosa que pide:

| Quién | Línea | Significado |
| --- | --- | --- |
| hostrixd | `{"hostrix":1,"op":"trial","settings":{…}}` | Al instalarlo: responder `done`, no pedir nada |
| hostrixd | `{"hostrix":1,"op":"notify","settings":{…},"notification":{"at","severity","title","message","app","server"}}` | Una alerta; `severity`: `info`, `warning` o `critical` |
| plugin | `{"op":"https","method","host","path","headers","body"}` | Una petición a un host de su manifiesto, escrito como allí |
| hostrixd | `{"op":"answer","status","headers","body","cut"}` o `{"op":"answer","error":{"code","message"}}` | Lo que dio |
| plugin | `{"op":"done"}` o `{"op":"failed","message"}` | El final |

- Permisos: `alerts` (necesario para un canal), `https` (hosts y métodos),
  `secrets` (para qué host, y dónde: `header`, `path`, `json` o `form`), y
  `system` para un programa que necesita `/usr`, como Python. Un programa
  enlazado estáticamente no necesita nada.
- Límites: 16 archivos y 64 MiB, 5 peticiones de 10 s y 128 KiB, HTTPS en el
  puerto 443, medio procesador, 128 procesos. Solo escribe en `/tmp` (16 MiB).
- Un host escrito `$server` lo da quien lo instala.

## Cortafuegos

`[firewall] enabled = true` (o `HOSTRIX_FIREWALL=1` en la instalación), y después
`systemctl reload hostrix-agent`. El agente escribe la tabla nftables
`inet hostrix`, sustituida entera en una sola transacción (las tablas de Docker
y las suyas no se tocan):

- todo lo que entra se descarta, salvo SSH, los puertos 80 y 443, `open_tcp` y
  `open_udp`; pasan las respuestas, la interfaz local, `trusted_interfaces`, y
  lo que IPv4 e IPv6 necesitan (errores ICMP, descubrimiento de vecinos, DHCP);
- cada dirección puede abrir `ssh_connections_per_minute` conexiones SSH por
  minuto;
- una dirección que falla al iniciar sesión `ban_after_failures` veces en
  `failure_window_secs` (leído en el registro del servidor SSH) queda bloqueada
  `ban_secs`, el doble cada vez siguiente, hasta `max_ban_secs`; los bloqueos
  sobreviven a los reinicios; las redes `trusted` nunca se bloquean;
- las aplicaciones y las compilaciones no preguntan al proveedor por este
  servidor (`169.254.169.254`, por HTTP): en algunos, responde claves.
  `cloud_metadata = true` se lo permite.

```sh
hostrix-agent --print-firewall          # las reglas que aplicaría; no aplica nada
hostrix-agent --unban 203.0.113.5       # levanta un bloqueo; después systemctl reload hostrix-agent
nft list table inet hostrix             # las reglas vigentes
```

Ponga su propia dirección en `trusted` antes de activarlo, y compruebe que
`ssh_ports` contiene el puerto en el que escucha su servidor SSH.

Un cambio de reglas nunca deja el servidor peor de lo que estaba. El núcleo
comprueba las reglas nuevas antes de que nada cambie; se aplican en una sola
transacción (todas, o ninguna); la tabla se vuelve a leer; y si no contiene lo
que debe, se reponen las reglas anteriores. Con `[firewall] confirm_secs = 120`,
una recarga que cambia lo que entra espera además ese tiempo a ser confirmada:

```sh
systemctl reload hostrix-agent          # las reglas nuevas están puestas, y esperan
hostrix-agent --confirm-firewall        # desde una conexión SSH NUEVA: se conservan
```

Nadie confirma (se ha quedado fuera): las reglas anteriores vuelven solas, y el
agente sigue con la configuración anterior hasta la próxima recarga. El
arranque del servidor no espera nunca.

### Aplicaciones separadas

Por defecto cada aplicación sabe dónde están todas las demás, y puede
conectarse a ellas. Con `[network] between_apps = "restricted"` una aplicación
alcanza sus propias instancias y las aplicaciones que se le **dieron**, nada
más:

```toml
[network]
between_apps = "restricted"
[firewall]
enabled = true                 # el agente escribe las reglas
[deployments]
native_isolation = "systemd"   # cada aplicación con su propio usuario Linux
```

y después `systemctl reload hostrix-agent` y `systemctl restart hostrixd`.

```sh
# shop puede alcanzar api (en un solo sentido). Hay que gestionar las dos aplicaciones.
curl -X PUT -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network/reaches/api
curl -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network
# retirado, desde cualquiera de los dos lados
curl -X DELETE -H "Authorization: Bearer $TOKEN" https://…/v1/apps/shop/network/reaches/api
curl -X DELETE -H "Authorization: Bearer $TOKEN" https://…/v1/apps/api/network/reached-by/shop
nft list table inet hostrix_apps        # las reglas vigentes
```

- **Lo que una aplicación sabe**: `HOSTRIX_SERVICE_<NOMBRE>` solo para ella
  misma y lo que se le dio, desde el próximo arranque de sus instancias.
- **Lo que el núcleo rechaza**: el agente mantiene una segunda tabla,
  `inet hostrix_apps`, para los puertos de las instancias y los puertos de
  servicio (`proxy.app_port_*`, `network.service_port_*`) y ningún otro.
  hostrixd y root los alcanzan todos; una aplicación, reconocida por el usuario
  Linux de sus instancias, alcanza sus propias instancias y los puertos de
  servicio que se le dieron; un contenedor, reconocido por su dirección, los
  puertos de servicio dados a su aplicación; todo lo demás se rechaza al
  instante. Un enlace dado o retirado se aplica en el segundo, sin reiniciar
  ninguna instancia ni cortar ninguna conexión.
- **Los contenedores** se unen a la red `hostrix-apart`, donde no se alcanzan
  directamente. Los que ya funcionan siguen en `hostrix` hasta su próxima
  versión.
- **Los cambios son seguros**: comprobados, una transacción, releídos, lo que
  respondía antes debe seguir respondiendo, y si no se reponen las reglas
  anteriores. El agente guarda lo último que se pidió y lo aplica de nuevo al
  arrancar el servidor, antes que las aplicaciones.
- Cada cambio queda en el registro de auditoría (`app.network.allow`,
  `app.network.deny`). `enforced: false` en `GET /v1/apps/:id/network` dice que
  el agente no hace que el núcleo rechace el resto (cortafuegos apagado, agente
  parado): entonces solo cambia lo que cada aplicación sabe, y `pending` dice
  por qué.

Lo que no hace: con `native_isolation = "process"` las aplicaciones nativas
funcionan como el propio hostrixd y nada las distingue; las aplicaciones de
otros nodos de un clúster no se separan; un contenedor reiniciado por su motor
puede cambiar de dirección, y entonces no alcanza nada de las demás hasta su
próxima versión. `NFTSet=` (systemd 255 y posteriores) pone el usuario de una
instancia en su conjunto antes de que arranque; en un systemd más antiguo el
agente lo hace justo después, y una conexión abierta en el primer instante
puede rechazarse una vez.

## Actualizaciones

```sh
hostrix-agent --check-update            # ¿hay una versión más reciente?
hostrix-agent --update                  # copia, actualiza los nodos, la instala
hostrix updates                         # desde cualquier lugar: cómo fue la última
```

Una actualización sigue este orden; lo que falla antes del último paso deja el
servidor como está:

1. **Lo que es.** El agente lee la `VERSION` de la última versión
   (`[updates] url`), luego `RELEASE` y su **firma**, `RELEASE.sig`, comprobada
   con `[updates] public_keys`; el archivo se comprueba con `RELEASE`. Una
   versión a la que esta no va directamente se rechaza, diciendo cuál instalar
   antes.
2. **Los nuevos programas se prueban** aparte: su versión, la configuración
   leída por el nuevo hostrixd.
3. **Se hace una copia del servidor**, hacia los destinos de `[backups]`; sin
   destino, en una instantánea guardada en el servidor.
4. **Los nodos del clúster se actualizan, uno tras otro**: apartado de la
   colocación, cada uno recibe el programa por su propia conexión, se le espera
   con sus instancias, y vuelve. El primero que no vuelve en
   `node_timeout_secs` detiene la actualización. Las instancias de un nodo se
   reinician con él: las de una aplicación repartida en varios nodos responden
   mientras tanto.
5. **Este servidor**: lo instalado se guarda en
   `/var/lib/hostrix-agent/previous`, los archivos se sustituyen
   renombrándolos, hostrixd se reinicia. Los puertos 80 y 443 siguen abiertos
   mientras tanto (`hostrixd.socket`): un cliente espera un momento, ninguno es
   rechazado. Si el nuevo hostrixd no responde con su nueva versión en
   `health_timeout_secs`, se vuelve a poner la versión anterior.

**Las aplicaciones** en contenedor, y las nativas con
`native_isolation = "systemd"`, siguen mientras tanto: el nuevo hostrixd las
retoma tal como están. Solo arrancan de nuevo las que haría de otro modo ahora
(sus límites, su aislamiento). Con `"process"`, las aplicaciones nativas se
paran y arrancan de nuevo con hostrixd: un visitante las espera hasta diez
segundos y después se le pide que vuelva.

**Lo que no va junto se bloquea antes de cambiar nada**: un nodo con el que la
nueva versión ya no hablaría (ausente, o demasiado antiguo para actualizarse
solo) debe actualizarse a mano o revocarse antes. Uno ausente con el que aún
habla se deja como está, y se dice; la próxima actualización lo tomará.

**Un nodo** comprueba él mismo la firma, con las claves dadas en su inscripción
(o `--release-keys`): el Control Plane no puede hacerle ejecutar otra cosa. El
nuevo programa se guarda en `<data-dir>/software` y lo lanza el instalado; si el
Control Plane no lo acoge en `--trial-secs` (240), o si no arranca tres veces,
el anterior vuelve a funcionar. Un nodo inscrito antes de dar `public_keys`
necesita `HOSTRIX_NODE_RELEASE_KEYS=<clave>` en `/etc/hostrix/node.env`.

Un clúster tiene una sola arquitectura: lo que este servidor compila es lo que
ejecutan los nodos. Un nodo de otra (ARM64 junto a x86_64) se rechaza, y se dice
por qué.

Con `[updates] auto = true`, el agente hace todo esto cada
`check_every_hours`; para ello hace falta `public_keys`. A mano, sin ninguna
clave, `--allow-unsigned` instala una versión que nadie firmó, y deja los nodos;
cuando hostrixd ya no funciona, `--alone` omite la copia y los nodos.

Volver atrás sigue siendo posible tras migrar la base: los cambios de una
versión nueva solo añaden (tablas, columnas), y la anterior funciona junto a
ellos; lo que retira llega en una versión posterior (`migrations/README.md`).

### La clave de las versiones

```sh
hostrix-agent --new-release-key release.key   # muestra la clave pública
RELEASE_KEY=$(cat release.key) hostrix-agent --describe-release dist
```

La clave privada firma, y queda lejos de los servidores; ellos solo conocen la
pública. `scripts/package.sh` escribe `RELEASE`, y lo firma cuando `RELEASE_KEY`
contiene la clave. La CI la tiene en el secreto del repositorio de ese nombre, y
firma en una tarea que no inicia ningún programa recién compilado
(`scripts/sign-release.sh`): el código de las dependencias nunca se ejecuta junto a
la clave.
Un solo `RELEASE` describe los archivos de las dos arquitecturas:
`--describe-release` toma todos los de la carpeta.
Para cambiar de clave, ponga las dos claves públicas en los servidores, firme
con la nueva y retire la antigua.

## Versiones

HOSTRIX no es software libre (`LICENSE`): sus versiones solo se publican por
decisión de su autor.
`hostrixd --version` y `hostrix-agent --version` dicen cuál se ejecuta. La CI
construye y prueba los archivos de cada versión (`hostrix-linux-x86_64.tar.gz` y
`hostrix-linux-aarch64.tar.gz`, cada uno en una máquina de su arquitectura;
su `SHA256SUMS` y `VERSION`, sus notas en `CHANGELOG.md`) y lo guarda como
artefacto de su ejecución. Solo lo publica como release del repositorio
si `PUBLISH_RELEASES` vale `true`, como variable del repositorio o como secreto
(la variable va primero).
Debe entonces cumplir las condiciones de `tools/release_check.ry`: más reciente que
la última, sus notas completas, todas las tareas de su versión hechas en
`ROADMAP.md`, la última noche en verde, sus archivos firmados con una clave que el instalador da a los servidores
(`public_keys` de `config/hostrix.example.toml`). El resumen de cada
ejecución dice las que faltan.

Para instalar un archivo concreto, déselo al instalador (`HOSTRIX_ARCHIVE=/ruta/hostrix-linux-x86_64.tar.gz`);
para actualizar desde una carpeta propia, `[updates] url = "file:///srv/hostrix-releases"`.

Una base de datos dejada por una versión publicada se abre con las siguientes: la CI
abre la de cada una de ellas, en su sitio y luego desde su copia, y compara todo lo que
la API decía de ella.

## Solución de problemas

Empiece por el doctor. Examina el servidor y dice lo que va mal, con lo que
hay que hacer:

```sh
hostrixd --doctor            # añada --json para un programa; sale con 1 si hay un problema
```

| Mira | Y dice |
| --- | --- |
| `configuration` | El archivo es válido; contiene secretos y todos pueden leerlo; sin dirección pública; sin canal de alerta; la clave de la GitHub App |
| `permissions` | A quién pertenece la carpeta de los datos, quién puede escribir en ella; si otros usuarios alcanzan las claves |
| `systemd` | Su versión; si `hostrixd` y `hostrix-agent` funcionan y arrancan con el servidor |
| `ports` | La API, HTTP, HTTPS y el clúster: responden cuando hostrixd funciona, están libres cuando está parado, o los ocupa otro programa |
| `docker` | Si el motor responde en su socket, y si alguna aplicación lo necesita |
| `storage` | El disco de los datos (aviso desde el 90 % usado, problema desde el 95 %); si se puede escribir en él |
| `database` | Se abre con su clave y sus páginas están sanas |
| `certificates` | Los que terminan en 21 días, han terminado, han fallado o faltan |
| `backups` | Hay un destino configurado; la edad de la última en la carpeta; si las claves se guardan al lado |
| `agents` | `hostrix-agent` responde; cada nodo del clúster y cuándo dio noticias |
| `versions` | hostrixd, el núcleo, nftables, git |

Funciona con hostrixd parado, que es cuando más se necesita, y no cambia
nada: no se crea ninguna carpeta, clave ni base de datos. Mientras hostrixd
funciona, su base se le deja (no se abre una segunda vez): los certificados y
los nodos se leen entonces en `GET /v1/status`. El informe no contiene
**ningún secreto**: dice dónde están las cosas y cómo están, nunca lo que
contienen, y cada clave, contraseña, frase secreta y dirección de canal de la
configuración se tacha (`***`), incluso cuando un error repite una. Se puede
pegar en una petición de ayuda.

| Síntoma | Dónde mirar |
| --- | --- |
| hostrixd no arranca | `hostrixd --doctor`; `journalctl -u hostrixd -e`; `hostrixd --check-config` |
| «the database is damaged» | `hostrixd --restore-snapshot`, como indica; vea [Datos dañados](#datos-dañados) |
| «AUDIT LOG BROKEN» al arrancar | Se modificaron o borraron entradas: restaure una copia, averigüe quién tenía acceso |
| Un despliegue falla | Sus pasos y registros en el panel; la construcción en `hostrix.toml` |
| Un dominio no tiene certificado | ¿Resuelve hacia el servidor? ¿El puerto 80 es accesible? ¿Se dio `proxy.acme_email`? |
| «not enough memory», «the disk is nearly full», «no port free» | El despliegue se rechazó antes de construir: libere lo que indica, o baje `run.memory_mib` / `run.instances` |
| `507 storage_full` | El disco está lleno: libere espacio; hostrixd vuelve a escribir enseguida |
| `503` «the database is busy» | Muchos cambios a la vez: vuelva a intentarlo |
| Bloqueado por el cortafuegos | Desde la consola del proveedor: `nft delete table inet hostrix`, y corrija `[firewall]` |
| Una dirección bloqueada por error | `hostrix-agent --unban <dirección>` |
