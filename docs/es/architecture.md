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
