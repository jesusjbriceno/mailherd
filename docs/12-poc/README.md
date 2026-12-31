# MH-P14 · Inventario de solo lectura

La [especificación ejecutable](../../tools/bench/poc.test.mjs) contrasta un [modelo de referencia](../../tools/bench/poc.mjs) en memoria con valores esperados independientes. No hay transporte, autorización OAuth real ni escritura remota. El objetivo es que un futuro adaptador pueda reproducir las mismas entradas y salidas.

## Reproducción

Desde la raíz, con el [entorno de MH-P13](../11-environment/README.md), ejecutar el conjunto específico o toda la verificación.

~~~sh
node tools/bench/poc.test.mjs
node tools/verify.mjs
~~~

El atajo npm run poc ejecuta el primer comando. Para carga, ejecutar por separado node tools/bench/inventory.mjs y registrar el entorno y las muestras según [MH-P07](../05-technology/mediciones.md).

## Contrato de referencia

Crear una instancia por cuenta. Reiniciar entre escenarios. El proveedor ficticio usa el [CSV de MH-P02](../01-product/inventario.csv) sin incorporar la clasificación a la proyección. El corte permanece fijo en 2026-03-01T00:00:00Z aunque avance el reloj.

| Operación del doble | Comportamiento observable |
| --- | --- |
| createInventory | Vincula el ámbito a una cuenta y prepara dos registros separados de operaciones y diagnósticos. Admite otras filas sintéticas. |
| authorize | Representa un consentimiento nuevo. Solo admite la cuenta vinculada y gmail.metadata. Cambia la generación de acceso e inicia un recorrido. |
| restart | Inicia otro recorrido con la autorización vigente y conserva el informe publicado. |
| reserve, fetch y commit | Separan la reserva del trabajo, la consulta al proveedor y la confirmación del lote. Permiten entregar una respuesta tarde o dos veces. |
| step | Encadena las tres anteriores. Los indicadores de fallo son entradas del banco de pruebas, nunca del cliente. |
| resume | Continúa un trabajo pausado sin perder lo confirmado. Se rechaza en cualquier otro estado o sin autorización. |
| report y published | Distinguen el progreso de la última revisión completa. Solo responden al titular, también tras desconectar. El rechazo no indica si existe un informe. |
| advance y revoke | Avanzan los milisegundos simulados o invalidan el acceso. |

## Resultados exigidos

- **ACC-01, ACC-02 y PRV-01.** Denegar el acceso cruzado antes de consultar, mantener doce registros en A y dos en B y detener el recorrido al revocar. Continuar requiere otra autorización.
- **Confirmación.** Un lote solo se guarda si coinciden generación, recorrido, reserva, versión y posición. Una respuesta anterior a la caducidad, a un cambio de ejecutor o a una nueva autorización no modifica nada. Repetir el mismo lote devuelve el mismo recibo. Otro contenido para la misma versión es un conflicto.
- **SYN-01 y SYN-02.** Con páginas 1, 1, 2 se conservan doce mensajes únicos. Si falla la tercera lectura de la segunda página, conservar seis y reintentar desde la posición seis. Una página repetida con continuación nueva se distingue de un bucle de una o varias páginas.
- **ANA-01, MSG-01 y NFR-01.** A completa tiene once hilos, cuatro mensajes sin leer, tres remitentes con cuatro mensajes cada uno y seis mensajes por mes. Once tamaños estimados suman 11 264 bytes y falta uno. Un estado de lectura ausente se cuenta como desconocido. Un mensaje posterior al corte se excluye y se cuenta aparte. Una cuenta autorizada sin mensajes termina con cero. No se requieren agentes ni IA.
- **SEC-01 y SEC-02.** El registro interno de pruebas solo muestra listado y lectura de metadatos con From. Las banderas originales se conservan. Ante una interrupción el diagnóstico contiene fase y causa categorizada.
- **Reintentos.** Se admiten dos por inventario, sea cual sea el fallo. La reconstrucción tras una caducidad no los repone. Solo lo hace superar el mayor número de mensajes confirmados en ese inventario, de modo que repetir la primera página no cuenta como avance. Al agotarse, el trabajo queda en pausa. Las esperas de uno y dos segundos por cuota y la reserva de treinta segundos son parámetros del ensayo.

## Criterio de entrega al backend

Reproducir cada estímulo con un conector de prueba y comparar los campos del informe, el orden de llamadas y los efectos permitidos. Mantener el oráculo del test separado de los cálculos del backend. Registrar versión, escenario, resultado y evidencia saneada según el [protocolo](../01-product/aceptacion.md).

El modelo reemplaza el estado de una vez en memoria. Simula reservas y respuestas tardías en un solo hilo. No demuestra recuperación tras matar el proceso, aislamiento transaccional real, concurrencia entre procesos, comportamiento de Gmail ni rendimiento del servicio. Tampoco limita las páginas consecutivas sin mensajes nuevos cuando cada una trae una continuación distinta. Quedan pendientes estas pruebas, la [matriz de arquitectura](../06-architecture/sincronizacion.md) completa y los [controles de seguridad](../04-security/pruebas.md) aplicables antes de autorizar un buzón real. NFR-02 tiene mediciones del laboratorio de persistencia, no del backend.
