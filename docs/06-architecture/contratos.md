# MH-P08 · Contratos del inventario

[Arquitectura](arquitectura.md) · [Sincronización](sincronizacion.md) · [Capacidades documentadas](../03-providers/viabilidad.md)

Los nombres describen operaciones lógicas. No fijan rutas HTTP, clases, serialización ni esquema físico. El actor procede de la sesión verificada. El servicio resuelve cada referencia dentro de las cuentas permitidas antes de acceder al caché, al almacén de mensajes o al proveedor.

## Entradas del servicio

| Operación | Entrada | Salida y condición |
| --- | --- | --- |
| Iniciar inventario | Cuenta, filtros admitidos, identificador de solicitud | Referencia y estado. Repetir la misma solicitud del mismo actor y cuenta con los mismos parámetros devuelve el mismo trabajo. Si cambian los parámetros se devuelve conflicto. |
| Consultar estado | Referencia de trabajo | Estado, fase, revisión, procesados únicos, cobertura, próxima fecha de intento si existe y causa pública. |
| Consultar informe | Cuenta, ámbito y revisión autorizada | Corte, cobertura y agregados de esa revisión. Si no está disponible, indicarlo sin cambiar a otra silenciosamente. Tras desconectar solo puede leerlo el titular con acceso local, y el servicio lo comprueba en cada consulta. |
| Pausar o reanudar | Referencia de trabajo y versión esperada | Nueva versión. Reanudar conserva el último lote solo si continúan vigentes la autorización, el ámbito y el cursor. |
| Cancelar | Referencia de trabajo | Estado terminal. Repetir la cancelación no repite efectos. La próxima solicitud nueva obtiene otro trabajo. |
| Desconectar | Cuenta y generación esperada | Estado local y situación de la revocación remota. Una petición antigua no puede desconectar una vinculación posterior. |

Cada petición comprueba actor, operación y cuenta, también cuando recupera un resultado previo. El rechazo no revela si existe un trabajo de otra cuenta. El servicio no acepta como entrada del cliente credenciales de Gmail, direcciones de continuación ni el siguiente cursor. La contraseña de IMAP se recibe una vez desde la ventana y se guarda solo en el almacén protegido.

## Contratos de salida

| Operación | Entrada | Resultado |
| --- | --- | --- |
| Resolver acceso | Actor, cuenta, operación | Ámbito autorizado con generación y permisos vigentes o denegación. |
| Observar capacidades | Referencia autorizada | [Evidencia de capacidades](../07-capabilities/modelo.md) y limitaciones para ese ámbito. Lo desconocido no habilita acciones. |
| Reservar trabajo | Instante y capacidad de ejecución disponible | Trabajo elegible, versión, vencimiento y número de reserva creciente o ausencia de trabajo. |
| Leer página | Ámbito, posición de entrada, límite y señal de cancelación | Página válida o fallo clasificado. El conector gestiona internamente los detalles de transporte. |
| Confirmar lote | Trabajo, generación, reserva, versión, posición esperada y página normalizada | Revisión confirmada, repetición ya confirmada o rechazo por estado obsoleto. |
| Registrar interrupción | Mismas precondiciones de propiedad y fallo clasificado | Próximo intento o estado de salida. No avanza posición ni cambia mensajes. |
| Consultar revisión | Ámbito autorizado y revisión | Vista coherente y acotada para el informe. |
| Obtener hora y emitir diagnóstico | Reloj sustituible y campos permitidos | Tiempo UTC reproducible y evento saneado. El fallo del diagnóstico no provoca una segunda confirmación. |

## Datos y claves

| Concepto | Componentes y significado |
| --- | --- |
| Ámbito | Proveedor, cuenta local, selección de carpetas o etiquetas, filtros normalizados y versión de su interpretación. Cambiar la selección crea otro recorrido. |
| Ejecución | Trabajo, ámbito, generación de acceso, modo completo o incremental, instante inicial, corte de referencia y revisión base opcional. |
| Identidad | Gmail usa id de mensaje. Graph usa ImmutableId dentro del buzón. IMAP usa carpeta, UIDVALIDITY y UID. Siempre anteponer proveedor y cuenta. El hilo solo agrupa. |
| Observación | Identidad, hilo opcional, remitente normalizado opcional, recepción UTC opcional, lectura conocida o desconocida y tamaño medido, estimado o desconocido. Un tamaño conocido puede ser cero. |
| Cambio | Alta o actualización de una observación, retirada de una pertenencia o baja confirmada. La salida de una carpeta no prueba la desaparición global. |
| Página | Posición de entrada, cambios validados, continuación o fin explícito, indicios de cobertura y referencia incremental candidata si procede. Una página vacía puede tener continuación. |
| Posición | Inicio, cursor de página opaco o fin del recorrido. Vincular al ámbito, la ejecución, la generación y, si procede, la carpeta. Mantener aparte el cursor incremental de una ronda completada. |
| Informe | Revisión, cobertura del recorrido, corte, alcance, exclusiones, mensajes posteriores al corte excluidos, mensajes únicos, distribución por remitente, periodo y lectura, con los estados de lectura desconocidos aparte, subtotales de bytes por calidad y número de ausencias. |

Usar cambios parciales con semántica explícita. Campo omitido en un evento incremental significa conservar el valor previo. Desconocido declarado significa que ese dato ha dejado de estar disponible. Si una actualización no permite reconstruir el registro, recuperar los metadatos permitidos o detener ese lote como incompleto. Nunca inferir lectura o tamaño a partir del silencio del proveedor.

## Ejemplo observable

Sobre el [inventario de MH-P02](../01-product/inventario.csv) con reloj fijo y cuenta A, tras el primer lote el informe parcial presenta seis mensajes y dos sin leer. Después del segundo hay doce mensajes en once hilos, seis por mes y cuatro sin leer. Once tamaños estimados suman 11 264 bytes y falta un tamaño. B conserva dos mensajes distintos aunque repita identificadores.

Si el proveedor no entrega la fecha interna de m12, el recorrido puede terminar con doce mensajes y cobertura temporal parcial. Enero suma seis, febrero cinco y un mensaje carece de periodo. El informe no emplea la fecha de envío como sustituto. La fecha de corte indica la referencia del recorrido. No garantiza una instantánea remota si el proveedor no puede ofrecerla.
