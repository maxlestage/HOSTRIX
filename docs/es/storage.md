# Almacenamiento

Lo que guardan las aplicaciones, y dónde: sus [volúmenes](apps.md) son carpetas del servidor,
respaldadas con él; las bases de datos, más abajo, funcionan y se vigilan para ellas; los
buckets guardan archivos por nombre para cualquier programa que hable S3.

## Bases de datos

PostgreSQL, MariaDB, MySQL, Valkey y Redis, tal como los hacen sus editores, en su servidor.
HOSTRIX las crea, las da a sus aplicaciones, las reinicia y las vigila.

El instalador las permite en una configuración nueva cuando [Docker](install.md) está.
Si no, la página **Bases de datos** se lo propone a un administrador: *Hacer funcionar bases
aquí*, con la memoria y el disco que tienen todas juntas. HOSTRIX se reinicia con ello, unos
segundos; si no arranca con esa elección, la retira en el arranque siguiente. Se desactivan en el
mismo sitio, una vez borrada la última. Esta elección va antes que el archivo. O bien, en
`/etc/hostrix/hostrix.toml`:

```toml
[databases]
enabled = true
memory_mib = 2048   # lo que tienen, todas juntas
```

y luego `systemctl restart hostrixd`.

Lo más sencillo: en los ajustes de una aplicación que pide una, *Crear su base PostgreSQL* (o
MariaDB, o Valkey) la crea, se la da y dice cuándo está lista; solo queda desplegar. Una base
es de una organización: una aplicación que no es de ninguna se pone en la que usted elija, o
en `home`, creada para ella, si no hay ninguna. `POST /v1/apps/:id/needs/database` hace lo
mismo. Después, desde la página **Bases de datos** o una terminal:

```bash
hostrix databases create shop-db postgresql --app shop   # creada, y dada a la aplicación shop
hostrix deploy shop                                      # que lee DATABASE_URL desde ahora
hostrix databases                                        # cómo está cada una, y quién la tiene
hostrix databases engines                                # qué hay, y en qué versiones
hostrix databases create cache valkey:8.1 --memory 256
hostrix databases show shop-db                           # lo que ocupa
```

### Dada a una aplicación

- **Su dirección es un secreto de la aplicación**: `DATABASE_URL` para PostgreSQL, MariaDB y
  MySQL, `REDIS_URL` para Valkey y Redis, o el nombre que usted diga (`--secret`). Nadie tiene
  que copiar una contraseña, y queda oculta en los registros. La aplicación la lee desde su
  próximo despliegue; sus compilaciones no la tienen.
- **Un secreto que usted escribió nunca se reemplaza**: si la aplicación ya tiene uno con ese
  nombre, la base no se da, y se dice.
- **Otra contraseña** (`hostrix databases new-password shop-db`): la anterior ya no abre nada, el
  secreto se cambia, y las aplicaciones en producción se reinician con ella. Los demás
  entornos la tienen desde su próximo despliegue.
- **Recuperada** (`take-back`), su secreto desaparece. Lo que aún funciona conoce la dirección:
  cambie también la contraseña.
- Para una persona, `hostrix databases address shop-db` da una dirección que funciona desde el
  servidor; desde su ordenador, con `ssh -L`. Queda escrito en el registro de auditoría.

### Una copia, para probar

Un entorno que no es producción recibe la base de producción, como sus otros secretos: lo que se
prueba en `staging` se hace entonces a los datos reales. *Hacer una copia* en el panel, o:

```bash
hostrix databases copy shop-db shop-staging-db
hostrix databases give shop-staging-db shop --environment staging
```

- La copia contiene lo que la otra contiene cuando empieza, en el mismo servidor, con la misma
  versión y el mismo tamaño; la otra sigue mientras tanto. Lo que se escriba después en una no está
  en la otra.
- **Dada a un solo entorno**, es su propio `DATABASE_URL`, desde su próximo despliegue; producción
  conserva la suya. Una aplicación tiene una misma base una sola vez: en todos sus entornos, o en
  uno.
