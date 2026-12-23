# Arquitectura

Lo que funciona en un servidor, quién puede hacer qué, y lo que pasa con un push.
Para los crates y las reglas del código, vea
[ARCHITECTURE.md](../ARCHITECTURE.md) (en inglés).

```
 GitHub ──push──▶ hostrixd ───────────────────────────────┐
                  │ detect → build (sandbox) → artifact    │
 visitor ─443──▶  │ proxy ─▶ instances (native or Docker)  │
                  │ database · secrets · backups           │
 dashboard,       │ monitor → repair → alerts ─▶ plugins   │
 CLI, SDK ─API─▶  └───────┬───────────────────────┬────────┘
                          │ socket                │ mutual TLS
                    hostrix-agent (root)     hostrix-node (others)
```

## Los programas

| Programa | Funciona como | Lo que hace |
| --- | --- | --- |
| `hostrixd` | `hostrix`, sin privilegios | Todo HOSTRIX: la API, el panel, el proxy, los builds, los despliegues, la vigilancia, las copias |
| `hostrix-agent` | root, pocas capacidades | Solo lo que exige root: el cortafuegos, los bloqueos, los servicios systemd de las aplicaciones, las actualizaciones |
| `hostrix-node` | `hostrix`, sin privilegios | En [otra máquina](servers.md): llama a hostrixd, y no escucha en nada |
| `hostrix` | usted | La [línea de comandos](cli.md), en su ordenador |

Dos partes en hostrixd, que solo se hablan por una interfaz: el **Control Plane**
decide (API, base de datos, despliegues), el **Data Plane** hace funcionar las
instancias (puertos, procesos, contenedores, salud).

## Los seis planos

| Plano | Lo que hace |
| --- | --- |
| Control global | Las organizaciones, los proyectos, las regiones, las cuotas: lo que vale en todas partes |
| Control regional | Los despliegues, los nodos, las reparaciones de una región |
| Seguridad | Las cuentas, los derechos, los secretos, el aislamiento |
| Cómputo | Lo que construye y ejecuta las aplicaciones |
| Datos | La base de datos, los volúmenes, las copias de seguridad |
| Red y borde | El proxy, los dominios, los certificados, el cortafuegos |

**Un solo servidor basta**: los seis funcionan juntos en él. Es por sí solo la
región `local`, con la zona `local-a`, creadas en el primer arranque: no hay nada
que ajustar, y las aplicaciones que ya están no tienen nada que cambiar.

Una regla los sostiene, comprobada en cada cambio del código: nada de lo que sirve
depende de lo que decide. Perder un control no detiene, pues, una aplicación
desplegada.

## Regiones, zonas y recursos

