# MH-P07 · Medición local de persistencia

Ensayo sintético del 29 de diciembre de 2026. Evidencia parcial para [NFR-02](../01-product/aceptacion.md#nfr-02). Volver a la [evaluación técnica](evaluacion.md).

## Resultados

Cada carga limpia incluye una cancelación controlada del primer lote. La repetición vuelve a procesar todo el conjunto sin cambios sobre la tercera base ya cerrada. La mediana se calcula por columna sobre las tres cargas limpias.

| Perfil | Ejecución | Segundos | Pico RSS (MiB) | Incremento final (MiB) | Únicos finales | Nuevos | Errores |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 100 000 | 1 | 3,469 | 49,590 | 7,512 | 100 000 | 100 000 | 0 |
| 100 000 | 2 | 2,175 | 48,945 | 7,512 | 100 000 | 100 000 | 0 |
| 100 000 | 3 | 5,118 | 49,059 | 7,512 | 100 000 | 100 000 | 0 |
| 100 000 | **Mediana** | **3,469** | **49,059** | **7,512** | 100 000 | 100 000 | 0 |
| 100 000 | Repetición | 2,148 | 48,938 | 0 | 100 000 | 0 | 0 |
| 500 000 | 1 | 22,628 | 50,609 | 38,273 | 500 000 | 500 000 | 0 |
| 500 000 | 2 | 15,519 | 50,555 | 38,273 | 500 000 | 500 000 | 0 |
| 500 000 | 3 | 17,731 | 50,676 | 38,273 | 500 000 | 500 000 | 0 |
| 500 000 | **Mediana** | **17,731** | **50,609** | **38,273** | 500 000 | 500 000 | 0 |
| 500 000 | Repetición | 8,147 | 50,422 | 0 | 500 000 | 0 | 0 |

## Reproducción

Desde la raíz del repositorio con Node.js 24.24.0 y su módulo integrado de SQLite, sin instalar dependencias ni aportar credenciales, ejecutar el [script de laboratorio](../../tools/bench/inventory.mjs).

~~~sh
node tools/bench/inventory.mjs
~~~

El proceso escribe resultados JSON por línea tras indicar versiones y plataforma. Las medianas siguen el orden segundos, pico RSS e incremento final. Un fallo de aserción interrumpe el ensayo. Cada base usa un directorio temporal exclusivo y se elimina al terminar su serie.

- **Entorno observado.** Windows x64 10.0.26300, Intel Core i5-1250P, 16 procesadores lógicos, 31,64 GiB de RAM visible. Volumen temporal local fijo NTFS. No se verificó el tipo físico de unidad.
- **Motor.** SQLite 3.54.1, WAL y synchronous FULL. Un proceso de medición nuevo por muestra, una conexión, un escritor, sin lectores concurrentes. Sin control de caché del sistema ni aislamiento de otras cargas.
- **Datos.** Las doce filas de A del [CSV sintético](../01-product/inventario.csv) se repiten en orden. Se añade el ciclo a mensaje e hilo y se mantiene el tamaño desconocido como nulo. Identidad compuesta por proveedor simulado, cuenta e identificador. Sin índices secundarios.
- **Transacciones.** Lotes de 100. Tras insertar el primer lote y su posición, la carga limpia ejecuta ROLLBACK, comprueba cero filas y ausencia de cursor y vuelve a procesar esa página. Tras el último lote verifica posición, filas únicas y altas esperadas. La repetición usa los mismos identificadores y omite conflictos.
- **Medición.** Desde la apertura hasta el cierre, incluidos preparación del esquema, generación, escritura y comprobaciones. Excluye el lanzamiento del proceso y la lectura inicial del CSV. RSS es el pico del proceso hijo completo. Disco es la diferencia de longitud del fichero principal tras cerrar, sin contabilizar el máximo temporal del WAL.

## Límites de interpretación

Al multiplicar el volumen por cinco, la mediana de tiempo subió aproximadamente 5,1 veces y la mediana del pico RSS aumentó 1,55 MiB. La dispersión de los tiempos aconseja repetir la prueba en cada destino. El tamaño final refleja identificadores breves y datos ficticios repetitivos.

Este ensayo no mide tiempos de Gmail, cuotas, acceso concurrente, consultas analíticas, cifrado, cambios incrementales, restauración ni fallos abruptos. Tampoco mide el consumo en reposo del servicio. No usarlo para fijar requisitos mínimos, elegir lenguaje o dar por superadas las pruebas de seguridad.

## Inventario con un buzón grande

Medición del 1 de enero de 2027 (MH-P22) sobre el motor de la aplicación, no sobre el laboratorio anterior. Tres cuentas inventadas, cada una con 200 000 mensajes de 20 000 remitentes repartidos en diez años. Compara la revisión `24238e4` con la que añadió el detalle del inventario.

| Operación | Antes | Después |
| --- | --- | --- |
| Actualizar la ventana con las tres cuentas completas | 5 680 ms | unos 0,3 ms |
| Datos enviados a la ventana en cada actualización | 4 371 KiB | 3,4 KiB |
| Confirmar una página de 50 con 150 000 mensajes guardados | unos 475 ms | 96 a 129 ms |

La ventana pregunta cada segundo. Antes, cada pregunta recorría todos los mensajes, y el motor también los recontaba tras cada página. Ahora las cifras de un inventario se guardan en memoria hasta que cambian sus mensajes y solo se envían los cinco remitentes principales. El resto se pide al abrir el detalle.

- **Primer cálculo.** La primera consulta de cada cuenta tras abrir la aplicación sigue recorriendo sus mensajes: unos 800 ms por cuenta de 200 000.
- **Margen mientras lee.** En una cuenta que se está leyendo, las cifras de la tarjeta pueden ir hasta un 1 % por detrás. En cualquier otro estado, y siempre en el detalle, son exactas.
- **Simular reglas (MH-P23).** Cuatro reglas sobre una cuenta de 200 000 mensajes tardan unos 250 ms. Recorre los mensajes sin cargarlos todos en memoria.
- **Entorno.** WSL2 sobre Linux 6.18, 12 procesadores lógicos, compilación optimizada, base cifrada. Mediana de siete consultas; las páginas son muestras sueltas. No se ha medido en Windows ni con un buzón real de ese tamaño.

~~~sh
cargo run --release --locked -p mailherd-engine --example large_mailbox -- 200000 20000 3
~~~
