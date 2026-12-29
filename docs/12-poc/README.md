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

Crear una instancia por cuenta autorizada. Reiniciar entre escenarios. El proveedor ficticio usa el [CSV de MH-P02](../01-product/inventario.csv) sin incorporar la clasificación a la proyección. El corte permanece fijo en 2026-03-01T00:00:00Z aunque avance el reloj de reintentos.

| Operación del doble | Comportamiento observable |
| --- | --- |
| createInventory | Vincula el ámbito a A o B y prepara filas sintéticas y dos registros separados de operaciones y diagnósticos. |
| connect | Solo admite la cuenta vinculada y gmail.metadata. Una conexión válida inicia un nuevo recorrido conservando el informe publicado. |
| step | Solicita una página de hasta seis identificadores y sus metadatos. Devuelve el estado tras confirmar o rechazar el lote. Los indicadores de fallo son entradas del banco de pruebas, nunca del cliente. |
| report y published | Distinguen el progreso de la última revisión completa. Sin revisión publicada se devuelve null. |
| advance y revoke | Avanzan los milisegundos simulados o invalidan el acceso. Las respuestas de una generación anterior se descartan. |

## Resultados exigidos

- **ACC-01, ACC-02 y PRV-01.** Denegar el acceso cruzado antes de consultar, mantener doce registros en A y dos en B y detener el recorrido al revocar. La reconexión requiere otra autorización.
- **SYN-01 y SYN-02.** Con páginas 1, 1, 2 se conservan doce mensajes únicos. Si falla la tercera lectura de la segunda página, conservar seis y reintentar desde la posición seis. Una página repetida con continuación nueva se distingue de un cursor en bucle.
- **ANA-01, MSG-01 y NFR-01.** A completa tiene once hilos, cuatro mensajes sin leer, tres remitentes con cuatro mensajes cada uno y seis mensajes por mes. Once tamaños estimados suman 11 264 bytes y falta uno. Al sustituir el desconocido por cero cambia la cobertura sin cambiar el subtotal. No se requieren agentes ni IA.
- **SEC-01 y SEC-02.** El registro interno de pruebas solo muestra listado y lectura de metadatos con From. Las banderas originales se conservan. Ante una interrupción el diagnóstico contiene fase y causa categorizada. El informe autorizado por remitente no se vuelca en el diagnóstico.
- **Recuperación.** Las esperas de uno y dos segundos y el máximo de dos reintentos son parámetros del ensayo. Comprobar además respuesta tardía, página vacía con continuación, total desconocido, fecha ausente, fallo de almacenamiento y reconstrucción tras caducidad sin perder el informe anterior.

## Criterio de entrega al backend

Reproducir cada estímulo con un conector de prueba y comparar los campos del informe, el orden de llamadas y los efectos permitidos. Mantener el oráculo del test separado de los cálculos del backend. Registrar versión, escenario, resultado y evidencia saneada según el [protocolo](../01-product/aceptacion.md).

El modelo reemplaza el estado de una vez en memoria. No demuestra recuperación tras matar el proceso, aislamiento transaccional real, reservas concurrentes, comportamiento de Gmail ni rendimiento del servicio. Quedan pendientes estas pruebas, la [matriz de arquitectura](../06-architecture/sincronizacion.md) completa y los [controles de seguridad](../04-security/pruebas.md) aplicables antes de autorizar un buzón real. NFR-02 tiene mediciones del laboratorio de persistencia, no del backend.
