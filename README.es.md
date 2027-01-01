<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/mailherd-dark.svg">
    <img alt="MailHerd" src="assets/brand/mailherd.svg" width="560">
  </picture>
</h1>

**Tu correo. Tus reglas. Tu infraestructura.**

MailHerd es una aplicación de escritorio de software libre para entender y organizar varios buzones desde tu equipo mientras sigues usando tu cliente de correo habitual. No tiene un servidor propio y funciona sin servicios de IA.

[English](README.md) · [Documentación](docs/README.md) · [Hoja de ruta](ROADMAP.md) · [Cambios](CHANGELOG.md) · [Contribuir](CONTRIBUTING.md) · [Seguridad](SECURITY.md) · [Privacidad](PRIVACY.md)

![MailHerd en Windows con el inventario de dos de sus cuatro cuentas de ejemplo inventadas](docs/assets/inventario.png)

> **Estado: desarrollo inicial.** La aplicación funciona en Windows y una cuenta real de Gmail ha completado su inventario. Todavía no hay descargas firmadas, así que hay que compilarla desde el código.

## Por qué

Ordenar años de correo suele obligarte a dar acceso a todos tus mensajes a un servicio ajeno o a repetir el mismo trabajo en cada cuenta. MailHerd lee cada cuenta desde tu equipo y muestra quién la llena. Las próximas versiones propondrán cambios que podrás revisar antes. Por ejemplo, si una tienda te envía una factura y una promoción el mismo día, MailHerd deberá explicar por qué protege la factura antes de proponerte limpiar la promoción.

## Qué funciona hoy

| Área | Estado |
| --- | --- |
| Inventario por cuenta: mensajes, hilos, leídos y sin leer, tamaño estimado y remitentes principales | Disponible |
| Detalle de una cuenta o de todas juntas: todos los remitentes, con buscador, y mensajes por mes | Disponible. Medido con buzones simulados de 200.000 mensajes; falta probar un buzón grande real |
| Cuentas de ejemplo con datos inventados, para probar la aplicación sin conectar nada | Disponible |
| Gmail de solo lectura, con un acceso separado para cada cuenta | Disponible en Windows. Probado con una cuenta real de 855 mensajes. Falta probar varias cuentas reales a la vez y buzones grandes |
| IMAP de solo lectura, con contraseña de aplicación | En pruebas. La ventana funciona en Windows, pero la lectura solo se ha probado con un servidor simulado y no se ha usado una cuenta real |
| Pausar, cerrar o sufrir un apagón y continuar después | Disponible |
| Inventarios cifrados y credenciales protegidas | Disponible en Windows |
| Cuentas personales de Outlook, de solo lectura | En desarrollo. El conector y la ventana solo se han probado con un servidor simulado. No se puede conectar hasta registrar MailHerd en Microsoft |
| Reglas | Solo simulación, una cuenta cada vez: muestra qué mensajes archivaría o protegería una regla y por qué. Las reglas no se guardan y nunca cambian tu correo. MailHerd no sabe qué mensajes están destacados |
| Ejecución de reglas, limpieza reversible y agentes | Previsto. Solo hay laboratorios con datos sintéticos |
| macOS y Linux | Previsto. El motor se prueba en ellos, pero aún no se pueden conectar cuentas reales |

## Privacidad desde el diseño

- MailHerd solo pide a Google `gmail.metadata`. No puede leer el cuerpo de los mensajes ni cambiar tu correo, y no solicita los asuntos.
- El inventario se guarda en tu equipo, cifrado con SQLCipher. Windows protege la clave, las credenciales de Gmail y la contraseña de IMAP para tu usuario.
- Tú creas tu propio acceso de Google, así que no pasa por un servicio compartido de MailHerd. La [guía de Gmail](docs/13-gmail/README.md) explica cada paso. La [guía de IMAP](docs/14-imap/README.md) explica cómo añadir una cuenta IMAP con una contraseña de aplicación. Una contraseña IMAP da acceso a todo el buzón aunque MailHerd solo lea, así que usa una contraseña de aplicación que puedas anular.
- Esto no te protege de un programa malicioso que ya se ejecute con tu usuario. El [modelo de amenazas](docs/04-security/amenazas.md) describe los límites. No se ha hecho una auditoría de seguridad independiente.

## Compilar y probar

El motor, los conectores de correo, el almacén de credenciales y el servicio de cuentas son módulos de Rust. Necesitas Rust estable, un compilador de C, Perl y make.

```sh
git clone https://github.com/jesusjbriceno/mailherd.git
cd mailherd
cargo test --locked
```

Estas pruebas usan servidores simulados y datos sintéticos. Nunca se conectan a un proveedor de correo.

Para crear el instalador de Windows, instala la CLI de Tauri 2 y ejecuta esto desde `apps/desktop` en Windows:

```sh
tauri build --bundles nsis
```

El instalador no está firmado y Smart App Control puede bloquearlo. La [guía del entorno](docs/11-environment/README.md) recoge los requisitos y los límites conocidos.

La comprobación de la documentación y los laboratorios de diseño necesitan Node.js 24.24.0 y ningún paquete. Ejecuta `npm run verify`.

## Cómo se organiza

| Ruta | Responsabilidad |
| --- | --- |
| [apps/desktop](apps/desktop/src/main.rs) | Aplicación Tauri y su ventana |
| [crates/service](crates/service/src/lib.rs) | Cuentas, permisos y un hilo de lectura por cuenta |
| [crates/gmail](crates/gmail/src/lib.rs) | Conector de Gmail de solo lectura y autorización |
| [crates/imap](crates/imap/src/lib.rs) | Conector IMAP de solo lectura, probado con un servidor simulado |
| [crates/outlook](crates/outlook/src/lib.rs) | Conector de Outlook de solo lectura, probado con un servidor simulado |
| [crates/oauth](crates/oauth/src/lib.rs) | Retorno seguro del navegador que comparten Gmail y Outlook |
| [crates/engine](crates/engine/src/lib.rs) | Inventario reanudable sobre SQLite |
| [crates/vault](crates/vault/src/lib.rs) | Credenciales protegidas por el sistema operativo |
| [tools/bench](docs/12-poc/README.md) | Laboratorios sintéticos para diseñar el inventario, las reglas y los agentes |

La [decisión sobre la aplicación de escritorio](docs/adr/0003-aplicacion-de-escritorio.md) explica por qué el proyecto usa Rust y Tauri.

## Participar

Puedes abrir incidencias y solicitudes de cambios en español o en inglés. Ayudan especialmente los detalles sobre proveedores, los casos reproducibles y las pruebas en otros sistemas. Nunca adjuntes correo real, direcciones, tokens ni archivos de cliente. Empieza por la [guía de contribución](CONTRIBUTING.md). Comunica las vulnerabilidades por el [canal privado](https://github.com/jesusjbriceno/mailherd/security/advisories/new).

La mayor parte de la documentación detallada está en español.

## Licencia

El código y los recursos gráficos se distribuyen bajo [Apache-2.0](LICENSE). Para forks, atribución y uso de Argos, consulta la [política de marca](docs/02-brand/marca.md).

Un proyecto de Universo Invisible.