- Contiene los datos reales, los de las personas incluidos: elimínela cuando ya no sirva.
- PostgreSQL, MariaDB y MySQL. Lo que guardan Valkey y Redis, las aplicaciones lo escriben de nuevo.

### Traída de otro sitio

Una base PostgreSQL, MariaDB o MySQL alojada en otro sitio viene aquí por su dirección, entera:
tablas, vistas, funciones, contadores. En el panel, *Bases de datos*, y luego **Traer datos de otro
sitio**; o:

```bash
hostrix databases create shop-db postgresql
hostrix databases import shop-db   # se pide la dirección: postgresql://usuario:contraseña@host/nombre
```

- **La otra solo se lee**, y esta tiene que estar vacía: nunca se escribe encima de nada. Si la
  copia no llega al final, esta queda vacía de nuevo, y se dice por qué.
- **Lo que se escribe allí mientras tanto no sigue**: cierre antes el sitio por obras
  (`hostrix close shop`), traiga los datos, dé la base a la aplicación, vuelva a abrir.
- PostgreSQL lee una base de su versión o de una anterior; MariaDB y MySQL leen las dos. Una
  extensión que este PostgreSQL no conoce se deja, y se dice cuál.
- La otra tiene que aceptar este servidor. Añada `?sslmode=require` para que todo vaya cifrado; su
  certificado no se verifica. Su dirección, con su contraseña, no está en ningún registro, y no
  queda escrita en ningún sitio una vez hecho.
- Lo que guardan Valkey y Redis no se trae: las aplicaciones lo escriben de nuevo.

### Sacada de aquí

Lo que contiene una base se va con usted, entero, en un solo archivo: *Llevarse sus datos*, y luego
**Descargar**, también desde un teléfono; o:

```bash
hostrix databases export shop-db                # escribe shop-db.sql.gz aquí
gzip -dc shop-db.sql.gz | psql "postgresql://…"   # en cualquier otro lugar
```

- SQL comprimido para PostgreSQL, MariaDB y MySQL, sin su nombre ni su cuenta: cualquier servidor
  de su motor lo lee. Para Valkey y Redis, un archivo RDB con el que arrancan.
- Sigue funcionando mientras tanto, y el archivo es lo que contenía al empezar.
- El archivo queda un día en el servidor, que necesita el espacio. La dirección que lo da vale una
  hora: quien la tiene lo lee todo. Cada una se escribe en el registro de auditoría.

### Como estaba en cualquier segundo

Cada base se copia entera todos los días, en marcha, y todo lo que escribe se guarda a medida que
lo escribe. Puede volver a ser lo que era en cualquier segundo de los últimos siete días
(`[databases] keep_days`):

```bash
hostrix databases backups shop-db                                          # desde cuándo
hostrix databases restore shop-db --at "2026-12-24 03:15" --confirm shop-db   # UTC
hostrix databases restore shop-db --confirm shop-db                        # como se guardó por última vez
hostrix databases backup shop-db                                           # una copia entera más
```

- **Es lo que era al final de ese segundo**, en su servidor, para las aplicaciones que la tienen:
  misma dirección, misma contraseña. Se detiene mientras tanto, de unos segundos a lo que tarde
  en releerse lo que contiene.
- **Se puede ir y volver**: lo que contenía antes de volver atrás también se guarda, el mismo
  tiempo.
- **Probar no hace perder nada**: si no se puede volver, la base queda como estaba, y se dice por
  qué.
