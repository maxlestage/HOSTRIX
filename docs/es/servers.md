# Varios servidores

Dos maneras, para dos necesidades:

| | Lo que da |
| --- | --- |
| **Servidores en paralelo** | Cada uno con su HOSTRIX, sus aplicaciones, sus copias; una línea de comandos y un teléfono para todos |
| **Un clúster** | Un HOSTRIX que ejecuta aplicaciones también en otras máquinas, las vigila y las actualiza |

> **Lo que un clúster no es.** El proxy, la base de datos y las compilaciones se
> quedan en la máquina de `hostrixd`: perder un nodo mueve sus instancias, perder
> esa máquina para los sitios. Para estar preparado, [copias enviadas a otra
> parte](operations.md#copias-de-seguridad) y un servidor donde restaurarlas.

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

En el servidor, en `hostrix.toml`, y luego reinicie hostrixd y haga
`systemctl reload hostrix-agent`:

```toml
[cluster]
listen = "0.0.0.0:7443"

[firewall]
open_tcp = [7443]
```

1. Registre la máquina. La respuesta se da **una sola vez** y contiene sus
   claves:

   ```sh
   hostrix api POST /v1/nodes --data '{"name":"node-1"}' > node.json
   ```
2. En la máquina, de la misma arquitectura, con `hostrix-node` y su servicio
   sacados del archivo de HOSTRIX, como root:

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
3. `hostrix nodes` dice `online`.

No abre ningún puerto: llama al servidor, con TLS mutuo, y se reconecta solo.

| Para | Comando |
| --- | --- |
| Apartarlo, antes de una parada | `hostrix api POST /v1/nodes/node-1/drain` |
| Recuperarlo, también tras una pérdida | `hostrix api POST /v1/nodes/node-1/reintegrate` |
| Decir lo que es | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"disk":"nvme"}}'` |
| Revocarlo, para siempre | `hostrix api DELETE /v1/nodes/node-1` |

Un nodo en silencio durante 30 segundos está perdido: una alerta lo dice. Las
[actualizaciones](operations.md#actualizaciones) toman los nodos uno a uno, antes
que el servidor. Ajustes: [`[cluster]`](configuration.md#cluster).

### Una aplicación en los nodos

Su `hostrix.toml` lo pide; sin esto, se queda en el servidor:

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

**Lo que se queda en el servidor**: las aplicaciones en contenedor (y por tanto sus
volúmenes), cuya imagen solo está ahí.

**Con lo que una aplicación no debe contar**, en un nodo: `localhost`. Una base de
datos u otra aplicación del servidor no está ahí; las direcciones internas de las
aplicaciones (`HOSTRIX_SERVICE_…`) son las del servidor. Dele una dirección que el nodo
alcance. HOSTRIX instala solo Node.js, Go, Rythme y Facile en un nodo; Python,
Ruby, PHP, Java y .NET deben instalarse ahí, como en el servidor. Sus instancias
funcionan con el usuario del nodo, sin un servicio systemd para cada una.
