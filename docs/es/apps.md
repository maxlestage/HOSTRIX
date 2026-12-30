# Aplicaciones

[Documentación](README.md) · [English](../en/apps.md) · [Français](../fr/apps.md)

## De un push a una aplicación en línea

1. **Cree** la aplicación en el panel (o `POST /v1/apps` con
   `{"name": "tienda"}`): un nombre de minúsculas, cifras y guiones.
2. **Vincule** su repositorio y su rama (`PUT /v1/apps/:id/repository`). La
   página **GitHub** del panel hace ambas cosas a la vez, y despliega: un
   repositorio de su App de GitHub ([conectarla](install.md#conectar-github)), o
   cualquier repositorio [por su dirección](install.md#un-repositorio-de-otro-lugar).
3. **Haga push**. GitHub llama a `/v1/webhooks/github` (la entrega se comprueba
   con el secreto del webhook, y se procesa una sola vez); HOSTRIX obtiene el
   commit y:
   - **detecta** la tecnología (Rust, Node, Deno, Python, Go, PHP, Ruby, Elixir, Java, .NET,
     Rythme, un sitio estático o un Dockerfile), o lee `hostrix.toml`;
   - **comprueba** que el servidor puede acogerla: el disco libre (`deployments.min_free_disk_mib`), la memoria de las nuevas instancias (`run.memory_mib` × `run.instances`, 128 MiB cada una si no se indica), los puertos; si no, se detiene ahí y dice lo que falta;
   - la **construye**, aislada, dentro de los límites de `[builds]`, y ejecuta
     las pruebas si el manifiesto lo pide (un fallo detiene el despliegue);
     como mucho `builds.max_parallel` construcciones a la vez, las demás
     esperan. Los mismos archivos (el mismo árbol git) con los mismos ajustes
     se construyen una sola vez: un nuevo despliegue, o una reversión,
     reutiliza el artefacto, una vez comprobado. Lo que descargó se guarda para
     la siguiente, solo para esta aplicación, y aparte para cada vista previa;
   - **arranca** la nueva versión junto a la anterior, espera a que esté sana,
     **cambia** el tráfico, y después detiene la anterior: no se pierde ninguna
     petición;
   - **enruta** `<nombre>.<domains.base>` y los dominios propios hacia ella,
     con un certificado cuando se da `proxy.acme_email`.
4. Sígalo en directo en el panel: cada paso, sus registros, su resultado.

Una versión que nunca llega a estar sana no recibe el tráfico. Una versión que
cae en bucle una vez en línea se sustituye por la anterior
(`deployments.auto_rollback`). Cualquier versión puede volver a ponerse a mano:
`POST /v1/apps/:id/rollback` con `{"version": 3}`.

## Plantillas

Proyectos listos para desplegar: una API en Rust (axum), Node.js, Python
(Flask y gunicorn) o Go, un sitio PHP, un sitio estático, una aplicación
Facile y una función en Rust. Cada uno escucha en `$PORT`, responde a `/health` y se detiene
limpiamente. `hostrixd --template list` los lista,
`hostrixd --template rust-api ./api` escribe uno en una carpeta vacía;
`GET /v1/templates` y `GET /v1/templates/:name` los dan con sus archivos.
Sube uno a un repositorio, vincula el repositorio a una aplicación: se
despliega tal cual.

## Nativa o contenedor

Cada aplicación corre de forma nativa (un proceso del servidor, como `hostrix`,
con límites) o en un contenedor Docker (`HOSTRIX_DOCKER=1` en la instalación).
La detección elige; `[app] mode` en el manifiesto o `POST /v1/apps/:id/mode`
decide.

Un Dockerfile se busca en la raíz del proyecto, y luego donde lo dice su
`compose.yaml` si no se reconoce nada más; `build.dockerfile` nombra otro. Se
construye tal cual, con los límites de `[builds]`. Si necesita
BuildKit (`RUN --mount`, `COPY --chmod`, `<<EOF`, `TARGETARCH`…), hacen falta también
el cliente de Docker y su módulo `buildx`, que la instalación pone con Docker. Lo
que guarda `--mount=type=cache` es propio de la aplicación, y `# syntax=` solo puede
nombrar `docker/dockerfile`, leído con el BuildKit del servidor.

Un cambio de runtime se comprueba primero y se rechaza, con todas las razones,
cuando la aplicación no podría funcionar (sin motor de contenedores; un
Dockerfile propio pasando a nativo) o sus datos correrían peligro: los
volúmenes nunca pasan a nativo, nada se migra, y una aplicación que guarda
datos necesita `[backups]`. Se hace una copia de seguridad del servidor y luego
se vuelve a desplegar el commit en servicio en el nuevo modo; la versión
anterior funciona hasta que la nueva está sana, y el modo vuelve si algo falla.

## Entornos de ejecución

Una aplicación nativa se ejecuta con las versiones de entorno que pide
(`.nvmrc`, `.python-version`, `go.mod`, `.facile-version`,
`.rythme-version`…). Se usan las del servidor cuando sirven; si no, HOSTRIX
instala él mismo Node.js, Python, Go, Rust, Java (Amazon Corretto), Maven y
Gradle, .NET, Bun, Deno, Rythme y Facile, desde donde se publican, con la suma de comprobación verificada antes de
extraer nada (y, para Node.js, su lista de sumas firmada por uno de sus
publicadores, cuyas claves lleva HOSTRIX), en `data_dir/runtimes`, y luego los
reutiliza. Una versión los mantiene primero en su `PATH`; restaurada en un
servidor nuevo, se vuelve a construir. Si falta otro entorno (PHP, Ruby, Elixir):
un contenedor ([`[runtimes]`](configuration.md#runtimes)), desde la imagen
oficial del lenguaje. La de PHP recibe lo necesario para llegar a MySQL y, con
un `composer.json`, a PostgreSQL, `bcmath`, `intl`, `pcntl` y `zip`, además de
las extensiones que él o sus paquetes piden (`"ext-redis": "*"`).

Un proyecto de JavaScript más antiguo no suele pedir ninguna versión, y sus
herramientas no funcionan con el Node.js más reciente: webpack antes de 4.47 (y 5
antes de 5.61), node-sass y Next.js antes de 13. El archivo de bloqueo dice cuáles
tiene: HOSTRIX toma entonces el último Node.js con el que funcionan, y dice por
qué en el registro de la construcción. Esas versiones (16, 14…) ya no reciben
correcciones: actualice el proyecto cuando pueda. Una versión que el proyecto pide
prevalece (`.nvmrc`, `engines`). Del mismo modo, pnpm es el que lee el archivo de
bloqueo del proyecto.

Lo mismo vale para Python: un paquete escrito en C o en Rust (numpy, pandas,
Pillow, psycopg2-binary…), fijado en una versión más antigua, no tiene nada listo
para un Python más reciente. HOSTRIX lee el archivo de bloqueo, o
`requirements.txt`, y toma el último Python con el que funcionan todos, salvo si
el proyecto pide uno (`.python-version`, `runtime.txt`, `requires-python`).
`pkg_resources`, con el que arrancan Gunicorn 20 y otros de su época, se añade
cuando se pide.

Y para los demás, cuando el proyecto no pide una versión exacta: Ruby es el último
que aceptan las gemas ya preparadas de `Gemfile.lock` (nokogiri, ffi, grpc…) y
para el que se hizo Rails; PHP, el último que aceptan todos los paquetes de
`composer.lock` y para el que se hizo Laravel; Rust, 1.79 con un `time` anterior a
0.3.35; Java, la última versión de largo plazo con la que funciona el Gradle del
proyecto.

Una aplicación puede llamar a programas del sistema (FFmpeg, Chromium,
Tesseract…) o compilarse con sus bibliotecas (OpenSSL, PostgreSQL, MySQL). HOSTRIX
sabe lo que piden las dependencias habituales (Puppeteer, Playwright,
`fluent-ffmpeg`, WeasyPrint, `mysqlclient`, `image_processing`, `openssl-sys`…); nombre
las demás en `app.packages` de `hostrix.toml`, o en un `Aptfile`, por su nombre de
paquete de Debian; también se leen `nixpacks.toml` y `railpack.json`. Se instalan en
la imagen. HOSTRIX no instala nada en el propio servidor: si le falta uno, la
aplicación va en un contenedor o, sin motor de contenedores, el registro dice qué
escribir (`apt-get install ffmpeg`). `packages = []` lo desactiva. En un contenedor,
Chromium no puede aislar sus propias páginas: Puppeteer debe arrancarse con
`--no-sandbox`, y solo para páginas de confianza.

Una aplicación puede hacer un trabajo que ningún visitante espera: Sidekiq, Celery, las
colas de Laravel, un planificador. Nombre esos procesos en un `Procfile`, o en
`[workers.NOMBRE]` de `hostrix.toml`. Los del `Procfile` cuyo nombre lo dice (`worker`,
`queue`, `clock`, `scheduler`, `sidekiq`, `celery`…) arrancan solos; el registro del
despliegue cita los demás. Ejecutan la misma versión que las instancias web, con las
mismas variables y `HOSTRIX_PROCESS`, su nombre. Un despliegue detiene los antiguos, una
vez que los visitantes pasan a la nueva versión, antes de arrancar los nuevos: un
planificador nunca se ejecuta dos veces a la vez, y cada uno tiene 30 segundos para
terminar su tarea. El que se detiene se vuelve a arrancar; el que se detiene sin parar
lanza una alerta, y el sitio sigue en línea. Siempre se ejecutan en el servidor de
`hostrixd`, incluso en un clúster, y continúan mientras la aplicación duerme.

Una orden puede ejecutarse una vez con cada nueva versión, antes de que arranquen sus
instancias y mientras responden las de la versión anterior: una migración. Es el proceso
`release` del `Procfile`, o `command` de `[deploy]`. Si falla, o dura más de
`command_timeout_secs`, el despliegue se detiene ahí y nada cambia para los visitantes.
No se ejecuta cuando una versión se vuelve a arrancar, se escala o se recupera.

La vista previa de una pull request no ejecuta ni esa orden ni los procesos de fondo,
porque a menudo tiene la base y las colas de producción: cuando tenga las suyas
(`DATABASE_URL@preview-42`), `[deploy] in_previews = true` los ejecuta.

En un contenedor, PHP 8.2 o posterior lo sirve
[FrankenPHP](https://frankenphp.dev), a varios visitantes a la vez, y Laravel
Octane lo usa; los errores van al registro, no a los visitantes; los archivos
ocultos (`.env`), `composer.json` y `hostrix.toml` nunca se sirven. En nativo,
donde PHP está instalado en el servidor, responde el pequeño servidor de PHP:
para un sitio muy visitado, prefiera el contenedor
(`mode = "container"`).

Rust enlaza sus programas con el compilador de C del servidor: sin él, un
proyecto Rust va en un contenedor, y sin motor de contenedores tampoco, HOSTRIX
dice qué instalar (`apt install gcc libc6-dev` en Debian y Ubuntu, `dnf install
gcc` en Red Hat y Fedora). Lo mismo para el que pide una versión nightly. Un
proyecto Java trae Maven o Gradle con su «wrapper» (`mvnw`, `gradlew`); sin él,
HOSTRIX los instala. De sus módulos, se construye el que hace la aplicación, con
los que utiliza. .NET
escribe las fechas y los números como lo hace cada idioma gracias a la
biblioteca ICU, y todos de una sola manera en un servidor que no la tiene.

Sin versión pedida, Node.js, Java y .NET son su última versión de larga duración, y
Python la última ya corregida varias veces. Node.js necesita la biblioteca
`libatomic` desde su versión 25: el instalador la añade, y un servidor sin ella
recibe la versión anterior.

El gestor de paquetes es el del proyecto: npm, pnpm, Yarn (en la versión de
`packageManager`, si no la del archivo de bloqueo) o Bun; pip, uv, Poetry o
Pipenv. Ninguno tiene que estar en el servidor. Los paquetes de Python van en
`.python`, en la carpeta del proyecto, donde `pip install --user` los pone: un
comando suyo instala otros del mismo modo. Cuando un framework de Python viene
sin servidor de producción, se añade Gunicorn (Flask, Django) o Uvicorn
(FastAPI, Starlette); un `Procfile` o `run.command` decide otra cosa. Un
`package.json` junto a una aplicación Laravel, Django, Flask o Go construye sus
archivos estáticos.

Un repositorio de varios paquetes de Node.js instalados juntos (los `workspaces`
de npm, Yarn y Bun, `pnpm-workspace.yaml`, Turborepo) se construye desde su raíz:
lo que la aplicación utiliza se construye antes que ella, y luego arranca en su
carpeta. La aplicación es la que lanza el script `start` de la raíz, si no la que
los demás no utilizan; cuando hay varias, `app.root` dice cuál. Un
`build.command` suyo se ejecuta en esa carpeta, y entonces lo decide todo.

Un repositorio Nx se lee igual: sus aplicaciones son las de `project.json` (o del
`nx` de su `package.json`), Nx las construye desde la raíz, y lo que producen
(`dist/apps/tienda`…) se lee en su configuración: Angular con o sin servidor,
Next.js, Vite, NestJS, Express, Fastify.

Un repositorio puede tener varias aplicaciones (`backend/` y `frontend/`, `apps/*`): cree una
en HOSTRIX para cada una, con el mismo repositorio, y elija su carpeta en sus ajustes (*Lo que
pide*), desde el teléfono; o `PUT /v1/apps/:id/needs/app.root` con
`{"choice": "modified", "value": "frontend"}`, también antes del primer despliegue. Esta
elección pasa antes que `app.root`. Cada carpeta puede tener su `hostrix.toml`: se lee el más
cercano a la aplicación; el de la raíz sirve para las carpetas que no tienen, salvo que nombre
otra carpeta. Un envío que solo cambia las carpetas de las otras aplicaciones no despliega de
nuevo esta; sí lo hace cuando el repositorio instala sus paquetes juntos, o cuando un archivo
de su carpeta lleva a las de al lado (`../comun`). Su registro de auditoría dice por qué un
envío no desplegó nada (`push.left_aside`).

Un proyecto de simples archivos, escritos tal cual o producidos por una
construcción (Vite, Astro, Hugo…), lo sirve el propio HOSTRIX, de forma nativa:

- `/acerca` encuentra `acerca.html` o `acerca/index.html`. Una carpeta nunca se
  lista;
- lo que no se encuentra muestra su `404.html`. Cuando `index.html` es la única
  página, el sitio es una aplicación que lee ella misma la dirección (React,
  Vue, Svelte…): recibe esa página, con el estado 200;
- los nombres que empiezan por un punto (salvo `.well-known`) y `hostrix.toml`
  no se muestran;
- un navegador pregunta si un archivo ha cambiado antes de mostrar el que
  guardó, salvo los que llevan el nombre de su contenido
  (`assets/index-DiwrgTda.js`), guardados un año.

En un contenedor, [Caddy](https://caddyserver.com) hace lo mismo.

**Lo que dice de sus direcciones** se lee como Netlify, Cloudflare Pages y Vercel lo hacen escribir:
`_redirects` y `_headers` en la carpeta del sitio, `netlify.toml` o `vercel.json` al lado. Un sitio
que viene de allí no tiene nada que cambiar.

```text
/pagina-antigua  /pagina-nueva         # 301; una página del sitio siempre va antes
/blog/:ano/*     /news/:splat  302
/shop/*          /shop.html    200     # mostrada, sin cambiar la dirección
/api/*           https://api.example.com/:splat  200   # responde otro servidor
/                /fr/          302  Language=fr
/*               https://www.example.com/:splat  301!  # aunque haya una página
```

Las cabeceras de `_headers` acompañan cada respuesta del sitio, y ganan a las de HOSTRIX
(`Cache-Control` también). Lo que se pide a otro servidor no dice ni quién entra ni su
[identidad](#reservada-a-los-suyos). Lo que no se entiende (una condición sobre un país, una
expresión regular, `has`) se deja de lado, y los registros de la aplicación lo dicen cuando arranca.
En un contenedor, estos archivos no se leen.

Una instancia sabe que atiende al público: `NODE_ENV=production` para Node.js,
`RAILS_ENV` y `RACK_ENV` para Ruby, `MIX_ENV` para Elixir, `APP_ENV=prod` para Symfony, `GIN_MODE=release` para Gin, y
`PHP_CLI_SERVER_WORKERS=4` para el servidor de PHP (a cuántos visitantes atiende
a la vez). Una [variable](#variables) suya prevalece. En producción, Rails no
arranca sin su clave: ponga `RAILS_MASTER_KEY` (el contenido de
`config/master.key`) o `SECRET_KEY_BASE` en los [secretos](#secretos).

**Phoenix** (Elixir) también pide `SECRET_KEY_BASE` (`mix phx.gen.secret`) y, con
una base de datos, `DATABASE_URL`. Recibe su dominio en `PHX_HOST`, sin el cual
envía a sus visitantes a `example.com`: el que tiene un certificado o, si no, el
más antiguo; un `PHX_HOST` suyo prevalece. Despliegue de nuevo después de cambiar
de dominio. Sus migraciones se ejecutan cuando usted lo pide:
`[deploy] command = "mix ecto.migrate"`. Un proyecto «umbrella» se construye y se
arranca desde su raíz. La versión de Elixir viene de `.tool-versions`,
`mise.toml` o `elixir_buildpack.config`; si no, es la más reciente que acepta
`mix.exs`.

También sabe que puede creer al proxy de HOSTRIX, que dice quién pide, para qué
nombre y si es por HTTPS, y retira lo que un visitante pretenda de ello:
Angular, Auth.js, Spring Boot, .NET, y en un contenedor Uvicorn y Gunicorn,
escriben entonces las direcciones correctas. Laravel, Django y Express se
ajustan en su código (`trustProxies`, `SECURE_PROXY_SSL_HEADER`, `trust proxy`).

### Una aplicación que no responde a nadie

Un bot (Discord, Telegram…) no abre ningún puerto: basta con que funcione, y siga. HOSTRIX lo
reconoce por su biblioteca cuando nada indica que el proyecto sirve también páginas, o cuando el
proyecto solo nombra procesos de fondo; si no, dígalo: `[health] running = true`. Ningún dominio
lleva a él, nunca se duerme, y la versión anterior se detiene antes de que arranque la nueva
(`strategy = "standard"`), para no responder dos veces. Se relanza si se detiene. La vista previa de
una pull request se construye sin arrancarla, salvo con `[deploy] in_previews = true`. Si también
sirve páginas, dele `health.path`, o `health.tcp = true`.

Sin `health.path`, lo que cuenta es que se abra el puerto. A una versión nueva se le pregunta
además algo (`GET /`), responda lo que responda: un servidor que abre su puerto y luego se
detiene, porque le falta una variable o su base, no se pone en línea.

## El `hostrix.toml` de un repositorio

Opcional, en la raíz del repositorio, para decir lo que la detección no puede
adivinar. Cada parte es opcional; una clave desconocida es un error, indicado
con su ubicación.

```toml
[app]
stack = "rust"            # rust, node, python, go, php, ruby, elixir, java, dotnet, rythme, static, docker
mode = "native"           # o "container"
root = "services/api"     # dónde está el proyecto, en un monorrepositorio
packages = ["ffmpeg"]     # programas del sistema que necesita, como paquetes de Debian

[build]
command = "cargo build --release --locked"
test = "cargo test --release --locked"   # un fallo detiene el despliegue
dockerfile = "docker/Dockerfile"         # cuando no está en la raíz del proyecto
target = "production"                    # su etapa, cuando no es la última
output = "target/release/api"
memory_mib = 4096        # el menor entre este y builds.memory_mib
timeout_secs = 1800      # lo mismo con el plazo del servidor
env = { RUSTFLAGS = "-C target-cpu=native" }

[run]
command = "./target/release/api --port $PORT"
port = 8080
instances = 2
memory_mib = 512
cpu_millis = 500
volumes = { data = "/var/lib/data" }   # conservados entre despliegues (contenedores)

[workers.queue]           # un proceso junto al sitio; su orden puede estar en el Procfile
command = "bundle exec sidekiq"
instances = 1             # 0: no se arranca
memory_mib = 512          # los de [run] si no
cpu_millis = 500

[health]
path = "/health"          # o tcp = true, o command = "./healthcheck", lanzada donde corre
                          # la aplicación (no con native_isolation = "systemd")
                          # running = true: no responde a nadie, basta con que funcione
interval_secs = 10
timeout_secs = 3
grace_secs = 30
healthy_threshold = 1
unhealthy_threshold = 3

[deploy]
branch = "main"            # un envío a otra rama no se despliega
auto = true                # false: solo cuando se pide
strategy = "zero_downtime" # standard, zero_downtime (por defecto)
command = "npx prisma migrate deploy"   # una vez, antes de las instancias de una nueva versión
command_timeout_secs = 900
in_previews = false        # true: las vistas previas la ejecutan, y [workers]

[routing]
balance = "round_robin"     # o "least_connections", "latency"
sticky = false

[placement]               # solo en un clúster
nodes = false             # true: en sus nodos; aquí cuando ninguno puede
labels = {}               # { disk = "nvme" }: en los nodos así etiquetados
regions = []              # ["paris", "lyon"]: solo ahí, la preferida primero
countries = []            # ["FR"]: sus datos no salen de ahí (también sin clúster)
spread = "node"           # node, zone, region: lo que separa sus instancias

[edge]                    # delante de las instancias: ver «Delante de la aplicación»
cache = false             # true: guarda las respuestas que se pueden compartir
block = []                # ["203.0.113.0/24"]: rechazadas
nodes = false             # true: los bordes del clúster responden por ella
regions = []              # ["paris"]: solo los de estas regiones
countries = []            # ["FR"]: solo los de estos países

[edge.limit]              # peticiones de una dirección; sin ella, sin límite
per_second = 20
burst = 60

[[edge.rules]]            # con cache = true
path = "/assets/*"
seconds = 86400
stale_seconds = 3600

[access]                  # quién puede entrar: vea «Reservada a los suyos»
people = "members"        # o "signed-in"; sin ella, todo el mundo
public = ["/health"]      # estas rutas siguen abiertas a todos: "/hooks/*"
session_hours = 12        # se vuelve a pedir después

[env]                     # ajustes en claro; los secretos van en el panel
RUST_LOG = "info"
```

## Cómo una versión sustituye a la anterior

`[deploy] strategy`, o `PUT /v1/apps/:id/strategy` por encima (`null`: como dice
el manifiesto), para cada despliegue, vuelta atrás y escalado:

- `zero_downtime` (por defecto): las nuevas instancias arrancan y están sanas,
  el tráfico pasa a ellas, y luego las antiguas se detienen tras el periodo de
  drenaje;
- `standard`: las instancias antiguas se detienen y luego arrancan las nuevas:
  una breve interrupción, para una aplicación que no puede funcionar dos veces
  a la vez (un bloqueo, un solo escritor, poca memoria). Si la nueva versión
  falla, la anterior se arranca de nuevo;
- `blue_green`: la nueva versión se prepara junto a la que está en servicio,
  cada instancia comprobada sana, y luego todas comprobadas otra vez juntas;
  las rutas de todos los dominios cambian de una vez; la versión anterior
  sigue funcionando, lista, durante `[deployments] blue_green_keep_mins` (30):
  una vuelta atrás en ese tiempo devuelve las rutas, sin arrancar nada. Tras un
  reinicio del servidor, no se conserva nada listo;
- `canary`, para los despliegues de producción: la nueva versión recibe una parte
  del tráfico, observada, y luego más (ver más abajo). Los demás entornos se
  despliegan como `zero_downtime`, igual que una vuelta atrás y un escalado, que
  no deben esperar.

## Despliegues canario

```toml
[deploy]
strategy = "canary"

[canary]                  # los valores por defecto
initial_percent = 10      # la primera parte del tráfico
steps = [25, 50]          # las siguientes, y luego 100
observe_secs = 300        # cuánto se observa cada una
max_error_percent = 2     # vuelta atrás por encima: 5xx, o sin respuesta
max_p95_ms = 2000         # vuelta atrás si una de cada veinte es más lenta
min_requests = 50         # menos en una parte: no se juzga
```

El proxy cuenta lo que responden las nuevas instancias. En cuanto una parte tiene
`min_requests` peticiones, demasiados fallos o respuestas demasiado lentas
devuelven todo el tráfico a la versión anterior, que nunca se detuvo, sin esperar
al final del paso; también si una instancia se detiene. **Un paso que recibe menos
peticiones no se juzga y sigue adelante**: con poco tráfico, observe más tiempo o
baje `min_requests`. La latencia se mide hasta las cabeceras de la respuesta, y
`max_p95_ms` es uno de los límites con los que cuenta el proxy (5, 10, 25, 50,
100, 200, 300, 500, 750, 1000, 1500, 2000, 3000, 5000, 7500, 10000).

`GET /v1/apps/:id/canary` dice por dónde va; `POST` con
`{"decision": "promote"}` le da todo el tráfico de inmediato, `"back"` lo
devuelve, como hace una vuelta atrás mientras tanto. Los despliegues siguientes
de la aplicación esperan al final; los de las demás no. Sin dominio, o si nada
funcionaba antes, no hay tráfico que repartir: la versión lo recibe entero.

## Un cambio del proxy, comprobado primero

Cada cambio de las rutas (un despliegue, una vuelta atrás, un dominio añadido) se
comprueba entero antes de que nada se mueva: los dominios y las direcciones, un
certificado para cada dominio que fuerza HTTPS, y al menos una instancia que
acepte una conexión para cada dominio. Con un solo error, nada cambia: las rutas
de antes siguen sirviendo, y el despliegue dice por qué. Después todo se aplica de
una vez, y si la versión no puede registrarse justo después, las rutas de antes
vuelven mientras sus instancias siguen funcionando.

Un dominio cuyo certificado no está en el servidor (recién restaurado de una copia
de seguridad) se sirve por HTTP hasta que se emita de nuevo, en vez de enviar a los
visitantes a una página que no puede abrirse.

La configuración se vuelve a leer con `SIGHUP`
(`systemctl kill --signal=HUP hostrixd`): los ajustes y todos los certificados se
comprueban primero, y un solo error deja todo como estaba, con la razón en el
registro.

## Migraciones de base de datos y vuelta atrás

HOSTRIX solo ejecuta las migraciones de una aplicación si se le dice cómo (`[deploy]
command`, o `release` en un `Procfile`), y siempre las lee: en cada despliegue, las que son nuevas desde la versión en servicio. Una que elimina o
renombra una tabla o una columna, cambia el tipo de una columna o borra filas es
**destructiva**: la versión anterior no podría vivir con ella. La versión que la
hace queda marcada `"reversible": false`, una alerta lo dice, y:

- una vuelta atrás por encima se rechaza (409) con el nombre de las migraciones;
  `{"force": true}` vuelve de todos modos, para una persona que sabe que la
  versión anterior todavía funciona;
- la vuelta atrás automática de una versión que falla en bucle no pasa por
  encima: alerta en su lugar;
- `GET /v1/apps/:id/releases` dice para cada versión por qué ya no se puede volver
  a ella (`blocked`).

Se encuentran en las carpetas `migrations`, `migration`, `migrate` y
`alembic/versions`, en SQL (Prisma, sqlx, Diesel, goose, dbmate, Flyway…) o en el
código de Rails, Django, Alembic, Laravel, Knex, Sequelize, TypeORM, Ecto y Entity
Framework; lo que las deshace (`down`) no cuenta.

```toml
[migrations]
paths = ["sql/changes"]   # otras carpetas que leer
destructive = true        # esta lo es, aunque sus archivos no lo muestren
```

Es una lectura, no una prueba: una migración que la aplicación hace en su propio
código no se ve (dígalo con `destructive`), y una mal juzgada se disculpa con el
comentario `hostrix: reversible` en su archivo. El primer despliegue tras instalar
esta versión de HOSTRIX solo toma nota de las migraciones ya presentes. Con
`zero_downtime`, `blue_green` y `canary`, la versión anterior sigue sirviendo un
rato después de la migración: elimine una columna solo cuando ninguna versión en
servicio la lea.

## Cómo reparte el proxy las peticiones

`[routing] balance`: `round_robin` (por defecto, cada instancia por turno) o
`least_connections` (la que tiene menos peticiones en curso, cuerpo incluido), o
`latency` (la que respondió más rápido últimamente, para instancias en varias
regiones; a las demás se les pregunta todavía de vez en cuando, para saber).
`[routing] sticky = true` mantiene a cada cliente en su instancia: una cookie
`hostrix_affinity` (HttpOnly, SameSite=Lax, Secure en HTTPS) la designa por una
huella, nunca por su dirección; si esa instancia desaparece, el cliente cambia
y recibe una nueva cookie. El proxy también admite un peso por instancia (una
instancia en 0 no recibe nada) y rutas enviadas a otro sitio (gana el prefijo
más largo, `/api` cubre `/api/…` pero no `/apis`); los despliegues canario usan
los pesos.

## Delante de la aplicación

`[edge]` en `hostrix.toml` dice lo que hace el proxy antes de preguntar a una
instancia. Sin ella, nada se guarda, se frena ni se rechaza.

**La caché** (`cache = true`) vuelve a dar las respuestas que se pueden compartir,
como dicen sus cabeceras (`Cache-Control`, `Expires`, `Vary`, `ETag`: RFC 9111).
Lo que es `private` o `no-store`, lo que pone una cookie y lo que se pide con
`Authorization` nunca se guarda. Para una aplicación que no dice nada,
`[[edge.rules]]` da la duración: `/logo.svg`, o `/assets/*` para todo lo que
empieza así. Bajo una regla, las cookies no se envían a la aplicación ni se
devuelven al visitante: resérvela a los ficheros públicos. Diez visitantes que
piden lo mismo a la vez hacen una sola petición. Durante `stale_seconds`, una
respuesta caducada se sigue dando mientras se pide otra, o cuando la aplicación
no responde. La cabecera `Cache-Status` dice lo que se hizo con cada petición;
`[proxy] cache_mib` es la memoria para todas las aplicaciones.

**Vaciarla.** Cada despliegue y cada vuelta atrás lo hace. Entre tanto:

```sh
hostrix purge shop                      # todo
hostrix purge shop --path '/news?page=2'
hostrix purge shop --prefix /news/
hostrix purge shop --tag product-42     # respondido con Cache-Tag: product-42
hostrix edge shop                       # lo que se pide, y lo que da
```

El botón **Vaciar la caché** está en la pestaña Supervisión.

**Los límites.** `[edge.limit]` da a cada dirección tantas peticiones por
segundo, y `burst` de golpe; por encima, 429 con `Retry-After`. Un visitante en
IPv6 cuenta por su /64. `block` rechaza direcciones y redes (403). Pida lo que
pida la aplicación, una dirección abre como mucho `[proxy]
connections_per_address` conexiones. Esto frena a un visitante insistente, no
una inundación que llena el enlace del servidor: esa la para el proveedor.

**Cerca de los visitantes.** Con `nodes = true`, los [bordes](servers.md#bordes)
del clúster también responden por ella.

## Reservada a los suyos

Una herramienta interna, una vista previa, una administración: `[access]` en
`hostrix.toml` reserva la aplicación a quienes han iniciado sesión en HOSTRIX. El
proxy pregunta quién viene en cada petición, desde cualquier red; la aplicación no
tiene nada que escribir.

```toml
[access]
people = "members"        # quien ve la aplicación en HOSTRIX
public = ["/health", "/hooks/*"]
```

- `members`: aquellos cuyo rol les deja ver la aplicación, dado en todo el
  servidor, su organización, su proyecto o ella misma. `signed-in`: quien tenga
  una cuenta.
- **Una persona** va al panel a iniciar sesión (contraseña, segundo factor, clave
  de acceso o su proveedor de identidad) y vuelve a la página que pidió. El enlace
  de vuelta vale un minuto, solo para su navegador.
- **Un programa** muestra un token de API, o la clave de una
  [cuenta de servicio](operations.md#programas-tokens-limitados-reglas-de-acceso), en la cabecera
  `X-Hostrix-Token`. `Authorization` queda para la aplicación.
- Una sesión cerrada, un token revocado, un rol retirado o una regla de acceso: la
  aplicación se les cierra en unos segundos. Un WebSocket ya abierto sigue abierto
  hasta que termina.

La aplicación recibe quién entró, y nada con lo que volver en su lugar:

| Cabecera | Lo que dice |
|---|---|
| `X-Hostrix-User` | Su identificador |
| `X-Hostrix-Email` | Su dirección |
| `X-Hostrix-Identity` | Lo mismo, firmado (un JWT de cinco minutos, Ed25519): su `aud` es la dirección de la aplicación, sus claves están en `/.well-known/jwks.json` de HOSTRIX |

Lo que un visitante escribe en estas cabeceras se retira antes. Una instancia
escucha en una dirección que otros programas del servidor pueden alcanzar: la que
deba estar segura de quién viene comprueba la firma.

Lo que hay que saber:

- HOSTRIX necesita su propia dirección, en HTTPS (`[api] public_url`). Sin ella, la
  aplicación está cerrada a todos, salvo en sus rutas públicas.
- Lo que recibe una persona nunca se guarda en la caché para otra, y los
  [bordes](servers.md#bordes) preguntan al servidor en cada petición.
- `[access]` va con cada versión: volver a una que no la tenía abre de nuevo la
  aplicación.
- Las llamadas entre aplicaciones por la red interna no pasan por el proxy:
  `[network] between_apps` decide por ellas.

### Una contraseña para sus visitantes

Para enseñar un sitio a un cliente antes de que esté listo, sin crearle una cuenta: *Una contraseña
para sus visitantes*, en la pestaña «Ajustes» de la aplicación, `hostrix lock shop`, o
`PUT /v1/apps/:id/environments/:env/password`. Todos los demás leen una página que la pide, en su
idioma; quien la escribe entra durante treinta días (`access.session_hours`, cuando el proyecto lo
dice). `hostrix unlock shop` vuelve a abrir el sitio.

- Es para un entorno: la producción antes de su apertura, una prueba. Las vistas previas de sus
  solicitudes de fusión piden la de la producción, salvo que les dé la suya.
- Los suyos siguen entrando con su nombre, por el enlace bajo la página, y los programas con una clave.
- Otra contraseña: se vuelve a pedir a todos, en unos segundos. Se guarda cifrada con un resumen:
  nadie la relee, ni siquiera usted. Diez incorrectas desde una dirección, y espera.
- Con `[access]` también, quien tiene la contraseña entra **además** de los que nombra, y a la
  aplicación no se le habla de nadie (sin `X-Hostrix-User`).

## Cerrada por obras

*Cerrar el sitio*, en la pestaña «Ajustes» de la aplicación, `hostrix close shop --message "De
vuelta a mediodía."` o `PUT /v1/apps/:id/environments/:env/closed`: todas las direcciones del
entorno responden 503 enseguida, con una página que dice su mensaje, o el que HOSTRIX escribe en el
idioma del visitante. Las instancias siguen funcionando, un despliegue no cambia nada, y los
buscadores saben que es pasajero. Los suyos siguen entrando, por el enlace bajo el mensaje (hace
falta la [dirección pública de HOSTRIX](#reservada-a-los-suyos)), y los programas con una clave en
`x-hostrix-token`. *Volver a abrirlo*, o `hostrix open shop`, cuando acaben las obras.

Cuando HOSTRIX responde en lugar de una aplicación (nadie, demasiado lenta, detenida, demasiadas
peticiones), un navegador recibe también una página así, en español, inglés o francés; un programa
recibe una línea de texto, como antes.

## Lo que recibe una instancia

- `PORT`: el puerto en el que escuchar (en `127.0.0.1`); el proxy trae el tráfico.
  En un contenedor, es el que dice su Dockerfile (`EXPOSE`), o `run.port`: una
  imagen que solo escucha en su propio puerto (nginx en el 80) se alcanza ahí.
  Debe escuchar en `0.0.0.0`.
- En un contenedor, un usuario que no es root: el de su imagen (`USER`), o
  `10001`, a quien HOSTRIX da la carpeta de la aplicación. Lo que escribe fuera
  de un [volumen](#volúmenes) se va con el contenedor.
- Las variables de `[env]`, y después los secretos de la aplicación dados a
  sus instancias (vea [Secretos](#secretos)).
- `HOSTRIX_SERVICE_<NOMBRE>`: dónde está cada otra aplicación
  (`127.0.0.1:<puerto>`, estable entre versiones), para llamarla sin pasar por
  el proxy. Donde las aplicaciones están separadas
  (`[network] between_apps = "restricted"`), solo las aplicaciones que puede
  alcanzar (`PUT /v1/apps/:id/network/reaches/:other`), y ella misma.

- Con cada petición, de parte del proxy: `X-Forwarded-For`,
  `X-Forwarded-Proto`, `X-Forwarded-Host`, `X-Request-Id`, y `traceparent`, el
  lugar de la petición en su traza (vea
  [Seguir una petición](#seguir-una-petición-las-trazas)).

## Entornos

Cada aplicación tiene `production`, y tantos otros entornos como se quiera
(`development`, `staging`, `preview-42`…): `POST /v1/apps/:id/environments`
con `{"name": "staging", "branch": "develop", "auto_deploy": true}`; con
`"from": "production"`, tiene sus variables y su tamaño donde usted no dice nada. Cada uno
tiene sus versiones e instancias (desplegar uno nunca detiene otro), sus
dominios (`"environment": "staging"` al añadirlos), sus secretos
(`API_KEY@staging` sustituye ahí a `API_KEY`), sus volúmenes (fuera de
producción, `staging_data` para `data`) y sus ajustes: `instances`,
`memory_mib`, `cpu_millis` y `env`, por encima de los de `hostrix.toml`. Un
push a su rama lo despliega cuando `auto_deploy` lo indica; `POST
/v1/apps/:id/environments/:env/deploy` despliega un commit, o la punta de su
rama. `DELETE` elimina uno, salvo producción: sus instancias se detienen, sus
dominios y ajustes se van. Con un dominio base, responde en
`<entorno>-<aplicación>.<base>` sin añadir nada. Todo esto se hace también desde
el panel: la pestaña «Ajustes» de la aplicación.
Todo entorno que no sea `production` responde `X-Robots-Tag: noindex`, salvo si la aplicación
envía el suyo: los buscadores no lo muestran.

`POST /v1/apps/:id/environments/:env/scale` escala un entorno a mano:
`instances` (horizontal), `memory_mib` y `cpu_millis` de cada una (vertical);
lo que no se dice se queda. La versión en servicio se rehace con estos valores,
una nueva versión de la misma construcción: nada se reconstruye, la anterior
funciona hasta que la nueva está sana, y se puede volver atrás. Los
despliegues siguientes conservan la escala. `PUT
/v1/apps/:id/environments/:env/bounds` fija el mínimo y el máximo de
instancias (`min_instances`, `max_instances`, de 1 a 64): una escala fuera de
ellos se rechaza, y un despliegue que pide más o menos funciona dentro.

`PUT /v1/apps/:id/autoscaling` deja que producción escale sola, dentro de sus
límites: una instancia más cuando cada una sigue por encima de
`cpu_high_percent` (70 por defecto) de la CPU que puede usar durante
`out_after_secs` (120), una menos cuando sigue por debajo de `cpu_low_percent`
(20) durante `in_after_secs` (600), nada durante `cooldown_secs` (300) tras un
cambio, y nunca más allá de los límites `[autoscaling]` del servidor
(instancias juntas, memoria libre conservada). Cada cambio es un escalado como
el de arriba, y una alerta lo dice. En un solo servidor, más instancias
comparten su CPU y su memoria: ayudan a una aplicación que no sabe usar varios
núcleos, nunca la hacen altamente disponible.

Con `[deployments] previews`, cada pull request tiene su entorno
`preview-<número>`, desplegado en cada push, en
`preview-<número>-<app>.<domains.base>`; `GET /v1/apps/:id/previews` muestra
su dirección y su salud. Se va al cerrarse la pull request, o
`preview_ttl_hours` después de su último push. El código de un fork nunca se despliega.
Con la App de GitHub, su dirección se dice en la pull request, en un solo
comentario al día.

### Una dirección que lo despliega

Un sitio cuyos textos se escriben en otra parte (Contentful, Strapi, Sanity, WordPress…) los lee
cuando se construye: nada en su repositorio dice que han cambiado. Dele una dirección que lo
despliega, en la pestaña «Ajustes» de la aplicación o con `hostrix hook shop`, y péguela donde el
otro servicio tiene sus *webhooks*: a cada `POST`, el sitio se construye de nuevo desde la punta de
su rama y se pone en línea.

La dirección solo se muestra una vez: otra la reemplaza, `hostrix hook shop --remove` la retira.
Quien la tiene solo puede hacer construir de nuevo este entorno; lo que se envía con la llamada no
se lee. Llamada diez veces durante un despliegue, uno solo lo sigue.

Una construcción así empieza de cero: no se reutilizan ni el artefacto de los mismos archivos, ni
lo que guardó el compilador o el empaquetador, ni las capas de la imagen. «Construirlo todo de
nuevo», junto a *Desplegar*, o `hostrix deploy shop --rebuild`, hace lo mismo a mano.

## Lo que necesita el proyecto

En cada despliegue, HOSTRIX lee lo que el proyecto parece necesitar y lo
propone, con el motivo: las variables que espera (en `.env.example` y el
código: `process.env.X`, `os.getenv("X")`, `env::var("X")`…; obligatorias
cuando se leen sin valor de respaldo, secretas cuando el nombre lo indica),
los datos que guarda (SQLite, archivos subidos, los `VOLUME` de un
Dockerfile), los servicios que usa (PostgreSQL, MySQL, Redis, MongoDB,
RabbitMQ, SMTP) y la memoria y la CPU que suele tomar una instancia. Lo que ya
dice `hostrix.toml` no se propone.

También propone lo que nada lanza todavía: la orden de las migraciones encontradas en el proyecto
(Django, Rails, Laravel, Doctrine, Prisma, Alembic, Flask-Migrate, Drizzle, Knex, Sequelize), como
`deploy.command`, y el proceso de fondo de sus bibliotecas (Sidekiq, GoodJob, Solid Queue, Delayed
Job, Resque, Celery, las colas de Laravel, Horizon), como `workers.jobs`. Una migración que un
script de arranque o de compilación ya lanza no se propone; `[deploy] command = ""` e
`instances = 0` dicen que no en el repositorio.

Un `compose.yaml` (o `docker-compose.yml`) se lee para ello: las variables, los
volúmenes con nombre y el puerto del servicio construido desde el proyecto, y las
bases que tiene al lado. No se ejecuta: la aplicación se trata como cualquier
otra, y su base es de las que HOSTRIX guarda y copia
([bases de datos](storage.md#bases-de-datos)). Lo que señala a otro servicio del archivo
(`postgres://…@db/…`) se vuelve a pedir, sin ese valor; una carpeta de la máquina
(`./src:/app`) se deja de lado. De varios servicios construidos, cada uno es una
aplicación, con su carpeta en `app.root`; pero los de la misma carpeta que no abren ningún puerto y
tienen su `command` se proponen como procesos de fondo (`workers.NOMBRE`), y el que lanza las
migraciones como `deploy.command`.

Un proyecto que viene de otro proveedor ya le dijo lo esencial: se leen `render.yaml`,
`railway.toml` (o `.json`), `fly.toml` y el `app.json` de Heroku y de Dokku. La orden de arranque
(Node.js, Python y Ruby, cuando el `Procfile` no dice nada) y la ruta de salud se siguen; la orden
de antes de cada versión, los procesos de fondo, las tareas a una hora (`hours.NOMBRE`, una línea
de `cron` en UTC), las variables, los discos y las bases se proponen. Lo que solo vale en la imagen
de ese proveedor (`/app/bin/…`) se deja de lado. El planificador de Laravel también se propone, cada
minuto, cuando el proyecto le da tareas.

Nada se aplica antes de una decisión: `GET /v1/apps/:id/needs` muestra la
propuesta; `PUT /v1/apps/:id/needs/:key` con `{"choice": "accepted"}`,
`{"choice": "modified", "value": "…"}` o `{"choice": "refused"}` decide, desde
el siguiente despliegue (`DELETE` olvida la decisión). Una variable aceptada
con un valor se define; una obligatoria, o un secreto, aceptada se comprueba:
el despliegue se detiene antes de compilar, nombrando lo que falta, hasta que
esté en los secretos o en `[env]`. Un secreto nunca recibe un valor aquí.

Las claves que solo utiliza la aplicación (`APP_KEYS`, `JWT_SECRET`, `SECRET_KEY_BASE`…, que
firman sus sesiones o cifran sus datos) no vienen de nadie: *Crear sus claves*, en sus ajustes,
o `POST /v1/apps/:id/needs/keys`, las saca al azar, las guarda en los secretos y las acepta. Un
valor de ejemplo que solo ocupa el lugar (`tobemodified`, `changeme`) se pide. Una aplicación
que se detiene al arrancar dice, en el error del despliegue, lo que todavía espera. **Strapi**
guarda sus archivos en `public/uploads` y su base SQLite en `.tmp`: se proponen los dos
volúmenes.

El panel muestra todo esto en los ajustes de la aplicación: aceptar, cambiar, rechazar o decidir
de nuevo, y luego desplegar.

## Dominios y certificados

- Con `domains.base = "apps.example.com"`, cada aplicación está en
  `<nombre>.apps.example.com` (el comodín `*.apps.example.com` apuntando al
  servidor).
- Un dominio propio: añádalo (`POST /v1/apps/:id/domains`,
  `{"hostname": "tienda.example.com"}`), apúntelo al servidor, y verifíquelo
  (`POST /v1/apps/:id/domains/:hostname/verify`): solo debe resolver hacia las
  direcciones del servidor (halladas solas, o `domains.server_addresses`). Para una aplicación de una
  organización, hay que probar además, una vez, que es suyo: un registro
  `TXT _hostrix.tienda.example.com` (o de un dominio superior,
  `_hostrix.example.com`) con el valor que da la respuesta. Hasta entonces no
  se sirve; después sigue servido, aunque sus visitantes pasen por una red
  situada delante del servidor. Un dominio que nadie ha probado no bloquea a
  nadie: quien lo prueba se lo queda.
- Con `proxy.acme_email`, cada dominio recibe un certificado de Let's Encrypt
  (HTTP-01) una vez verificado, renovado solo; HTTP redirige a HTTPS.
- `www.tienda.com` lleva a `tienda.com`, o al revés: un toque lo añade en la pestaña *Dominios y
  SSL*, o `hostrix domains shop add www.tienda.com --forward-to tienda.com`, o `PUT
  /v1/apps/:id/domains/:hostname/forward` para un dominio que ya está. Sus visitantes llegan a la
  misma página (308), y los buscadores guardan una sola dirección.

## Funciones

Una función es una aplicación cuyo programa es un componente WebAssembly
(`wasi:http/proxy`): HOSTRIX la aloja, así que no necesita ni un servidor
propio ni un contenedor. `hostrixd --template rust-function ./hello` escribe
una en Rust. Se despliega, se publica, se vigila y se devuelve atrás como las
demás. Una instancia la compila al arrancar: un tercio de segundo para una
pequeña, más para una grande.

Cada petición tiene su instancia: nada queda de la anterior, y la que falla o
entra en bucle no molesta a ninguna otra. Una función ve sus variables y sus
secretos; no tiene ni archivos, ni procesos, ni más red que los hosts escritos
en `outbound`, por HTTP.

```toml
[function]
memory_mib = 64            # por petición, 128 por defecto, 4096 como mucho
timeout_secs = 10          # por petición, 30 por defecto, 3600 como mucho
concurrency = 64           # peticiones a la vez por instancia; las demás esperan
outbound = ["api.example.com"]  # nada por defecto; `*` para todo
```

## Llamadas sin visitante

Una aplicación, función o no, puede ser llamada por el propio HOSTRIX: un
mensaje de una cola, un evento, una hora, un flujo, o una llamada que no se
espera. La versión en producción dice cuáles:

```toml
[queues.emails]            # mensajes entregados uno a uno, o unos pocos a la vez
path = "/emails"
concurrency = 2            # a la vez, de 1 a 10
attempts = 5
timeout_secs = 60
backoff_secs = 10          # antes del segundo intento, luego el doble, hasta una hora

[[triggers]]
event = "order.paid"       # de las aplicaciones del proyecto, o de HOSTRIX
path = "/stock"

[[triggers]]
schedule = "0 3 * * *"     # en UTC
path = "/clean"

[[triggers]]
schedule = "* * * * *"
command = "php artisan schedule:run"   # una orden, en lugar de una ruta

[[workflows.order.steps]]
name = "pay"
path = "/pay"

[[workflows.order.steps]]
name = "ship"
path = "/ship"
after = ["pay"]            # los pasos anteriores; los que no esperan nada van juntos

[run]
sleep_after_secs = 600     # dormida tras 10 minutos sin peticiones
```

Cada llamada es un `POST` en el puerto de servicio de la aplicación, nunca
desde fuera, con:

- `X-Hostrix-Token`: el valor de la variable `HOSTRIX_CALL_TOKEN` que recibe
  cada instancia. Compárelos: la ruta también está en el sitio, y solo esto
  dice que quien llama es HOSTRIX;
- `X-Hostrix-Execution`, el identificador, el mismo en cada intento;
  `X-Hostrix-Attempt`, `X-Hostrix-Source` y `X-Hostrix-Name`.

Una respuesta 2xx la termina. Sin respuesta, 408, 425, 429 o 5xx: se intenta
de nuevo, cada vez más tarde, tantas veces como dice `attempts`; otra respuesta
es un fallo inmediato. **Una llamada se hace al menos una vez**: cuando un
servidor se detiene a la mitad, se repite, así que guarde el identificador de
lo hecho. El cuerpo llega hasta 256 KiB.

- **Órdenes**: en lugar de `path`, `command` se ejecuta a una hora o con un evento en una
  instancia propia, con la versión, las variables y los volúmenes de producción, y
  `HOSTRIX_PROCESS=task`. Tiene 15 minutos (`timeout_secs`, una hora como máximo) y se intenta una
  sola vez, salvo que `attempts` diga más; un error da una alerta. No se lanza mientras la anterior
  siga en marcha, y un despliegue la deja terminar. Su registro está en el de la aplicación, y sus
  ejecuciones, con las demás, cada una con las últimas líneas que escribió.
- **Una orden a mano**, una sola vez (crear un administrador, llenar la base): *Ejecutar una orden
  una vez*, en la pestaña *Ejecuciones*, o `hostrix run`, que espera a que termine y dice lo que
  escribió. Se ejecuta como las demás. Hace falta el derecho de desplegar y el de los secretos, que
  una orden puede leer. Lo que se escribe queda en el registro de auditoría: dé una contraseña con
  un [secreto](#secretos), no en la orden.
- **Eventos**: un nombre con un punto (`order.paid`) pertenece a las
  aplicaciones del proyecto, y se entrega a todas las que lo piden. Los de
  HOSTRIX: `deployment_succeeded`, `deployment_failed`, `release_published`,
  `git_pushed`, `backup_completed`, `incident_changed` y `alert`.
- **Horas**: una perdida mientras el servidor estaba apagado se recupera una
  vez, si lleva menos de una hora de retraso.
- **Flujos**: un paso recibe `workflow`, `run`, `step`, `input` y los
  `results` de los pasos anteriores. Un paso que falla del todo detiene el
  flujo; `retry` sigue desde ese paso. Una ejecución conserva los pasos con
  los que empezó, se despliegue lo que se despliegue mientras tanto.

```sh
hostrix call shop --queue emails --data '{"to":7}'
hostrix call shop --workflow order --data '{"order":7}' --key order-7
hostrix call shop --event order.paid --data '{"order":7}'
hostrix call shop /report --delay 3600
hostrix triggers shop
hostrix executions shop --state failed
hostrix executions shop retry exe_…
```

Lo mismo está en la pestaña *Ejecuciones* del panel y en la [API](api.md): lo
que se envió, lo que se respondió, cada intento fallido. Una ejecución
terminada se guarda 14 días. Desde una aplicación, llame a la API con un token.

### Dormida cuando nadie la usa

Con `[run] sleep_after_secs` (de 60 a 86400), las instancias en producción se
detienen tras ese tiempo sin peticiones, y no usan memoria. La petición
siguiente, por un dominio o por el puerto de servicio, las arranca y las
espera; una ejecución también. Una aplicación dormida no es una avería: ni se
repara ni se avisa. No conviene a lo que trabaja sin que se lo pidan.

## Variables

Las variables de una aplicación se escriben en el propio HOSTRIX, sin archivo que
subir al repositorio: en el panel (la pestaña **Variables** de la aplicación, una
a una o un `.env` entero pegado), en un terminal o por la API.

```sh
hostrix env shop                              # las de producción; --env staging para otras
hostrix env shop set LOG_LEVEL=info REGION=eu
hostrix env shop set API_TOKEN                # se pide, nunca en la línea de comandos
hostrix env shop import .env --apply          # un archivo entero, y se vuelve a desplegar con él
hostrix env shop unset REGION
curl -X PATCH …/v1/apps/shop/environments/production/variables -d '{"set": {"LOG_LEVEL": "info"}, "apply": true}'
```

- **Un secreto se reconoce** por su nombre (`API_TOKEN`, `DATABASE_PASSWORD`) o su
  valor (una clave privada, una URL con contraseña) y va a los
  [secretos](#secretos), cifrado, sin volver a mostrarse; `secret` y `plain`
  deciden otra cosa. Exige el permiso de gestionar los secretos; las demás, el de
  gestionar la aplicación.
- **Cuál gana**: `[env]` de `hostrix.toml`, luego las variables escritas aquí,
  luego los secretos.
- **Cada entorno tiene las suyas**; un secreto definido en producción se da
  también a los demás, salvo que tengan uno del mismo nombre.
- **Compartidas por un proyecto**: lo que varias aplicaciones necesitan (la
  dirección de una API, la clave de un servicio de correo) se escribe una vez para
  el proyecto, y se da a todas sus aplicaciones, también a las que vendrán: *todo el
  proyecto* en la misma pestaña, `hostrix env shop --project set
  API_URL=https://api.shop.com` o
  `PATCH /v1/organizations/:org/projects/:project/variables`. Lo que una
  aplicación tiene propio, en `hostrix.toml` o aquí, se da en su lugar. Con
  `--apply`, todas las que funcionan se despliegan de nuevo. Una aplicación que
  deja el proyecto conserva aquellas con las que funciona.
- **Cuándo**: en el siguiente despliegue, o enseguida con `--apply` («Guardar y
  aplicar»): el commit que funciona se vuelve a desplegar.
- `PORT`, `HOST` y `HOSTRIX_*` las define HOSTRIX: se rechazan, o se dejan aparte
  en un archivo.

## Secretos

`PUT /v1/apps/:id/secrets/:name` con `{"value": "…"}`, o el panel. Se cifran
(XChaCha20-Poly1305, cada valor bajo su propia clave, bajo una clave maestra
del servidor) y no se vuelven a mostrar nunca: la lista solo da sus nombres. Un
cambio se aplica en el siguiente despliegue.

```sh
curl -X PUT …/v1/apps/shop/secrets/API_TOKEN -d '{"value": "…"}'
curl -X PUT …/v1/apps/shop/secrets/NPM_TOKEN -d '{"value": "…", "at": ["build"]}'
curl …/v1/apps/shop/secrets/API_TOKEN
curl -X POST …/v1/apps/shop/secrets/API_TOKEN/revoke -d '{"older": true}'
curl -X POST …/v1/apps/shop/secrets/API_TOKEN/restore -d '{"version": 2}'
```

- **Dados solo donde hacen falta.** Un secreto va a las instancias, y se
  descifra cuando arrancan, no antes. Las órdenes de una construcción no
  reciben ninguno salvo que usted lo diga, marcando
  *las construcciones* o con `"at": ["build"]` (el token de un
  registro privado), o `["build", "run"]` para ambos. Un secreto solo de las
  instancias no cambia nada de lo construido: el artefacto se reutiliza.
  `NOMBRE@staging` sustituye a `NOMBRE` en ese entorno.
- **Compartidos por un proyecto** (escritos en *Variables*, *todo el proyecto*):
  lo mismo, en *Secretos*, *todo el proyecto*, o en
  `/v1/organizations/:org/projects/:project/secrets`. Los entornos que tienen
  uno son los de todas sus aplicaciones (`shop/production`).
- **Nunca en lo construido.** Un artefacto que
  contiene el valor de un secreto dado a su construcción se rechaza, nombrando
  el secreto y el archivo. También una imagen cuyo Dockerfile escribe HOSTRIX:
  los secretos son archivos que existen mientras se ejecutan sus comandos, en
  ninguna capa. Su propio Dockerfile pide uno donde lo necesita, y en ningún
  otro lugar:
  `RUN --mount=type=secret,id=NPM_TOKEN NPM_TOKEN=$(cat /run/secrets/NPM_TOKEN) npm ci`
  (lo que escribe este comando queda en la imagen; un `ARG` también, y no recibe
  nada). Hace falta el complemento `buildx` de Docker. Una versión
  registra los nombres de sus secretos, nunca sus valores.
- **Nunca en los registros.** El registro de construcción sustituye los valores
  por `***`; los registros de la aplicación también, para lo que recibieron sus
  instancias (valores de 4 caracteres o más).
- **Nunca en `hostrix.toml`.** Un valor de `[env]` que es claramente una
  credencial (una clave privada, una dirección con su contraseña, un token de
  GitHub, GitLab, Slack, Stripe, npm, AWS, un JWT) se rechaza: defínalo como
  secreto.
- **Nunca en un volcado.** La base contiene textos cifrados; la clave maestra
  está en un archivo aparte, fuera de la base (una copia de seguridad solo la
  lleva sellada bajo la frase de paso de las copias, si la hay); hostrixd y las
  instancias no escriben ningún volcado de memoria; lo que HOSTRIX muestra de
  una instancia nombra sus secretos sin sus valores.
- **Historial.** `GET /v1/apps/:id/secrets/:name` da sus versiones (se guardan
  las 5 últimas), los entornos cuyas instancias lo tienen, y lo que le ocurrió
  (definido, restaurado, revocado, borrado, por quién): permanece cuando las
  versiones han desaparecido. `POST …/restore` `{"version": 2}` vuelve a
  definir un valor anterior, como nueva versión, sin que salga del servidor;
  `{}`, o **Volver a su valor anterior** en la pestaña *Secretos*, el anterior.
- **Revocación.** En la pestaña *Secretos*, o `POST …/revoke`. Borra versiones para siempre:
  `{"version": 2}`, `{"older": true}` (todo lo sustituido), o `{"all": true}`
  (la versión actual también). Un valor revocado no se da a nada y no se puede
  restaurar; un secreto cuya versión actual está revocada no se da a nada hasta
  que se define de nuevo, y un despliegue o un reinicio que lo necesita falla
  diciéndolo. Las instancias en marcha conservan lo que recibieron: la
  respuesta nombra los entornos que hay que reiniciar (`held_by`). Tras una
  fuga: defina el nuevo valor, revoque los anteriores, despliegue o reinicie, y
  revoque la credencial donde se emitió.

Un contenedor los recibe como variables y también como archivos,
`/run/secrets/NOMBRE` (de solo lectura, en ninguna imagen, borrados con el
contenedor). Un contenedor construido por HOSTRIX también recibe las
actualizaciones de sus imágenes base en cada construcción (descargadas de
nuevo); su `HEALTHCHECK`, si lo tiene, marca una instancia como no sana; las
imágenes que ninguna versión conserva (más allá de las últimas de cada
entorno) y las que no tienen etiqueta se eliminan tras cada despliegue.

## Registros y métricas

- `GET /v1/apps/:id/logs` con `q` (búsqueda), `instance`, `since`, `until`,
  `after`, `limit`; `GET /v1/apps/:id/logs/follow` los sigue en directo.
- `GET /v1/apps/:id/metrics`: procesador y memoria, por instancia.
- `GET /v1/apps/:id/traffic`: las peticiones para la aplicación, tal como el
  proxy las contó (ver abajo).
- `GET /v1/apps/:id/usage`: lo que la aplicación usó en los últimos días (ver
  abajo).
- En el panel, lo mismo, también en el teléfono.

### Registros enviados a otro lugar

Los registros del servidor se renuevan, y desaparecen con él. Para guardarlos más tiempo, o
buscarlos con lo demás, HOSTRIX envía cada línea en cuanto se escribe a un servicio de registros
que recibe OpenTelemetry por HTTP: Grafana, Datadog, un colector suyo…

- Los de una aplicación: *Registros → Enviarlos a otro lugar*, `hostrix logs-to DIRECCIÓN --app APP
  --header NOMBRE=VALOR`, o `PUT /v1/apps/:id/logs/destination` con
  `{"address": "https://…", "headers": {"authorization": "…"}}`. Su dirección está en Internet, en `https://`.
- Los de todas las aplicaciones: la página *El servidor*, `hostrix logs-to DIRECCIÓN`, o `PUT
  /v1/server/logs`; esta puede estar en la red del servidor. Una línea va a las dos.
- El servicio da la dirección (`/v1/logs` se añade si falta) y la cabecera que lo abre
  (`authorization`, `dd-api-key` para Datadog…). Primero se envía una línea de prueba: no se guarda nada si se rechaza.
- Cada línea lleva el nombre de la aplicación (`service.name`), su instancia
  (`service.instance.id`) y su hora. Los secretos se ocultan en ella como aquí.
- A un servicio que ya no responde se le vuelve a preguntar, cada cinco minutos como máximo: lo que
  le falta espera en los registros, mientras se guarden, y sale en orden. La página dice desde cuándo no sale nada, y por qué.
- Las cabeceras no se vuelven a mostrar; se guardan en `secrets/log-places.json`, solo para
  `hostrixd`, y van en las copias selladas.

### Las peticiones, vistas desde el proxy

El proxy cuenta cada petición que le toca responder a la aplicación: las de
sus dominios, y las de las rutas dirigidas a ella. No se añade nada a la
aplicación. Cada 15 segundos HOSTRIX guarda lo contado, durante un día;
`GET /v1/apps/:id/traffic?window=1h` (de `15m` a `24h`) responde la última
muestra (`latest`), toda la ventana en una sola (`window`) y la ventana en 120
puntos como máximo (`points`). Cada una dice:

| Campo | Lo que dice |
| --- | --- |
| `requests`, `requests_per_sec` | Las peticiones respondidas o fallidas, y por segundo |
| `by_class` | Las respondidas 1xx, 2xx, 3xx, 4xx, 5xx |
| `errors`, `error_percent` | Las que fallaron del lado de la aplicación: respondidas 5xx, o sin respuesta |
| `unanswered` | Entre ellas, las que ninguna instancia respondió: ninguna en marcha (503), ninguna alcanzada (502), ninguna a tiempo (504) |
| `availability_percent` | La parte de las peticiones que no falló; vacío sin peticiones, nada dice entonces si la aplicación estaba |
| `p50_ms`, `p95_ms`, `p99_ms` | La mitad, el 95 % y el 99 % de las peticiones tuvieron las cabeceras de su respuesta en este tiempo |
| `under_way` | Las peticiones hechas cuya respuesta aún no se envió entera |
| `upgraded` | Las conexiones pasadas a WebSocket abiertas |

Los tiempos se cuentan por tramos (5, 10, 25, 50, 100, 200, 300, 500, 750 ms,
1, 1,5, 2, 3, 5, 7,5, 10 s): un percentil es el límite superior de su tramo, y
`10001` significa más de 10 segundos. Un 4xx es el error del cliente, no
cuenta contra la disponibilidad. Lo contado es lo que el proxy de este
servidor vio desde que arrancó: un reinicio de HOSTRIX vuelve a empezar el
historial, y las peticiones que llegan a una aplicación sin pasar por el
proxy (la red interna entre aplicaciones) no se cuentan.

### Lo que una aplicación usó a lo largo de los días

Las medidas de arriba viven un día, en memoria. HOSTRIX también las suma hora
por hora y las escribe en su base de datos, conservadas `[metrics] keep_days`
(90 por defecto): sobreviven a un reinicio, se guardan con las copias de
seguridad, y se van con la aplicación cuando se elimina.
`GET /v1/apps/:id/usage?days=7` responde los últimos días (`days`, de 1 a
730), un punto por hora (`hour`, por defecto hasta dos días) o por día
(`by=day`, días en UTC), y `total` para todo en uno solo:

| Campo | Lo que dice |
| --- | --- |
| `samples`, `hours` | Cuántas veces se midieron sus instancias (cada 15 segundos mientras alguna funciona), en cuántas horas |
| `cpu_percent_avg`, `cpu_percent_max` | Su procesador, en porcentaje de un núcleo: de media sobre las medidas, y el más alto |
| `memory_bytes_avg`, `memory_bytes_max` | Su memoria, del mismo modo |
| `instances_avg`, `instances_max` | Sus instancias en marcha |
| `disk_bytes` | Sus volúmenes, en la última medida |
| `net_rx_bytes`, `net_tx_bytes` | Los bytes recibidos y enviados por sus contenedores (desconocidos para los procesos) |
| `requests`, `errors`, `unanswered`, `availability_percent`, `p50_ms`, `p95_ms`, `p99_ms` | Sus peticiones, como arriba |

Solo las horas y los días de los que se guardó algo tienen un punto: una
aplicación detenida, sin peticiones, deja un hueco. Las medias son sobre las
medidas tomadas, es decir, mientras había instancias en marcha. Hasta cinco
minutos de medidas están en memoria antes de escribirse; se escriben cuando
HOSTRIX se detiene, y solo se pierden si se le mata.

### Lo que un entorno recibe, frente a lo que toma

Una instancia recibe tanta memoria y tanto procesador, y un entorno tantas
instancias. HOSTRIX guarda también, hora por hora, lo que **cada instancia
tomó por sí sola** en cada entorno (lo más alto de una instancia, y la
media), tanto tiempo como el uso de arriba. A partir de ahí,
`GET /v1/apps/:id/environments/:env/advice?days=7` dice dónde el entorno
recibe más de lo que necesita, qué darle en su lugar, y lo que eso libera en
el servidor:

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

Las reglas son simples, y las mismas para todos:

- nada se aconseja antes de **24 horas** medidas en el periodo (`enough`);
  `note` dice por qué cuando nada se aconseja;
- un límite se calcula sobre lo **más alto** que tomó una instancia, más un
  30 %, redondeado hacia arriba (a 16 MiB, a 50 milésimas de procesador),
  nunca por debajo de 32 MiB ni de 50 milésimas;
- una bajada solo se aconseja si libera al menos un quinto del límite
  (`over_allocated`); una subida, en cuanto lo más alto alcanzó nueve décimos
  del límite (`tight`: el ahorro es entonces negativo);
- una instancia menos solo se aconseja si hay varias, si cada una usa de
  media menos de un décimo de su procesador y menos de cuatro décimos en lo
  más alto, nunca por debajo de los límites del entorno, nunca a la vez que
  un cambio de su procesador, y nunca cuando se ajusta solo (`autoscaled`);
- lo que no tiene límite se queda sin límite.

`saving` cuenta todas las instancias: es lo que el servidor recupera para
otras aplicaciones, en MiB y en milésimas de procesador. HOSTRIX no le pone
precio: lo que cuesta un MiB depende de su servidor.

**Nada se aplica solo.** Para aplicar un consejo, devuelva el que leyó:
`POST /v1/apps/:id/environments/:env/advice/apply` con
`{"advice": "<su id>"}` (quien puede desplegar el entorno). HOSTRIX vuelve a
calcular el consejo; si ya no es el nombrado (el entorno se redimensionó
desde entonces, o tomó más), responde 409 y no cambia nada: léalo de nuevo.
Si no, se aplica como un [redimensionamiento a mano](#entornos): una
nueva versión de la misma construcción, la anterior funcionando hasta que la
nueva esté sana, y una entrada en el registro de auditoría con los cambios y
lo que liberan. `GET /v1/advice` lista todos los entornos que usted puede ver
donde algo se aconseja, con lo que las bajadas liberan juntas.

Las medidas dicen lo que una instancia tomó cuando se la midió (cada 15
segundos): un pico más corto puede pasar inadvertido, y un periodo sin su día
más cargado no dice nada de ese día. Mire un periodo que contenga uno
(`days`, hasta 90) antes de bajar.

### Seguir una petición: las trazas

Cada petición que el proxy transmite está en una **traza**, como lo dice
[W3C Trace Context](https://www.w3.org/TR/trace-context/): un identificador
para todo lo que la petición provoca, a través de todos los servicios que
atraviesa.

- Una petición que llega con una cabecera `traceparent` sigue en su traza;
  una que llega sin ella empieza una aquí.
- La aplicación recibe `traceparent: 00-<id de traza>-<id de span>-<banderas>`,
  donde el span es el del proxy. Una biblioteca de trazas (OpenTelemetry y
  las demás) lo lee sola: lo que la aplicación llama a su vez está en la
  misma traza. `tracestate` se transmite tal como llegó.
- La respuesta dice su traza en `traceresponse`, junto a `X-Request-Id`: las
  dos cosas que dar al preguntar «¿qué le pasó a mi petición?».

Lo que el proxy hizo de cada petición registrada es un **span**: método,
host, ruta (sin lo que sigue a `?`), estado, tiempo hasta que empezó la
respuesta, instancia que respondió. Los más recientes se guardan en memoria
(`[tracing] keep`, 10000 por defecto, para todo el servidor); la pestaña
*Peticiones* de la aplicación las muestra, las fallidas y las lentas aparte, cada una
con lo que la aplicación escribió sobre ella:

- `GET /v1/apps/:id/traces` responde los más recientes de una aplicación, el
  más reciente primero; `?failed=true` solo los que recibieron un 5xx o
  ninguna respuesta, `?min_ms=500` los lentos, `?path=/cart` los de una ruta;
- `GET /v1/apps/:id/traces/<id de traza>` responde una traza: sus peticiones
  a la aplicación, y **las líneas de sus registros que la nombran**.

Una línea de los registros se encuentra cuando contiene el identificador de
traza (el segundo campo de `traceparent`) o el `X-Request-Id` de la petición:
HOSTRIX no adivina qué línea pertenece a qué petición, la aplicación lo dice
escribiendo uno de los dos. La mayoría de las bibliotecas de registros lo
hacen en cuanto hay una biblioteca de trazas; a mano, es un campo que añadir
a cada línea.

**Hacia un colector OpenTelemetry.** Con `[tracing] otlp_endpoint`
(`http://127.0.0.1:4318`), los spans también se envían, cada pocos segundos,
en el protocolo OpenTelemetry (OTLP sobre HTTP, en JSON, a `/v1/traces`),
como spans de servidor del servicio `hostrix-proxy` con los atributos HTTP
habituales y `hostrix.app`. Apunte la biblioteca de trazas de la aplicación
al mismo colector, y cada traza muestra el proxy y la aplicación juntos. Un
colector que no responde no hace perder nada al principio: los spans esperan
en memoria, y los que salen de ella antes de que vuelva se cuentan y se dicen
en el diario.

A saber: `[tracing] sample_percent` es la parte de las trazas empezadas aquí
que se registran (100 por defecto); una petición que llega con una traza dice
ella misma si se registra, así que en un servidor cuyos visitantes no deben
decidir, ponga `continue_incoming = false`. Los spans en memoria no
sobreviven a un reinicio; el tiempo de un span se detiene cuando empieza la
respuesta, no cuando se envía su cuerpo; las peticiones entre aplicaciones
por la red interna no pasan por el proxy y no tienen span suyo. Al colector
se llega sin credenciales: ejecute uno junto a HOSTRIX y deje que reenvíe.

## Volúmenes

Lo que una aplicación en contenedor declara en `[run] volumes` se conserva
entre sus versiones, en `data_dir`, dentro de `storage.volume_quota_mib`.
`GET /v1/apps/:id/volumes` los lista; `DELETE /v1/apps/:id/volumes/:name` borra
uno (y su contenido), reservado a los roles que pueden borrar aplicaciones.

Todo lo que contiene uno se va con usted en un solo archivo: **Descargar**, a su lado en los ajustes
de la aplicación, también desde un teléfono, o `hostrix volumes shop take data`. Es un archivo
comprimido (`.tar.gz`) hecho mientras lo toma: la aplicación sigue, y lo que escribe entretanto
está o no (deténgala antes para un archivo que deba ser de un solo instante, como SQLite). La
dirección del archivo vale una hora: quien la tiene lo lee todo.

Borrar una aplicación quita sus versiones construidas y sus imágenes. Sus volúmenes se
guardan aparte durante `storage.keep_deleted_days` (30 días) y luego se borran: una eliminación
lamentada no pierde nada. Cree la aplicación de nuevo y toque *Recuperarlos* en sus ajustes, o
elija a quién darlos en la página *Copias de seguridad* del panel (`GET /v1/volumes/deleted`,
`POST /v1/volumes/deleted/:id/give`). Lo que la aplicación tenía con los mismos nombres se guarda
aparte a su vez. `DELETE /v1/volumes/deleted/:id` los borra enseguida. En un
[nodo](servers.md), los volúmenes se quedan en sus datos, para borrarlos a mano.

Un contenedor con un volumen se ejecuta como el usuario dueño del volumen, nunca
root: el de hostrixd, que así puede medirlo, copiarlo y quitarlo. Una imagen que
necesita un usuario concreto no puede guardar datos aquí.

Una aplicación nativa no tiene volumen. Lo que escribe en su propia carpeta (una caché,
un registro) sigue ahí cuando vuelve a arrancar, y desaparece en el siguiente
despliegue: guarde lo importante en una base de datos, o ponga la aplicación en un
contenedor. Con `native_isolation = "systemd"`, esa carpeta es de solo lectura.

## El sitio de HOSTRIX

HOSTRIX aloja su propio sitio: el `hostrix.toml` en la raíz de su repositorio
apunta a `site/` (Rythme servido por Facile). En un servidor, cree la
aplicación desde `maxlestage/HOSTRIX`, rama `master`, y dele su dominio:

```sh
curl -X POST https://hostrix.example.com/v1/apps -H "authorization: Bearer $TOKEN" -H "content-type: application/json" \
  -d '{"name":"hostrix","repository":"maxlestage/HOSTRIX","branch":"master"}'
```

Cada push a `master` lo despliega entonces, con Rythme y Facile instalados por HOSTRIX.
