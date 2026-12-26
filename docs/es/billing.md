# Lo que se consume, y lo que cuesta

HOSTRIX cuenta lo que toma cada cosa, para todo el servidor y para cada
[organización](operations.md#organizaciones). La cuenta se hace aquí, sin pedir
nada a un proveedor de pago.

## Lo que se consumió

```sh
hostrix consumption                              # este mes, cosa por cosa
hostrix consumption --org acme --month 2026-11   # una organización, otro mes
hostrix consumption --from 2026-11-01 --to 2026-11-15 --days
```

| Qué | Cómo cuenta |
| --- | --- |
| Aplicación | Lo que se midió: su procesador, su memoria, sus volúmenes, su tráfico, sus peticiones |
| Máquina | Lo que se le dio, usado o no; solo su disco mientras está parada |
| Base de datos | Lo mismo, una vez más por cada copia que ya está |
| Disco | Su tamaño |
| Bucket | Lo que contiene, todas las versiones de sus objetos, mirado una vez por hora |

- **Horas**: una hora de núcleo es un núcleo durante una hora, o dos durante media hora. La
  memoria y el disco cuentan en horas de GiB.
- **Se queda**: lo que se eliminó, o pasó a otra organización, sigue contando donde estaba,
  hasta ese momento. Los días se guardan para siempre, en la base y sus copias.
- **Lo que no se vio no se cuenta**: ni el tiempo en que este servidor estuvo parado, más allá
  de quince minutos, ni lo que no funciona. Una máquina o una base que no logra arrancar cuenta
  solo por su disco, y lo que espera sitio cuenta por el tamaño que todavía tiene. Pueden faltar
  los últimos minutos antes de eliminar una máquina, una base, un disco o un bucket (cinco, una
  hora para un bucket), como los de antes de una parada brusca de este servidor.
- Los volúmenes de una aplicación cuentan también mientras duerme o está parada.
- Los días son en UTC.

`GET /v1/consumption` y `GET /v1/organizations/:org/consumption` dicen lo mismo, con números
enteros para sumar (`cpu_milli_secs`, `memory_mib_secs`, `disk_mib_secs`) junto a las horas.
Hace falta `view_metrics` sobre lo que se pide: el rol **billing** lo tiene.
Lo que una [regla de acceso](operations.md#programas-tokens-limitados-reglas-de-acceso) oculta a quien pregunta no aparece.
