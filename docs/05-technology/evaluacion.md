# MH-P07 · Evaluación técnica

Revisión de diseño del 29 de diciembre de 2026. La [medición reproducible](mediciones.md) cubre una operación de persistencia local. El resto de la comparación es documental. El 30 de diciembre se eligió una aplicación de escritorio con Rust y Tauri, con condición, en el [ADR 0003](../adr/0003-aplicacion-de-escritorio.md). Este documento conserva la comparación previa de backend. Su orden de candidatos y su propuesta de imagen OCI ya no son el plan vigente.

## Recomendación para MH-P08

Diseñar un proceso modular con un único escritor por base local, trabajos persistentes y una cola acotada. Evaluar primero SQLite sobre disco local. La prueba con medio millón de registros permite seguir explorando esta opción sin exigir un servicio de datos adicional para el primer ensayo. Falta verificar lecturas simultáneas, migración y restauración. Mantener el contrato de persistencia independiente del motor.

La primera decisión arquitectónica es qué se confirma conjuntamente. Un lote solo avanza si se guardan sus mensajes y su posición para la cuenta autorizada. El conector consulta fuera de la transacción. Antes de confirmar, el ejecutor vuelve a validar la autorización y la versión del trabajo. Un lote tardío de una cuenta desconectada se descarta. El rendimiento no compensa fallos de aislamiento, reversión o confidencialidad.

## Candidatos de backend

| Candidato | Razón para evaluarlo | Coste o incertidumbre que hay que medir |
| --- | --- | --- |
| Go | Distribución por plataforma y trabajadores con cancelación por contexto. Candidato para una instalación pequeña. | Comparar el controlador SQLite elegido, dependencias nativas, compilación cruzada y cancelación de operaciones bloqueadas. |
| .NET 10 | Servicios en segundo plano, cancelación y experiencia de mantenimiento disponible en C#. Publicación autocontenida por destino. | Medir arranque, memoria en reposo y tamaño publicado con el proveedor SQLite real. Verificar los recursos nativos incluidos. |
| Node.js y TypeScript | Una misma familia de herramientas para interfaz y servicio. Node permitió medir SQLite local sin descargar paquetes. | La prueba usa JavaScript y llamadas síncronas. Medir la respuesta de la API con la escritura en un trabajador separado, la presión de la cola y el coste de empaquetar el entorno. |
| Rust | Permite evaluar un binario nativo y control explícito de recursos. | Medir el coste de mantener conectores, compilación y revisión de contribuciones frente a cualquier mejora demostrada de memoria o distribución. |

Propuesta de orden: comparar Go y .NET con el mismo contrato de simulador y la referencia de Node. Incluir Rust si se dispone de mantenimiento para el prototipo o si los perfiles anteriores incumplen los objetivos acordados. El orden responde al coste de experimentar. No hay una clasificación de velocidad entre lenguajes.

Para comparar, igualar versión y configuración de SQLite, esquema, índices, lotes, concurrencia, hardware y datos. Registrar las diferencias inevitables del controlador. Alternar el orden de las ejecuciones en compilaciones de distribución. Medir por separado arranque en frío, reposo después de estabilizar, importación, lectura durante escritura y cancelación. Usar al menos tres repeticiones por variante y conservar todas las medidas.

## Persistencia y trabajos

| Alternativa | Encaje | Cuándo reconsiderar |
| --- | --- | --- |
| SQLite local con WAL | Un proceso y transacciones breves. Lectores concurrentes con un escritor. El directorio debe admitir los archivos auxiliares. | Si la espera de escritura o el crecimiento del WAL con lectores prolongados degrada consultas o recuperación, medir el mismo escenario con PostgreSQL. Evitar WAL en un sistema de archivos de red. |
| PostgreSQL | Alternativa para varios procesos con escrituras concurrentes, aislamiento transaccional y administración separada. | Justificar la operación de otro servicio con datos de contención, recuperación, conexiones y coste de copia. |
| Cola persistente en la base | La tarea, el lote y la posición pueden compartir transacción. La cola en memoria limita trabajo en curso y se reconstruye al iniciar. | Si hay varios ejecutores, probar adquisición exclusiva, caducidad de reservas y rechazo del resultado del ejecutor anterior. |
| Redis | Posible coordinación entre instancias cuando haya una necesidad distribuida. | Antes de añadirlo, medir el beneficio y ensayar pérdida de mensajes, duplicados y reinicio. Evitar depender de una escritura simultánea en dos almacenes para confirmar un lote. |

