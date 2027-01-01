# MH-P10 · Reglas por mensaje

El laboratorio calcula propuestas sobre una revisión local del inventario. No dispone de conectores, credenciales ni ruta de ejecución. La política de autorización, las capacidades y los metadatos de clasificación se simulan. Véanse el [ejemplo JSON](ejemplo.json), las [pruebas](pruebas.md) y el [modelo de capacidades](../07-capabilities/modelo.md).

## Alcance y precedencia

1. Verificar el permiso local `rules.simulate` y fijar cuenta, revisión del inventario, versión del conjunto de reglas y corte UTC. Cada cuenta recibe una evaluación independiente. El servicio resuelve las referencias antes de acceder al inventario.
2. Evaluar todas las reglas por mensaje, incluso si una lo protege. Una excepción se aplica únicamente a su regla. El resultado efectivo equivale a `when AND NOT except`. La ausencia de excepción equivale a falso.
3. Un mensaje destacado o protegido queda excluido de las propuestas. Si no puede descartarse una protección, detener la evaluación de efectos para ese mensaje y señalar los datos pendientes. El orden del JSON no permite saltar una protección.
4. Agrupar efectos iguales por acción y destino, conservando todas las reglas de origen en la explicación. Dos destinos de movimiento distintos, o cualquier combinación distinta de mover, archivar y poner en cuarentena, producen conflicto. En el laboratorio se omiten todas las propuestas del mensaje hasta resolverlo.
5. Si existe un cambio de ubicación coincidente y otro de resultado indeterminado, retener ambos para revisión. Una clasificación virtual y una etiqueta son efectos distintos. Una alternativa se simula por separado sin convertirla tácitamente en un cambio remoto.
6. Consultar la capacidad de cada efecto propuesto y mostrar su estado. Una propuesta puede figurar como incompatible o denegada. La simulación no obtiene autoridad para ejecutarla.

## Condiciones con información incompleta

Cada condición admite verdadero, falso o desconocido. En JSON la traza representa el último como `null`.

| Expresión | Verdadero | Falso | Desconocido |
| --- | --- | --- | --- |
| `all` | Todos verdaderos | Alguno falso | Resto de casos |
| `any` | Alguno verdadero | Todos falsos | Resto de casos |
| `not` | Operando falso | Operando verdadero | Operando desconocido |

Una excepción desconocida impide que una regla coincidente se aplique. Un tamaño ausente no equivale a cero. La antigüedad cuenta intervalos completos de 24 horas desde la recepción hasta el corte UTC. Una fecha ausente, inválida o posterior al corte deja la edad desconocida. Las reglas con `gte` incluyen el límite.

## Formato experimental 1

El conjunto contiene `schema` igual a 1, `revision` entera positiva y una lista `rules` de 1 a 100 reglas. Cada regla exige un `id` único de hasta 160 caracteres con letras minúsculas ASCII, números o guiones, una expresión `when` y una `action`. Puede añadir `except` y, para acciones con destino, debe incluir `target`. El laboratorio rechaza campos adicionales, expresiones vacías, más de ocho niveles o más de mil nodos entre todas las condiciones.

Los grupos `all` y `any` contienen listas de expresiones. `not` contiene una expresión. Cada hoja combina `field` y un solo operador.

| Campo | Operadores | Semántica del laboratorio |
| --- | --- | --- |
| `sender`, `domain`, `kind` | `eq` | Igualdad textual exacta. Para el dominio se usa la parte posterior a @ en minúsculas del remitente sintético simple. |
| `ageDays`, `estimatedBytes` | `eq`, `gte`, `lt` | Enteros no negativos. El tamaño es una estimación, insuficiente para exigir una medida exacta. |
| `unread`, `starred`, `listHeader` | `eq` | Booleano conocido. El marcador de lista no contiene una URL. |
| `label` | `has` | Pertenencia exacta a una lista conocida. Una lista vacía se distingue de una ausente. |

| Acción | Efecto representado |
| --- | --- |
| `protect` | Veto de propuestas sobre el mensaje. |
| `classify`, `label`, `move` | Categoría local, etiqueta remota o cambio de carpeta. Cada una requiere destino lógico propio. |
| `archive`, `quarantine` | Propuesta de archivo o aislamiento reversible. Nunca implican borrado definitivo. |
| `reviewSubscription` | Revisión informativa de una lista. No visita enlaces, envía mensajes ni tramita bajas. |

