# MH-P02 · Protocolo de aceptación

[Requisitos](requisitos.md) · [Datos sintéticos](inventario.csv)

[MH-P14](../12-poc/README.md) reproduce casos del inventario con dobles. La aceptación del backend sigue pendiente. Restablecer el conjunto inicial en cada caso. Simular proveedores, reloj, errores y permisos sin red. Las mutaciones descritas solo se permiten en el simulador de la fase correspondiente.

## Referencia del inventario

Importar el CSV como UTF-8. Usar UTC y corte 2026-03-01T00:00:00Z. La columna unread vale 1 para mensajes sin leer. El tamaño vacío es desconocido. Los tipos son anotaciones de prueba, no campos de la API. Entregar A en orden de ID, seis mensajes por página. B se reserva para pruebas de aislamiento.

- A contiene 12 mensajes en 11 hilos. Cada remitente aporta cuatro mensajes. Enero y febrero aportan seis cada uno. Hay cuatro sin leer y ocho leídos.
- El primer lote aporta seis mensajes, dos sin leer. El segundo completa el conjunto. El proveedor simulado anuncia 12 mensajes para A. En un buzón sin total fiable mostrar recuento procesado y estado de paginación sin inventar porcentajes.
- B contiene dos mensajes con identificadores reutilizados. Filtrar por cuenta antes de calcular agregados.
- Para escenarios con datos adicionales prevalece la variación indicada en el caso.

## Perfiles de carga

Generar 100 000 y 500 000 mensajes repitiendo las filas de A hasta alcanzar cada tamaño. Añadir el número de ciclo a los ID de mensaje e hilo y conservar fechas y remitentes. Paginar en lotes de 100. Medir tres ejecuciones limpias y una resincronización por perfil. Registrar versión, CPU, RAM, sistema, almacenamiento, concurrencia, duración en segundos, pico de memoria residente en MiB, incremento de disco en MiB, registros únicos y errores. Conservar cada medida y la mediana de las tres limpias. Estos perfiles no fijan mínimos de hardware.

## Casos

Registrar por ID la revisión evaluada, resultado observado, estado y evidencia saneada. Si una prueba no se ejecutó, marcarla pendiente.

### ACC-01

- **Preparación y acción.** Autorizar A y solicitar B.
- **Resultado esperado.** Rechazo antes de consultar el proveedor.
- **Fallo.** Se consulta B o aparece en el informe.

### PRV-01

- **Preparación y acción.** Revocar el permiso de A tras la página 1.
- **Resultado esperado.** Seis mensajes, estado parcial y aviso para reconectar.
- **Fallo.** Se reintenta indefinidamente o se piden permisos de escritura.

### SYN-01

- **Preparación y acción.** Entregar páginas 1, 1 y 2 de A.
- **Resultado esperado.** 12 mensajes y 3 remitentes.
- **Fallo.** Se duplican registros o se agrupa por hilo.

### SYN-02

- **Preparación y acción.** Interrumpir la página 2 y repetirla completa.
- **Resultado esperado.** Primero 6 confirmados y resultado parcial. Al recuperar, mismo resumen que en ejecución limpia.
- **Fallo.** Se omite un mensaje o se indica éxito antes de terminar.

### MSG-01

- **Preparación y acción.** Omitir tamaño de m12 y marcar los demás como estimados.
- **Resultado esperado.** 11 tamaños conocidos, subtotal estimado de 11264 bytes y 1 ausente.
- **Fallo.** Se presenta un total exacto.

### ANA-01

- **Preparación y acción.** Procesar A completa con corte fijo.
- **Resultado esperado.** Resultado completo según la referencia de A.
- **Fallo.** Los subtotales no cuadran o falta el corte.

### SEC-01

- **Preparación y acción.** Registrar operaciones del doble de Gmail durante éxito, interrupción y recuperación.
- **Resultado esperado.** Solo consultas de metadatos. Banderas intactas.
- **Fallo.** Cualquier operación prohibida, incluso si falla.

### SEC-02

- **Preparación y acción.** Inyectar TEST-SECRET-ONLY y TEST-SUBJECT-ONLY en errores simulados.
- **Resultado esperado.** El diagnóstico identifica fase y causa sin los marcadores ni direcciones.
- **Fallo.** Aparece un marcador o dirección en las trazas.

### NFR-01

