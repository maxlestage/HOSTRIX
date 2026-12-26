# Recomendaciones

Cada hora HOSTRIX mira lo que se ha medido, gastado y roto, y dice lo que podría
ir mejor. **Nada se aplica por sí solo**: una persona aprueba o rechaza, desde la
página Recomendaciones del panel, con `hostrix recommendations` o por la API.

Todo se calcula en el servidor, con reglas fijas y sus propias medidas; nada sale
de él.

## Lo que se recomienda

| Tipo | Por qué se dice | Lo que hace una aprobación |
| --- | --- | --- |
| `oversized` | Más memoria, CPU o instancias de lo que se tomó en 7 días | Un scale, como a mano |
| `tight` | Una instancia llegó a nueve décimas partes de su límite | Un scale |
| `growth` | Al ritmo de los últimos días, el límite se alcanzará en dos semanas | Un scale |
| `placement` | Todas las instancias en un mismo lugar cuando podrían repartirse, o en un nodo que hay que vaciar | Las instancias se colocan de nuevo |
| `cost` | Un día costó mucho más de lo habitual | Nada: alguien se encarga |
| `recurring` | El mismo fallo varias veces en 7 días, con lo que tienen en común: tras una publicación, a la misma hora | Nada: alguien se encarga |
| `unused` | Una máquina o una base parada, un disco que nada usa, desde hace más de dos semanas | Nada: alguien se encarga |
| `capacity` | Este servidor estará lleno dentro de un mes | Nada: alguien se encarga |

Cada una dice por qué, las medidas de las que viene, su certeza (en por ciento),
lo que haría, si eso puede cortar algo (`interrupts`), lo que cambia en lo que se
paga al mes, cómo volver atrás y hasta cuándo puede aprobarse.

Se hace una sola recomendación por asunto: se actualiza cuando cambian las
medidas y se cierra (`obsolete`) cuando ya no vale. Una nueva se anuncia como una
[alerta](operations.md#vigilancia-y-alertas) de nivel `info`, sin importes.

## Responder

```sh
hostrix recommendations             # lo que espera una respuesta
hostrix recommendations 12          # una sola, entera, y cómo aprobarla
hostrix recommendations approve 12 --as 'CONDICIONES' --note "visto con Sam"
hostrix recommendations refuse 12 --note "guardado para las rebajas"
```

**Lo que se aplica es lo que se leyó.** La aprobación devuelve las `conditions`
leídas; HOSTRIX rehace el cálculo justo antes de actuar. Si han cambiado, si la
recomendación es demasiado vieja o si alguien ya respondió, se niega (409) y no
se hace nada. Dos aprobaciones a la vez actúan una sola vez.

Quién puede responder:

| De qué se trata | Lo que hace falta |
| --- | --- |
| Una aplicación | `deploy` en el entorno |
| Una máquina, una base o un disco de una organización | `manage_apps` en la organización |
| El servidor | `manage_settings` |

Verlas pide `view_metrics` en el mismo lugar. Cada respuesta queda en el
[registro de auditoría](operations.md#el-registro-de-auditoría). Un rechazo se
respeta 30 días, salvo si cambian las condiciones.

## Lo que ha dado

Una aprobación se sigue: `applying`, luego `done` una vez en su sitio, o `failed`
si no lo está al cabo de una hora. Nunca se pide una segunda vez por sí sola.

Tras un día o más, HOSTRIX mira lo que ha dado: `held` (se mantuvo), `not_held`
(por ejemplo, a la aplicación le faltó memoria desde entonces) o `unknown` (se
midió demasiado poco). Lo que no se mantuvo hace menos segura la siguiente sobre
el mismo asunto. `hostrix recommendations --all` muestra el historial; se guarda
un año.

## Hacia dónde van las necesidades

`hostrix forecast shop` toma lo más alto de cada día, hasta 30 días, y saca una
pendiente: lo que se tomará dentro de 30 días y el día en que se alcanzará el
límite. La pendiente es la mediana de todos los pares de días: un día excepcional
no la cambia. No se dice nada antes de 7 días de medidas, ni cuando los días
varían más de lo que suben. Prolonga el pasado: una campaña o una versión nueva no
están en ella.

## El coste antes de desplegar

```sh
hostrix estimate shop --instances 3 --memory-mib 512
```

da lo que el entorno cuesta al mes y lo que costaría, de dos maneras: si sigue
tomando lo que toma, y si toma todo lo que puede, todo el mes. Y si hay sitio, al
lado de lo que funciona (la orden termina con 1 si no lo hay: una CI puede parar
ahí).

Solo se cuentan la CPU y la memoria, a los [precios](billing.md#lo-que-cuesta) de
hoy, antes de cualquier plan, descuento o impuesto: ni los intercambios con los
visitantes, ni los discos, ni las copias.

## Si se perdiera un nodo

```sh
hostrix simulate --lose node-2                       # un nodo perdido
hostrix simulate --lose region:eu                    # toda una región
hostrix simulate --add 2x8192/4000 --label region=eu # dos nodos más
hostrix simulate --place 3x2048/500                  # tres instancias más
```

Responde la colocación real, sobre los nodos tal como están ahora: lo que
seguiría en otro sitio, lo que no tendría lugar y por qué, lo que quedaría. No se
toca ningún nodo. La orden termina con 1 cuando algo no tendría lugar. Sin
clúster, este servidor es el único nodo (`this-server`). Hace falta
`manage_settings`.

## Ajustes

`[healing] advice = false` detiene la búsqueda; `advice_days` dice cuántos días
puede aprobarse una recomendación. Véase la
[configuración](configuration.md#healing).
