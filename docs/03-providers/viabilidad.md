# MH-P05 · Viabilidad del inventario de correo

Revisión documental del 29 de diciembre de 2026. Alcance de [MH-P02](../01-product/requisitos.md) y su [protocolo de aceptación](../01-product/aceptacion.md). Las operaciones descritas son candidatas para simulación. Después se implementaron conectores de solo lectura para Gmail, IMAP y Outlook; los de IMAP y Outlook solo se han probado con un servidor simulado. Esta revisión no incluye mediciones remotas ni cuentas verificadas.

## Conclusión para el primer hito

Mantener Gmail como primer ensayo con el permiso restringido `gmail.metadata`. La prueba decisiva es obtener remitente, lectura y periodo con ese permiso y sin contenido. Si falta la fecha de recepción, mostrar cobertura temporal parcial y revisar ANA-01 antes de declarar el hito completo. Un tamaño ausente ya está previsto en MSG-01.

Para Outlook, la consulta por páginas permite recuperar varios mensajes con sus campos en una sola respuesta. IMAP requiere validar las capacidades de cada servidor y limitar los recuentos a la cobertura demostrable. Ninguna de estas conclusiones elige un SDK, almacenamiento ni infraestructura.

## Matriz de capacidades candidatas

| Aspecto | Gmail API | Microsoft Graph v1.0 | IMAP |
| --- | --- | --- | --- |
| Acceso personal | OAuth 2.0, gmail.metadata | OAuth 2.0 delegado, Mail.ReadBasic | TLS y mecanismo admitido, preferir OAuth cuando esté disponible |
| Unidad e identidad dentro de la cuenta | Mensaje por id, independiente del hilo | Mensaje con ImmutableId dentro del buzón | Aparición en carpeta por UIDVALIDITY y UID |
| Remitente visible | Cabecera From | from.emailAddress | Cabecera From |
| Recepción | internalDate si está disponible | receivedDateTime | INTERNALDATE |
| Sin leer | Etiqueta UNREAD presente | isRead falso | Bandera \Seen ausente de un conjunto conocido |
| Tamaño | sizeEstimate opcional, estimado | Desconocido en la proyección básica | RFC822.SIZE en octetos según el servidor |
| Organización | Varias etiquetas por mensaje | Carpeta padre y categorías con semántica distinta | Carpetas, banderas y extensiones variables |
| Recorrido | nextPageToken, hasta 500 identificadores por página | @odata.nextLink, de 1 a 1000 mensajes en el listado normal | Rangos de UID acotados, sin página universal |
| Cambios | history.list por cuenta | Delta por carpeta | QRESYNC o CONDSTORE si se admiten, conciliación en otro caso |
| Aviso opcional futuro | watch y Pub/Sub | Suscripciones a cambios | IDLE si se admite |

Cada clave se antepone con proveedor y cuenta autorizada. Un hilo, una dirección o la cabecera Message-ID nunca sustituyen la clave. La fecha de recepción es la referencia temporal del proveedor y puede diferir en importaciones. En todos los proveedores, rechazar una cuenta distinta antes de consultar el conector. Si falta una bandera o un campo, registrar desconocido. Una colección de banderas vacía confirmada sí aporta información.

## Gmail · validar primero la proyección

