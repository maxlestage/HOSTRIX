# Almacenamiento

Lo que guardan las aplicaciones, y dónde: sus [volúmenes](apps.md) son carpetas del servidor,
respaldadas con él; los buckets, más abajo, guardan archivos por nombre para cualquier programa
que hable S3.

## Buckets

Un bucket es un almacén de archivos (*objetos*), cada uno con su clave: `fotos/2026/gato.jpg`.
Los programas que escriben en Amazon S3 escriben en él de la misma forma, con otra dirección:
nada sale de su servidor.

En `/etc/hostrix/hostrix.toml`:

```toml
[objects]
enabled = true
domain = "s3.example.com"   # su DNS lleva a este servidor; sin él, solo este servidor
```

y después `systemctl restart hostrixd`. El proxy publica este nombre en HTTPS, con su propio
certificado. Luego, desde la página **Buckets** o una terminal:

```bash
hostrix buckets create fotos --limit 51200 --versions true   # 50 GiB como máximo
hostrix buckets put gato.jpg fotos 2026/                     # envía un archivo
hostrix buckets list fotos 2026/
hostrix buckets get fotos 2026/gato.jpg
hostrix buckets link fotos 2026/gato.jpg --seconds 600       # una dirección que lo lee, 10 minutos
hostrix buckets add-key web --bucket fotos --write           # para un programa
hostrix buckets                                              # lo que cada uno contiene y hace
```

### Desde un programa

`add-key` da lo que pide todo programa S3: la dirección (*endpoint*), la región (`us-east-1`), el
identificador de la clave y su secreto, mostrado esta única vez y guardado en ninguna parte. Una
clave solo lee si no se dice `--write`, y llega a un solo bucket con `--bucket`. Revocada, ya no
abre nada, incluidas las direcciones firmadas con ella.

```bash
export AWS_ACCESS_KEY_ID=HXK… AWS_SECRET_ACCESS_KEY=…
aws configure set default.s3.addressing_style path
aws --endpoint-url https://s3.example.com --region us-east-1 s3 sync ./fotos s3://fotos/2026
```

Déselas a una aplicación como secretos: `hostrix secrets`.

Conviene saber:

- **El bucket va en la ruta** (`https://s3.example.com/fotos/…`), nunca en el nombre del
  servidor: pida al programa el *path-style*.
- **La firma es la versión 4** (`s3v4`). boto3 aún firma sus *enlaces* a la antigua: déle
  `Config(signature_version="s3v4")`.
- **Lo que hay**: leer, por partes y con condiciones; escribir, copiar, también en varias partes
  (*multipart*); las listas, las versiones, las eliminaciones en grupo, los enlaces firmados,
  CORS, las comprobaciones por CRC32, SHA-256 y MD5 (las demás sumas se aceptan, sin
  comprobarse). 5 GiB como máximo de una vez, más en varias partes.
- **Lo que no hay** responde `NotImplemented` en lugar de fingir: ACL, políticas, etiquetas,
  alojamiento de sitios, notificaciones, retención legal, cifrado con una clave del cliente.
- Probado con boto3, la línea de comandos de AWS y s3cmd.

### Lo que hace un bucket

| Ajuste | Efecto |
| --- | --- |
| `--limit MIB` | Lo máximo que contiene, contando todas las versiones; 10 GiB si no se dice. Lo que no cabe se rechaza antes de escribirlo. Cuenta en lo que la organización puede tener |
| `--versions true` | Lo que se reemplaza o elimina se guarda, como versión anterior. `hostrix buckets list fotos --versions` las muestra |
| `--old DÍAS` | Una versión anterior desaparece tantos días después de ser reemplazada |
| `--expire DÍAS` | Un objeto se elimina tantos días después de escribirse |
| `--keep DÍAS` | Hasta entonces nadie puede eliminar ninguna versión, ni el propietario. Solo aumenta. Necesita las versiones |
| `--public true` | Cualquiera lee sus objetos, sin clave, si conoce la dirección; nadie obtiene la lista |

Un bucket se elimina una vez vacío. Los permisos son los de la organización: ver sus aplicaciones
permite ver sus buckets, administrarlas permite escribir en ellos; las claves requieren
`manage_secrets`.

### Cómo se guardan

- **Cifrados**: los archivos están en `data_dir/objects`, cada bucket con su propia clave
  (XChaCha20-Poly1305), sellada a su vez por la clave maestra del servidor. Un disco robado sin
  `data_dir/secrets` no revela nada. Cambiar la clave maestra no reescribe los archivos. Eliminar
  un bucket destruye su clave: una copia de sus archivos queda ilegible.
- **Enteros o nada**: un objeto aparece cuando está entero en el disco. Un corte de corriente deja
  el que había. Lo que se envía y nunca se termina desaparece a los siete días.
- **Comprobados**: cada objeto se vuelve a leer cada `check_days` (30). Uno alterado nunca se
  entrega como si fuera bueno: la lectura se detiene, salta una alerta, y la página y
  `hostrix buckets` dicen cuál. Envíelo de nuevo, o recupere una versión anterior.
- **En un solo servidor, una sola vez**: los archivos aún no están en ninguna copia de seguridad de
  HOSTRIX, ni copiados en otro servidor. Para lo que no pueda perder, guarde una copia en otro
  lugar (`aws s3 sync`, `rclone`). Por la misma razón, `[objects]` y `[quorum]` se rechazan juntos.
  Sí siguen al servidor a [otro VPS](install.md#cambiar-de-vps).
