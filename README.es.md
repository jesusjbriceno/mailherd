<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/mailherd-dark.svg">
    <img alt="MailHerd" src="assets/brand/mailherd.svg" width="560">
  </picture>
</h1>

**Tu correo. Tus reglas. Tu infraestructura.**

MailHerd es un proyecto de software libre para organizar varios buzones desde tu equipo y seguir usando tu cliente de correo habitual. Prevé integrar Gmail, Outlook e IMAP y funcionar sin servicios de IA.

**En fase de diseño.** Hay documentación, recursos gráficos y un [ensayo de persistencia con datos sintéticos](docs/05-technology/mediciones.md). El [prototipo de escritorio](docs/11-environment/README.md) hace el inventario de cuatro cuentas inventadas. La conexión de solo lectura con Gmail está construida, y una primera cuenta real ya ha conectado, leído sus mensajes y retirado el acceso. El primer hito será una aplicación de escritorio instalable que haga un inventario de solo lectura de tus cuentas de Gmail. Empezará por Windows con [Rust y Tauri](docs/adr/0003-aplicacion-de-escritorio.md). Todavía no hay versiones para descargar.

**Prueba el [prototipo de interfaz](docs/09-interface/README.md).** Abre [index.html](docs/09-interface/index.html) desde el clon local para explorar dos cuentas simuladas, revisar propuestas y editar reglas. Al recargar se reinicia la demo.

Con Git y Node.js 24.24.0, ejecuta `npm run verify` o `node tools/verify.mjs` desde la raíz. No hace falta instalar paquetes. Consulta la [guía del entorno](docs/11-environment/README.md).

Ejecuta `npm run poc` para comprobar la [especificación del inventario de solo lectura](docs/12-poc/README.md) con un proveedor en memoria.

El [borrador para conectar Gmail](docs/13-gmail/README.md) explica cómo habilitará cada persona sus cuentas.

La [evaluación de proveedores](docs/03-providers/viabilidad.md) compara las capacidades documentadas y recoge las pruebas pendientes con cuentas simuladas.

El [modelo de amenazas](docs/04-security/amenazas.md) y el [plan de pruebas de seguridad](docs/04-security/pruebas.md) describen las protecciones propuestas. Su implementación y verificación están pendientes.

La [arquitectura propuesta para el inventario](docs/06-architecture/arquitectura.md) describe cómo reanudar el trabajo tras una interrupción y comprobar el acceso a cada cuenta.

El [modelo de capacidades](docs/07-capabilities/modelo.md) distingue permisos insuficientes, operaciones incompatibles, fallos temporales y capacidades desconocidas. Un ensayo local utiliza cuentas simuladas.

El [simulador local de reglas](docs/08-rules/pruebas.md) permite revisar propuestas sobre mensajes sintéticos. No puede modificar un buzón.

El [laboratorio de agentes](docs/10-agents/contrato.md) prueba permisos por cuenta, informes agregados y borradores inactivos sin agentes ni modelos externos.

Una tienda puede enviarte una factura y una promoción el mismo día. MailHerd deberá explicar por qué protege la factura y mostrar la promoción como candidata a limpieza antes de cambiar nada.

[English](README.md) · [Documentación](docs/README.md) · [Hoja de ruta](ROADMAP.md) · [Contribuir](CONTRIBUTING.md) · [Seguridad](SECURITY.md)

El código y los recursos gráficos se distribuyen bajo [Apache-2.0](LICENSE). Para forks, atribución y uso de Argos, consulta la [política de marca](docs/02-brand/marca.md).

Un proyecto de Universo Invisible. [Identidad visual de MailHerd](docs/02-brand/identidad.md)