## Importación, IA y versiones

Para una instalación futura, importar siempre como borrador inactivo. Mostrar origen, diferencias frente a la revisión anterior, destinos pendientes, excepciones y simulación. Las propuestas generadas por IA siguen la misma revisión humana. Solo aceptar operadores declarativos conocidos. Una instrucción contenida en el correo no crea reglas.

Compartir únicamente plantillas revisadas. Sustituir direcciones, dominios y destinos privados por ejemplos ficticios antes de exportar. No transportar cuenta, credenciales, permisos, historial ni estado de activación. La validación estructural por sí sola no detecta información privada en literales. Vincular destinos y cuentas en cada instalación.

Conservar revisiones inmutables con autor, fecha y motivo. Editar o recuperar una versión anterior crea una nueva revisión. El servicio deberá invalidar aprobaciones anteriores si cambian la revisión, el alcance, el mensaje, las protecciones o la autorización. El laboratorio solo lleva las referencias de versión en el resultado.

## Simulación en la aplicación

La aplicación de escritorio (MH-P23) lleva esta lógica a Rust en [rules.rs](../../crates/engine/src/rules.rs) y [simulation.rs](../../crates/engine/src/simulation.rs). Calcula sobre el inventario ya guardado de una cuenta, sin pedir nada al proveedor, y no tiene ruta de ejecución. Es una versión reducida del formato experimental:

| Aspecto | Aplicación |
| --- | --- |
| Condiciones | Remitente, dominio, antigüedad mínima en días, lectura y tamaño estimado. Deben cumplirse todas. |
| Excepciones | Las mismas condiciones. Basta una para dejar el mensaje fuera de esa regla. |
| Acciones | Proteger y archivar, esta última solo como propuesta. |
| Texto | Remitente y dominio no distinguen mayúsculas. El dominio debe coincidir entero, sin subdominios. |
| Corte | La fecha de corte del inventario. |
| Persistencia | Ninguna. Las reglas se pierden al salir de la pantalla. |

Hay una diferencia deliberada con el laboratorio. MailHerd todavía no guarda qué mensajes están destacados, y el laboratorio retiene todo mensaje con ese dato desconocido, así que ninguna regla propondría nada. La aplicación simula de todos modos y lo avisa junto al resultado. Antes de que exista cualquier acción real habrá que leer y guardar los destacados.

Tampoco se guardan etiquetas ni el tipo de mensaje: una regla no puede distinguir una promoción de un recibo del mismo remitente. En Outlook falta el tamaño, y esa condición queda como desconocida.

Cada mensaje termina en un solo resultado: se propondría archivar, protegido, quizá protegido, por revisar, sin datos suficientes o sin cambios. «Por revisar» equivale a `location-unknown`: una regla de archivar coincide y otra no se ha podido comprobar.

## Explicación y ejecución futura

Por cada regla, la traza incluye ruta y resultado de cada condición, resultado de la excepción, datos ausentes y coincidencia efectiva. El resultado del mensaje añade causa final y propuestas con capacidad. La interfaz resolverá las rutas contra la revisión exacta de la regla. La traza detallada pertenece a la vista autorizada y puede contener referencias locales. No volcarla en registros operativos.

Antes de ejecutar un efecto aprobado, volver a resolver actor, cuenta, permiso, generación, regla y estado actual del mensaje. Simular otra vez si hay cambios. Omitir cuando la operación disponible afecte al hilo completo. Una aprobación parcial debe señalar qué mensajes y cuentas cubre. Las propuestas incompatibles no se sustituyen automáticamente.

Para AUD-01, QUA-01 y AUT-01 registrar ciclo, actor, cuenta, identidad, revisión, intención, estado previo mínimo y resultado observado. Deduplicar por ciclo, recurso y efecto. Si una respuesta se pierde, conciliar el estado antes de reintentar. Revertir únicamente el cambio atribuible al sistema y preservar etiquetas ajenas. Una segunda restauración debe ser inocua. Si no puede identificarse el cambio propio, pedir revisión. Estos controles quedan pendientes de implementación.
