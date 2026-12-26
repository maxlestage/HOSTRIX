# Documentación de HOSTRIX

HOSTRIX convierte un servidor Linux en una plataforma para sus aplicaciones:
haga push a GitHub, y HOSTRIX construye, despliega, enruta, protege y vigila su
código, sin ningún otro servicio que mantener. Es un solo programa, `hostrixd`,
más un pequeño agente que corre como root, `hostrix-agent`, para el cortafuegos
y las actualizaciones.

[English](../en/README.md) · [Français](../fr/README.md)

## Páginas

| Página | Contenido |
| --- | --- |
| [Instalación](install.md) | El servidor, el instalador, los servicios, las actualizaciones de versión |
| [Configuración](configuration.md) | Cada sección de `/etc/hostrix/hostrix.toml` |
| [Aplicaciones](apps.md) | Desplegar, el `hostrix.toml` de un repositorio, dominios, secretos, registros |
| [Operaciones](operations.md) | Copias de seguridad, vigilancia, alertas, seguridad, cortafuegos, actualizaciones, solución de problemas |
| [Arquitectura](architecture.md) | Los programas, el camino de un push, lo que se guarda y dónde, en qué se confía |
| [Almacenamiento](storage.md) | Las bases de datos de las aplicaciones; los buckets, para los programas que hablan S3 |
| [Servicios](services.md) | Instalados con un clic: un almacén de contraseñas, una vigilancia, un blog; los que otros publican |
| [Facturación](billing.md) | Lo que consume cada cosa, día a día, para el servidor y cada organización |
| [Recomendaciones](advice.md) | Lo que podría ir mejor, lo que costaría y lo que cambiaría un nodo perdido |
| [Varios servidores](servers.md) | Servidores en paralelo, un clúster y lo que hace hoy |
| [API](api.md) | Autenticación, cada ruta, eventos en directo |
| [Línea de comandos](cli.md) | `hostrix`: inicio de sesión, varios servidores, cada comando, scripts |

## En cinco minutos

1. Un VPS de cualquier proveedor, con un Linux corriente (x86_64 o ARM64; [cuáles](install.md#el-servidor)), y acceso SSH como root.
2. Instale, con Docker y el cortafuegos:

   ```sh
   curl -fsSL https://raw.githubusercontent.com/maxlestage/HOSTRIX/master/scripts/install.sh \
     | HOSTRIX_EMAIL=usted@example.com HOSTRIX_DOCKER=1 HOSTRIX_FIREWALL=1 bash
   ```

   Se pide la contraseña de la cuenta propietaria.
3. Abra el panel por un túnel SSH, desde su ordenador:

   ```sh
   ssh -L 7070:127.0.0.1:7070 root@su-servidor
   ```

   y después <http://localhost:7070>, e inicie sesión.
4. Cree una aplicación, vincule su repositorio de GitHub, haga push: se
   construye, se despliega y queda accesible en `<nombre>.<domains.base>`, con
   un certificado.

## Cómo encaja todo

- **hostrixd** (usuario `hostrix`, sin privilegios): la API y el panel
  (`127.0.0.1:7070`), el proxy inverso (puertos 80 y 443, mantenidos por
  systemd mediante `hostrixd.socket`), las construcciones, los despliegues, las
  comprobaciones de salud, los registros, las métricas, las copias de
  seguridad, las alertas. Su estado es una base de datos embebida y cifrada en
  `/var/lib/hostrix`.
- **hostrix-agent** (root, solo derechos de red): el cortafuegos nftables, el
  bloqueo de atacantes SSH, las actualizaciones del propio HOSTRIX.
- **El panel**: Egui compilado a WebAssembly, servido por hostrixd, utilizable
  e instalable en un teléfono, en español, inglés y francés.

El diseño se describe en [ARCHITECTURE.md](../ARCHITECTURE.md); el contrato de
la API en [openapi.json](../openapi.json).
