# MH-P09 · Capacidades por cuenta

Propuesta para los [contratos de MH-P08](../06-architecture/contratos.md). Los [ensayos locales](pruebas.md) comprueban una parte de la decisión con datos sintéticos. No hay conectores reales ni permisos concedidos por este documento.

## Pregunta que debe responder el servicio

¿Puede este actor realizar esta operación sobre este recurso de esta cuenta en este momento? El resultado tiene alcance individual. Si una regla abarca tres cuentas, devolver una evaluación por cada cuenta autorizada. Nunca combinar los permisos de distintas cuentas para construir un permiso global.

### Fuentes de la decisión

| Dimensión | Quién aporta el dato | Ejemplo de límite |
| --- | --- | --- |
| Actor | Sesión verificada y permisos locales de la herramienta o persona | Leer un informe no permite iniciar un inventario. |
| Política | Configuración vigente y protecciones del recurso | Un mensaje protegido queda fuera de una limpieza aunque el proveedor admita la operación. |
| Implementación | Operaciones habilitadas en la versión instalada | Una versión de solo lectura carece de ruta de escritura. |
| Consentimiento | Vínculo verificado, generación activa y alcance concedido para la operación | Una autorización anterior no sirve tras reconectar. |
| Proveedor | Contrato del adaptador, protocolo y observación autorizada | Una operación por hilo no satisface una solicitud por mensaje. |
| Cuenta | Características y restricciones observadas para el buzón y su partición | Una carpeta puede carecer de funciones presentes en otra. |
| Disponibilidad | Estado del servicio y presupuesto de cuota aplicables | Una espera por frecuencia tiene duración limitada y no revoca el consentimiento. |

La [comparativa documental](../03-providers/viabilidad.md) permite diseñar observaciones. Para habilitar una operación remota hace falta evidencia vigente del adaptador para esa cuenta. Ni una muestra de otro buzón ni una sugerencia de IA demuestran soporte.

## Catálogo inicial

Cada identificador describe un efecto. Las operaciones futuras se consideran deshabilitadas hasta que su fase implemente el control correspondiente.

| Operación | Ámbito y condición | Si falta |
| --- | --- | --- |
| `report.read` | Lectura local de una revisión autorizada, incluso tras desconexión si se conserva el acceso local | No consultar la red para reconstruirla. |
| `inventory.read` | Enumerar metadatos de una selección sin cambiar lectura ni solicitar contenido | Detener el recorrido afectado. |
| `changes.read` | Recuperar cambios en una partición con continuidad demostrable | Proponer un barrido autorizado con coste visible si la función no existe. |
| `notifications.receive` | Recibir avisos autenticados para solicitar conciliación | Evaluar consulta periódica como operación separada. |
| `rules.simulate` | Calcular propuestas sobre una revisión local fija sin mutar el buzón | Informar de la limitación sin solicitar escritura. |
| `message.label` | Añadir una etiqueta conservando otras pertenencias | Ofrecer clasificación virtual si el usuario la acepta. |
| `message.move` | Cambiar la ubicación de un mensaje a un destino concreto | Nunca sustituir por copia y borrado implícitos. |
| `message.archive` | Retirar de la bandeja con semántica y destino explícitos | Bloquear si el cambio afectaría al hilo completo. |
| `message.restore` | Revertir un cambio propio registrado sin eliminar cambios ajenos | No prometer reversibilidad si falta evidencia. |

La disponibilidad de un campo y la de una operación son independientes. Un mensaje sin tamaño no impide contar mensajes. Registrar por separado si la magnitud es medida, estimada o desconocida y cuántos registros la aportan. Una regla que requiere un valor ausente queda indeterminada para ese mensaje. Si puede afectar a su protección, excluirlo de cualquier acción destructiva.

## Observación y vigencia

Guardar cada observación de soporte con proveedor, cuenta local, operación, ámbito normalizado, generación de autorización y versión del adaptador. El ámbito distingue filtros, carpeta, destino y granularidad cuando proceda. Añadir procedencia, instante observado, vencimiento, resultado por dimensión y restricciones. El estado operativo temporal conserva su propia causa y fecha de revisión. No almacenar tokens, direcciones ni contenido del correo en esta ficha.

