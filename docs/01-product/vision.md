# MH-P01 · Visión y alcance

## Para quién

Personas que gestionan correo personal, proyectos y servicios en varias cuentas. Quieren localizar pendientes, conservar documentos y reducir avisos repetidos sin cambiar de cliente ni entregar el buzón completo a un tercero.

## Recorrido previsto

1. Conectar una cuenta con el permiso mínimo y ver qué información se consultará.
2. Inventariar el buzón, distinguiendo mensajes de conversaciones, y mostrar cobertura, errores y fecha de corte.
3. Revisar remitentes frecuentes y diferenciar volumen, antigüedad y necesidad de actuar. El estado leído no mide el interés.
4. Simular reglas por cuenta. Explicar coincidencias, exclusiones y limitaciones.
5. En fases posteriores, aplicar solo cambios autorizados, comprobar el resultado y registrar qué se puede revertir.

## Ejemplos de comportamiento futuro

| Caso sintético | Resultado esperado |
| --- | --- |
| Una tienda envía una oferta y una factura en el mismo hilo | Evaluar por mensaje. Si la operación afecta a todo el hilo, excluirlo y explicar el riesgo. |
| Dos cuentas reciben el mismo aviso | Mantener ambos registros separados. Una regla local solo afecta a su cuenta. |
| Un despliegue falla y otro termina bien | Mantener visible el fallo y proponer archivar únicamente el éxito. |
| Un servidor carece de etiquetas múltiples | Conservar la categoría virtual y no mover el correo sin una equivalencia autorizada. |
| Una regla de limpieza coincide con un mensaje protegido | Bloquear la acción. En caso de duda, enviar a revisión. |

## Primera entrega funcional prevista · 0.1.0

Limitar el ensayo a una cuenta Gmail y a un inventario de solo lectura. Empezar con datos sintéticos. Cualquier ensayo real requiere autorización específica. Presentar recuento por remitente, volumen por periodo, estado de lectura y cobertura. Indicar si el tamaño disponible es estimado. Evitar exponer asuntos y direcciones en registros o ejemplos públicos.

### Criterios de aceptación propuestos

- Con 12 mensajes sintéticos de tres remitentes en dos páginas, los totales por remitente suman 12. Repetir una página no duplica filas.
- Si falla la segunda página, el informe indica resultado parcial. Al reanudar con los mismos datos, el total coincide con una ejecución limpia.
- Un permiso revocado interrumpe el acceso y devuelve un diagnóstico sin credenciales.
- La traza de pruebas registra cero escrituras en el buzón y cero llamadas a modelos de IA. Los mensajes no cambian de estado.
- El informe separa resultados observados de estimaciones. Un campo ausente se muestra como desconocido.

## Fuera del primer hito

Sin envío de correo, borrado, archivado, etiquetado remoto, bajas automáticas, ejecución de reglas, panel obligatorio ni integración con agentes. El SaaS y la sustitución del cliente de correo quedan fuera del alcance inicial del producto.

## Cómo evaluar la utilidad

En el inventario medir cobertura y duplicados. En las simulaciones posteriores revisar una muestra de candidatos y contar errores de clasificación y mensajes protegidos afectados. Cualquier propuesta destructiva sobre un mensaje protegido bloquea la activación de esa regla.
