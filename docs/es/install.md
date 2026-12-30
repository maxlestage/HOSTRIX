# Instalación

[Documentación](README.md) · [English](../en/install.md) · [Français](../fr/install.md)

## El servidor

- Cualquier VPS, de cualquier proveedor, o una máquina suya: x86_64 o ARM64,
  con systemd y la biblioteca C de GNU 2.28 o más. La CI prueba el instalador en
  Debian 12 y 13, Ubuntu 22.04, 24.04 y 26.04, AlmaLinux 8, 9 y 10, Fedora,
  Amazon Linux 2023, openSUSE Leap y Arch Linux; los que derivan de ellos (Rocky
  Linux, RHEL, CentOS Stream, Linux Mint…) se instalan igual. No Alpine, que
  tiene otra biblioteca C: elija otra imagen.
- 2 GB de memoria como mínimo (4 GB para construir en contenedores), 20 GB de disco.
- Puertos 22, 80 y 443 accesibles; un dominio cuyos registros apunten al
  servidor si las aplicaciones han de tener certificados.

## El instalador

Como root:

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh | bash
```

Comprueba el sistema, instala lo que falta (`curl`, `tar`, `nftables`,
`bubblewrap`…) con los paquetes del sistema, deja pasar la web por su
cortafuegos (firewalld, ufw) si tiene uno, crea el usuario de sistema `hostrix` (sin inicio de sesión), descarga la última
versión, comprueba que HOSTRIX la firmó (Ed25519) y que está entera, la instala, escribe la
configuración si no hay ninguna, la comprueba, y arranca los servicios.

Ajustes, dados como variables antes de `bash`:

| Variable | Efecto |
| --- | --- |
| `HOSTRIX_EMAIL=usted@example.com` | Crea también la cuenta propietaria; se pide la contraseña (vacía: elegida en un navegador, con el enlace dado al final) |
| `HOSTRIX_DOMAIN=hostrix.example.com` | Publica el panel en este nombre, en HTTPS (con `HOSTRIX_EMAIL`, dada a Let's Encrypt; una dirección ya configurada se conserva) |
| `HOSTRIX_DOMAIN=ip` | Lo mismo sin dominio: en la dirección del servidor, `https://203.0.113.5` |
| `HOSTRIX_PASSWORD=…` | La contraseña, dada de antemano (12 caracteres o más) |
| `HOSTRIX_NAME="Su nombre"` | El nombre del propietario (`Owner` por defecto) |
| `HOSTRIX_DOCKER=1` | Instala también Docker, para aplicaciones en contenedores y para las [bases de datos](storage.md#bases-de-datos), que una configuración nueva permite entonces |
| `HOSTRIX_MACHINES=1` | Instala también QEMU y passt, para las [máquinas virtuales](servers.md#máquinas-virtuales), y las activa en una configuración nueva |
| `HOSTRIX_FIREWALL=1` | Activa el cortafuegos en una configuración nueva, con los puertos en los que escucha el servidor SSH |
| `HOSTRIX_ARCHIVE=/ruta.tar.gz` | Instala este archivo (hecho con `scripts/package.sh`) en lugar de descargar |
| `HOSTRIX_URL=https://…` | Dónde está la versión: su archivo, `SHA256SUMS`, `RELEASE` y `RELEASE.sig` |
| `HOSTRIX_KEY=…` | La clave pública que la firma, para una versión suya; vacía: la firma no se comprueba |
| `HOSTRIX_START=0` | Instala sin arrancar los servicios |
| `HOSTRIX_MOVE_IN=/carpeta` | Trae aquí el servidor puesto en esta carpeta por `hostrixd --move-out` ([mudarse](#cambiar-de-vps)) |
| `HOSTRIX_MOVE_PASSPHRASE=…` | Su frase, cuando nadie puede escribirla |

## Lo que se instala

| Ruta | Qué |
| --- | --- |
| `/usr/local/bin/hostrixd`, `/usr/local/bin/hostrix-agent` | Los programas |
| `/usr/local/bin/hostrix` | [La línea de órdenes](cli.md) |
| `/usr/share/hostrix/dashboard/` | El panel |
| `/etc/hostrix/hostrix.toml` | La configuración (`root:hostrix`, `0640`), nunca sobrescrita |
| `/etc/hostrix/hostrix.env` | Opcional, creado por usted: los secretos de la configuración ([cómo](configuration.md)) |
| `/var/lib/hostrix/` | Los datos de hostrixd (`hostrix`, `0750`) |
| `/var/lib/hostrix-agent/` | El estado del agente: bloqueos, versión anterior (`root`, `0700`) |
| `/etc/systemd/system/hostrixd.service` | hostrixd, como `hostrix`, sin ningún privilegio |
| `/etc/systemd/system/hostrixd.socket` | Puertos 80 y 443, abiertos por systemd y mantenidos durante los reinicios |
| `/etc/systemd/system/hostrix-agent.service` | El agente, como root, solo con la capacidad de red |

## Los servicios

```sh
systemctl status hostrixd hostrix-agent
journalctl -u hostrixd -f            # lo que hace hostrixd
systemctl reload hostrixd            # aplica los límites del proxy, sin cerrar ninguna conexión
systemctl reload hostrix-agent       # vuelve a aplicar el cortafuegos
```

## La cuenta propietaria

Si no se dio ninguna contraseña, la instalación termina con un enlace: ábralo en un
navegador, también desde un teléfono, para crear la primera cuenta. Sirve una
vez, durante un día, y solo mientras el servidor no tenga ninguna cuenta; quien
lo tenga es dueño del servidor, así que guárdelo para usted. Para tener otro (el
anterior deja de servir):

```sh
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --setup-link
```

El panel se abre después en su cuenta: active allí un segundo factor y guarde sus
códigos de recuperación. O bien, desde la línea de órdenes:

```sh
systemctl stop hostrixd
runuser -u hostrix -- hostrixd --config /etc/hostrix/hostrix.toml --create-owner usted@example.com --name "Su nombre"
systemctl start hostrixd
```

La contraseña se lee de la primera línea de la entrada (o de
`HOSTRIX_OWNER_PASSWORD`), nunca de la línea de órdenes.

## El panel

**En un nombre propio**, para un teléfono y para los webhooks de GitHub: apunte
el DNS de ese nombre hacia el servidor y dígalo en `/etc/hostrix/hostrix.toml`
(`HOSTRIX_DOMAIN` lo hace en la instalación):

```toml
[api]
public_url = "https://hostrix.example.com"
[proxy]
acme_email = "usted@example.com"
```

y `systemctl restart hostrixd`. HOSTRIX se publica allí a sí mismo, por su
propio proxy, con un certificado que renueva; en HTTP solo envía hacia HTTPS.
Ninguna aplicación puede tomar ese nombre. Mientras el DNS no apunte todavía al
servidor, HOSTRIX lo intenta de nuevo por sí solo.

**Sin dominio**, en la dirección IPv4 pública del servidor, con un certificado
de verdad de Let's Encrypt (vive seis días, HOSTRIX lo renueva mucho antes):

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh |
  HOSTRIX_DOMAIN=ip HOSTRIX_EMAIL=usted@example.com bash
```

La misma línea lo hace en un servidor ya instalado que no tiene dirección. Un
nombre se elige más tarde desde el teléfono, en *Menú → Servidor → Su dirección*:
HOSTRIX comprueba que lleva a este servidor, obtiene su certificado y se reinicia
con él, y sigue también en la dirección de antes. Sus aplicaciones siguen
necesitando sus nombres.

**Sin decir nada**, hostrixd solo escucha en `127.0.0.1:7070`, fuera del alcance del
exterior. Desde su ordenador:

```sh
ssh -L 7070:127.0.0.1:7070 root@su-servidor
```

y después <http://localhost:7070>. Si otro proxy lo publica en lugar de HOSTRIX,
que reenvíe el nombre a `127.0.0.1:7070`, y ajuste `api.public_url` y
`api.trust_proxy = true`.

Lo que muestra y lo que hace:

- **Páginas**: el resumen, las aplicaciones (despliegues, registros,
  supervisión, dominios, variables, secretos), los nodos de un clúster (vaciar,
  reintegrar), las alertas (incidentes, lo enviado a cada canal, una prueba),
  el servidor, los runtimes instalados, NUAGE (la base de datos embebida, su
  cifrado, su copia de seguridad), los usuarios.
- **Toda la nube desde un teléfono**: lo que espera su respuesta (**Por aprobar**:
  reparaciones, recomendaciones, medidas de seguridad, cada una con su razón, su
  riesgo y su coste), desplegar, reiniciar, volver atrás y escalar una aplicación,
  sus ajustes (lo que pide, su canary, sus vistas previas, sus volúmenes), un
  incidente del que alguien se ocupa y lo que se dijo de él, las organizaciones
  (miembros, invitaciones, proyectos, límites), el registro, las extensiones y las
  actualizaciones.
- **Varias regiones de un vistazo** (**Regiones**): lo que va bien, lo que está en
  línea, lo que queda, lo que va mal; cada servidor de una región se abre, con lo
  que ejecuta, lo que pasó allí y lo que se le pide.
- **Su cuenta**: el segundo factor (un código para escanear), la contraseña, dónde
  tiene la sesión abierta, los tokens de la API.
- **Un solo campo de búsqueda** para las aplicaciones, los nodos y las páginas.
- **Los favoritos** (la estrella) van primero en la lista; **marque varias
  aplicaciones** para reiniciarlas o desplegarlas (su entorno `production`) a
  la vez.
- **Español, inglés o francés**, **oscuro o claro**: el idioma es el del
  navegador mientras no elija otro. Los mensajes del propio servidor
  (comprobaciones, errores, incidentes) siguen en inglés. Estas elecciones y
  los favoritos los guarda el navegador, no el servidor.
- **Instalado como una aplicación**, desde el menú del navegador («Añadir a la
  pantalla de inicio»): hace falta HTTPS, o `localhost`. Entonces se abre
  incluso sin red, para decir que no se alcanza el servidor.
- **Leer sin la red**, si lo pide (**Mi cuenta**): el estado del servidor, de las
  aplicaciones y de los incidentes se guarda en este dispositivo, una semana como
  máximo, y se muestra con su antigüedad. No se guarda ningún secreto ni ningún
  valor de variable. Mientras tanto no se hace nada, ni se deja para más tarde; se
  vuelve a preguntar al servidor en cuanto responde. Cerrar la sesión lo borra.
  Quien tenga el dispositivo puede leerlo: no lo active en uno compartido.

### En una ventana propia

`hostrix-app` es el mismo panel, sin navegador. Por ahora se compila desde las fuentes
(`cargo build --release -p hostrix-app`) y solo se ha probado en Linux:

- primero pide la dirección del servidor y comprueba que un HOSTRIX responde allí; sin HTTPS se
  niega, salvo hacia esta máquina o la red privada;
- la dirección, la sesión y las preferencias están en un archivo que solo usted lee
  (`~/.config/hostrix-app/kept.json`, o la carpeta `HOSTRIX_APP_DIR`); cerrar la sesión la borra,
  *Otro servidor* borra todo lo que vino del primero;
- los archivos entregados (códigos de recuperación, facturas…) van a *Downloads* (o *Descargas*),
  sin reemplazar otro;
- entrar con Google u otro proveedor, y conectar GitHub, se hacen en el navegador; las
  notificaciones siguen siendo las del panel instalado.

## Conectar GitHub

Desde un teléfono, una vez HOSTRIX publicado en su nombre: la página **GitHub**
del panel, **Conectar GitHub**. GitHub le pide nombrar una App y aceptar, y lo
trae de vuelta; **Elegir los repositorios** dice cuáles puede leer HOSTRIX. No hay
nada que copiar ni que reiniciar.

La misma página despliega: toque **Desplegar** junto a un repositorio, conserve o
cambie el nombre y la rama, y siga el primer despliegue. Después, cada push en
esa rama despliega.

- La App pertenece a su cuenta, o a la organización que nombre, y solo se instala
  allí. Lee el código, y puede escribir el estado de los despliegues y en las pull
  requests.
- Su clave queda en el servidor (`secrets/github-app.json`), solo para `hostrixd`;
  va en las copias selladas y sigue una mudanza. Cuando cambia la dirección
  de HOSTRIX, GitHub envía los pushes a la nueva, por sí solo. Restaurado en otro
  servidor, HOSTRIX no los toma por su cuenta (puede ser una copia): una alerta lo
  dice, y **Enviarlos aquí**, en la página **GitHub**, lo hace.
- **Olvidar esta App** borra su clave aquí; elimínela también en GitHub, en
  *Settings → Developer settings → GitHub Apps*.
- Conectar y olvidar requieren un administrador (`manage_settings`); `[github]` en
  `hostrix.toml` da una App en su lugar.

### Sus archivos, sin repositorio

En la página **GitHub**, en **Los archivos de este dispositivo**: elija un `.zip` o un
`.tar.gz` del proyecto, o una página sola (`.html`), desde un teléfono o un ordenador. En
una terminal, `hostrix send shop --create` empaqueta la carpeta en la que está y la
envía: lo que git ignora allí se queda.

- El proyecto se construye como el de un repositorio. Otros los sustituyen, en los
  **Ajustes** de la aplicación o con `hostrix send shop`; volver atrás pone de nuevo en
  línea los de antes (se guardan los cinco últimos, y los que sirven).
- `.git`, `node_modules` y los archivos de secretos (`.env`) se dejan fuera, y se dice:
  un secreto va en los [secretos](operations.md).
- 100 MiB como máximo, 500 MiB una vez desempaquetados. Van en las copias de HOSTRIX.
- Si después se le da un repositorio, la aplicación lo sigue en su lugar.

### Una imagen ya construida

`ghost:5`, `ghcr.io/usted/shop:1`…, sin repositorio: en la página **GitHub**, en
**Una imagen ya construida**, dé su nombre (o `hostrix create blog --image ghost:5`).

- El puerto y las carpetas que conserva son los que la imagen dice; ambos pueden darse
  además. Las carpetas son volúmenes, como los de toda aplicación.
- Cada despliegue toma lo que la imagen es entonces en su registro, por su huella:
  volver atrás arranca la misma imagen que funcionaba antes. Un servicio que publica
  una puede llamar a la [dirección que despliega](operations.md) la aplicación.
- **Poner en línea cuando se publica una nueva** (o `hostrix set blog --auto-deploy true`):
  lo que es la imagen se busca cada hora; una que no responde no se pone en línea, y volver
  atrás se mantiene.
- Otra versión (`ghost:6`): en sus **Ajustes**, o `hostrix image blog ghost:6`, y
  despliegue.

### Imágenes privadas

Un Dockerfile que parte de una imagen que no todos leen (`FROM
ghcr.io/acme/base:1`), en un contenedor: en la página **GitHub**, en **Imágenes
privadas**, dé el nombre de la imagen, y una cuenta de su registro con un token que
solo lea las imágenes (Docker Hub también: `docker.io`, que entonces permite más
descargas).

- Probado primero con esta imagen, se guarda en `secrets/registry-logins.json`, solo
  para `hostrixd`, y va en las copias selladas. Hay una por registro, dada por un
  administrador (`PUT /v1/registries`); **Olvidar su token** la borra.
- Sirve a las aplicaciones cuyo repositorio dio quien gestiona la instalación. Solo
  el motor la ve: ninguna orden de una construcción, ni la imagen.

### Un repositorio de otro lugar

Sin la App de GitHub, o en otro lugar que GitHub (GitLab, Codeberg, Bitbucket, un
servidor suyo): en la página **GitHub**, pegue la dirección del repositorio en
**Cualquier repositorio público**, y luego **Desplegarlo**.

- Nadie anuncia los pushes de estos repositorios: HOSTRIX mira sus ramas cada dos
  minutos (`deployments.look_every_secs`) y despliega lo nuevo. Recupera igual un
  push de GitHub perdido durante una parada. Volver a una versión anterior se
  mantiene: solo un commit nuevo despliega.
- **Privado**, en otro lugar que GitHub: la página pide un token de ese servidor,
  que solo lea los repositorios. Se prueba primero, se guarda en
  `secrets/repository-tokens.json`, solo para `hostrixd`, y va en las copias
  selladas. Hay uno por servidor, dado por un administrador; **Olvidar su token**
  lo borra. En GitHub, la App lee los repositorios privados.
- La dirección es `https://`, y su servidor se alcanza desde Internet: una
  dirección de la red privada se rechaza.
- Las vistas previas de las pull requests y el estado de los despliegues siguen
  siendo solo de GitHub.

## Actualizaciones de versión

- Volver a ejecutar el instalador actualiza los programas, el panel y las
  unidades; la configuración y los datos se conservan.
- O `hostrix-agent --update`: vea [Operaciones](operations.md#actualizaciones).

### Desde la 0.1.0

Las aplicaciones, los usuarios, los secretos y `hostrix.toml` quedan como están:
no se ha quitado ningún ajuste. Una sola vez, a mano:

1. **Haga una copia, y consérvela**: `hostrixd --backup-now`, con hostrixd
   parado. La base de datos gana
   tablas que la 0.1.0 no conoce, y la 0.1.0 se niega entonces a arrancar con
   ella: volver atrás exige restaurar esta copia.
2. Las actualizaciones van ahora firmadas: añada la clave de las versiones a
   `/etc/hostrix/hostrix.toml`, bajo la línea `[updates]` que ya está ahí. No
   antes del paso 1: la 0.1.0 no conoce este ajuste.

   ```toml
   public_keys = ["fae65c8fca77dc253d7c2d83e65c216562b593b71a3a7abf481cf9ee580b0f04"]
   ```

3. Ejecute el instalador de la versión nueva. También reemplaza los servicios,
   que el entorno aislado de los builds necesita.
4. `hostrixd --doctor` dice lo que queda por hacer.

De una versión posterior a la siguiente, la anterior sigue arrancando con la
base de datos: una actualización que falla vuelve atrás sola.

## Cambiar de VPS

HOSTRIX no pertenece a ningún proveedor: el servidor entero (aplicaciones,
variables, secretos, volúmenes, cuentas, configuración, con `hostrix.env` y la
clave de la GitHub App) se muda en una sola carpeta, sellada con una frase que
usted elige (12 caracteres o más).

En el servidor antiguo:

```sh
systemctl stop hostrixd hostrix-machines
runuser -u hostrix -- /usr/local/bin/hostrixd --move-out /var/lib/hostrix/move   # espera la frase: escríbala, y luego Intro
scp -r /var/lib/hostrix/move root@SERVIDOR-NUEVO:/root/hostrix-move
```

En el nuevo, sea cual sea su Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
  | HOSTRIX_MOVE_IN=/root/hostrix-move bash
```

Apunte después el DNS de sus dominios hacia él. Cada aplicación se reconstruye
allí desde su commit (su repositorio debe ser accesible), y los certificados se
emiten de nuevo. Ponga las nuevas direcciones en `domains.server_addresses` si
estaba definido. Añada `HOSTRIX_DOCKER=1` para aplicaciones en contenedores, y
`HOSTRIX_MACHINES=1` para las máquinas virtuales, que también vienen. Las
bases de `[databases]` se detienen, luego vienen con todo aquello a lo que pueden
volver: necesitan `HOSTRIX_DOCKER=1`, y un disco donde quepan una vez más en la
carpeta. Si
`[database] encryption_key` estaba definido, el servidor nuevo necesita antes el
mismo. Conserve el antiguo hasta que el nuevo responda: nada se borra de él. La
carpeta lo contiene todo: bórrela de ambos al terminar.

## Desinstalación

```sh
systemctl disable --now hostrixd hostrixd.socket hostrix-agent
nft delete table inet hostrix
rm /etc/systemd/system/hostrixd.service /etc/systemd/system/hostrixd.socket /etc/systemd/system/hostrix-agent.service
rm /usr/local/bin/hostrixd /usr/local/bin/hostrix-agent /usr/local/bin/hostrix
rm -r /usr/share/hostrix /var/log/hostrix-apps
```

`/etc/hostrix`, `/var/lib/hostrix` y `/var/lib/hostrix-agent` contienen la
configuración y los datos: bórrelos solo cuando tenga una copia de seguridad que
ya no necesite.
