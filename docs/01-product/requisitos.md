# MH-P02 · Requisitos funcionales y de calidad

Propuesta derivada de la [visión](vision.md). Cada ID enlaza su caso de aceptación. Los hitos son orientativos. P0 bloquea el hito correspondiente si falla. P1 requiere revisión documentada si se aplaza. Los requisitos anteriores siguen vigentes en hitos posteriores.

## Inventario de solo lectura

| ID | Hito | Prioridad | Requisito |
| --- | --- | --- | --- |
| [ACC-01](aceptacion.md#acc-01) | 0.1.0 | P0 | Limitar el inventario a una cuenta autorizada. |
| [PRV-01](aceptacion.md#prv-01) | 0.1.0 | P0 | Usar acceso Gmail de solo lectura y detenerse ante revocación. |
| [SYN-01](aceptacion.md#syn-01) | 0.1.0 | P0 | Contar mensajes únicos por proveedor, cuenta e identificador remoto. |
| [SYN-02](aceptacion.md#syn-02) | 0.1.0 | P0 | Reanudar desde el último lote confirmado. |
| [MSG-01](aceptacion.md#msg-01) | 0.1.0 | P0 | Distinguir tamaño desconocido de cero y estimación de medida. |
| [ANA-01](aceptacion.md#ana-01) | 0.1.0 | P0 | Mostrar cobertura, fecha de corte y recuentos por remitente, periodo y lectura. |
| [SEC-01](aceptacion.md#sec-01) | 0.1.0 | P0 | Evitar escrituras remotas, descargas de cuerpos y adjuntos y llamadas a IA. |
| [SEC-02](aceptacion.md#sec-02) | 0.1.0 | P0 | Excluir datos privados de trazas y errores. |
| [ACC-02](aceptacion.md#acc-02) | 0.1.0 | P0 | Aislar los registros de cuentas distintas. |
| [ACC-03](aceptacion.md#acc-03) | 0.1.0 | P0 | Guardar por cuenta la configuración de acceso de Google. |
| [SEC-03](aceptacion.md#sec-03) | 0.1.0 | P0 | No publicar servicios ni entregar credenciales a la interfaz. Exigir inicio de sesión en cualquier versión alojada. |
| [INS-01](aceptacion.md#ins-01) | 0.1.0 | P0 | Instalar, actualizar y desinstalar sin permisos de administrador ni dependencias previas. |
| [NFR-01](aceptacion.md#nfr-01) | 0.1.0 | P0 | Ejecutar el inventario sin dependencias opcionales. |
| [NFR-02](aceptacion.md#nfr-02) | 0.1.0 | P1 | Medir tiempo, memoria máxima y crecimiento de disco de forma reproducible. |

## Evolución multicuenta y automatización

| ID | Hito | Prioridad | Requisito |
| --- | --- | --- | --- |
| [PRV-02](aceptacion.md#prv-02) | 0.3.0 | P0 | Respetar capacidades IMAP sin alterar lectura ni carpetas. |
| [PRV-03](aceptacion.md#prv-03) | 0.4.0 | P0 | Normalizar Outlook conservando identificadores de origen. |
| [CLS-01](aceptacion.md#cls-01) | 0.5.0 | P0 | Clasificar mensajes de un hilo por separado. |
| [RUL-01](aceptacion.md#rul-01) | 0.5.0 | P0 | Dar prioridad a protección y explicar cada coincidencia. |
| [RUL-02](aceptacion.md#rul-02) | 0.5.0 | P1 | Separar alertas técnicas por resultado. |
| [SUB-01](aceptacion.md#sub-01) | 0.5.0 | P1 | Proponer revisión de boletines sin cursar bajas. |
| [CLN-01](aceptacion.md#cln-01) | 0.6.0 | P0 | Revalidar alcance y protección al ejecutar. |
| [AUD-01](aceptacion.md#aud-01) | 0.6.0 | P0 | Registrar y revertir cambios propios recuperables. |
| [RET-01](aceptacion.md#ret-01) | 0.7.0 | P0 | Evaluar políticas por cuenta con reloj fijo. |
| [QUA-01](aceptacion.md#qua-01) | 0.7.0 | P0 | Permitir recuperar elementos en cuarentena. |
| [AUT-01](aceptacion.md#aut-01) | 0.8.0 | P0 | Evitar ejecuciones simultáneas de la misma tarea. |
| [MCP-01](aceptacion.md#mcp-01) | 0.8.0 | P0 | Restringir acciones y cuentas de cada agente. |
| [INT-01](aceptacion.md#int-01) | 0.9.0 | P0 | Tratar la salida de IA como propuesta sin autoridad operativa. |
| [NFR-03](aceptacion.md#nfr-03) | 1.0.0 | P0 | Restaurar una instalación en un entorno limpio. |

## Dependencias abiertas

[MH-P05](../03-providers/viabilidad.md) recoge los permisos, campos y límites documentados. Queda por verificar el comportamiento de cada conector y la cobertura real de cada cuenta. [MH-P06](../04-security/amenazas.md) propone controles de custodia y recuperación pendientes de [prueba](../04-security/pruebas.md). [MH-P07](../05-technology/evaluacion.md) aporta una referencia local de persistencia. Los presupuestos de recursos siguen pendientes de pruebas en cada destino. La ubicación del servidor y los resultados de instalaciones particulares no forman parte del contrato público.
