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
| Aplicación | Lo que se midió: su procesador, su memoria, sus volúmenes, sus peticiones, y los bytes intercambiados con sus visitantes |
| Máquina | Lo que se le dio, usado o no; solo su disco mientras está parada |
| Base de datos | Lo mismo, una vez más por cada copia que ya está |
| Disco | Su tamaño |
| Bucket | Lo que contiene, todas las versiones de sus objetos, mirado una vez por hora, y lo que se envió y se leyó |
| Copias de seguridad | Lo que ocupan las de una aplicación, una base, un disco o un bucket, en cada destino, mirado una vez por hora |

- **El tráfico**: el contenido de lo que los visitantes envían y reciben, comprimido cuando lo
  está; ni las cabeceras, ni lo que un [edge](servers.md) responde desde su caché, ni lo que
  una aplicación pide por sí misma a otros. El de las máquinas y las bases no se cuenta.
- **Las copias de seguridad**: un trozo de disco o de bucket que no cambió se guarda una sola
  vez para todas sus copias, que cuentan pues solo por la última. Las instantáneas de las
  máquinas no cuentan.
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

## Lo que cuesta

```sh
hostrix billing settings --seller "Acme Hosting" --tax 21 --currency EUR
hostrix billing set-prices --cpu 0.01 --memory 0.004 --disk 0.08 --traffic 0.01 --requests 0.20
hostrix billing set-prices --kind database --cpu 0.02   # las bases tienen los suyos
hostrix billing bill acme                               # cómo va este mes
```

Un precio es el de un núcleo durante una hora, de un GiB de memoria durante una hora, de un GiB de
disco durante un mes de 730 horas, de un GiB enviado, y de un millón de peticiones. Lo recibido es
gratis. Sin precios, nada cuesta nada.

- **A partir de un día**: `--since 2027-01-01` prepara precios, `hostrix billing drop-prices` los
  retira mientras no se aplican. Los días de antes conservan los precios que tenían. Solo los
  primeros pueden empezar en el pasado.
- **Por tipo**: aplicaciones, máquinas, bases, discos, buckets y copias pueden tener cada uno sus
  precios, los cinco, en lugar de los demás.
- **Redondeo**: cada cosa se calcula a la millonésima sobre el mes; la suma se redondea al céntimo,
  una sola vez. La API da números enteros, en millonésimas de la moneda.

Lo que hay que pagar se calcula en este orden: lo consumido, menos lo que incluye el plan, más lo
que cuesta el plan, menos el descuento, menos los créditos, más los impuestos.

## Planes, créditos y descuentos

```sh
hostrix billing set-plan small --monthly 20 --included 25
hostrix billing subscribe acme small
hostrix billing credit acme 10 --reason "La avería del 3" --expires 2027-03-31
hostrix billing discount acme 15 --reason "Asociación" --until 2027-06
hostrix billing show acme
```

- **Un plan** cuesta tanto al mes e incluye tanto consumo. Los meses son enteros: un primer plan
  vale para el mes en curso, otro empieza con el siguiente. Cambiar un plan no cambia nada para
  quien ya lo tiene.
- **Un crédito** se usa cuando se cierra un mes, el primero en acabar antes. Paga antes de
  impuestos. Hasta entonces cuenta para el más antiguo de los meses sin cerrar: ningún mes muestra
  lo que se lleva otro.
- **Un descuento** se aplica al plan y a lo consumido, de un mes a otro. Uno por un tiempo toma el
  lugar del que había, que vuelve después.

Solo quien gestiona las organizaciones del servidor (`manage_organizations`) fija los precios y da
todo esto: el administrador de una organización no puede darle crédito.

## Facturas

```sh
hostrix billing close 2026-11                 # una factura para cada organización
hostrix billing invoices --month 2026-11
hostrix billing invoice 2026-00001 --format html > factura.html
```

Cerrar un mes, desde dos horas después de su fin (UTC), hace una factura para cada organización que
consumió o contrató algo. Ya no cambia, pase lo que pase con los precios, con quien factura o con la
organización: una organización eliminada recibe todavía la factura de su último mes, a su nombre. Los
números se siguen en cada año, el del día en que se cierra. Con `--automatic true`
en los ajustes, un mes se cierra solo un día después de su fin. Una factura se escribe en JSON, en
CSV, en Markdown, o como página para imprimir. Están en inglés.

HOSTRIX no pide a nadie que pague, y no sabe lo que se pagó. Compruebe que lo que dicen las facturas
es lo que pide la ley donde está.

## Meses, previsión y presupuesto

La página **Facturación** del panel, `hostrix billing bill` y `hostrix billing bills` muestran lo que
paga una organización, mes a mes, cosa por cosa, y adónde va el mes: lo que dará si los días que
quedan cuestan lo que costaron los siete últimos de media, con el más barato y el más caro de ellos a
cada lado.

```sh
hostrix billing budget acme 50
```

Una organización dice ella misma lo que piensa gastar al mes, impuestos incluidos. Una
[alerta](operations.md#vigilancia-y-alertas) dice cuándo se ha gastado el 80 %, cuándo se ha gastado entero, y
cuándo el mes va a superarlo: una vez cada una al mes. Nada se para. Quien puede ver las facturas de
la organización también la recibe, como el evento `budget_alert`, y la lee junto al presupuesto. La
previsión solo tiene en cuenta los días enteros: ni el primer día de una organización ni el primero
contado aquí dicen nada.

Una factura contiene todo lo que consume una organización: a quien una
[regla de acceso](operations.md#programas-tokens-limitados-reglas-de-acceso) oculta una parte no ve
sus facturas, ni las antiguas que nombran lo que se le oculta.

## Si las cuentas cuadran

```sh
hostrix billing check --month 2026-11
```

compara, sin cambiar nada:

| Qué | Con qué |
| --- | --- |
| Cada factura | Lo que se cuenta ahora para ese mes, a sus precios |
| El procesador de cada aplicación | Sus horas de uso, medidas aparte: se admite una décima parte |
| El tiempo contado de cada cosa | El tiempo que hubo: nunca más |
| Cada máquina, base, disco y bucket presente | El tiempo desde su creación: lo que no se vio, durante una parada de este servidor por ejemplo, o nunca se vio |

Las horas de uso se guardan tanto tiempo como las [medidas](operations.md#vigilancia-y-alertas): solo se
comparan los días aún conocidos.
