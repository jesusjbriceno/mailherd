# MH-P08 · Arquitectura del inventario

Propuesta de diseño para la primera prueba de concepto. El recorrido debía funcionar con una cuenta ficticia, un conector simulado y un cliente local. Hoy el [motor](../../crates/engine/src/lib.rs) y la [aplicación de escritorio](../../apps/desktop/src/main.rs) siguen este diseño. Los conectores de solo lectura de Gmail, IMAP y Outlook están implementados; los de IMAP y Outlook solo se han probado con un servidor simulado.

- [Contratos de módulos y datos](contratos.md)
- [Ejecución, recuperación y pruebas](sincronizacion.md)
- [ADR 0001 · Proceso modular](../adr/0001-proceso-modular.md)
- [ADR 0002 · Confirmación de lotes](../adr/0002-confirmacion-de-lotes.md)

## Qué recibe el usuario

Al iniciar el inventario se obtiene una referencia de trabajo. El cliente puede cerrarse y consultar después el último estado confirmado. Si el proveedor interrumpe el recorrido tras seis mensajes, el resultado muestra seis, el corte y la causa de la interrupción. Los datos de una ejecución anterior se consultan aparte con su propio corte. Una autorización retirada impide empezar nuevas lecturas y descarta las respuestas en vuelo.

## Aplicación de escritorio

El [ADR 0003](../adr/0003-aplicacion-de-escritorio.md) sitúa esta arquitectura en una aplicación con Rust y Tauri. Cerrar la ventana no detiene el inventario, que continúa en la bandeja del sistema. Al salir por completo o apagar el equipo, el trabajo se reanuda desde el último lote confirmado en el siguiente arranque.

| Parte | Responsabilidad | No puede |
| --- | --- | --- |
| Interfaz | Mostrar informes y pedir operaciones de una lista cerrada | Guardar credenciales o cursores, abrir archivos o usar la red |
| Aplicación | Ventana, bandeja, permisos de la interfaz y arranque | Decidir sobre datos o autorización |
| Motor | Cuentas, trabajos, confirmación de lotes, informes y persistencia | Depender de la ventana o de Tauri |

El actor es el usuario de la sesión del sistema operativo. Cada cuenta de correo guarda su propia configuración de acceso: [Google](../13-gmail/README.md) , una [contraseña IMAP](../14-imap/README.md) protegida o el permiso de [Outlook](../16-outlook/README.md). Varias cuentas pueden compartir la misma sin compartir autorización ni datos.

## Dependencias

Las flechas representan dependencias de código. Los adaptadores implementan contratos definidos por la aplicación. El punto de composición elige las implementaciones y las conecta al arrancar.

```mermaid
flowchart TD
    Cliente[Cliente local] --> Casos[Casos de uso]
    Agente[Agente opcional] --> Casos
    Ejecutor[Ejecutor de trabajos] --> Casos
    Casos --> Dominio[Dominio]
    Casos --> Puertos[Contratos de salida]
    Puertos --> Dominio
    Simulador[Proveedor simulado] --> Puertos
    Datos[Almacén local] --> Puertos
    Proveedor[Adaptador de correo] --> Puertos
```

| Responsable | Decisiones que le pertenecen | Límite |
| --- | --- | --- |
| Cuentas | Identidad local, vínculo remoto, autorización, capacidades observadas y generación de acceso | Solo devuelve una referencia autorizada al trabajo. El adaptador de credenciales custodia el secreto. |
| Inventario | Identidad del mensaje, observaciones, cobertura y agregación | Desconoce SDK, transporte, tablas y formato de los cursores. |
| Coordinación | Inicio, reserva, cancelación, límites por cuenta, reintentos y finalización | Delega las llamadas externas y confirma resultados a través de un único contrato transaccional. |
| Adaptador de correo | Traducir el alcance, validar continuaciones y normalizar resultados y errores | No puede publicar un informe, alterar el progreso persistente ni pedir permisos adicionales. |
| Persistencia | Unicidad, exclusión, versión, lotes, cursores y visibilidad tras confirmar | No llama al proveedor ni interpreta reglas de negocio. |
| Consulta | Autorizar cada acceso y construir el informe desde una revisión confirmada | No consulta el buzón para completar huecos ni combina revisiones. |
| Diagnóstico | Eventos acotados de fase, duración, causa y contadores | No recibe respuestas originales, enlaces de continuación ni direcciones. |

La primera versión puede compartir un proceso. La red queda fuera de las transacciones. La espera por cuota libera la capacidad de ejecución. Las responsabilidades permanecen aunque cambien el lenguaje, el motor de datos o la forma de instalación.

## Ciclo de una cuenta

```mermaid
stateDiagram-v2
    [*] --> Pendiente
    Pendiente --> Activa: Identidad y permisos verificados
    Pendiente --> Desconectada: Cancelación
    Activa --> Reautorizar: Revocación o acceso insuficiente
    Activa --> Desconectada: Desconexión local
    Reautorizar --> Pendiente: Nuevo consentimiento
    Reautorizar --> Desconectada: Retirada local
    Desconectada --> Pendiente: Nueva vinculación
```

- Una cuenta local se vincula a una identidad remota verificada dentro de un proveedor. Otra identidad exige otra cuenta local. El correo visible es un atributo de presentación.
- Cada nueva autorización o invalidación cambia la generación de acceso. Desconectar invalida la generación, cancela sus trabajos y bloquea sus nuevas consultas remotas en una operación local. Las reservas anteriores quedan sin efecto.
- Registrar por separado si la revocación en el proveedor se confirmó o sigue pendiente. Una reconexión no reactiva trabajos antiguos ni reutiliza sus cursores. Volver a evaluar el alcance y comenzar una nueva ejecución.
- La desconexión conserva el inventario según la política de retención. Solo puede consultarlo el titular, con autorización local de lectura vigente. El borrado local es una operación distinta que incluye datos derivados, cachés y el registro de bajas para restauraciones. Los plazos siguen abiertos en [MH-P06](../04-security/amenazas.md).

## Extensiones y límites del primer hito

La simulación de reglas podrá consumir una revisión fija del inventario y producir propuestas con referencias y motivos. Una ruta futura de ejecución deberá revalidar alcance, protección y versión antes de cada mutación. El conector de inventario carece de operaciones de envío, archivo, marcado, baja y borrado.

Un adaptador HTTP o MCP podrá invocar casos de uso autorizados. Para el perfil lector se propone consultar estado e informe mediante referencias locales. Iniciar un trabajo requiere un permiso distinto. Las respuestas omiten secretos y cursores. El contenido del mensaje y la salida de un modelo son datos sin autoridad. Aplicar [T10 y T11](../04-security/pruebas.md) al ampliar la superficie.

[MH-P09](../07-capabilities/modelo.md) propone cómo representar y actualizar capacidades por cuenta. [MH-P10](../08-rules/motor.md) describe la prioridad de las protecciones. El contrato de lectura no presupone equivalencia entre etiquetas, categorías y carpetas.
