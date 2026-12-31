# MH-P08 · Ejecución y recuperación del inventario

[Arquitectura](arquitectura.md) · [Contratos](contratos.md) · [ADR 0002](../adr/0002-confirmacion-de-lotes.md)

## Trabajo y concurrencia

Propuesta inicial de un recorrido activo por cuenta y de un escritor por base local; el [motor](../../crates/engine/src/lib.rs) la aplica. Un segundo inicio para la misma cuenta y alcance devuelve la referencia activa si el solicitante puede verla. Un ámbito incompatible requiere esperar o cancelar. Los trabajos pausados siguen ocupando el recorrido, sin reservar un ejecutor. Mantener el límite global de trabajo y los presupuestos de cuota por proveedor y cuenta separados. Alternar cuentas elegibles para que una espera no detenga las demás.

| Estado | Salida permitida | Efecto |
| --- | --- | --- |
| Pendiente | En curso, pausado o cancelado | La adquisición exclusiva asigna una reserva con vencimiento. |
| En curso | En curso, en espera, pausado, completado, cancelado o fallido | Cada lote válido incrementa la versión. El fin exige conciliación cuando proceda. |
| En espera | Pendiente, pausado o cancelado | Liberar la reserva. El reloj habilita un nuevo intento tras la espera. |
| Pausado | Pendiente o cancelado | Mantener solo el progreso confirmado. Reanudar exige autorización vigente. |
| Completado, cancelado o fallido | Ninguna | Conservar el resultado y la causa según retención. Una nueva ejecución recibe otra identidad. |

El modelo de [MH-P14](../12-poc/README.md) usa menos estados.

| Modelo | Estado del diseño |
| --- | --- |
| pending | Pendiente |
| partial | En curso o pendiente del siguiente lote |
| waiting | En espera |
| paused | Pausado |
| complete, failed | Completado, fallido |
| reconnect | Pausado, con la cuenta en Reautorizar |

La cancelación no está representada en el modelo.

Un trabajador renueva su reserva antes de vencer si sigue autorizado. Al caducar, el coordinador devuelve el trabajo a pendiente de forma condicional e invalida la reserva anterior. El siguiente trabajador recibe un número superior. Ni un cambio de hora ni un reintento deben reutilizar números. Pausar, cancelar y desconectar invalidan inmediatamente la reserva en el almacén.

## Recorrido de una página

```mermaid
sequenceDiagram
    participant E as Ejecutor
    participant A as Autoridad local
    participant C as Conector
    participant D as Datos
    E->>D: Reservar trabajo y leer posición
    E->>A: Verificar acceso y generación
    alt Acceso denegado
        E->>D: Detener si la reserva sigue vigente
    else Acceso vigente
        E->>C: Solicitar metadatos fuera de transacción
        C-->>E: Página o fallo
        alt Página válida
            E->>D: Confirmar con condiciones de versión y acceso
            D-->>E: Confirmado, repetido u obsoleto
        else Fallo
            E->>D: Registrar causa sin avanzar la posición
        end
    end
```

Para Gmail, una página de identificadores aún requiere completar la proyección de metadatos. Si falla una lectura individual, resolver o reintentar sin saltar el mensaje. Si una página externa se procesa en lotes menores, persistir dentro de la misma unidad el progreso interno y la referencia de página, o repetir la página externa idempotentemente. Solo pasar a la continuación externa tras resolver la página entera.

## Unidad de confirmación

1. Recibir un lote con identidad estable por trabajo, versión de entrada y sublote. Abrir una transacción local corta. La generación de acceso y la reserva se comprueban en el mismo límite de consistencia que la escritura.
2. Verificar que la cuenta conserva autorización y que el ámbito coincide. Si el mismo lote ya se confirmó con el mismo contenido normalizado, devolver su recibo sin modificar nada. Un contenido distinto para la misma identidad exige conciliación. No revelar recibos a actores sin acceso.
3. Para un lote nuevo, exigir estado en curso, reserva vigente, propietario, número de reserva, versión y posición de entrada esperados. Serializar esta comprobación con la desconexión y el cambio de propietario mediante bloqueo o actualización condicional. Si se pierde la condición, revertir todo.
4. Insertar o actualizar por identidad. Registrar retiradas en su ámbito. Derivar contadores de la revisión o ajustar las diferencias entre valor anterior y nuevo. Nunca sumar el tamaño de página como número de mensajes nuevos.
5. Guardar revisión, recibo, posición siguiente, versión y estado del trabajo junto con los cambios. Si termina la ronda válida, publicar la nueva revisión y el cursor incremental correspondiente en el mismo paso. Confirmar. Solo entonces notificar progreso.
6. Si se pierde la respuesta tras confirmar, releer el recibo y la posición antes de repetir. Un trabajador obsoleto no puede cambiar el siguiente lote ni registrar fallos contra el propietario nuevo.

**Carrera con la desconexión.** Si la desconexión confirma primero, el resultado en vuelo se descarta. Si el lote confirma primero, sus datos quedan sujetos a la política de retención y la desconexión impide los siguientes lotes. La comprobación previa a la red por sí sola no resuelve esta carrera.

## Publicación y conciliación

