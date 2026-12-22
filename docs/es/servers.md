# Varios servidores

Dos maneras, que hoy no hacen lo mismo:

| | Lo que da |
| --- | --- |
| **Servidores en paralelo** | Cada uno con su HOSTRIX, sus aplicaciones, sus copias; una línea de comandos y un teléfono para todos |
| **Un clúster** | Un HOSTRIX que conoce otras máquinas, las vigila y las actualiza. **Todavía no despliega en ellas** |

> **Cómo está el clúster.** Las instancias de las aplicaciones funcionan todas en
> la máquina de `hostrixd`. Un nodo se une, se le sigue, dice lo que podría
> tomar, se actualiza; no se le envía ningún despliegue, y el proxy no le envía
> ninguna petición. Perder la máquina de `hostrixd` para las aplicaciones: para
> estar preparado, [copias enviadas a otra parte](operations.md#copias-de-seguridad) y un
> servidor donde restaurarlas.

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
| Decir lo que es | `hostrix api PUT /v1/nodes/node-1/labels --data '{"labels":{"region":"eu"}}'` |
| Revocarlo, para siempre | `hostrix api DELETE /v1/nodes/node-1` |

Un nodo en silencio durante 30 segundos está perdido: una alerta lo dice. Las
[actualizaciones](operations.md#actualizaciones) toman los nodos uno a uno, antes
que el servidor. Ajustes: [`[cluster]`](configuration.md#cluster).
