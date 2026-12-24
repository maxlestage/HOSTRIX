# Servicios

Lo que otros hicieron, instalado con un clic en su servidor: un almacén de
contraseñas, una vigilancia, un blog, con la base que necesitan. Cada uno es
después una aplicación como las demás: sus registros, sus dominios, sus
[variables](apps.md#variables) y sus copias están en los mismos sitios. La página
**Servicios** del panel hace también todo esto, desde un teléfono.

## Instalar uno

```sh
hostrix services catalog                         # lo que hay
hostrix services read miniflux                   # qué es, y qué haría
hostrix services install miniflux feeds --set ADMIN_USERNAME=ada
hostrix services                                 # cómo va, y dónde responde
```

- **Lo que necesita se crea**: sus ajustes, sus secretos, sus volúmenes, y una
  [base de datos](storage.md#bases-de-datos) propia cuando quiere una
  (`[databases]` debe estar activado). Su dirección está bajo `domains.base`, o un
  [dominio](apps.md#dominios-y-certificados) que usted añada.
- **Una contraseña que HOSTRIX crea para entrar se dice una vez**, al instalarlo:
  anótela. Dada por usted con `--set`, es la suya.
- Pertenece a un proyecto de una organización: `--org` y `--project` cuando hay
  varios. No tiene repositorio: se despliega desde lo que se leyó al instalarlo,
  guardado en la base de HOSTRIX.

| Servicio | Para qué | Su base |
| --- | --- | --- |
| `gitea` | Repositorios Git | - |
| `grafana` | Dibujar medidas | - |
| `meilisearch` | Un motor de búsqueda | - |
| `memos` | Notas cortas | - |
| `miniflux` | Leer canales | PostgreSQL |
| `ntfy` | Notificaciones en un teléfono | - |
| `umami` | Contar visitas, sin cookies | PostgreSQL |
| `uptime-kuma` | Vigilar sitios | - |
| `vaultwarden` | Contraseñas | - |
| `wordpress` | Un sitio o un blog | MariaDB |

La primera persona que abre `gitea`, `memos`, `uptime-kuma`, `vaultwarden` o
`wordpress` puede crear su cuenta: ábralo enseguida.

### Varios a la vez

```sh
hostrix services install-all watch home          # home-…: Uptime Kuma, ntfy, Grafana
```

`watch`, `team` (Gitea, Memos, Vaultwarden), `site` (WordPress, Umami, Uptime
Kuma) y `web-app` (una aplicación que sustituir por la suya, su PostgreSQL y su
caché: dele un repositorio cuando tenga uno). Se crean todas las partes, o
ninguna.

## Las versiones siguientes

```sh
hostrix services update feeds                    # a la más reciente, o --version
hostrix services rollback feeds                  # la versión anterior, los datos tal cual
hostrix services rollback feeds --data --confirm feeds   # y los datos de entonces
```

- **Antes de una actualización**, sus volúmenes se copian en el servidor (se para
  mientras tanto, y hace falta sitio) y sus bases deben tener una copia a la que
  volver. Se guarda una sola copia: la de la última actualización.
- **Una versión que no arranca no cambia nada**: la anterior sigue, y
  `hostrix services` dice por qué.
- `--data` pierde lo escrito desde entonces; los volúmenes tal como están se
  apartan hasta el cambio siguiente.
- Nada se actualiza por sí solo. Lo que ofrece HOSTRIX sigue sus propias
  versiones; lo que otros publican se mira cada hora, o enseguida con
  `hostrix services catalog --refresh`.

## Quitar uno

```sh
hostrix services show feeds                      # lo que se va con él
hostrix services remove feeds --confirm feeds    # todo
```

Su aplicación, sus direcciones, sus secretos, sus imágenes, sus volúmenes y sus
copias, sus bases y las copias de estas. Una base que usa otra aplicación se
queda. `--keep-data` deja los volúmenes y las bases.

## Los servicios que otros publican

Solo los de los editores que usted nombra, cada uno para los servicios que usted
nombra. En `hostrix.toml`, y hostrixd reiniciado:

```toml
[[plugins.publishers]]
name = "acme"
keys = ["<clave pública>"]
services = ["notes"]
url = "https://acme.example.org/hostrix"         # o una carpeta del servidor: /srv/acme
```

- **Firmados**: un paquete que no está firmado por una de estas claves, o cuyo
  nombre no está en `services`, no existe. Un editor no puede tomar el nombre de
  un servicio que viene con HOSTRIX.
- **Leídos, y luego aceptados**: `hostrix services install notes` muestra primero
  sus imágenes, los comandos lanzados para fabricarlo, lo que guarda y lo que
  recibe, y no instala nada. Repetido con `--accept` y la huella mostrada, instala
  eso y nada más; una actualización también.
- **Comprobados**: rechazados, firme quien firme, cuando una imagen no está fijada
  por su huella, cuando el Dockerfile lee la web (`ADD`), otra imagen o un secreto
  de la construcción, o cuando su `hostrix.toml` no es el de un contenedor.
- **Encerrados**, como todo [contenedor](apps.md#nativa-o-contenedor): sin
  privilegios, sin root, sus volúmenes y nada más del servidor. Puede alcanzar
  Internet, y lo que se le da: eso es lo que se confía a su editor.

### Publicar uno

Una carpeta con `service.json`, `hostrix.toml`, un `Dockerfile` y nada inútil. Los
de HOSTRIX están en [`services`](../../services), para partir de ahí.

```sh
hostrix plugin key acme.key                       # una vez; guárdela en secreto
hostrix service check notes                       # lo que se rechaza, y lo que haría
PLUGIN_KEY=$(cat acme.key) hostrix service publish notes --to public
```

`public` contiene entonces el paquete e `index.json`: sirva esa carpeta en HTTPS,
tal cual. Una versión publicada no cambia nunca más: aumente `version`. Los
plugins se publican igual, `hostrix plugin publish ntfy --to public`; quienes
nombran a `acme` los ven con `hostrix plugins available`, traen uno con
`hostrix plugins bring ntfy`, y luego [lo aprueban](operations.md#instalar-uno).

En `service.json`, cada ajuste tiene uno de `default`, `fill = "url"` (su propia
dirección) o `generate` (un secreto de tantos caracteres), o bien se pide. `told`:
lo que se crea se dice a quien instala.