Una **región** es un lugar, una **zona** una parte de él que falla por sí sola. Se
crean en la página **Regiones** del panel o con la [API](api.md) (`/v1/regions`), y
`PUT /v1/nodes/:name/zone` dice dónde está un nodo. Una aplicación [elige sus
regiones, sus países y lo que separa sus
instancias](servers.md#elegir-la-región-y-el-país-y-separar-las-instancias).

HOSTRIX sigue una región por sus nodos: `degraded` cuando algunos ya no responden,
`unreachable` cuando ninguno responde, `active` en cuanto vuelven. Cada cambio es un
evento (`region_changed`).

## Lo que garantiza la base de datos

Todo lo que HOSTRIX sabe está en NUAGE, una base de datos cifrada dentro de `hostrixd`.
Unas pruebas lo comprueban en cada cambio del código:

- **Todo o nada**: lo que escribe una transacción se ve entero o no se ve, aunque el
  servidor se corte en medio.
- **Una tras otra**: una transacción que leyó una tabla cambiada desde entonces se
  rechaza y se rehace. Dos decisiones que se contradicen nunca pasan las dos.
- **Confirmado quiere decir guardado**: nada se confirma, ni siquiera se muestra, antes
  de estar en el disco.
- **Una copia de seguridad es un instante de la base**: puede ir con retraso, nunca ser
  incoherente.
- **Un solo `hostrixd` a la vez** abre la base; un segundo se rechaza.

Un límite: por sí solo, NUAGE no distingue dos copias de la misma base. Un servidor restaurado en otro sitio **mientras el antiguo sigue en
marcha** haría perder, sin decirlo, lo que uno de los dos confirmó. Pare siempre el
servidor antiguo antes de restaurar su copia en otro.

## El Control Plane en varios servidores

NUAGE escribe en un solo servidor. En varios ([cómo
hacerlo](servers.md#el-control-plane-en-varios-servidores)), los servidores eligen el que
abre la base de datos (Raft, con TLS mutuo); su registro y sus claves van a todos, y un
cambio solo se confirma cuando lo tiene una mayoría.

- **Nunca dos que dirigen**: el que ya no oye a una mayoría se para al momento, al menos
  un segundo antes de que otro pueda ser elegido. Todas sus tareas se paran con él.
- **Cada uno tiene un número**, mayor que los de antes. Los nodos y las regiones lo
  recuerdan en su disco, y no obedecen a un servidor con uno menor, aunque vuelva de una
  larga pausa.
- **El elegido parte de lo que tiene la mayoría**, nunca de su propia copia: lo que el
  anterior no había confirmado no vuelve.
- **Las compilaciones** van aparte, copiadas por los servidores que esperan y
  comprobadas con su SHA-256: los archivos grandes no retrasan lo que se confirma.
- Unas pruebas cortan, retrasan, pierden y reinician servidores al azar y comprueban
  estas reglas; tres `hostrixd` reales y un nodo hacen todo el recorrido en cada cambio
  del código.

## Las regiones que viven solas

Una región puede ser un HOSTRIX completo, unido a un servidor **global** ([cómo
hacerlo](servers.md#un-servidor-completo-por-región)). Es ella la que se conecta, con TLS
1.3 mutuo; cada mensaje va además firmado, numerado y fechado, así que ni se cambia ni
se repite. Su certificado no sirve para un nodo, ni el de un nodo para una región; se
renueva por el enlace antes de su fin.

Lo que la región ejecuta es lo que vale: el servidor global guarda lo último que dijo,
y nunca la corrige por sí mismo. Una orden dice el commit que servía cuando se decidió;
si la región cambió entretanto, la rechaza y lo dice. No envía ningún secreto, ninguna
variable ni ninguna línea de registro.

Todo lo que gestiona la nube sigue un mismo modelo: un identificador (UUID v7) que
dice qué es (`reg_…`, `vol_…`), una organización, un estado, una versión, y quién lo
creó y lo cambió.

- **Repetir no tiene riesgo**: con una cabecera `Idempotency-Key`, una petición
  enviada dos veces se hace una sola vez. La clave se guarda siete días.
- **Un conflicto se ve**: con `version`, una petición se rechaza (409) si alguien
  cambió el recurso mientras tanto.
- **Una cuota se cumple**, incluso con varias peticiones a la vez:
  `PUT /v1/organizations/:org/capacity` limita el procesador, la memoria, el disco
  y el número de cada recurso de la nube. Los límites de aplicaciones, proyectos y
  miembros siguen en `/quotas`.

## De un push a una release

1. GitHub llama a `/webhooks/github`; se comprueba su firma y el despliegue
   entra en la cola.
2. Se obtiene el commit, se detecta el tipo de proyecto y sus necesidades se
   comparan con lo configurado.
3. Se construye en un entorno aislado: ningún secreto salvo los de los builds,
   procesador, memoria y tiempo limitados.
4. El resultado es un artefacto, guardado con su huella: el mismo commit no se
   construye dos veces, y volver atrás no construye nada.
5. Nuevas instancias arrancan junto a las que sirven, y deben responder.
6. El proxy pasa de unas a otras de golpe, o por pasos (canario); las anteriores
   terminan sus peticiones y se paran.
7. Al primer fallo, nada cambia para los visitantes.

## Lo que se guarda, y dónde

| Dónde | Qué |
| --- | --- |
| `/etc/hostrix` | La configuración y sus secretos: suyos, nunca reescritos |
| `/var/lib/hostrix/db` | La base de datos, cifrada: aplicaciones, usuarios, releases, registro de auditoría |
| `/var/lib/hostrix/secrets` | Las claves: sin ellas no se leen ni la base ni los secretos |
| `/var/lib/hostrix/volumes` | Los archivos de las aplicaciones |
| `/var/lib/hostrix/backups` | Las copias de este servidor, que conviene enviar también a otra parte |
| `/var/lib/hostrix/plugins` | Los paquetes de los plugins, y lo que se aprobó |

Los builds, los repositorios y los artefactos se rehacen a partir de los commits.

## En qué se confía

- **En las aplicaciones**, no: cada una está limitada, apartada de los archivos
  de HOSTRIX y, si se pide, de las demás ([cómo](operations.md#aplicaciones-separadas)).
- **En un build**, no: ejecuta el código de sus dependencias, en un entorno
  aislado.
- **En un plugin**, no: firmado, aprobado, en un entorno aislado sin red
  ([cómo](operations.md#plugins)).
- **Un nodo** se reconoce por su certificado, y puede revocarse; solo acepta
  actualizaciones firmadas por una clave de las versiones.
- **Un usuario** tiene un rol, en el servidor, una organización o una aplicación
  ([cuáles](operations.md#usuarios-y-seguridad)); lo que hace queda en el registro de
  auditoría.
