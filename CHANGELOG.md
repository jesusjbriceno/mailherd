# Registro de cambios

Este archivo recoge los cambios de MailHerd. Sigue el formato de [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/). Todavía no hay versiones publicadas.

## Sin publicar

### Añadido

- Aplicación de escritorio en Rust, Tauri 2 y SQLite local para Windows x64. Permanece en la bandeja del sistema, reanuda el inventario tras un corte y no abre puertos salvo el retorno temporal de la autorización de Gmail.
- Cuatro cuentas de ejemplo con datos inventados para probar la aplicación sin conectar nada.
- Conector de Gmail de solo lectura con el permiso `gmail.metadata`: lee remitente, fecha, etiquetas y tamaño estimado, sin cuerpos, asuntos ni escrituras.
- Autorización OAuth con PKCE y retorno por loopback. Cada cuenta tiene su propio acceso de Google.
- Inventario reanudable con cuentas, trabajos, confirmación de lotes y transiciones de estado.
- Inventarios cifrados con SQLCipher en Windows. La clave se guarda protegida con DPAPI.
- Credenciales de Gmail protegidas con DPAPI en Windows. En otros sistemas el almacén no está disponible y no se pueden conectar cuentas.
- Motor de reglas, capacidades y agentes como simulaciones locales con datos sintéticos.
- Prototipo de interfaz en el navegador para revisar el inventario y las simulaciones.
- Documentación de producto, seguridad, arquitectura y entorno, y guía para conectar cuentas de Gmail.
- Verificación local e integración continua en Linux, Windows y macOS.

### Seguridad

- Alcance de solo lectura y aislamiento de datos por cuenta.
- Pruebas automatizadas de credenciales, cifrado y separación de cuentas.

Pendiente para próximas entregas: varias cuentas reales a la vez, un buzón grande, instaladores firmados, Outlook, IMAP, reglas en la aplicación, limpieza reversible, agentes con acciones y una auditoría de seguridad independiente.
