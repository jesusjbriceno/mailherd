# MH-P06 · Modelo de amenazas de MailHerd

Evaluación de diseño del 29 de diciembre de 2026. Algunos controles ya están implementados con pruebas automatizadas, como [SECURITY.md](../../SECURITY.md) indica; el resto sigue pendiente de implementación y de [ensayos con simuladores](pruebas.md). No hay una auditoría de seguridad independiente. Este documento no certifica una instalación. Para comunicar una vulnerabilidad sigue [SECURITY.md](../../SECURITY.md).

## Alcance y criterio de riesgo

La primera operación es inventariar una cuenta de correo, de Gmail, IMAP u Outlook. Aunque el proveedor deniegue escrituras, un informe por remitente puede revelar relaciones personales y un token o una contraseña robados pueden permitir consultas fuera de MailHerd. Proteger tanto el buzón remoto como las copias locales, incluidas las temporales.

Se consideran errores del operador, fallos de red o disco, remitentes hostiles, usuarios o agentes con acceso parcial, servicios externos comprometidos y artefactos manipulados. El proceso autorizado debe poder tratar ciertos datos en claro. Si se compromete el administrador del sistema o el proceso en ejecución, el cifrado en reposo por sí solo no garantiza confidencialidad. En ese caso se debe aislar la instalación y reconstruir la confianza desde un entorno limpio.

La prioridad refleja el daño potencial antes de aplicar controles. **Crítico** indica pérdida de autoridad sobre una cuenta, ejecución ajena o daño difícil de revertir. **Alto** indica exposición de metadatos, resultados incorrectos o interrupción significativa. La probabilidad y el riesgo residual se revisarán con evidencia del despliegue. No se asignan probabilidades ficticias.

## Límites de confianza

| Paso | Datos que cruzan el límite | Dónde se decide |
| --- | --- | --- |
| Operador → interfaz o cliente → servicio | Sesión, cuenta solicitada, operación | El servicio identifica al actor y comprueba su permiso antes de consultar datos o programar trabajo. |
| Servicio → proveedor de identidad → retorno OAuth | Autorización, código y permisos | El servicio vincula cada retorno a una sola sesión, proveedor y solicitud pendientes. |
| Trabajo → conector → proveedor | Referencia local de cuenta, credencial y cursor | El ejecutor revalida el permiso vigente. Solo el conector autorizado obtiene la credencial necesaria. |
| Proveedor → conector → inventario | Metadatos de origen externo y enlaces de continuación | El conector valida destino, esquema, tamaño y campos. El inventario confirma datos y cursor juntos. |
| Inventario → informe, auditoría o respaldo | Agregados, referencias y estado local | Cada salida aplica su propia proyección y autorización. Exportar requiere permiso específico. |
| Agente → servicio → posible operación futura | Propuesta y parámetros | El servicio decide de nuevo con las reglas vigentes. Ni el correo ni la respuesta del modelo conceden permisos. |

Son responsabilidades lógicas. Pueden compartir proceso. Las capacidades observadas se contrastarán con [MH-P05](../03-providers/viabilidad.md).

## Registro de amenazas

Cada identificador remite al mismo identificador en el [plan de pruebas](pruebas.md). La columna de entrada indica cuándo comprobar el control por primera vez y repetirlo en cambios posteriores.

