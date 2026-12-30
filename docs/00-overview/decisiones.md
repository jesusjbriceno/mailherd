# MH-P00 · Origen y decisiones

## El problema

Una limpieza puntual por antigüedad puede eliminar justificantes junto con promociones. Repetirla en cada proveedor multiplica el trabajo y dificulta explicar qué pasó. El objetivo es mantener el correo organizado sin perder el contexto de cada cuenta.

## Acuerdos de producto

| Decisión | Consecuencia comprobable |
| --- | --- |
| Software libre instalado en el equipo | Una persona sin perfil técnico puede instalarlo. El uso básico no depende de servicios del autor. El repositorio incluye Apache-2.0. |
| Aplicación de escritorio con Rust y Tauri | Empezar por Windows. Aceptada con condición en el [ADR 0003](../adr/0003-aplicacion-de-escritorio.md). |
| Sin página web sin inicio de sesión | La aplicación no publica ningún servicio. Una versión alojada requerirá autenticación propia. |
| Acceso a Gmail en modo personal | Cada persona [habilita sus cuentas](../13-gmail/README.md). La configuración de Google se guarda por cuenta. |
| Informes tras desconectar | Solo puede leerlos el titular desde su sesión del equipo. |
| Corte del inventario | Excluir los mensajes posteriores e indicar cuántos son. |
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
| SQLite local | Comprobar concurrencia, migración y restauración. Añadir PostgreSQL solo ante una necesidad demostrada. |
| Interfaz | Partir del prototipo de MH-P11 sin marco adicional. Evaluar Vue 3 y TypeScript si el mantenimiento lo justifica. |
| Conservar los informes hasta que el titular los borre | Contrastar con el límite de Google sobre copias permanentes. |
| Gmail API, Microsoft Graph e IMAP | Estudiar autorización, cuotas, paginación, sincronización incremental, revocación y capacidades por proveedor. |
| MCP y automatización | Delimitar permisos por cuenta, diferenciar simulación de ejecución y probar denegaciones. |
| Instaladores | Reproducir la instalación en un equipo limpio y comprobar la firma para Microsoft Store. |

MH-P08 propone un [proceso modular](../adr/0001-proceso-modular.md) y la [confirmación conjunta de lote y progreso](../adr/0002-confirmacion-de-lotes.md). Ambos registros esperan validación con el prototipo.

Registrar decisiones técnicas relevantes en docs/adr/ al tomarlas. Incluir contexto, alternativas, evidencia, decisión, consecuencias y condición de revisión. La selección de escritorio queda condicionada a su ensayo en Windows.
