# La línea de comandos

`hostrix` es HOSTRIX desde un terminal o un script. Habla con la
[API](api.md) como cualquier otro cliente, con los permisos de la cuenta que
inició sesión.

[English](../en/cli.md) · [Français](../fr/cli.md)

```sh
hostrix login https://hostrix.example.com   # pide el correo y la contraseña
hostrix apps
hostrix create shop --repository you/shop --branch main
hostrix create blog --image ghost:5           # una imagen ya construida, sin repositorio; `hostrix image blog ghost:6`
hostrix send shop --create                  # esta carpeta, sin repositorio; `hostrix send shop site.zip`
hostrix deploy shop --wait                  # sale con 1 si el despliegue falla
hostrix logs shop -f --grep error
hostrix rollback shop
hostrix call shop /report                   # pedido, sin esperar
hostrix run shop python manage.py migrate   # una vez, y dice lo que escribió
hostrix hook shop                           # una dirección que otro servicio llama para desplegarla
hostrix lock shop                           # entra quien tiene su contraseña; `hostrix unlock shop`
hostrix close shop                          # sus visitantes leen un mensaje; `hostrix open shop`
hostrix status                              # sale con 1 si algo es crítico
hostrix doctor
```

## Obtenerla

El instalador pone `hostrix` en el servidor (`/usr/local/bin`), y las
actualizaciones lo mantienen en la misma versión. En otro Linux (x86_64 o
ARM64), cópielo allí desde el archivo de la release; en otro sistema,
constrúyalo desde el repositorio: `cargo install --path apps/hostrix-cli`.

## Iniciar sesión

`hostrix login <dirección>` pide el correo y la contraseña (y el código de la
aplicación de autenticación, con la autenticación en dos pasos), crea un token
de API para este ordenador, válido 90 días (`--valid-days`), y solo guarda ese
token: la contraseña no se guarda, y nunca pasa por la línea de comandos. En
un script, la contraseña se lee de `HOSTRIX_PASSWORD`, o un token creado antes
se lee por la entrada: `hostrix login <dirección> --token-stdin`.

Volver a iniciar sesión en un servidor ya conocido reemplaza su token.
`hostrix logout` revoca ese token en el servidor y olvida el servidor.

Los servidores se guardan en `~/.config/hostrix/config.toml` (o bajo
`$XDG_CONFIG_HOME`; `--config <archivo>` para otro), legible solo por usted.
Una dirección en `http://` se rechaza, pues el token cruzaría la red en
claro; `--insecure` la acepta, para una red privada.

## Varios servidores

Cada `login` se guarda con un nombre: el host de la dirección, o `--name`.

| Comando | Qué hace |
| --- | --- |
| `hostrix servers` | Los servidores conocidos, el actual marcado con `*` (nunca sus tokens) |
| `hostrix use <nombre>` | Los comandos siguientes van a ese servidor |
| `hostrix --server <nombre> …` | Este comando va a ese servidor |

Sin archivo, como en CI, `HOSTRIX_API_URL` y `HOSTRIX_API_TOKEN` designan el
servidor; `--server` gana sobre ellos.

## Comandos