| ID | Entrada | Riesgo | Fallo y control propuesto |
| --- | --- | --- | --- |
| T01 | Autorización | Crítico | Se vincula la cuenta equivocada. Usar código de autorización con PKCE S256, retorno registrado, estado de un solo uso ligado a la sesión y validación del emisor o retornos distintos por proveedor. Comprobar cuenta y alcance efectivo antes de activar la conexión. |
| T02 | Inventario | Crítico | Una consulta o trabajo de A alcanza B. Denegar por defecto. Derivar el ámbito del actor autenticado y verificar proveedor, cuenta, recurso y operación en servicio, cola, caché y exportación. |
| T03 | Credenciales | Crítico | Una tarea pendiente conserva acceso tras desconectar. Invalidar la autorización local, detener trabajos y bloquear resultados tardíos aunque falle la revocación remota. |
| T04 | Inventario | Alto | Se descarga contenido innecesario o cambia el estado de lectura. Permitir solo las operaciones y campos definidos para el conector. No ampliar permisos como reacción a un error. |
| T05 | Paginación | Crítico | Un enlace dirige una credencial a otro destino. Validar protocolo, servidor, puerto, ruta y contexto antes de cada envío. Rechazar redirecciones automáticas. |
| T06 | Inventario | Alto | Direcciones o secretos aparecen en trazas, informes ajenos o archivos temporales. Seleccionar explícitamente los campos de salida y aplicar el ciclo de datos descrito abajo. |
| T07 | Sincronización | Alto | Un corte deja un informe completo falso o duplica trabajo. Confirmar lote y cursor de forma atómica, deduplicar y distinguir cuota, revocación y error permanente. Limitar tiempo, volumen y reintentos por cuenta. |
| T08 | Interfaz | Crítico | Una sesión ajena o una cabecera manipulada ordena acciones. Sin exposición pública por defecto. Autenticar, limitar sesiones y validar peticiones de cambio. Representar texto escapado sin cargar imágenes, enlaces ni HTML del correo. |
| T09 | Persistencia | Crítico | Una copia expone datos o reactiva permisos antiguos. Cifrar y verificar el respaldo, separar claves y restaurar con trabajos, accesos externos y automatismos desactivados. |
| T10 | Escrituras | Crítico | Una regla antigua actúa sobre correo protegido o sobre todo un hilo. Revalidar autorización, versión de regla, protección y alcance exacto justo antes de ejecutar. Cancelar ante incertidumbre. |
| T11 | Agentes y avisos | Crítico | Un mensaje, modelo o aviso externo dirige una operación. Separar datos e instrucciones. Limitar herramientas por actor, cuenta y acción. Autenticar avisos y deduplicarlos. Solo pueden solicitar conciliación. |
| T12 | Construcción | Crítico | Una dependencia o contribución obtiene secretos o altera artefactos. Aislar cambios no confiables, limitar permisos de automatización, fijar dependencias verificables y comprobar procedencia antes de publicar. |
| T13 | Escritorio | Alto | Otro programa de la misma sesión o alguien con el equipo desbloqueado lee datos o credenciales. Cifrar las credenciales y el inventario con el almacén del sistema y separar la carpeta de datos por usuario. El cifrado de Windows no protege frente a programas del mismo usuario. Ofrecer un bloqueo opcional y declarar ese límite. |
| T14 | Interfaz integrada | Crítico | Un texto del correo o un recurso externo ejecuta órdenes desde la ventana. Cargar solo recursos incluidos, bloquear navegación y red, y permitir una lista cerrada de operaciones sin rutas, credenciales ni cursores. |

## Decisiones que debe respetar un prototipo

### Autorización y destinos

- Para Gmail, proponer únicamente `gmail.metadata` como permiso de correo. Para Graph, `Mail.ReadBasic` delegado. Separar los permisos de identidad que necesite el flujo y justificar cada uno. Si se recibe una concesión más amplia de la prevista, detener la activación y pedir revisión. Una dirección escrita por el usuario no acredita titularidad.
- Reutilizar un enlace opaco de Graph sin reconstruirlo únicamente tras validar la nube configurada, el recurso esperado y su vínculo local con la cuenta. Un token de página Gmail se envía al destino fijo del conector. Nunca aceptar del correo un servidor IMAP. Un servidor privado requiere configuración expresa del operador y validación TLS, también tras resolver su nombre.
- En IMAP comprobar la apertura en solo lectura y usar operaciones de consulta permitidas incluso si la credencial autoriza más. El UID solo tiene sentido en su carpeta y con su UIDVALIDITY. Una reconexión no hereda automáticamente el cursor anterior.
- La aplicación de escritorio no abre puertos. El retorno de Google es la única excepción prevista. Usa la dirección local del equipo, un puerto temporal, un solo uso y un plazo breve.
- Si hay panel web, usar sesiones con caducidad e invalidación al cerrar sesión. Para cookies, aplicar Secure, HttpOnly y SameSite compatible con el retorno OAuth. Proteger cambios frente a peticiones cruzadas y evitar efectos de negocio en consultas GET. No confiar solo en que la interfaz escucha en una red privada.

### Datos y custodia

| Clase | Uso y ubicación propuestos | Fin de uso |
| --- | --- | --- |
| Código OAuth y verificador PKCE | Estado transitorio protegido por sesión, con vencimiento y consumo único | Descartar en éxito, error o expiración. |
| Credencial de acceso o renovación | Acceso en memoria cuando sea posible. Renovación persistente solo si se justifica, protegida en un almacén de secretos. Guardar una referencia en la tarea. | Invalidar al desconectar. Rotar ante exposición y verificar que el acceso anterior queda rechazado. |
| Cursor y referencia remota | Tratar como información sensible, ligada a proveedor, cuenta, filtros y época de autorización | Invalidar al cambiar alcance, cuenta o autorización. Sustituir tras confirmar el lote. |
| Remitente, periodo, lectura y tamaño | Extraer lo mínimo para ANA-01. Descartar la cabecera en bruto tras procesarla. Restringir también los agregados por cuenta. | Antes de usar datos reales, definir plazos para registros, agregados, exportaciones y copias. Ofrecer borrado local separado de desconexión. |
| Diagnóstico y auditoría | Registrar fase, resultado, referencia interna, actor y causa categorizada. Restringir acceso y cambios. Separar la evidencia mínima de reversión del diagnóstico. | Aplicar caducidad documentada. Excluir cuerpos, asuntos, direcciones, tokens, enlaces de continuación y respuestas íntegras. |

