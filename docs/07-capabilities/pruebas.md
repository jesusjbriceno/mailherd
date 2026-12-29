# MH-P09 · Ensayos de capacidades

El [laboratorio](../../tools/bench/capabilities.mjs) reproduce una parte del [modelo](modelo.md) mediante una función de decisión y observaciones en memoria. Desde la raíz del repositorio con Node.js 24 se puede ejecutar sin instalar paquetes.

~~~sh
node tools/bench/capabilities.mjs
~~~

El reloj está fijado al 1 de marzo de 2026 a las 00:00 UTC. El caso base autoriza consultar el informe e iniciar el inventario de la bandeja de A en un proveedor ficticio. La evidencia es válida durante un segundo más. Cada fila CAP-01 a CAP-26 parte del caso base y comprueba el estado y cuántas veces se solicitó la observación local. CAP-27 combina dos cuentas y un cambio de política.

| Casos | Condición ensayada | Relación con MH-P02 |
| --- | --- | --- |
| CAP-01 a CAP-05 | Acceso válido y rechazos por cuenta, actor, política o concesión. Un actor denegado no conoce la disponibilidad. | ACC-01, PRV-01, MCP-01 |
| CAP-06 a CAP-09 | Escrituras deshabilitadas, incompatibilidad demostrada y soporte sin confirmar. | SEC-01, PRV-02 |
| CAP-10 a CAP-15 | Vencimiento exacto, generación cambiada, indisponibilidad, carpeta o cuenta equivocadas y documentación sin observación. | PRV-01, ACC-02 |
| CAP-16 a CAP-19 | Informe local tras desconexión, lectura remota bloqueada y evidencia de otra operación o proveedor. | ACC-01, PRV-03 |
| CAP-20 a CAP-24 | Cambio de adaptador, reloj incoherente, disponibilidad incierta, informe sin permiso y ficha ausente. | ACC-01, SEC-01 |
| CAP-25 a CAP-27 | Petición fuera de ámbito, proveedor ajeno, resultados independientes y retirada de permiso tras una decisión favorable. | ACC-02, CLN-01 |

Estos ensayos comprueban la tabla de decisión con permisos ya resueltos. No prueban el inicio de sesión, la red, una caché persistente ni la ejecución de acciones. Los casos de [MH-P02](../01-product/aceptacion.md) conservan sus propios criterios.

## Integración pendiente

- Con el [inventario sintético](../01-product/inventario.csv), proteger m01 y simular una regla sobre m02 en el mismo hilo. Si solo existe una operación por hilo, excluirla y explicar el riesgo para m01.
- Simular falta de etiquetas múltiples. Comprobar que la alternativa local se presenta como propuesta independiente y que no se mueve ni marca ningún mensaje.
- Omitir el tamaño de m12 y verificar que sigue contado. Una regla basada en su tamaño no puede concluir que está por debajo del umbral.
- Desconectar mientras llega un reconocimiento. Comprobar que la ficha anterior no reaparece en la nueva generación y que no se confirma ningún lote obsoleto.
- Repetir una consulta desde interfaz y agente con los mismos permisos efectivos. Comparar motivos, límites y ocultación de datos ajenos. Reducir el permiso del agente y repetir sin reutilizar la decisión previa.
