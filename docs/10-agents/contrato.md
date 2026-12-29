# MH-P12 · Contrato de agentes

Propuesta independiente del transporte. El [laboratorio](../../tools/bench/agents.mjs) utiliza cuentas ficticias, autorizaciones inyectadas y un reloj fijo. Funciona sin modelos, servidor MCP, HTTP, secretos ni proveedores. El panel de MH-P11 sigue desconectado de los agentes.

## Operaciones y límites

Cada permiso se concede por separado a un actor y una cuenta. Un lector recibe solo `report.read`. Para analizar o preparar borradores hay que conceder expresamente cada permiso adicional. Una instalación sin agentes debe seguir pudiendo inventariar y consultar.

| Permiso | Entrada adicional a operation y account | Salida máxima del ensayo |
| --- | --- | --- |
| report.read | Ninguna | Cuenta, revisión, corte, total y número sin leer. |
| rules.simulate | Ninguna | Cuenta, revisión, corte, versión de reglas y recuentos de protegidos y mensajes con propuestas. |
| rules.propose | Identificador de plantilla permitido | Una regla de protección inactiva, sin guardar ni modificar versiones. |

Cada respuesta incluye un estado. El laboratorio devuelve un solo objeto sin paginación. No hay filtros libres, resultados por mensaje, remitentes, asuntos, trazas de condiciones, enlaces de continuación ni identificadores remotos. Las cuentas de prueba tienen recorridos completos. Para inventarios parciales el contrato futuro deberá añadir cobertura, alcance y exclusiones antes de mostrar los recuentos.

**Por qué limitar las consultas.** Si un agente pudiera elegir cualquier dirección y simular repetidamente una regla, podría averiguar si esa dirección aparece en el correo a partir de los recuentos. El ensayo solo simula el [conjunto fijo](../08-rules/ejemplo.json). Las propuestas usan plantillas locales y no se pueden encadenar con la simulación. Aun así, los agregados de cuentas pequeñas pueden revelar información. Antes de abrir acceso externo, definir umbrales de divulgación y límites de frecuencia por actor y cuenta.

## Ejemplo de propuesta

~~~json
{"operation":"rules.propose","account":"A","template":"protect-offers"}
~~~

~~~json
{
  "status": "draft",
  "active": false,
  "rule": {
    "id": "proteger-ofertas",
    "when": {"field":"kind","eq":"offer"},
    "action": "protect"
  }
}
~~~

La otra plantilla del ensayo es `protect-news` para boletines. La clasificación procede del inventario sintético. Para explorar la propuesta manualmente en el [prototipo](../09-interface/README.md), usar Personal y abrir Reglas → Nueva regla. Seleccionar Oferta y Proteger. Guardar en la demo reduce de tres a dos los mensajes con propuestas. El laboratorio no transfiere borradores al panel.

## Flujo y responsabilidades

1. El adaptador futuro autentica la sesión. El servicio resuelve identidad, cuenta, operaciones, caducidad y política fuera del documento enviado por el agente. El simulador sustituye ese paso por una concesión ficticia.
2. Admitir únicamente la forma prevista de cada operación. Comprobar la concesión vigente en cada llamada antes de leer el inventario. Responder `denied` sin diferenciar cuentas ajenas e inexistentes. Ante error interno devolver `unavailable` sin propagar detalles del proveedor.
3. Para consultas, leer una revisión local del ámbito autorizado. Rechazar una mezcla de cuentas. Para propuestas, construir una copia de la plantilla y validarla con el [motor](../08-rules/motor.md) sin consultar mensajes. Ninguna operación invoca conectores ni ejecuta contenido del correo.
4. En una integración futura, la persona responsable revisará origen, destino y diferencias, simulará el cambio y decidirá si crea una versión. Aplicar los [controles de capacidades](../07-capabilities/modelo.md) al solicitar y antes de producir efectos. El agente no puede aprobar su propia propuesta.
5. Antes de habilitar un transporte real, probar revocaciones en vuelo, aislamiento de sesiones, límites de tamaño y frecuencia, y registro saneado de actor interno, cuenta autorizada, operación, resultado y hora. No registrar cargas completas. Revisar [T02, T03, T06 y T11](../04-security/pruebas.md).

## Reproducción

Desde la raíz del clon con Node.js 24.24.0, ejecutar la demostración y las [pruebas](../../tools/bench/agents.test.mjs).

~~~sh
node tools/bench/agents.mjs
node tools/bench/agents.test.mjs
~~~

La demostración usa una concesión con los tres permisos en A. El informe devuelve doce mensajes y cuatro sin leer. La simulación identifica dos protegidos y tres mensajes con propuestas. El tercer resultado es el borrador anterior. Los dos últimos son denegaciones para la lectura de B y el archivo en A.

Los ensayos cubren la parte local de [MCP-01](../01-product/aceptacion.md#mcp-01) e [INT-01](../01-product/aceptacion.md#int-01), incluidos permisos retirados, caducidad exacta, campos adicionales, datos mezclados y errores saneados. Quedan pendientes autenticación, integración con herramientas externas y pruebas de un modelo real. No se ha decidido proveedor de IA ni mecanismo de despliegue.
