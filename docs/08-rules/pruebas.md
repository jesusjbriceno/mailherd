# MH-P10 · Laboratorio de simulación

Desde la raíz del repositorio, con Node.js 24.24.0, ejecutar el [simulador](../../tools/bench/rules.mjs) y sus [pruebas](../../tools/bench/rules.test.mjs). No requiere instalación de paquetes ni acceso a proveedores.

~~~sh
node tools/bench/rules.mjs
node tools/bench/rules.mjs --json
node tools/bench/rules.test.mjs
~~~

El primer comando muestra el resumen y el segundo la traza por condición. Ambos leen el [ejemplo](ejemplo.json) y el [inventario sintético](../01-product/inventario.csv). El corte es el 1 de marzo de 2026 a las 00:00 UTC. Solo se procesa A. El doble de capacidades admite revisión informativa y marca los cambios remotos como incompatibles.

## Resultado esperado

| Mensajes | Resultado | Motivo |
| --- | --- | --- |
| m01 y m05 | Protegidos | Factura y aviso de compilación fallida. |
| m02 y m06 | Propuesta de archivo incompatible con el perfil de lectura | Oferta y compilación correcta. |
| m09 | Revisión de suscripción disponible | Marcador de lista añadido por el simulador. |
| m03, m04, m07, m08, m10, m11 y m12 | Sin coincidencia | El remitente por sí solo no basta para identificar promociones. |

El campo `kind` procede exclusivamente de la anotación ficticia `fixture_type`. El laboratorio asume etiquetas vacías y mensajes sin destacar salvo variación expresa. No existe aún un clasificador de facturas, promociones o alertas. Estas señales no están garantizadas por la proyección inicial de Gmail. En ausencia de evidencia se aplica la lógica de [datos desconocidos](motor.md).

## Pruebas de la aplicación

Las pruebas de [la lógica](../../crates/engine/tests/rules.rs) repiten en Rust los casos del laboratorio que caben en la versión reducida. Las de [la simulación](../../crates/engine/tests/rules_simulation.rs) comprueban recuentos, separación de cuentas y que la base no cambia. Al escribirla se compararon ambos motores con 72 parejas de mensaje y conjunto de reglas, sin diferencias, indicando al laboratorio que ningún mensaje estaba destacado. Esa comparación no forma parte de las pruebas automáticas. Las de [la ventana](../../tools/window.test.mjs) comprueban el formulario y los avisos del resultado.

~~~sh
cargo test --locked -p mailherd-engine --test rules --test rules_simulation
node tools/window.test.mjs
~~~

## Cobertura de los casos de aceptación

| Casos de [MH-P02](../01-product/aceptacion.md) | Evidencia y límites |
| --- | --- |
| CLS-01, RUL-01, RUL-02 | Diferencia mensajes del mismo hilo, conserva ambas coincidencias de una regla amplia y una protección en ambos órdenes, separa fallos y éxitos. |
| SUB-01, RET-01 | Comprueba lectura independiente del marcador de lista y umbral inclusivo de 30 días frente a 29 en A y B. |
| CLN-01 | Repite la simulación con un destacado posterior e inyecta incompatibilidad por alcance de hilo. Falta la comprobación en un ejecutor real. |
| INT-01, MCP-01 | Rechaza acciones desconocidas, simulaciones sin permiso y activación desde el documento. La autorización se recibe simulada. No hay integración con modelos ni agentes. |
| AUD-01, QUA-01, AUT-01 | Pendientes de un simulador de cambios con persistencia, comprobación del estado externo y recuperación. |

Las pruebas adicionales cubren negación, excepciones, conflictos, ausencia de tamaño, duplicados, revisión, trazas y límites de validación. La entrada es un objeto JSON del laboratorio. El importador futuro debe limitar el tamaño antes de analizar y detectar claves repetidas en el texto original.