Proteger almacenamiento persistente, temporales sensibles y copias mediante mecanismos mantenidos y cifrado autenticado cuando corresponda. Separar el acceso a claves del acceso a datos. Probar rotación y recuperación de claves sin incluirlas en el mismo respaldo. No incluir credenciales reutilizables en las copias del inventario. La elección del almacén, la retención y el coste de restauración quedan para evaluación.

El inventario guardado se cifra con SQLCipher, incluidos el archivo principal, el WAL y los datos temporales. La clave aleatoria de 32 bytes se guarda en un archivo protegido por el almacén del sistema (DPAPI en Windows, usuario actual). Protege una copia de la carpeta de datos, un respaldo o el disco frente a otro usuario de Windows o a alguien sin la sesión iniciada. No protege frente a un programa que ya se ejecute como ese usuario en su sesión, que puede usar la misma clave, y no sustituye la revocación del permiso en el proveedor. Al convertir un inventario anterior, el archivo sin cifrar se sustituye, pero no se sobrescribe: sus restos podrían recuperarse del espacio libre del disco. En sistemas sin protector del sistema, MailHerd usa una base sin cifrar porque no permite conectar cuentas de Gmail ni IMAP. Las licencias de las dependencias (SQLCipher de estilo BSD y OpenSSL Apache-2.0) constan en el [ADR 0003](../adr/0003-aplicacion-de-escritorio.md).

### Incidentes y recuperación

1. **Contener.** Pausar la cuenta y cancelar sus tareas. Si se desconoce el alcance, detener todas las salidas. Registrar hora, fase y referencias internas sin copiar material sensible.
2. **Revocar.** Invalidar sesiones y la generación de autorización local. Revocar en el proveedor cuando sea posible. Si falla, mostrar revocación pendiente y orientar al operador para retirarla en el proveedor. No informar de éxito remoto sin confirmación.
3. **Restaurar.** Desde un entorno confiable, comprobar procedencia, integridad, versión y disponibilidad de claves. Restaurar en aislamiento. Aplicar las bajas posteriores a la copia antes de exponer datos. Si falta el registro de bajas, bloquear la reapertura hasta revisión.
4. **Reconciliar.** Autorizar de nuevo cada cuenta, contrastar identidades y reconstruir cursores dudosos en lectura. Ante una escritura con resultado incierto, consultar el estado antes de cualquier reintento. Revertir únicamente cambios propios comprobables.
5. **Reabrir.** Verificar aislamiento, recuentos y ausencia de trabajos duplicados. Reactivar por cuenta tras revisión del operador. Registrar impacto residual y seguir el canal privado de seguridad.

## Fuentes de diseño

- [IETF RFC 9700 · OAuth 2.0](https://www.rfc-editor.org/rfc/rfc9700.html)
- [OWASP · Autorización](https://cheatsheetseries.owasp.org/cheatsheets/Authorization_Cheat_Sheet.html) · [Sesiones y peticiones cruzadas](https://cheatsheetseries.owasp.org/cheatsheets/Cross-Site_Request_Forgery_Prevention_Cheat_Sheet.html) · [Destinos de red](https://cheatsheetseries.owasp.org/cheatsheets/Server_Side_Request_Forgery_Prevention_Cheat_Sheet.html)
- [OWASP · Secretos](https://cheatsheetseries.owasp.org/cheatsheets/Secrets_Management_Cheat_Sheet.html) · [Almacenamiento](https://cheatsheetseries.owasp.org/cheatsheets/Cryptographic_Storage_Cheat_Sheet.html) · [Registros](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html)
- [OWASP · Instrucciones no confiables en modelos](https://cheatsheetseries.owasp.org/cheatsheets/LLM_Prompt_Injection_Prevention_Cheat_Sheet.html)
- [NIST SP 800-218 · Desarrollo seguro](https://csrc.nist.gov/pubs/sp/800/218/final)