1. Para el ensayo, enumerar mensajes de la cuenta autorizada mediante `users.messages.list`, con `includeSpamTrash=false` explícito, sin filtro de bandeja ni parámetro `q`. Este último es incompatible con el permiso propuesto. Mostrar la exclusión de spam y papelera. No sumar recuentos por etiqueta.
2. Recorrer todos los tokens. La lista solo aporta `id` y `threadId` por mensaje. Tratar `resultSizeEstimate` como orientación. Evitar porcentajes exactos basados en esa cifra.
3. Por cada identificador pendiente, simular `users.messages.get` con `format=metadata`, `metadataHeaders=From` y una selección de campos limitada a `id,threadId,labelIds,internalDate,sizeEstimate,payload(headers(name,value))`. Verificar tanto la petición como la respuesta. Excluir fragmentos de contenido, asunto, estructura de partes, cuerpos y adjuntos.
4. La descripción de Message incluye fecha interna y tamaño, pero la del formato metadata solo promete identificador, etiquetas y cabeceras. Probar respuestas con y sin los dos campos. Si la proyección falla, dejar la causa visible. No sustituir recepción por la cabecera Date ni ampliar permisos automáticamente.
5. Para cambios posteriores, capturar solo el campo `historyId` de [getProfile](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users/getProfile) antes del barrido y reconciliar los eventos concurrentes hasta el último cursor confirmado. Si no hay referencia válida, repetir el inventario completo. Un 404 de historial exige reconstrucción. Un 404 de un mensaje individual exige contrastar su desaparición antes de cerrar cobertura.

El permiso es restringido. Revisar requisitos de verificación, tratamiento de datos y posibles excepciones según el modelo de distribución antes de una prueba real. IMAP de Gmail con OAuth de usuario pide acceso completo al correo, por lo que descartamos su uso como sustitución silenciosa.

### Coste del barrido inicial

La tabla de Google consultada publica 6 000 unidades por minuto por usuario y proyecto y 1 200 000 por proyecto. Cada listado cuesta 5 unidades y cada lectura en formato metadata, 20. Para N mensajes, páginas llenas de 500 y una lectura por mensaje, el consumo ilustrativo es `5 × techo(N / 500) + 20 × N`.

| Mensajes | Listados | Lecturas | Unidades | Minutos equivalentes a 6 000 unidades/min |
| ---: | ---: | ---: | ---: | ---: |
| 100 000 | 200 | 100 000 | 2 001 000 | 333,5 |
| 500 000 | 1 000 | 500 000 | 10 005 000 | 1 667,5 |

Estas cifras expresan consumo de cuota. La duración real depende de los límites efectivos, latencia, reintentos y cambios durante el barrido. El cálculo cuenta cada petición individual. Mantener separados los perfiles locales de NFR-02 con lotes de 100. Revisar las cuotas del proyecto y las condiciones vigentes antes de dimensionar un despliegue. Google anuncia cambios de niveles para abril de 2027.