| Comando | Qué hace |
| --- | --- |
| `whoami` | La cuenta por la que el servidor le toma |
| `apps`, `app <app>` | Las aplicaciones; una sola con sus entornos y dominios |
| `create <nombre>`, `set <app>`, `delete <app> --confirm <nombre>` | Crea, cambia, elimina una aplicación |
| `deploy <app> [--env] [--commit] [--wait]` | Despliega; `--wait` lo sigue hasta el final |
| `deployments <app>`, `releases <app>` | Lo que se desplegó, y las versiones guardadas |
| `rollback <app> [--version] [--force]` | Vuelve a la release anterior, o a una versión |
| `restart <app>`, `scale <app> [--instances] [--memory-mib] [--cpu-millis]` | Reinicia; cambia el tamaño |
| `logs <app> [-f] [--grep] [--instance] [--limit]` | Las líneas escritas; `-f` sigue con las nuevas |
| `logs-to [<dirección>] [--app] [--header NOMBRE=VALOR] [--remove]` | A dónde se [envían los registros a medida que se escriben](apps.md#registros-enviados-a-otro-lugar), fuera del servidor: los de una aplicación, o de todas; `--header NOMBRE` pide el valor |
| `env <app> [--env\|--project] [set\|unset\|import\|apply]` | Las [variables](apps.md#variables) de una aplicación: `set NOMBRE=valor` (`set NOMBRE` la pide), `unset NOMBRE`, `import <archivo>`; `--apply` vuelve a desplegar con ellas; `--project`: las que su proyecto da a todas sus aplicaciones |
| `domains <app> [add\|verify\|forward\|remove <dominio>]` | Los dominios de una aplicación |
| `triggers <app>`, `executions <app> [--state ESTADO] [--source ORIGEN] [--name NOMBRE] [--limit N]`, `executions <app> show\|retry\|cancel ID` | [Lo que llama a una aplicación sin visitante](apps.md#llamadas-sin-visitante): sus colas, sus eventos, sus horarios, sus flujos; qué fue de cada llamada, reintentar una, parar una |
| `backups <app> [now\|policy\|off]` | Las copias propias de una aplicación: su política y las conservadas; una ahora; la frecuencia, lo que se conserva y dónde |
| `backups <app> check [<nombre>]` | Una de ellas (la última) restaurada aparte, para saber que se puede |
| `backups <app> restorable`, `backups <app> restore <nombre> --confirm <app>` | Las copias desde las que se puede restaurar; sus volúmenes traídos de vuelta, o uno (`--volume`), copiando primero lo que sustituyen |
| `volumes <app> [take NOMBRE [--to ARCHIVO]]` | Sus [volúmenes](apps.md#volúmenes) y lo que contienen; `take` escribe todo lo que contiene uno en un solo archivo, `APP-NOMBRE.tar.gz` aquí salvo que diga dónde |
| `recovery [<app>] [--rpo <horas>] [--rto <minutos>]` | Lo que se perdería y lo que tarda una restauración, medidos frente a los objetivos; fija los de una aplicación (`--as-server` los olvida) |
| `tokens [create NOMBRE [--role ROL] [--app APP] [--env ENV] [--org ORG] [--project PROYECTO] [--days N] \| revoke ID]` | Sus tokens de API, [limitados](operations.md#programas-tokens-limitados-reglas-de-acceso) si usted lo dice |
| `service-accounts [create \| show \| set \| delete \| add-key \| revoke-key \| trust \| distrust]` | Los [programas](operations.md#programas-tokens-limitados-reglas-de-acceso) que actúan solos, sus claves, y los que no las necesitan |
| `exchange <cuenta>` | Una clave de una hora para la CI que prueba quién es |
| `access-rules [set NOMBRE … \| enable NOMBRE [--off] \| delete NOMBRE]` | Lo que se pide además de un rol: desde dónde, a qué horas, con un segundo factor |
| `keys [rotate secrets \| rotate identities \| rotate nodes [--leave] \| forget --yes]` | Las [claves del servidor](operations.md#las-claves-del-servidor): lo que protege cada una, su edad, y su reemplazo |
| `audit [--action A] [--region [SERVER]] [--before N] [--limit N]`, `audit --collection` | El [registro de auditoría](operations.md#el-registro-de-auditoría): quién hizo qué; los [recogidos de las regiones](operations.md#un-solo-lugar-para-todos-los-registros); hasta dónde se recogieron y enviaron |
| `anomalies [--all] [--expected NUMBER]` | [Lo que las personas y los programas nunca hacen](operations.md#lo-que-es-inusual), según el registro de auditoría; `--all` con lo que estaba previsto, `--expected` para decir que una lo estaba |
| `security-incidents [NUMBER] [--all]` | Los [incidentes de seguridad](operations.md#un-incidente-de-seguridad): uno con su número, `open TÍTULO [--account E-MAIL]`, `approve`, `refuse` o `undo` una medida, `close NÚMERO CAUSA`; `--all` con los que han terminado |
| `consumption [--org ORG] [--month MES \| --from DÍA [--to DÍA]] [--days]` | [Lo que se consumió](billing.md#lo-que-se-consumió), cosa por cosa o, con `--days`, día a día |
| `billing bill ORG [--month MES]`, `billing bills ORG [--months N]`, `billing budget ORG IMPORTE\|none` | [Lo que paga una organización](billing.md#lo-que-cuesta), adónde va el mes, y su presupuesto |
| `billing settings`, `billing prices\|set-prices\|drop-prices`, `billing plans\|set-plan\|drop-plan` | Quién factura, [los precios](billing.md#lo-que-cuesta) y los planes |
| `billing show\|subscribe\|discount\|credit\|take-credit ORG …` | [Su plan, su descuento, sus créditos](billing.md#planes-créditos-y-descuentos) |
| `billing close MES`, `billing invoices`, `billing invoice NÚMERO [--org ORG] [--format FORMATO]`, `billing check` | [Las facturas](billing.md#facturas), y [si las cuentas cuadran](billing.md#si-las-cuentas-cuadran) |
| `recommendations [NÚMERO] [--all]`, `recommendations approve NÚMERO --as CONDICIONES`, `recommendations refuse NÚMERO [--note TEXTO]` | [Lo que podría ir mejor](advice.md), y la respuesta dada |
| `forecast APP [--env ENV]` | [Hacia dónde van su memoria y su CPU](advice.md#hacia-dónde-van-las-necesidades) |
| `estimate APP [--env ENV] [--instances N] [--memory-mib N] [--cpu-millis N]` | [Lo que costaría](advice.md#el-coste-antes-de-desplegar), y si hay sitio; termina con 1 si no lo hay |
| `simulate [--lose NODO\|region:REGIÓN] [--add NÚMEROxMIB/MILÉSIMAS [--label NOMBRE=VALOR]] [--place NÚMEROxMIB/MILÉSIMAS [--region REGIÓN]]` | [Lo que cambiaría un nodo perdido o añadido](advice.md#si-se-perdiera-un-nodo); termina con 1 cuando algo no tendría lugar |
| `compliance [--look]` | Lo que [la instalación se exige](operations.md#lo-que-la-instalación-se-exige), y quién no lo cumple; sale con 1 cuando una regla no se cumple |
| `vulnerabilities [APP \| look APP \| accept APP NAME --reason WHY [--days N] \| refuse APP NAME]` | Las [vulnerabilidades](operations.md#lo-que-se-ejecuta-bibliotecas-vulnerabilidades-procedencia) conocidas de lo que ejecutan las aplicaciones; `accept` vive con una por un tiempo |
| `sbom APP [--build BUILD]` | De qué está hecho el build en producción, u otro (CycloneDX) |
| `provenance APP [--build BUILD]`, `provenance --key` | Lo que lo hizo, firmado (SLSA); `--key`: la clave pública que lo comprueba |
| `edge <app>`, `purge <app> [--path] [--prefix] [--tag]` | [Lo que responde delante de una aplicación](apps.md#delante-de-la-aplicación); vacía su caché, en todas partes |
| `edges` | Los nodos que responden a los visitantes cercanos |
| `status`, `incidents [--app] [--open]`, `nodes`, `regions [--drain R] [--reintegrate R]` | El estado del servidor, lo que fue mal, el clúster, sus regiones y sus máquinas |
| `incident NÚMERO [take\|release\|note TEXTO]`, `approvals` | Un incidente entero: quién se ocupa, lo que se dijo y se hizo; lo que espera su respuesta |
| `clusters [NOMBRE] [--register REGIÓN --save ARCHIVO] [--deploy APP] [--restart APP] [--scale APP --instances N] [--cancel ORDEN] [--remove]`, `clusters --uplink` | Los servidores de las otras regiones, lo que ejecutan y lo que se les pide; el enlace de este servidor con uno global |
| `machines [--org ORG] [images \| hosts \| create NOMBRE --image IMAGEN --key ARCHIVO [--host HOST] \| start \| stop \| restart \| retry \| resize \| usage \| console \| snapshot \| snapshots \| restore \| forget \| remove NOMBRE]` | Las máquinas virtuales: su estado y cómo abrirlas; crea una, la arranca, la detiene, cambia su tamaño, muestra su consola, guarda su disco tal cual y lo devuelve, la elimina |
| `disks [--org ORG] [create NOMBRE --size MIB [--machine M] \| attach NOMBRE MÁQUINA \| detach \| grow \| retry \| snapshot \| snapshots \| restore \| forget \| remove NOMBRE]` | Los discos aparte de las máquinas virtuales: crea uno, lo da a una máquina, lo recupera, lo amplía, lo guarda tal cual y lo devuelve, lo elimina |
| `networks [--org ORG] [create NOMBRE DIRECCIONES \| show \| join NOMBRE MÁQUINA [--subnet S] [--address A] [--group G] \| leave \| subnet NOMBRE SUBRED [DIRECCIONES] \| group NOMBRE GRUPO [--remove] \| allow NOMBRE GRUPO QUÉ [--with QUIÉN] [--out] \| revoke \| route NOMBRE HACIA [MÁQUINA] \| open NOMBRE ENTRADA DIRECCIÓN:PUERTO PUERTO --to QUIÉN [--udp] [--from DIRECCIONES] \| close \| name NOMBRE LLAMADO [QUIÉN] \| device NOMBRE DISPOSITIVO [--key CLAVE] [--route DIRECCIONES] [--group G] [--file ARCHIVO] \| link NOMBRE [OTRA ENLACE] \| unlink NOMBRE OTRA \| check NOMBRE DE A QUÉ \| remove NOMBRE]` | Las [redes privadas](servers.md#redes-privadas) de las máquinas virtuales: crea una, mete una máquina, dice quién puede hablar con quién, y qué lo rechaza, abre entradas desde fuera, da nombres, deja entrar teléfonos, ordenadores y otras redes por WireGuard |
| `services [--org ORG] [catalog [--refresh] \| read SERVICIO \| install SERVICIO [NOMBRE] [--project PROYECTO] [--version VERSIÓN] [--set NOMBRE=VALOR] [--accept HUELLA] \| install-all QUÉ NOMBRE \| show NOMBRE \| update NOMBRE [--version VERSIÓN] [--accept HUELLA] \| rollback NOMBRE [--data --confirm NOMBRE] \| retry NOMBRE \| remove NOMBRE [--keep-data] --confirm NOMBRE]` | Los [servicios](services.md) instalados con un clic: lo que hay, lo que haría uno, lo instala con su base, le da una versión siguiente, vuelve atrás, lo quita todo |
| `service check CARPETA`, `service publish CARPETA --to CARPETA` | Para [publicar uno](services.md#publicar-uno), firmado |
| `databases [--org ORG] [engines \| create NOMBRE MOTOR[:VERSIÓN] [--memory MIB] [--disk MIB] [--app APP] \| show \| give NOMBRE APP [--secret NOMBRE] [--environment ENV] \| take-back NOMBRE APP \| address \| new-password \| resize \| start \| stop \| restart \| retry \| export NOMBRE [--to ARCHIVO] \| import NOMBRE \| copy NOMBRE COPIA \| backups \| backup \| restore NOMBRE [--at FECHA] --confirm NOMBRE \| update NOMBRE [VERSIÓN] \| standbys NOMBRE CANTIDAD \| switch NOMBRE [SERVIDOR] \| remove NOMBRE]` | Las [bases de datos](storage.md#bases-de-datos): PostgreSQL, MariaDB, MySQL, Valkey y Redis; crea una, la da a una aplicación, muestra lo que ocupa y su dirección, cambia su contraseña, la repone como en cualquier segundo, le da una versión más reciente, mantiene una copia que la sigue en otro servidor y le hace tomar su lugar, la elimina |
| `copies [--org ORG] [show NOMBRE \| now NOMBRE \| restore NOMBRE [--at FECHA] [--into DISCO] --confirm NOMBRE]` | Los discos, los buckets y las bases copiados en otro lugar: de cuándo, y dónde; hace una copia ahora, repone una |
| `buckets [--org ORG] [create NOMBRE \| change NOMBRE \| remove NOMBRE \| list BUCKET [PREFIJO] \| put ARCHIVO BUCKET [CLAVE] \| get BUCKET CLAVE [ARCHIVO] \| delete BUCKET CLAVE \| link BUCKET CLAVE \| keys \| add-key NOMBRE [--bucket BUCKET] [--write] \| revoke-key ID]` | Los [buckets](storage.md#buckets): lo que contienen y hacen; envía un archivo, lo recupera, da una dirección que lo lee; las claves de los programas que hablan S3 |
| `quorum [--add SERVIDOR --address DIRECCIÓN --save ARCHIVO] [--lead SERVIDOR] [--remove SERVIDOR]` | Los servidores con los que este HOSTRIX sigue: quién dirige, quién sigue; añade uno, le da la dirección, lo quita |
| `updates` | La versión de HOSTRIX que funciona, y cómo fue su última actualización: la copia, cada nodo |
| `plugins` | Los plugins externos: los instalados, los que esperan en el servidor, lo integrado |
| `plugins install <nombre> [--accept <huella>]` | Dice quién firmó un paquete y qué podrá hacer; con su huella, lo aprueba y lo instala |
| `plugins enable\|disable <nombre>`, `plugins remove <nombre> --confirm <nombre>` | Deja funcionar uno, lo para, lo elimina |
| `plugins revoke <qué> --reason <por qué> --confirm <qué>` | Una clave, un plugin o una versión que nunca volverá a funcionar allí |
| `plugins available`, `plugins bring <nombre>` | Lo que tienen los editores que usted nombra; trae uno al servidor, para aprobarlo |
| `plugin key\|pack\|read\|try\|publish` | Para escribir un plugin, en su ordenador: ver [Plugins](operations.md#escribir-uno) |
| `report [--days] [--format markdown\|csv]` | El informe del periodo |
| `doctor` | Si este ordenador puede hablar con el servidor: el archivo de los tokens, TLS, las versiones de ambos, la cuenta, cuánto le queda al token, el estado |
| `api <MÉTODO> <ruta> [--data JSON] [-q nombre=valor]` | Cualquier ruta de la [API](api.md) |
| `completions <shell>` | El script de autocompletado: bash, zsh, fish, elvish, powershell |

`hostrix <comando> --help` lista cada opción. `hostrix doctor` mira desde su
ordenador; lo que va mal en la máquina del servidor se examina allí con
[`hostrixd --doctor`](operations.md#solución-de-problemas).

## Para scripts

`--json` escribe lo que la API respondió en lugar de una tabla. La salida solo
contiene lo que se pidió; los mensajes van a la salida de error. Con
`logs -f --json`, cada línea es un objeto JSON.

| Código de salida | Qué pasó |
| --- | --- |
| 0 | Hecho |
| 1 | Algo va mal en el servidor: un estado crítico, un despliegue fallido, un problema que `doctor` encontró |
| 2 | El comando no se entiende, o su archivo no se puede usar |
| 3 | Sin sesión, o sin permiso |
| 4 | No encontrado |
| 5 | Rechazado: inválido, un conflicto |
| 6 | No se alcanzó el servidor, o falló |

```sh
hostrix apps --json | jq -r '.[].name'
hostrix deploy shop --commit "$GITHUB_SHA" --wait || exit 1
```

## Autocompletado

```sh
hostrix completions bash > ~/.local/share/bash-completion/completions/hostrix
hostrix completions zsh > ~/.zfunc/_hostrix
hostrix completions fish > ~/.config/fish/completions/hostrix.fish
```