En una carga completa, construir una revisión de trabajo separada del último resultado publicado. Exponer el progreso confirmado como parcial. No borrar ausencias deducidas de un recorrido incompleto. Tras el barrido, incorporar cambios desde la referencia inicial cuando exista, terminar las particiones requeridas y publicar la revisión. Si falta continuidad, indicar la limitación o reconstruir el ámbito. Un primer inventario vacío válido termina con cero mensajes.

En una actualización incremental, partir de la última revisión publicada. Mantener el cursor estable anterior hasta consumir todas las páginas de la ronda. Para Graph, conservar posiciones por carpeta y conciliar movimientos antes de publicar el total común. En IMAP, si falta identidad transversal, informar de apariciones por carpeta. La revisión lógica no obliga a duplicar físicamente todas las filas.

## Tratamiento de fallos

| Causa | Respuesta del coordinador |
| --- | --- |
| Cuota temporal o indisponibilidad | Respetar la espera indicada, aplicar espera creciente acotada si falta y persistir próximo intento. Agotado el presupuesto, pausar con causa. |
| Revocación o permiso insuficiente | Invalidar el acceso afectado, detener trabajos y solicitar revisión. Un límite de frecuencia no equivale a revocación. |
| Cursor caducado o UIDVALIDITY distinto | Invalidar la posición afectada. Iniciar reconstrucción con identidad nueva y conservar el último resultado completo con su corte. |
| Página sin avance o continuación repetida | Detectar ciclo dentro de la ronda, detener en estado fallido y conservar la posición válida. Evitar bucles sin límite. |
| Respuesta mal formada o destino no permitido | Fallar sin seguir enlaces ni registrar el contenido. Revisar la configuración antes de reiniciar. |
| Disco lleno o fallo del almacén | Revertir el lote. Si tampoco se puede registrar el fallo, detener al ejecutor y recuperar desde la reserva vencida cuando el almacén vuelva a estar disponible. |
| Reserva obsoleta | Descartar respuesta y detener ese ejecutor sin sobrescribir el estado del sucesor. |

## Ensayos que debe cubrir MH-P14

Usar los [casos de aceptación](../01-product/aceptacion.md), las [pruebas de seguridad](../04-security/pruebas.md) y el inventario sintético. Repetir con reloj, transporte y almacén controlados. La última columna indica la prueba del [modelo en memoria](../12-poc/README.md) que cubre cada fila. Ninguna acredita durabilidad ni concurrencia real. Esas garantías corresponden al motor.

| Prueba | Estímulo | Resultado observable | Referencia | Prueba del modelo |
| --- | --- | --- | --- | --- |
| ARQ-01 | Pedir m01 de B desde A con caché caliente | Denegación previa al proveedor, sin datos de B | ACC-01, T02 | ACC-01 ARQ-01, sin caché |
| ARQ-02 | Interrumpir antes de confirmar la segunda página y reiniciar | Seis confirmados, después doce únicos | SYN-02, T07 | Pendiente, necesita reiniciar un proceso real |
| ARQ-03 | Perder la respuesta de confirmación y repetir el mismo lote | Un recibo y una transición de versión, recuento idéntico | SYN-01 | ARQ-03 |
| ARQ-04 | Caducar la reserva, adjudicarla de nuevo y entregar el resultado antiguo | Solo avanza el propietario vigente | AUT-01 | ARQ-04 |
| ARQ-05 | Forzar ambos órdenes entre desconexión y confirmación de página 2 | Seis o doce según el orden de confirmación, sin más consultas | PRV-01, T03 | ARQ-05 |
| ARQ-06 | Entregar página vacía con continuación y luego fin sin registros | Se visita la continuación y termina con cero | ANA-01 | ARQ-06 |
| ARQ-07 | Omitir fecha y tamaño de m12 y repetir un evento de lectura | Cobertura parcial, tamaño desconocido y recuento sin doble ajuste | MSG-01, ANA-01 | ARQ-07 |
| ARQ-08 | Interrumpir reconstrucción por cursor inválido durante una baja aparente | Última revisión completa intacta, sin baja inferida | SYN-02, PRV-03 | ARQ-08 |
| ARQ-09 | Simular saturación en A con trabajo elegible en B y reloj fijo | B avanza y A respeta el instante de reintento | ACC-02, T07 | ARQ-09 |
| ARQ-10 | Ejecutar sin IA ni agentes y revisar solicitudes y trazas de error | Solo metadatos permitidos, sin secretos ni escrituras | SEC-01, SEC-02, NFR-01 | SEC-01 y SEC-02 |
| ARQ-11 | Agotar disco en la actualización de posición y luego recuperar | Ninguna fila del lote fallido visible sin su posición | SYN-02, T07 | ARQ-11, sin disco real |
| ARQ-12 | Restaurar en aislamiento y repetir perfiles de carga | Sin reactivar bajas ni tareas, medidas separadas por perfil | NFR-02, NFR-03, T09 | Pendiente |

La [medición de MH-P07](../05-technology/mediciones.md) confirma una reversión controlada y la repetición de filas idénticas en un laboratorio. Los fallos abruptos, carreras y cambios incrementales requieren ensayos adicionales.