- **En el mismo servidor**: esto repara un error, no un disco perdido. Para eso, nombre un destino
  en [`[copies]`](#copias-en-otro-lugar): las bases van allí con todo aquello a lo que pueden
  volver.
- Ocupa sitio además del tamaño de la base: `hostrix databases backups` dice cuánto.
- Con Valkey y Redis, el segundo es el de la orden; con los demás, el de la transacción.

### Una base de reserva en otro servidor

Una copia de una base la sigue en otra máquina, y toma su lugar si se pierde. La otra máquina es
un [nodo de un clúster](servers.md#un-clúster) que da sitio a bases. En ella, como root:

```sh
usermod -aG docker hostrix   # las bases se ejecutan en Docker
echo 'HOSTRIX_NODE_DATABASES=cpus=2,memory-mib=4096,disk-mib=20480' >> /etc/hostrix/node.env
systemctl restart hostrix-node
```

Después, desde la página **Bases de datos** o un terminal:

```bash
hostrix databases standbys shop-db 1   # una copia; 2 como máximo, 0 para ninguna
hostrix databases show shop-db         # Followed on node-1: 0 s behind
hostrix databases switch shop-db       # va allí; no se pierde nada
```

- **Perdida con su servidor durante 30 segundos**, la base sigue desde su copia, en la misma
  dirección, y se le avisa. Puede faltar lo escrito en los últimos instantes: la copia sigue, la
  base no la espera.
- **Con más de 30 segundos de retraso**, una copia no toma el relevo por sí sola, pues se perdería
  demasiado: decide `switch`.
- **Si se pide**, la base no escribe nada más, su copia lo recibe todo y toma el relevo: unos
  segundos. Si no puede, la base sigue donde está, y dice por qué.
- **La anterior la sigue** en cuanto vuelve su servidor. Lo que tenía se reemplaza, salvo aquello a
  lo que puede volver.
- **No abren ningún puerto**: las dos máquinas se hablan por la conexión del nodo, en TLS mutuo, y
  las aplicaciones pasan por este servidor. Si es él quien se pierde, otro debe
  [tomar el Control Plane](servers.md#el-control-plane-en-varios-servidores).
- Una copia sigue también un error: para eso está volver a un segundo. Mientras una base está en
  un nodo, es él quien guarda aquello a lo que puede volver: no está ni en `[copies]` ni en
  `--move-out`. Haga que vuelva primero.

### De una sola organización

Una base es de una organización, cuenta en lo que esta puede tener, y solo se da a sus
aplicaciones: la que deja la organización la pierde. Cada una funciona en su propio
contenedor, sin ningún privilegio y con el usuario de HOSTRIX, nunca root; solo escucha en el
bucle local del servidor y en el puente de sus contenedores, no en Internet, y no alcanza a
las demás. Con
`[network] between_apps = "restricted"`, el núcleo la niega a las aplicaciones que no la
recibieron, antes de cualquier contraseña.

### Lo que hay que saber

- **Una versión solo cambia si usted lo pide.** `postgresql` toma la versión aconsejada,
  `postgresql:17` la más reciente conocida de la serie 17, `postgresql:17.12` esa misma.
- **Una versión más reciente**: `hostrix databases update shop-db` va a la última de su serie,
  `hostrix databases update shop-db 18` a otra. Primero se hace una copia entera, luego la base se
  detiene hasta terminar: un momento dentro de una serie; si no, lo que tarde en escribirse de
  nuevo todo lo que contiene, lo que ocupa otro tanto de disco mientras tanto. Si la nueva versión
  no arranca, vuelve la anterior con sus datos. Todavía se puede volver a antes de la
  actualización. Lea lo que el editor dice de una serie nueva: quizá su aplicación deba cambiar.
- **Vigiladas**: la que se detiene se reinicia, y se dice; también la que usa el 90 % de su disco
  o de sus conexiones. El disco se vigila, no se corta: una base sin sitio para escribir se
  dañaría.
- **Sus datos nunca se rehacen en silencio**: una base cuyos archivos han desaparecido falla, y
  lo dice.
- Una aplicación en [otro nodo](servers.md) no las alcanza: solo lo hace este servidor.
- Los datos están en `/var/lib/hostrix/databases`, una carpeta para cada una. HOSTRIX no los
  cifra: cifre el disco del servidor si lo necesita.

## Buckets

Un bucket es un almacén de archivos (*objetos*), cada uno con su clave: `fotos/2026/gato.jpg`.
Los programas que escriben en Amazon S3 escriben en él de la misma forma, con otra dirección:
nada sale de su servidor.

Desde la página **Buckets**, un administrador elige *Tener buckets aquí*, como para las
[bases de datos](#bases-de-datos): entonces responden en este servidor. Para publicarlos además con
un nombre propio, en `/etc/hostrix/hostrix.toml`:

```toml
[objects]
enabled = true
domain = "s3.example.com"   # su DNS lleva a este servidor; sin él, solo este servidor
```

y después `systemctl restart hostrixd`. El proxy publica este nombre en HTTPS, con su propio
certificado. Luego, desde la página **Buckets** o una terminal:

```bash
hostrix buckets create fotos --limit 51200 --versions true   # 50 GiB como máximo
hostrix buckets put gato.jpg fotos 2026/                     # envía un archivo
hostrix buckets list fotos 2026/
hostrix buckets get fotos 2026/gato.jpg
hostrix buckets link fotos 2026/gato.jpg --seconds 600       # una dirección que lo lee, 10 minutos
hostrix buckets add-key web --bucket fotos --write           # para un programa
hostrix buckets                                              # lo que cada uno contiene y hace
```

### Desde un programa

`add-key` da lo que pide todo programa S3: la dirección (*endpoint*), la región (`us-east-1`), el
identificador de la clave y su secreto, mostrado esta única vez y guardado en ninguna parte. Una
clave solo lee si no se dice `--write`, y llega a un solo bucket con `--bucket`. Revocada, ya no
abre nada, incluidas las direcciones firmadas con ella.

```bash
export AWS_ACCESS_KEY_ID=HXK… AWS_SECRET_ACCESS_KEY=…
aws configure set default.s3.addressing_style path
aws --endpoint-url https://s3.example.com --region us-east-1 s3 sync ./fotos s3://fotos/2026
```

Déselas a una aplicación como secretos: `hostrix secrets`.

Conviene saber:

- **El bucket va en la ruta** (`https://s3.example.com/fotos/…`), nunca en el nombre del
  servidor: pida al programa el *path-style*.
- **La firma es la versión 4** (`s3v4`). boto3 aún firma sus *enlaces* a la antigua: déle
  `Config(signature_version="s3v4")`.
- **Lo que hay**: leer, por partes y con condiciones; escribir, copiar, también en varias partes
  (*multipart*); las listas, las versiones, las eliminaciones en grupo, los enlaces firmados,
  CORS, las comprobaciones por CRC32, SHA-256 y MD5 (las demás sumas se aceptan, sin
  comprobarse). 5 GiB como máximo de una vez, más en varias partes.
- **Lo que no hay** responde `NotImplemented` en lugar de fingir: ACL, políticas, etiquetas,
  alojamiento de sitios, notificaciones, retención legal, cifrado con una clave del cliente.
- Probado con boto3, la línea de comandos de AWS y s3cmd.

### Lo que hace un bucket

| Ajuste | Efecto |
| --- | --- |
| `--limit MIB` | Lo máximo que contiene, contando todas las versiones; 10 GiB si no se dice. Lo que no cabe se rechaza antes de escribirlo. Cuenta en lo que la organización puede tener |
| `--versions true` | Lo que se reemplaza o elimina se guarda, como versión anterior. `hostrix buckets list fotos --versions` las muestra |
| `--old DÍAS` | Una versión anterior desaparece tantos días después de ser reemplazada |
| `--expire DÍAS` | Un objeto se elimina tantos días después de escribirse |
| `--keep DÍAS` | Hasta entonces nadie puede eliminar ninguna versión, ni el propietario. Solo aumenta. Necesita las versiones |
| `--public true` | Cualquiera lee sus objetos, sin clave, si conoce la dirección; nadie obtiene la lista |

Un bucket se elimina una vez vacío. Los permisos son los de la organización: ver sus aplicaciones
permite ver sus buckets, administrarlas permite escribir en ellos; las claves requieren
`manage_secrets`.

### Cómo se guardan

- **Cifrados**: los archivos están en `data_dir/objects`, cada bucket con su propia clave
  (XChaCha20-Poly1305), sellada a su vez por la clave maestra del servidor. Un disco robado sin
  `data_dir/secrets` no revela nada. Cambiar la clave maestra no reescribe los archivos. Eliminar
  un bucket destruye su clave: una copia de sus archivos queda ilegible.
- **Enteros o nada**: un objeto aparece cuando está entero en el disco. Un corte de corriente deja
  el que había. Lo que se envía y nunca se termina desaparece a los siete días.
- **Comprobados**: cada objeto se vuelve a leer cada `check_days` (30). Uno alterado nunca se
  entrega como si fuera bueno: la lectura se detiene, salta una alerta, y la página y
  `hostrix buckets` dicen cuál. Envíelo de nuevo, o recupere una versión anterior.
- **En un solo servidor, copiados en otro lugar si dice dónde**: vea justo debajo. Como solo están en
  un servidor, `[objects]` y `[quorum]` se rechazan juntos.

## Copias en otro lugar

Las copias de seguridad del servidor contienen la base de HOSTRIX y los volúmenes de las
aplicaciones. Los buckets, las [bases de datos](#bases-de-datos) de las aplicaciones, los discos de las máquinas virtuales y los discos aparte, mucho más pesados, se copian al
lado, en los destinos de `[backups]` que usted nombre:

```toml
[[backups.destinations]]
name = "fuera"
s3.endpoint = "https://s3.example.com"
s3.bucket = "hostrix"

[copies]
to = ["fuera"]
```

Ese destino puede ser otro servidor HOSTRIX, con sus propios [buckets](#buckets): cada uno puede
guardar las copias del otro. Tome allí una clave hecha solo para ese bucket
(`hostrix buckets add-key copies --bucket copies --write`).

- **Solo sale lo que cambia.** Un bucket o una base se mira cada 15 minutos, un disco cada 24 horas. El
  contenido se corta en trozos, y uno que ya está allí no se vuelve a enviar.
- **Cifradas** con `data_dir/secrets/backup.key`, como las copias de seguridad: el destino no lee ni
  el contenido ni los nombres. Sin esa clave, son ilegibles.
- **Los discos se toman en marcha**, como si se cortara la corriente en ese instante. Para una base
  de datos dentro de una máquina, guarde también su exportación.
- **Releídas.** La más reciente de cada destino se relee entera cada `backups.check_every_hours`. Un
  trozo perdido o alterado se envía de nuevo, y una alerta lo dice.
- **Un objeto alterado en este servidor se repara solo** desde su copia.
- **Guardadas**: las 3 últimas, luego la última de cada uno de 7 días y de 4 semanas. Las de lo que
  eliminó se quedan 30 días. Todo ello se ajusta en [`[copies]`](configuration.md#copies).
- **No las máquinas de un proveedor**: sus discos están allí.

```sh
hostrix copies                              # todo lo copiado, y de cuándo
hostrix copies show data                    # cada copia, y dónde está
hostrix copies now data                     # una copia ahora
hostrix copies restore data --confirm data  # la más reciente, de vuelta en su sitio
hostrix copies restore data --at 2026-12-20T03:00:00Z --into prueba --confirm prueba
```

Las páginas **Máquinas**, **Buckets** y **Bases de datos** también las muestran, y reponen la que elija.

- **En un bucket**, vuelve lo que falta, y lo que está se queda. Un bucket eliminado no vuelve: su
  clave se destruyó con él.
- **Una base se reemplaza**, tal como en su última copia; `hostrix databases restore` va después a
  cualquier segundo que su copia tenga. La que se eliminó vuelve con `--into` en otra, creada con el
  mismo nombre y el mismo motor.
- **Un disco se reemplaza**: lo que contiene desde entonces se pierde, y sus instantáneas también. Su
  copia se trae primero entera y se comprueba; si falta algo, nada cambia. Una máquina en marcha se
  detiene para ello y luego se vuelve a iniciar. Un disco aparte se desconecta antes, o se detiene su máquina.
- **`--into`** pone el contenido en otro disco aparte, al menos igual de grande: para mirar antes de
  reemplazar, o recuperar lo que había en una máquina eliminada.

**¿Ha perdido el servidor?** En el nuevo, restaure la
[copia de seguridad del servidor](operations.md#copias-de-seguridad): sus claves, y la lista de lo que
había. Ponga la misma sección `[copies]`, arranque, y `hostrix copies` dice lo que puede volver, y
`hostrix copies restore` repone cada máquina, cada disco, cada bucket y cada base de
datos.