1. Resolver el ámbito en el servicio y comprobar los permisos locales antes de leer observaciones. El cliente no aporta hechos de confianza.
2. Obtener evidencias por una consulta de reconocimiento autorizada o por una respuesta previa válida. No ensayar escrituras para averiguar si serían posibles. Separar reconocimiento de evaluación para que una consulta de la interfaz no inicie tráfico remoto.
3. Considerar vigente la observación desde su instante de captura inclusive hasta el vencimiento exclusivo. Un instante futuro, una procedencia sin validar o evidencias contradictorias dejan el soporte sin confirmar. Definir los plazos por conector antes de su uso real.
4. Invalidar al desconectar, cambiar de generación, sustituir el adaptador o alterar el ámbito. Un cambio de UIDVALIDITY afecta a su carpeta. Descartar respuestas de reconocimientos anteriores que lleguen tarde.
5. Recalcular actor, política, protección y alcance efectivo en cada decisión. Un cambio de rol o regla invalida la decisión aunque la observación técnica siga vigente. No guardar un permiso efectivo compartido entre actores.

Una cuota agotada conserva el soporte conocido. Un cursor caducado requiere reconstruir la posición según [MH-P08](../06-architecture/sincronizacion.md). Ninguno de estos sucesos demuestra por sí solo que el proveedor haya retirado la función.

## Orden de evaluación

Aplicar la primera condición que resuelva la solicitud. Una autorización ausente o dudosa se trata como denegación. Una capacidad técnica dudosa queda sin confirmar.

| Orden | Condición | Estado | Acción |
| --- | --- | --- | --- |
| 1 | Actor, ámbito o política no permiten la petición | `denied` | Rechazo genérico antes de consultar evidencias. No revelar la existencia de recursos ajenos. |
| 2 | La operación no existe en la versión habilitada | `unsupported` | No pedir nuevos permisos para una función inexistente. |
| 3 | Operación exclusivamente local autorizada | `ready` | Seguir con la validación del recurso local, sin exigir conexión remota. |
| 4 | Acceso remoto inactivo o concesión insuficiente | `denied` | Detener. Ofrecer revisión de conexión solo a quien pueda administrarla. |
| 5 | La observación no pertenece al contexto actual o ha caducado | `unknown` | Solicitar una nueva observación por la vía autorizada. |
| 6 | Evidencia vigente de incompatibilidad en proveedor o cuenta | `unsupported` | Explicar la limitación y presentar alternativas independientes. |
| 7 | Falta evidencia del soporte requerido | `unknown` | Mantener bloqueada la operación. |
| 8 | Soporte demostrado con indisponibilidad transitoria | `temporary` | Indicar próximo intento si se conoce. Seguir el presupuesto del trabajo. |
| 9 | Soporte demostrado y disponibilidad confirmada | `ready` | Revalidar antes de producir efectos. Si la disponibilidad es incierta, devolver `unknown`. |

## Resultado común para interfaz, reglas y agentes

Devolver operación, estado, código de motivo estable, explicación localizada y opciones permitidas. Para el actor autorizado incluir referencia local, instante de evaluación y, si procede, fecha de reintento y limitaciones. Conservar internamente las versiones de política, observación y autorización para auditoría. Ante acceso cruzado devolver únicamente el rechazo genérico. Nunca presentar el resultado como credencial reutilizable.

| Situación sintética | Estado | Mensaje al usuario |
| --- | --- | --- |
| A tiene permiso vigente y responde | `ready` | Puedes actualizar el inventario de A. |
| B admite la lectura y está en pausa por cuota | `temporary` | B ha alcanzado el límite temporal. El trabajo está en espera. |
| La carpeta de C no admite etiquetas múltiples | `unsupported` | Puedes proponer una clasificación local sin mover el mensaje. |
| La observación de D ha vencido | `unknown` | Falta actualizar las capacidades de D. |
| Un agente solicita una cuenta fuera de su ámbito | `denied` | No tienes acceso a esta operación. |

### Entrega al motor de reglas de MH-P10

El [laboratorio de reglas](../08-rules/pruebas.md) ensaya este límite con respuestas simuladas.

Evaluar por separado el permiso de simular y la viabilidad de cada efecto previsto. Una simulación autorizada puede explicar por qué no se ejecutaría una acción. Una regla para varias cuentas debe mostrar resultados desglosados, sin ejecutar automáticamente las partes disponibles. Cualquier alternativa cambia la propuesta y exige evaluación propia.

Al ejecutar, volver a resolver actor, alcance, protección y versión de regla. Si han cambiado respecto a la propuesta revisada, detener el elemento afectado y mostrar el motivo. Para escrituras de inventario local, volver a comprobar generación y reserva al confirmar el lote. Para efectos remotos de resultado incierto, conciliar antes de repetir. Ver [T02, T03, T10 y T11](../04-security/pruebas.md).
