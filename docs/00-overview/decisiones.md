# MH-P00 · Origen y decisiones

## El problema

Una limpieza puntual por antigüedad puede eliminar justificantes junto con promociones. Repetirla en cada proveedor multiplica el trabajo y dificulta explicar qué pasó. El objetivo es mantener el correo organizado sin perder el contexto de cada cuenta.

## Acuerdos de producto

| Decisión | Consecuencia comprobable |
| --- | --- |
| Software libre autoalojado | El uso básico debe ser posible sin servicios propios del autor. El repositorio incluye Apache-2.0. |
| Varias cuentas desde el diseño | Toda referencia a un mensaje incluye cuenta y proveedor. Un identificador remoto aislado no basta. |
| Gmail, Outlook e IMAP como objetivos | Consultar capacidades por cuenta. Una categoría interna no implica que exista una carpeta equivalente. |
| Privacidad por defecto | Reducir metadatos, evitar cuerpos y adjuntos persistentes y mantener la IA externa desactivada. |
| Reglas explicables | Mostrar condición, excepción, acción y alcance antes de modificar mensajes. La protección prevalece. |
| Integración opcional con agentes | El agente consulta operaciones acotadas sin recibir credenciales del proveedor. |
| Primer hito de solo lectura | Ninguna modificación remota, incluido el estado de lectura. |
| Identidad propia | MailHerd forma parte de Universo Invisible. El catálogo comparte estilo y cada producto conserva su nombre. |

## Propuestas pendientes de evidencia

| Propuesta | Validación previa |
| --- | --- |
| Go y monolito modular | Medir tiempo, memoria y recuperación tras interrupción en un buzón sintético. Documentar equipo, volumen y método. |
| SQLite local | Comprobar concurrencia, migración y restauración. Añadir PostgreSQL solo ante una necesidad demostrada. |
| Vue 3 y TypeScript | Probar una tabla accesible de resultados con filtros por cuenta y navegación por teclado. |
| Gmail API, Microsoft Graph e IMAP | Estudiar autorización, cuotas, paginación, sincronización incremental, revocación y capacidades por proveedor. |
| MCP y automatización | Delimitar permisos por cuenta, diferenciar simulación de ejecución y probar denegaciones. |
| Docker y binarios | Reproducir la instalación en un entorno limpio sin dependencias privadas. |

MH-P08 propone un [proceso modular](../adr/0001-proceso-modular.md) y la [confirmación conjunta de lote y progreso](../adr/0002-confirmacion-de-lotes.md). Ambos registros esperan validación con el prototipo.

Registrar decisiones técnicas relevantes en docs/adr/ al tomarlas. Incluir contexto, alternativas, evidencia, decisión, consecuencias y condición de revisión. No existe aún una selección definitiva de stack.