La repetición de filas idénticas del laboratorio usa inserción con omisión de conflictos. El futuro sincronizador deberá además aplicar cambios de lectura, movimientos y desapariciones. Las claves de IMAP requieren carpeta y UIDVALIDITY según [MH-P05](../03-providers/viabilidad.md).

## Interfaz, instalación e integraciones

| Área | Propuesta inicial | Alternativa y evidencia pendiente |
| --- | --- | --- |
| Interfaz | Para la primera prueba, informe local sin panel obligatorio. Para el panel, evaluar Vue 3 y TypeScript con recursos estáticos. | Comparar con React y HTML con mejoras progresivas usando la misma página de resultados. Medir navegación por teclado, cambio de cuenta, cancelación de consultas antiguas, peso transferido y lectura de estados parciales. |
| Distribución | Probar paquete autocontenido por sistema y arquitectura, con directorio de datos externo. | Comparar con imagen OCI para linux/amd64 y linux/arm64. Usar Compose si facilita operar servicios adicionales. Ensayar instalación limpia, actualización, migración y recuperación sin acceso a recursos privados. |
| Secretos | Probar el almacén del sistema bajo la identidad del servicio, también tras reinicio sin sesión interactiva. | Si no está disponible, probar almacén cifrado con clave fuera del directorio de datos o gestor externo opcional. Medir rotación, indisponibilidad y revocación. Ninguna clave maestra dentro del respaldo. |
| Automatización | Definir primero operaciones internas autorizadas y una interfaz HTTP solo si se necesita cliente remoto. | Evaluar MCP como adaptador posterior con permisos por herramienta y cuenta. Probar denegaciones idénticas desde todos los puntos de entrada. |
| Observabilidad | Registros estructurados locales con una lista explícita de campos y métricas de cola, duración y errores. | Evaluar OpenTelemetry si es necesario correlacionar operaciones. Exportación desactivada por defecto. Revisar atributos y cardinalidad para impedir que salgan identificadores de correo o cursores. |

## Criterios para tomar una decisión

1. **Corrección y seguridad.** Rechazar cualquier candidato que cruce cuentas, pierda posiciones confirmadas, permita escrituras remotas en lectura o divulgue secretos. Aplicar los [ensayos de MH-P06](../04-security/pruebas.md) por fase.
2. **Recuperación.** En un entorno desechable, detener el proceso antes y después de confirmar, bloquear temporalmente el almacenamiento y ensayar restauración aislada. Verificar cursor, mensajes, bajas, trabajos y reautorización. La cancelación controlada del laboratorio solo cubre una parte.
3. **Recursos.** En cada destino medir RAM disponible, pico del proceso y servicios auxiliares, tamaño estable, pico del diario, espacio de copia y migración, duración y latencia p95 de lectura. Fijar presupuestos antes de comparar los candidatos en ese destino. No deducir mínimos del ensayo local.
4. **Operación y comunidad.** Registrar pasos manuales, dependencias nativas, reproducibilidad en x86-64 y ARM64, permisos del servicio, licencia de las dependencias y trabajo necesario para que otra persona reproduzca la prueba.
5. **Decisión.** Entre opciones que superen los requisitos, preferir la que necesite menos servicios y resulte más sencilla de mantener. Registrar en un ADR alternativas, mediciones, consecuencias y condición de revisión cuando exista evidencia suficiente. El informe de un despliegue particular permanece fuera del repositorio.

## Referencias técnicas

- [SQLite y WAL](https://sqlite.org/wal.html) · [Cuándo usar SQLite](https://sqlite.org/whentouse.html) · [Concurrencia en PostgreSQL](https://www.postgresql.org/docs/current/mvcc-intro.html) · [Persistencia de Redis](https://redis.io/docs/latest/operate/oss_and_stack/management/persistence/)
- [Go](https://go.dev/doc/install/source) · [Publicación .NET](https://learn.microsoft.com/en-us/dotnet/core/deploying/) · [Destinos .NET](https://learn.microsoft.com/en-us/dotnet/core/rid-catalog) · [Node y SQLite](https://nodejs.org/api/sqlite.html) · [Node 24](https://nodejs.org/dist/latest-v24.x/) · [Plataformas Rust](https://doc.rust-lang.org/rustc/platform-support.html)
- [Vue](https://vuejs.org/guide/scaling-up/tooling.html) · [React](https://react.dev/learn/build-a-react-app-from-scratch) · [Imágenes multiplataforma](https://docs.docker.com/build/building/multi-platform/) · [OpenTelemetry](https://opentelemetry.io/docs/what-is-opentelemetry/)