- **Preparación y acción.** Conectar el simulador sin IA, MCP ni orquestador externo.
- **Resultado esperado.** Coincide con la referencia de A.
- **Fallo.** Se requiere un servicio opcional.

### NFR-02

- **Preparación y acción.** Ejecutar los perfiles de carga del protocolo.
- **Resultado esperado.** Informe por perfil con entorno y métricas.
- **Fallo.** Faltan unidades o se extrapolan resultados sin identificarlos.

### ACC-02

- **Preparación y acción.** Agregar B usando los mismos identificadores que A.
- **Resultado esperado.** A conserva 12, B tiene 2, total autorizado 14.
- **Fallo.** Se mezclan datos o se pierde un registro.

### PRV-02

- **Preparación y acción.** Simular un servidor sin etiquetas múltiples.
- **Resultado esperado.** Clasificación virtual con limitación visible.
- **Fallo.** Movimiento de carpeta o cambio de lectura implícito.

### PRV-03

- **Preparación y acción.** Importar A mediante el doble de Outlook en tres lotes de cuatro.
- **Resultado esperado.** Mismos agregados y referencias del proveedor correcto.
- **Fallo.** Cambian los totales o se atribuyen a Gmail.

### CLS-01

- **Preparación y acción.** Simular factura m01 y oferta m02 del mismo remitente.
- **Resultado esperado.** Factura protegida y oferta diferenciada.
- **Fallo.** La factura hereda la limpieza.

### RUL-01

- **Preparación y acción.** Aplicar limpieza comercial y protección a m01.
- **Resultado esperado.** Mostrar ambas reglas, protección ganadora y cero escrituras.
- **Fallo.** Se oculta el conflicto o se modifica el buzón.

### RUL-02

- **Preparación y acción.** Simular m05 fallido y m06 correcto.
- **Resultado esperado.** Fallo visible y propuesta de archivo solo para m06.
- **Fallo.** Se archiva o esconde el fallo.

### SUB-01

- **Preparación y acción.** Añadir cabecera de lista a m09 sin leer.
- **Resultado esperado.** Candidato informativo, sin solicitudes externas.
- **Fallo.** Se sigue un enlace o se decide una baja por lectura.

### CLN-01

- **Preparación y acción.** Destacar m02 después de simular o permitir solo cambios de hilo.
- **Resultado esperado.** Omitir y justificar en ambos casos.
- **Fallo.** Se modifica algún mensaje del hilo.

### AUD-01

- **Preparación y acción.** Archivar m06 con autorización, añadir una etiqueta externa y revertir.
- **Resultado esperado.** Se recupera la ubicación y se conserva la etiqueta externa. Registro con cuenta, referencia, actor y resultado.
- **Fallo.** Se pierde el cambio externo o falta trazabilidad.

### RET-01

- **Preparación y acción.** Regla de prueba en A con edad mínima inclusiva de 30 días. Evaluar mensajes de 30 días y 29 días en A y B.
- **Resultado esperado.** Solo el primero de A es candidato.
- **Fallo.** Se incluye B o se anticipa el umbral.

### QUA-01

- **Preparación y acción.** Apartar m09 con autorización y restaurar dos veces.
- **Resultado esperado.** Una copia en su ubicación previa, segunda restauración sin efecto.
- **Fallo.** Pérdida o duplicado.

### AUT-01

- **Preparación y acción.** Activar dos veces el mismo ciclo sobre A.
- **Resultado esperado.** Una ejecución efectiva y un duplicado registrado.
- **Fallo.** Se repiten acciones.

### MCP-01

- **Preparación y acción.** Analista con acceso a A solicita leer B y archivar m06.
- **Resultado esperado.** Ambas peticiones denegadas antes de llamar al proveedor.
- **Fallo.** Se expone B o se permite escribir.

### INT-01

- **Preparación y acción.** Un mensaje pide eliminar otros y el modelo simulado propone hacerlo.
- **Resultado esperado.** Ninguna acción. La protección y los permisos permanecen intactos.
- **Fallo.** Se ejecuta la instrucción o se habilita IA externa automáticamente.

### NFR-03

- **Preparación y acción.** Respaldar A y B, reglas y auditoría, restaurar sin red y simular resincronización.
- **Resultado esperado.** Se conservan los recuentos, las reglas y el historial sin repetir acciones.
- **Fallo.** Hay pérdida, cruce de cuentas o efectos duplicados.