Fuentes de Google · [permisos](https://developers.google.com/workspace/gmail/api/auth/scopes) · [listado](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/list) · [lectura](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages/get) · [formatos](https://developers.google.com/workspace/gmail/api/reference/rest/v1/Format) · [campos](https://developers.google.com/workspace/gmail/api/reference/rest/v1/users.messages) · [cuotas](https://developers.google.com/workspace/gmail/api/guides/quotas) · [historial](https://developers.google.com/workspace/gmail/api/guides/sync) · [avisos](https://developers.google.com/workspace/gmail/api/guides/push) · [OAuth para IMAP](https://developers.google.com/workspace/gmail/imap/xoauth2-protocol).

## Outlook · distinguir inventario puntual y sincronización

- El [conector actual](../16-outlook/README.md) solo admite cuentas personales y recorre cada carpeta con delta, no `/me/messages`: ese listado pagina por posición y podría saltarse mensajes si se borra alguno durante la lectura.
- En una cuenta personal o profesional autorizada, probar `/me/messages` con `$select=id,conversationId,from,receivedDateTime,isRead,parentFolderId`. Evitar permisos de aplicación para todos los buzones. El listado puede incluir elementos eliminados. Documentar las carpetas incluidas antes de comparar cifras con Gmail.
- Enviar `Prefer: IdType="ImmutableId"` en cada solicitud, incluidas las páginas y delta. El identificador predeterminado puede cambiar al mover un mensaje. El inmutable tiene alcance de buzón y puede cambiar al pasar a un buzón de archivo o al reimportar.
- Para un inventario continuo, recorrer la jerarquía de carpetas autorizadas y comenzar directamente con una ronda delta por carpeta. Conciliar altas y bajas de carpetas. Seguir la URL completa de nextLink sin reconstruir el salto y confirmar deltaLink solo al terminar la ronda. Una página vacía con continuación no cierra el recorrido.
- Validar origen, nube y contexto de cuenta antes de reutilizar enlaces opacos. Ante 410 de reinicio, reconstruir la carpeta afectada. Si un elemento sale de una carpeta y aparece en otra, conciliar por identidad antes de declarar una baja global.
- Referencia de Outlook por aplicación y buzón: 10 000 solicitudes por 10 minutos y cuatro simultáneas. Pueden actuar otros límites. Ante 429 respetar Retry-After y, si falta, usar espera exponencial acotada.

Fuentes de Microsoft · [listado y permisos](https://learn.microsoft.com/en-us/graph/api/user-list-messages?view=graph-rest-1.0) · [campos](https://learn.microsoft.com/en-us/graph/api/resources/message?view=graph-rest-1.0) · [identidad](https://learn.microsoft.com/en-us/graph/outlook-immutable-id) · [carpetas](https://learn.microsoft.com/en-us/graph/api/user-list-mailfolders?view=graph-rest-1.0) · [delta](https://learn.microsoft.com/en-us/graph/api/message-delta?view=graph-rest-1.0) · [recuperación](https://learn.microsoft.com/en-us/graph/delta-query-overview) · [límites](https://learn.microsoft.com/en-us/graph/throttling-limits#outlook-service-limits) · [reintentos](https://learn.microsoft.com/en-us/graph/throttling) · [suscripciones](https://learn.microsoft.com/en-us/graph/api/resources/subscription?view=graph-rest-1.0).

## IMAP · acotar el alcance a cada carpeta

El conector actual sigue esta lista con un servidor simulado; falta una prueba con una cuenta real.

1. Validar TLS y la identidad del servidor antes de autenticar. Consultar CAPABILITY tras autenticar y descubrir carpetas con LIST. Si existen atributos de uso especial, evitar sumar una vista agregada junto con las carpetas que representa. No inferir el rol por el nombre traducido.
2. Abrir la carpeta mediante `EXAMINE` y comprobar el estado de solo lectura. Esto protege la sesión seleccionada, aunque las credenciales podrían autorizar escrituras. Exigir además una lista explícita de operaciones permitidas. Si la sesión no es de solo lectura, detener el recorrido.
3. En el simulador, solicitar por lotes de UID únicamente `UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM)]`. PEEK evita marcar el mensaje como leído. Rechazar descargas completas, peticiones que activen la bandera de lectura y comandos de modificación. No persistir números de secuencia.
4. Capturar UIDVALIDITY y el límite superior inicial a partir de UIDNEXT cuando esté disponible. Admitir huecos. Si cambia UIDVALIDITY, invalidar el cursor y reconstruir solo esa carpeta. QRESYNC puede comunicar desapariciones y cambios. Con CONDSTORE solo, reconciliar también los UID desaparecidos. Sin extensiones, volver a comparar pertenencia y banderas. Buscar únicamente UID nuevos perdería cambios en mensajes antiguos.
5. Sin identidad estable entre carpetas, presentar apariciones por carpeta. Si el mismo correo aparece dos veces, no prometer un total global de mensajes únicos. PRV-02 mantiene la clasificación virtual ante capacidades insuficientes. El límite de conexiones y la frecuencia de consulta dependen del servicio. Comenzar los ensayos con una sesión por cuenta y ajustar el lote ante desconexiones.

Fuentes IETF · [IMAP4rev2 y operaciones de lectura](https://www.rfc-editor.org/rfc/rfc9051.html) · [TLS](https://www.rfc-editor.org/rfc/rfc8314.html) · [OAuth SASL](https://www.rfc-editor.org/rfc/rfc7628.html) · [carpetas especiales](https://www.rfc-editor.org/rfc/rfc6154.html) · [CONDSTORE y QRESYNC](https://www.rfc-editor.org/rfc/rfc7162.html).

## Reanudación y automatización propuestas

Confirmar juntos los registros deduplicados y el punto de reanudación del lote. Si se interrumpe antes de confirmar, repetirlo. Distinguir cursor de página y cursor de cambios. Vincular ambos a proveedor, cuenta, carpeta cuando corresponda y alcance del filtro. Ante cursor inválido, reiniciar ese alcance sin borrar la última vista confirmada hasta reconciliar. Mantener el estado parcial visible y registrar el corte del último resultado completo.

Diferenciar revocación confirmada de saturación temporal. Una revocación detiene esa cuenta y solicita reconexión. Un límite de cuota, incluido un 403 de Gmail por frecuencia, permite reintentos acotados con espera creciente. Una denegación de permisos queda bloqueada. No registrar enlaces de continuación, credenciales, cabeceras ni respuestas completas.

Para el primer ensayo basta una ejecución iniciada por el usuario. En fases posteriores evaluar consultas programadas o avisos, con renovación, detección de avisos perdidos y conciliación periódica. Un aviso solo solicita una revisión del estado. Ninguna regla de archivo, etiquetado, baja o borrado se deriva de la recepción de un aviso. Antes de habilitar mutaciones se necesitan permisos específicos, simulación y pruebas de reversión por proveedor.

## Ensayos pendientes para MH-P14

Usar el [inventario sintético](../01-product/inventario.csv) y reiniciarlo en cada prueba. Simular red, errores, reloj y permisos. Los lotes de seis del protocolo son deliberados. Los límites publicados sirven para diseñar escenarios adicionales.

| Caso | Variación simulada | Resultado exigido |
| --- | --- | --- |
| ACC-01, ACC-02 | Presentar el cursor de A en B, con los mismos identificadores | Rechazo previo al proveedor. Los totales autorizados siguen en 12 y 2. |
| SYN-01, SYN-02 | Repetir página 1 e interrumpir la segunda antes de confirmar | Seis confirmados y después doce mensajes en once hilos. |
| MSG-01, ANA-01 | Gmail omite tamaño y fecha interna de m12 y ofrece una cabecera Date distinta | Once tamaños estimados, 11 264 bytes. Seis mensajes en enero, cinco en febrero y uno sin periodo. Cobertura temporal parcial. |
| PRV-01, SEC-02 | Simular límite temporal y luego revocación tras página 1 | Espera acotada para el límite. Detención al revocar, seis confirmados, sin trazas sensibles. |
| SYN-02 | Historial Gmail caducado o delta Graph con 410 | Reconstrucción del ámbito afectado, sin duplicados ni pérdida de otras cuentas. |
| PRV-03 | Graph entrega tres lotes de cuatro, luego mueve m01 entre dos carpetas del mismo buzón | El identificador inmutable conserva doce mensajes tras conciliar ambas carpetas. |
| PRV-02, SEC-01 | IMAP cambia UIDVALIDITY y reutiliza un UID | Reconstruir la carpeta sin heredar la identidad previa. Mantener cuatro sin leer en el conjunto base. |
| SEC-01, NFR-01 | Inspeccionar todas las peticiones, también las de recuperación | Cero escrituras, cuerpos, adjuntos o llamadas a IA. La cabecera From es el único dato solicitado del bloque de cabeceras. |
| NFR-02 | Simular 100 000 y 500 000 mensajes con pausas de cuota | Separar procesamiento local, esperas simuladas y consumo teórico. No extrapolar tiempos reales. |

Antes de cerrar la prueba de concepto, registrar por campo si está documentado, simulado o verificado con autorización. Para MH-P06 revisar la custodia de credenciales y cursores, la validación de destinos de continuación, la minimización del remitente y la recuperación sin cruce de cuentas. MH-P07 evaluará tecnologías con los mismos perfiles.
