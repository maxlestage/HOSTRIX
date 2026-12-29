# Varios servidores

Tres maneras, para tres necesidades, y máquinas en un servidor:

| | Lo que da |
| --- | --- |
| **Servidores en paralelo** | Cada uno con su HOSTRIX, sus aplicaciones, sus copias; una línea de comandos y un teléfono para todos |
| **Un clúster** | Un HOSTRIX que ejecuta aplicaciones también en otras máquinas, las vigila y las actualiza |
| **[El Control Plane en varios servidores](#el-control-plane-en-varios-servidores)** | El mismo HOSTRIX en tres máquinas: si se pierde una, otra sigue |
| **[Máquinas virtuales](#máquinas-virtuales)** | Sistemas propios en el servidor, abiertos por SSH, junto a las aplicaciones |

> **Lo que un clúster no es.** El proxy, la base de datos y las compilaciones se
> quedan en la máquina de `hostrixd`: perder un nodo mueve sus instancias, perder
> esa máquina para los sitios, salvo que [otras estén listas para tomar el
> relevo](#el-control-plane-en-varios-servidores). En todo caso, tenga [copias
> enviadas a otra parte](operations.md#copias-de-seguridad).

## Servidores en paralelo

Instale HOSTRIX en cada uno ([Instalación](install.md)), y luego:

```sh
hostrix login https://hostrix.example.com --name paris
hostrix login https://hostrix.example.net --name madrid
hostrix --server madrid status
```

Para compartir una aplicación, despliéguela en los dos y deje elegir a su DNS;
cada uno tiene su base de datos y sus archivos, que HOSTRIX no copia de uno a
otro.

## Un clúster

Desde el panel, también desde un teléfono. HOSTRIX tiene que tener una dirección
`https://` ([un nombre, o la del servidor](install.md)):

1. Página **Nodos** → *Tener nodos*. HOSTRIX se reinicia con ellos.
2. *Añadir una máquina*: su nombre, y si guarda también [copias de las bases](storage.md) (Docker se
   instala entonces ahí, y la mitad de la máquina es para ellas).
3. Ejecute la línea que da en la máquina nueva, como root: en la consola de su proveedor,
   o como script de arranque al crearla (`cloud-init`). La página dice cuándo ya está.

La línea sirve una vez, durante una hora, y vale una clave: guárdela para usted. La máquina
es nueva, con el mismo tipo de procesador que el servidor. No se abre nada, ni en ella ni en
el servidor: lo llama por el puerto 443, con TLS mutuo, y se reconecta sola. Con
`certificates = "local"`, la máquina tiene que confiar antes en la autoridad del servidor
(`<data_dir>/ssl/local-authority.pem`).

Desde un terminal:

```sh
hostrix api POST /v1/nodes/invitations --data '{"name":"node-1"}'   # la línea
hostrix nodes
```

| Para | Comando |
| --- | --- |
| Apartarlo, antes de una parada | `hostrix api POST /v1/nodes/node-1/drain` |
| Recuperarlo, también tras una pérdida | `hostrix api POST /v1/nodes/node-1/reintegrate` |
| Decir lo que es | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"disk":"nvme"}}'` |
| Quitarlo | `hostrix api DELETE /v1/nodes/node-1` |

Su nombre puede ser después el de otra máquina, salvo si guardaba el volumen de una
aplicación.

Un nodo en silencio durante 30 segundos está perdido: una alerta lo dice. Las
[actualizaciones](operations.md#actualizaciones) toman los nodos uno a uno, antes
que el servidor. Ajustes: [`[cluster]`](configuration.md#cluster).

### Sin dirección `https://`

Los nodos se conectan entonces a un puerto propio. En el servidor, en `hostrix.toml`, y
luego reinicie hostrixd y haga `systemctl reload hostrix-agent`:

```toml
[cluster]
listen = "0.0.0.0:7443"

[firewall]
open_tcp = [7443]
```

El cortafuegos que el servidor tenía antes de HOSTRIX también tiene que dejarla entrar:
`ufw allow 7443/tcp`, o `firewall-cmd --permanent --add-port 7443/tcp && firewall-cmd --reload`.

1. Registre la máquina. La respuesta se da **una sola vez** y contiene sus
   claves:

   ```sh
   hostrix api POST /v1/nodes --data '{"name":"node-1"}' > node.json
   ```
2. En la máquina, con `hostrix-node` y su servicio sacados del archivo de HOSTRIX, como
   root:

   ```sh
   useradd --system --home-dir /var/lib/hostrix-node --create-home hostrix
   install -m 0755 hostrix-node /usr/local/bin/
   install -m 0644 hostrix-node.service /etc/systemd/system/
   install -d -m 0750 -g hostrix /etc/hostrix
   install -m 0640 -g hostrix node.json /etc/hostrix/node.json
   cat > /etc/hostrix/node.env <<END
   HOSTRIX_NODE_ENROLLMENT=/etc/hostrix/node.json
   HOSTRIX_NODE_CONTROL=<el servidor>:7443
   END
   systemctl daemon-reload && systemctl enable --now hostrix-node
   ```

### Una aplicación en los nodos

En sus *Ajustes*, *Dónde se ejecuta* → *También en los nodos*, y luego un despliegue. O su
`hostrix.toml` lo pide; sin esto, se queda en el servidor:

```toml
[run]
instances = 2

[placement]
nodes = true
labels = { disk = "nvme" }  # opcional: solo los nodos así etiquetados
```

La compilación se hace en el servidor; lo que produce se envía a cada nodo,
comparado con su huella, una vez por versión. Cada instancia va al nodo que tiene
menos de la aplicación, y luego al que tiene más memoria libre. El sitio conserva
su dirección: el proxy llega a las instancias por las conexiones que abren los
nodos, con TLS mutuo. Sus registros, su salud y su consumo se leen como los de las
demás.

| Cuándo | Lo que ocurre |
| --- | --- |
| Ningún nodo puede tomarla (ninguno en línea, sin espacio, sin la etiqueta) | Funciona en el servidor; el registro de hostrixd dice por qué |
| Una instancia falla | Se relanza, en un nodo elegido de nuevo |
| Se pierde un nodo | Sus instancias arrancan en los otros, en las mismas direcciones; de vuelta, debe parar las que guardó, y no toma nada hasta reintegrarse |
| hostrixd se reinicia | Los nodos tienen 15 segundos para conectarse, luego arrancan las aplicaciones |
| El nodo está apartado | Lo que ejecuta sigue ahí hasta el próximo despliegue |

### Elegir la región y el país, y separar las instancias

```toml
[placement]
nodes = true
regions = ["paris", "lyon"]  # ahí y en ningún otro sitio, la preferida primero
countries = ["FR"]           # sus datos se quedan en estos países
spread = "zone"              # node (por defecto), zone o region
```

- **`regions`**: las instancias van a la primera que puede tomarlas; si ninguna
  puede, el arranque falla y dice por qué. Solo vuelven al servidor si su región,
  `local`, está en la lista.
- **`countries`**: las peticiones, los registros, los secretos y las compilaciones
  pasan por el servidor, y una copia del servidor contiene los datos de todas las
  aplicaciones. El país de la región `local` y el de cada destino de
  [`[backups]`](configuration.md#backups) deben decirse y estar en la lista; si
  no, el despliegue se rechaza antes de compilar. Si un ajuste cambia después, una
  alerta crítica lo dice, pero nada se detiene ni se borra.
- **`spread`**: las instancias van primero donde la aplicación tiene menos: la
  región, luego la zona, luego el nodo.

La página **Regiones** del panel (o `hostrix regions`) crea las regiones y las
zonas, dice dónde está cada nodo, de qué está hecho y qué tiene libre. Una región
**vaciada** no toma instancias, durante un mantenimiento. Una región en la que
ningún nodo responde está **inaccesible**: una alerta lo dice, y sus instancias
arrancan en otra región permitida.

### Bordes

Un nodo puede responder a los visitantes cercanos a él, en los puertos de la web de
su máquina. En esa máquina, ya un nodo, como root:

```sh
install -m 0644 hostrix-edge.socket /etc/systemd/system/
cat >> /etc/hostrix/node.env <<END
HOSTRIX_NODE_EDGE_HTTP=[::]:80
HOSTRIX_NODE_EDGE_HTTPS=[::]:443
HOSTRIX_NODE_EDGE_CACHE_MIB=512
END
systemctl daemon-reload && systemctl stop hostrix-node
systemctl enable --now hostrix-edge.socket && systemctl start hostrix-node
```

Responde por las aplicaciones que tienen [`[edge] nodes = true`](apps.md#delante-de-la-aplicación),
en las regiones y los países que aceptan (los de `[placement]` cuando `[edge]` no
dice ninguno). Para cada petición, toma lo que tiene su caché; si no, una instancia
que ejecuta él mismo; si no, pregunta al servidor, por el TLS mutuo que abre.

- **Sus ajustes le llegan**: los dominios, sus límites, sus certificados y cada
  renovación, en unos segundos. Los guarda en su disco, legibles solo por su
  cuenta.
- **Una purga**, y por tanto cada despliegue, llega a cada borde antes de que la
  orden responda. Un borde ausente toma las que perdió al volver; hasta entonces,
  sigue dando lo que guardó.
- **Sin el servidor**, sigue con lo que sabe: su caché, las instancias que ejecuta.
- `hostrix edges`, y la página Regiones: si cada uno está al día, lo que respondió
  en la última hora, a qué velocidad, y la parte que vino de su caché. `hostrix edge
  <app>` lo dice por región, para una aplicación.

Un borde tiene las claves privadas de los certificados de los dominios por los que
responde: haga uno solo de una máquina tan segura como el propio servidor.

**A qué borde llega un visitante depende del DNS**, no de HOSTRIX: dé al dominio la
dirección del servidor y de sus bordes, por país o por región con un proveedor de
DNS que sepa hacerlo, o por turnos si no. Los certificados los sigue pidiendo el
servidor: Let's Encrypt puede preguntar a un borde, que lo transmite.

### Un servidor completo por región

Un nodo no decide nada: lejos de su servidor, conserva lo que funciona, sin más. Una
región que debe vivir sola tiene su propio HOSTRIX, con su base de datos, su proxy y
sus nodos. Un servidor **global** la sigue y le da órdenes.

1. En el servidor global, `[cluster] listen` está ajustado, como para los nodos, y la
   región existe. Registre ahí el otro servidor:

   ```bash
   hostrix clusters paris --register france --save region.json
   ```

   El archivo contiene una clave privada y se da **una sola vez**.
2. Póngalo en el servidor de la región (`install -m 0640 -g hostrix region.json
   /etc/hostrix/region.json`), borre las otras copias, y luego en su `hostrix.toml`:

   ```toml
   [region]
   enrollment = "/etc/hostrix/region.json"
   control = "cloud.example.com:7443"
   ```

   Reinicie hostrixd ahí. Se conecta por sí mismo: ningún puerto que abrir en su lado.
3. `hostrix clusters paris` dice lo que ejecuta y lo que pasó ahí; la página
   **Regiones** también lo muestra.

```bash
hostrix clusters paris --deploy shop --commit 1a2b3c4   # o --restart shop
hostrix clusters paris --scale shop --instances 3
hostrix clusters --uplink                               # visto desde la región
```

**Aislado del servidor global**, el servidor de la región sigue: sus aplicaciones
sirven, y se despliega ahí como antes. A la vuelta, dice lo que ejecuta, luego lo que
pasó (10 000 eventos guardados como máximo), y luego recibe las órdenes que lo
esperaban.

**Una orden se hace una vez como máximo.** Se rechaza (`conflict`) si otro commit
sirve desde que se dio, y ya no se hace pasadas 24 horas (`valid_minutes` en la API).
Con `orders = false`, la región se ve y no obedece.

`hostrix clusters paris --remove` corta y rechaza ese servidor; lo que ejecuta sigue.

**Lo que se queda en el servidor**: las aplicaciones en contenedor (y por tanto sus
volúmenes), cuya imagen solo está ahí.

**Con lo que una aplicación no debe contar**, en un nodo: `localhost`. Una base de
datos u otra aplicación del servidor no está ahí; las direcciones internas de las
aplicaciones (`HOSTRIX_SERVICE_…`) son las del servidor. Dele una dirección que el nodo
alcance. HOSTRIX instala solo Node.js, Python, Go, Rust, Java, Maven, Gradle, .NET, Bun, Deno, Rythme y
Facile en un nodo; Ruby y PHP deben instalarse ahí, como en el servidor. Sus instancias
funcionan con el usuario del nodo, sin un servicio systemd para cada una.

## El Control Plane en varios servidores

Para que perder la máquina de `hostrixd` no pare ni la administración ni las
aplicaciones de los nodos: tres servidores (o cinco) tienen el mismo estado, **uno solo
dirige**, los demás esperan. Si se pierde, otro dirige en unos diez segundos.

| Servidores | Pérdidas soportadas |
| --- | --- |
| 1 o 2 | Ninguna: con dos, el que queda no distingue una pérdida de un corte, y espera |
| 3 | 1 |
| 5 | 2 |

1. Dé a los tres el **mismo `hostrix.toml`** y el mismo `hostrix.env`, y abra el puerto
   7444 entre ellos. En el primero, que puede tener ya sus datos, añada y reinicie
   hostrixd:

   ```toml
   [quorum]
   listen = "0.0.0.0:7444"
   name = "cloud-1"
   address = "cloud-1.example.com:7444"
   ```

2. Pídale el ticket de cada uno de los demás. Contiene una clave privada y se da **una
   sola vez**:

   ```bash
   hostrix quorum --add cloud-2 --address cloud-2.example.com:7444 --save cloud-2.json
   ```

3. En ese servidor, sin ningún dato, ponga el ticket (`install -m 0640 -g hostrix
   cloud-2.json /etc/hostrix/quorum.json`), borre las demás copias, escriba su `name` y su
   `address`, luego `ticket = "/etc/hostrix/quorum.json"`, y arranque hostrixd.
4. `hostrix quorum`, o la página **Regiones**, dice quién dirige, quién sigue y cuántos
   servidores más pueden perderse.

**A dónde enviar el tráfico.** Solo el que dirige responde en 80 y 443; los demás cierran
cada conexión al momento. Ponga delante un balanceador TCP que compruebe
`https://<dirección de HOSTRIX>/health/leader` (200 en el que dirige), o cambie el DNS.
Los nodos y las regiones lo encuentran solos: deles las tres direcciones, separadas por
comas (`HOSTRIX_NODE_CONTROL`, `[region] control`).

**Lo que se conserva.** Un cambio pedido por la API, el panel o la línea de comandos solo
se confirma cuando lo tiene una mayoría: sobrevive. Lo que HOSTRIX hace por sí mismo (el
final de un despliegue, los eventos, las medidas) sale cada segundo: el último puede
perderse. La base de datos, los secretos y las claves, los certificados y los plugins
están en cada servidor, y las compilaciones se copian allí unos segundos después; los
registros, las imágenes de contenedores y los volúmenes se quedan donde se hicieron.

> **Ejecute las aplicaciones en los nodos o en las regiones**, no en estos servidores:
> las de un servidor perdido se pierden con él. Las de los nodos siguen mientras nadie
> dirige; el servidor que toma el relevo las arranca otra vez, sin compilarlas, y les
> envía los visitantes. Si le falta una compilación, la rehace desde su commit.

**El que se pierde y luego vuelve** sigue a los demás: no retoma el mando por sí mismo.
Otro dirige en menos de veinte segundos. Un servidor congelado (una máquina virtual en
pausa, un disco bloqueado) deja de dirigir, y se para al despertar en vez de responder en
lugar del nuevo.

**Antes de parar el que dirige** (actualización, reinicio): `hostrix quorum --lead
cloud-2`. Parado por systemd, pasa el relevo por sí mismo. Actualice primero los que
esperan.

**Para quitar un servidor**: `hostrix quorum --remove cloud-3`. Para que vuelva, vacíe su
`/var/lib/hostrix` y añádalo de nuevo con un ticket nuevo.

**¿Los demás se han perdido para siempre?** El que queda espera, a propósito. Asegúrese de
que los demás están apagados y no volverán, y luego:

```bash
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --quorum-alone
systemctl start hostrixd
```

Sigue con lo que tiene, y sus órdenes pasan por delante de las de los servidores de antes.
Vacíe los demás antes de añadirlos de nuevo. Si se han perdido todos, restaure [una
copia](operations.md#copias-de-seguridad); las de la base de datos tienen una carpeta por
cada vez que un servidor dirigió (`leader-…`, la última es la buena).

## Máquinas virtuales

Para lo que no es una aplicación: un Linux propio, abierto por SSH, con sus procesadores,
su memoria y su disco. HOSTRIX usa QEMU y KVM; no escribe ningún hipervisor.

**Lo que hace falta**: `/dev/kvm` en el servidor. Un servidor dedicado lo tiene; un VPS solo
lo tiene si su proveedor permite la virtualización anidada (`ls /dev/kvm` lo dice). Después,
QEMU y passt, instalados por el instalador con `HOSTRIX_MACHINES=1`, o a mano:

```bash
apt install qemu-system-x86 qemu-utils passt      # Debian, Ubuntu (ARM64: qemu-system-arm qemu-efi-aarch64)
usermod -aG kvm hostrix
```

En `/etc/hostrix/hostrix.toml`, diga lo que las máquinas pueden tomar del servidor, todas
juntas, y deje el resto a las aplicaciones:

```toml
[compute]
enabled = true
cpus = 4
memory_mib = 8192
disk_mib = 102400
listen = "0.0.0.0"   # su SSH desde todas partes; 127.0.0.1: solo desde el servidor
```

y después `systemctl restart hostrix-machines hostrixd`. Con el cortafuegos de HOSTRIX, abra
también los puertos: `open_tcp = [42000]` para la primera máquina, 42001 para la segunda.

Luego, desde la página **Máquinas** o un terminal:

```bash
hostrix machines images
hostrix machines create web --image debian-13 --cpus 2 --memory 2048 --disk 20480 --key ~/.ssh/id_ed25519.pub
hostrix machines                       # su estado, y el comando ssh de cada una
hostrix machines resize web --memory 4096
hostrix machines stop web
hostrix machines usage web             # lo que toma del servidor ahora
hostrix machines console web           # cuando SSH no la abre; Ctrl-C para salir
hostrix machines snapshot web antes    # su disco, tal como está ahora
hostrix machines restore web antes --confirm web
hostrix machines remove web --confirm web
```

Lo que conviene saber:

- **Las imágenes** son las que publican las distribuciones (Debian, Ubuntu, AlmaLinux, Rocky
  Linux, Arch Linux), comprobadas con la suma que dan. Añada las suyas con
  `[[compute.images]]`.
- **Una máquina toma procesadores enteros**, y todas juntas nunca más de lo que da
  `[compute]`: sin sitio, una máquina espera, y lo dice. `PUT
  /v1/organizations/:org/capacity` limita una organización.
- **Una actualización de HOSTRIX no detiene ninguna máquina**: pertenecen a su propio
  servicio, `hostrix-machines`. Detener ese servicio, o el servidor, las apaga bien; arrancan
  de nuevo con él.
- **Salen a Internet; desde fuera, solo responde su SSH.** No alcanzan lo que escucha en el
  `127.0.0.1` del servidor, pero sí sus redes privadas, como él: dé máquinas solo a personas de
  confianza. Para un sitio en una máquina, use un túnel SSH, o una aplicación
  de HOSTRIX.
- **Sus discos se copian en otro lugar** cada día, si `[copies]` dice dónde:
  [Copias en otro lugar](storage.md#copias-en-otro-lugar). No están en la copia de seguridad del
  servidor. Siguen al servidor a [otro VPS](install.md#cambiar-de-vps), sin sus
  instantáneas, si tiene la misma arquitectura; `hostrixd` dice las que deja. Sin su disco, una máquina se declara
  fallida; nunca se rehace, vacía, en silencio.
- **La consola** muestra lo que la máquina dice al arrancar, y toma lo que escriba en ella.
  Para entrar hace falta una contraseña, y las imágenes no tienen ninguna: póngale una de
  antemano, por SSH (`sudo passwd debian`). Los últimos 64 KiB se guardan mientras `hostrixd`
  funciona; lo que se escribe nunca queda en el registro de auditoría.
- **Una instantánea** guarda el disco al lado del disco (cinco como máximo): para volver atrás
  tras una prueba, nunca una copia de seguridad, desaparece con la máquina. Tomada en marcha,
  es el disco de un servidor al que se le corta la corriente. Se rechaza si queda menos sitio
  del que el disco ya ocupa. Volver atrás corta la máquina, y lo que su disco contiene desde
  entonces se pierde.
- **Como microVM** (`microvm = true` en `[compute]`), no tienen ni bus PCI ni pantalla: menos
  QEMU que atacar desde dentro. Necesitan KVM y x86_64; probado solo con Debian 13.
- **Sin KVM, o para tener más sitio**, una máquina puede ser un servidor de un proveedor: vea
  más abajo.
- Probado de verdad con una máquina Debian 13, en un servidor Ubuntu 24.04 x86_64. Los demás
  sistemas, las demás imágenes y ARM64 aún no se han probado.

### Discos aparte

Lo que debe sobrevivir a una máquina va en un disco aparte: una máquina lo tiene, luego otra,
sin detenerse, y eliminarla no lo elimina. En la página **Máquinas**, o:

```bash
hostrix disks create data --size 20480 --machine web
hostrix disks                                  # cuáles hay, y dónde los encuentra su máquina
hostrix disks grow data --size 40960            # con su máquina en marcha o no
hostrix disks detach data                    # desmóntelo antes en la máquina
hostrix disks attach data other
hostrix disks snapshot data antes
hostrix disks remove data --confirm data
```

En la máquina, está en `/dev/disk/by-id/virtio-data`, vacío la primera vez:

```bash
sudo mkfs.ext4 /dev/disk/by-id/virtio-data
echo '/dev/disk/by-id/virtio-data /data ext4 defaults,nofail 0 2' | sudo tee -a /etc/fstab
sudo mkdir -p /data && sudo mount /data
```

- **Una sola máquina a la vez**: un disco pasa a otra cuando la primera lo ha soltado. Una
  máquina tiene cuatro como máximo, además del suyo.
- **Crece en marcha**; amplíe después su sistema de archivos en la máquina
  (`sudo resize2fs /dev/disk/by-id/virtio-data`).
- **Sus instantáneas** solo ocupan lo que cambia después. Para volver a una, detenga su máquina
  o desconéctelo. Como él, se quedan en este servidor: no son una copia de seguridad;
  sus [copias en otro lugar](storage.md#copias-en-otro-lugar) sí lo son.
- **Una microVM** toma y suelta sus discos al reiniciarse.
- Está en el mismo servidor que su máquina, toma su parte de lo que da `[compute]`, cuenta en
  lo que la organización puede tener, y sigue al servidor a
  [otro VPS](install.md#cambiar-de-vps), sea cual sea su arquitectura, sin sus instantáneas.
  Las máquinas de un proveedor no tienen.

### Redes privadas

Las máquinas de una misma red se alcanzan por su dirección y por su nombre, lejos de
internet, sea cual sea su sistema. En la página **Máquinas**, o:

```bash
hostrix networks create office 10.1.0.0/16
hostrix networks group office data                    # quién puede hablar con quién
hostrix networks allow office data tcp:5432 --with group:default
hostrix networks join office web
hostrix networks join office db --group data          # en marcha o no
hostrix networks check office web db tcp:22           # qué lo rechaza, si algo lo hace
hostrix networks show office
```

Desde `web`, la otra es `db.internal`: `psql -h db.internal`.

- **Las direcciones** las elige usted (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16,
  100.64.0.0/10). Cada máquina conserva la suya, dada por HOSTRIX o pedida
  (`--address`). `hostrix networks subnet` las reparte.
- **Los grupos** dicen qué entra y qué sale; las respuestas pasan siempre. En `default`,
  entra toda la red, y nada más. Una regla retirada
  detiene lo que está en curso.
- **Una ruta** lleva a direcciones más allá, por una de las máquinas
  (`hostrix networks route office 192.168.7.0/24 gate`): una VPN suya, por ejemplo.
- **Una entrada** deja venir de fuera: un puerto del servidor, y una máquina o un grupo
  detrás (`hostrix networks open office web 0.0.0.0:20080 80 --to group:web`). Cada una
  tiene su turno, las que ya no responden quedan aparte hasta que lo hagan; `--from` dice
  quién puede entrar, `--udp` es para UDP. Las máquinas ven la dirección de su router, no
  la del visitante. Diga primero dónde puede haber entradas: `entrances` en
  [`[compute]`](configuration.md#compute), y abra los puertos en el cortafuegos. Una
  dirección más, dada por su proveedor, funciona igual: `203.0.113.5:80`.
  Lo que lleva no se lee: HTTPS es asunto de las máquinas.
- **Más nombres**: `hostrix networks name office api group:web` da `api.internal`, todas las
  máquinas del grupo por turno; `api.example.com` también vale, y entonces es ese solo para
  las máquinas de la red.
- **Dos redes nunca se encuentran**, de la misma organización o no, y pueden tener las
  mismas direcciones. Una máquina no puede tomar ni la dirección ni el nombre de otra.
  Está en una sola red a la vez.
- **Internet sigue en su otra tarjeta**: la red privada no lleva nada allí. Es IPv4, sin
  difusión.
- HOSTRIX lleva los paquetes él mismo, sin privilegios ni reglas en el núcleo: toma algo
  del procesador cuando pasa mucho. Mientras `hostrixd` se reinicia, las máquinas vuelven a
  enviar lo perdido; nada se corta.
- Las máquinas de un proveedor no están en ella.
- Probado de verdad entre dos máquinas Debian 13, Ubuntu 24.04 y AlmaLinux 10, en x86_64,
  sin KVM: su velocidad en un servidor real aún no está medida.

### Desde un teléfono, o desde otra región

Un teléfono, un ordenador u otra red entra en una red privada por WireGuard, desde
cualquier lugar. Diga primero dónde se encuentra este servidor, en
[`[compute]`](configuration.md#compute), y abra ese puerto en el cortafuegos, **en UDP**:

```toml
[compute]
vpn = "cloud.example.com:51820"
```

```bash
hostrix networks device office phone              # un código que el teléfono escanea
hostrix networks device office laptop --file laptop.conf
hostrix networks unlink office phone              # perdido: fuera al instante
```

- En la página **Máquinas**, « Dejar entrar un dispositivo » muestra el mismo código, y
  guarda el archivo cuando el teléfono es el que tiene en la mano. La aplicación que hay que
  instalar es WireGuard misma.
- **La clave del dispositivo se hace aquí, se muestra una vez y no se guarda en ninguna
  parte.** La que un dispositivo hizo se queda en él: dé lo que lo identifica con `--key`.
- El dispositivo es un miembro como los demás: una dirección, un nombre (`phone.internal`),
  grupos. Las reglas valen para él, en ambos sentidos. Solo la red pasa por la VPN, no el
  resto de su internet.
- **Dos regiones, dos servidores**: cada uno dice lo que es, y aprende lo que es el otro.
  Nada de ello es un secreto.

  ```bash
  paris$ hostrix networks link office             # dice qué escribir en Tokio
  tokyo$ hostrix networks link office paris 'CLAVE@paris.example.com:51820/10.1.0.0/16'
  ```

  Luego lo mismo de Tokio a París. Las dos redes tienen direcciones diferentes. Las máquinas
  se alcanzan por dirección en cuanto las reglas dejan entrar la otra red:
  `hostrix networks allow office default tcp:5432 --with 10.1.0.0/16`. Para un nombre, dé uno
  a la dirección: `hostrix networks name office db-paris 10.1.0.3`. Cada región guarda sus
  reglas, y sigue sola cuando la otra no está.
- Las máquinas aprenden una ruta nueva en dos minutos como máximo.
- Las claves siguen al servidor cuando se muda; si su nombre no cambia, los dispositivos no
  notan nada.
- Probado con el WireGuard de sus autores, y entre dos redes, en una misma máquina; nunca
  todavía con un teléfono en mano, ni entre dos servidores alejados.

### Máquinas en un proveedor

HOSTRIX también puede pedir un servidor a un proveedor y ocuparse de él como de los demás: la
misma página, los mismos comandos. El que conoce es Hetzner Cloud.

```toml
[compute.providers.cloud]
kind = "hetzner"
location = "fsn1"
cpus = 8
memory_mib = 16384
disk_mib = 163840
```

Su token (de un proyecto aparte, con permiso de escritura) va en `/etc/hostrix/hostrix.env`:
`HOSTRIX_COMPUTE__PROVIDERS__CLOUD__TOKEN=…`. Con `cpus = 0` en `[compute]`, no se crea
ninguna máquina en este servidor: no necesita KVM ni QEMU. Después:

```bash
hostrix machines hosts
hostrix machines create web --host cloud --image debian-13 --cpus 2 --memory 4096 --disk 40960 --key ~/.ssh/id_ed25519.pub
```

- **Paga cada una al proveedor hasta que se elimina, incluso detenida.** Por eso una máquina
  solo va allí si se le nombra, y si la persona puede cambiar los ajustes
  (`manage_settings`); todas juntas quedan dentro de lo que permite la sección.
- El proveedor tiene sus propios tamaños: HOSTRIX toma el más barato que tiene lo que pide,
  así que la máquina puede tener más.
- Una máquina cuyo disco creció no puede volver a una más pequeña: es la regla del proveedor.
- Su SSH responde en el puerto 22 de su propia dirección, desde todas partes: HOSTRIX no pone
  ningún cortafuegos delante.
- Sus imágenes son las del proveedor. Las suyas (`[[compute.images]]`) y Arch Linux no están.
- Escrito según la API que publica el proveedor y probado contra una copia; aún no se ha
  probado con una cuenta real. Empiece por una máquina pequeña, y mire su consola.
