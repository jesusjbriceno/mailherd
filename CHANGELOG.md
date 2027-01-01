# Registro de cambios

Este archivo recoge los cambios de MailHerd. Sigue el formato de [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/). Todavía no hay versiones publicadas.

## Sin publicar

### Añadido

- Aplicación de escritorio en Rust, Tauri 2 y SQLite local para Windows x64. Permanece en la bandeja del sistema, reanuda el inventario tras un corte y no abre puertos salvo el retorno temporal de la autorización de Gmail u Outlook.
- Cuatro cuentas de ejemplo con datos inventados para probar la aplicación sin conectar nada.
- Conector de Gmail de solo lectura con el permiso `gmail.metadata`: lee remitente, fecha, etiquetas y tamaño estimado, sin cuerpos, asuntos ni escrituras.
- Conector IMAP de solo lectura con contraseña de aplicación, comprobado por TLS en el puerto 993. Probado solo con un servidor simulado; todavía no con una cuenta real.
- Conector de solo lectura para cuentas personales de Outlook con el permiso `Mail.ReadBasic`. Probado solo con un servidor simulado. No se puede usar hasta registrar MailHerd en Microsoft.
- Detalle del inventario de una cuenta o de todas juntas: todos los remitentes con buscador y mensajes por mes. Solo usa datos ya guardados. Indica los remitentes y fechas desconocidos y los inventarios sin completar.
- Reglas en modo simulación sobre el inventario de una cuenta. Combinan remitente, dominio, antigüedad, lectura y tamaño, con excepciones, y solo pueden proponer archivar o proteger. La ventana muestra cuántos mensajes afectaría cada regla, el motivo y algunos ejemplos. No se guardan, no cambian el correo y avisan de que no se sabe qué mensajes están destacados.
- Autorización OAuth con PKCE y retorno por loopback. Cada cuenta de Gmail tiene su propio acceso de Google.
- Inventario reanudable con cuentas, trabajos, confirmación de lotes y transiciones de estado.
- Inventarios cifrados con SQLCipher en Windows. La clave se guarda protegida con DPAPI.
- Credenciales de Gmail y Outlook y contraseñas de IMAP protegidas con DPAPI en Windows. En otros sistemas el almacén no está disponible y no se pueden conectar cuentas.
- Motor de reglas, capacidades y agentes como simulaciones locales con datos sintéticos.
- Prototipo de interfaz en el navegador para revisar el inventario y las simulaciones.
- Documentación de producto, seguridad, arquitectura y entorno, y guías para conectar cuentas de Gmail, IMAP y Outlook.
- Verificación local e integración continua en Linux, Windows y macOS.
- Paquete MSIX para Microsoft Store, en preparación, y [política de privacidad](PRIVACY.md).

### Cambiado

- La ventana ya no recuenta todos los mensajes cada segundo. Con tres cuentas simuladas de 200.000 mensajes, actualizarla pasa de 5,7 segundos a menos de un milisegundo. Las [mediciones](docs/05-technology/mediciones.md#inventario-con-un-buzón-grande) explican el método.
- El total de mensajes de la ventana suma las mismas cifras que muestran las tarjetas, también en cuentas desconectadas.

### Seguridad

- Alcance de solo lectura y aislamiento de datos por cuenta.
- Pruebas automatizadas de credenciales, cifrado, separación de cuentas y lectura IMAP de solo lectura contra un servidor simulado.

Pendiente para próximas entregas: varias cuentas reales a la vez, un buzón grande real, instalar y probar los conectores de IMAP y Outlook con cuentas reales, instaladores firmados, guardar y ejecutar reglas, limpieza reversible, agentes con acciones y una auditoría de seguridad independiente.
