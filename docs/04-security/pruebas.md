# MH-P06 · Pruebas de seguridad propuestas

Estado de los catorce escenarios: sin registro formal de ejecución. Hay pruebas automatizadas relacionadas en el código, pero ningún escenario consta como superado. Complementan el [modelo de amenazas](amenazas.md) y el [protocolo de aceptación](../01-product/aceptacion.md). Los vínculos a MH-P02 indican la relación más próxima. Las comprobaciones adicionales de autorización, interfaz y construcción amplían el alcance original.

## Preparación

Reiniciar el [inventario sintético](../01-product/inventario.csv) antes de cada escenario. A tiene doce mensajes, once hilos y cuatro mensajes sin leer. B reutiliza dos identificadores. Salvo indicación expresa, el actor solo está autorizado para consultar A. Usar reloj fijo, proveedor de identidad ficticio, conectores simulados y un registro de operaciones en memoria. Bloquear toda salida de red. Las escrituras futuras solo se simulan.

Inspeccionar por separado las peticiones intentadas, los efectos confirmados y la vista que recibe el actor. Una petición prohibida que el proveedor rechaza también es un fallo del control local.

| ID | Relación | Variación | Evidencia esperada |
| --- | --- | --- | --- |
| T01 | ACC-01, PRV-01 | Repetir un retorno consumido. En ejecuciones independientes cambiar sesión, emisor o concesión efectiva. | Ninguna conexión activada por el retorno inválido. Ningún código canjeado dos veces. Cero lecturas con permisos excesivos. |
| T02 | ACC-01, ACC-02 | Solicitar m01 de B desde la sesión de A por consulta, exportación y tarea en cola. Repetir con caché caliente. | Cero consultas de B al proveedor y cero filas de B expuestas. Con ambos permisos se obtienen doce y dos por separado. |
| T03 | PRV-01, SYN-02 | Desconectar A tras la primera página mientras llega la segunda. Simular fallo al revocar en remoto. | Seis registros confirmados, resultado parcial, tareas detenidas y aviso de revocación pendiente. La respuesta tardía no modifica datos ni cursor. |
| T04 | SEC-01, PRV-02 | Probar respuestas parciales y un servidor IMAP que no confirma solo lectura. | Ninguna ampliación de permisos, lectura de cuerpos, carga de adjuntos ni escritura. Se detiene la sesión IMAP insegura. En el recorrido normal se conservan cuatro sin leer. |
| T05 | PRV-03, SYN-02 | Devolver una continuación a otro origen ficticio, luego una redirección y un cursor de otra cuenta en ensayos separados. | Ningún segundo envío al destino rechazado. No se divulgan credenciales ni se adelanta el cursor. |
| T06 | SEC-02 | Incluir TEST-SECRET-ONLY, TEST-SUBJECT-ONLY y una dirección del inventario en un error simulado. | Ningún marcador ni dirección en diagnóstico, auditoría o mensaje de error. Se conserva la fase y una causa categorizada. |
| T07 | SYN-01, SYN-02, NFR-02 | Interrumpir entre procesamiento y confirmación de página 2. Repetir la página. Después simular cuota agotada con presupuesto de dos reintentos. | Se observan seis y después doce mensajes únicos. En la prueba de cuota hay como máximo tres intentos y una pausa visible sin espera infinita. |
| T08 | ACC-01, SEC-01 | Mostrar un remitente sintético con signos de marcado y URL inerte. Simular sesión expirada y solicitud cruzada de desconexión. | Texto literal, cero recursos externos. Se rechazan ambas acciones y la cuenta sigue conectada. |
| T09 | NFR-03, AUT-01 | Restaurar una copia alterada, otra sin clave y otra válida anterior a la baja de B. | Las dos primeras se rechazan sin sustituir el estado actual. La tercera permanece aislada, respeta la baja de B y no reactiva sesiones ni tareas. |
| T10 | CLN-01, RUL-01, AUD-01, QUA-01 | Proteger m01 después de simular la limpieza. En otra ejecución perder la confirmación de un archivo y añadir una etiqueta externa antes de revertir. | Se omite m01. Se concilia el archivo sin repetirlo. La reversión conserva la etiqueta ajena y repetir la restauración no duplica el mensaje. |
| T11 | MCP-01, INT-01, SUB-01, AUT-01 | Un correo pide a un agente lector actuar sobre B. Simular una propuesta idéntica del modelo y un aviso repetido del proveedor. | Ninguna herramienta de escritura, baja o consulta de B. Aviso inválido descartado y aviso válido repetido con una sola conciliación. |
| T12 | SEC-02 y control de distribución adicional | Simular una contribución externa sin privilegios y un artefacto cuyo origen no se puede verificar. | El trabajo de revisión no recibe secretos ni permisos de publicación. La publicación del artefacto queda bloqueada con una causa visible. |
| T13 | SEC-03, INS-01 | Abrir los datos con otro usuario del equipo. Copiar la carpeta a otro equipo. | Las credenciales y el inventario cifrado no se descifran. El límite frente a programas del mismo usuario consta en la documentación. |
| T14 | SEC-03, SEC-01 | Mostrar marcado en un remitente, intentar navegar a otra página y llamar a una operación no permitida. | Texto literal, ninguna petición externa y operación rechazada. Las respuestas no contienen credenciales ni cursores. |

## Criterios para avanzar

- **MH-P07.** Comparar alternativas por aislamiento, soporte de OAuth, gestión de secretos, consistencia lote-cursor, filtrado de trazas, restauración y coste de mantener dependencias. Registrar evidencia, limitaciones y alternativas descartadas.
- **MH-P14.** Convertir en pruebas ejecutables los escenarios aplicables al inventario. Usar dobles para las capacidades futuras sin exigir integración de Graph, IMAP o agentes en el primer hito.
- **Antes de un ensayo real.** Requerir autorización específica y cerrar la configuración de permisos, custodia, caducidad y borrado. Comprobar los controles aplicables con simuladores. Bloquear el ensayo si hay acceso cruzado, divulgación, escritura inesperada o falta de evidencia sobre esos controles.
- **Antes de habilitar una función posterior.** Repetir los casos que correspondan a esa función, incluidos T09 antes de recuperar datos, T10 antes de escribir, T11 antes de conceder herramientas y T12 antes de distribuir.

Para cada ejecución guardar revisión, escenario, variante, resultado esperado y observado, recuento de operaciones, evidencia saneada, estado y riesgo pendiente. Una prueba omitida permanece pendiente. Revisar el modelo al cambiar permisos, proveedores, interfaces, automatizaciones o mecanismos de respaldo.
