# Conectar una cuenta de Outlook

**En desarrollo. Todavía no se puede conectar.** El conector y la ventana están terminados y probados solo con un servidor simulado. El botón **Añadir cuenta de Outlook** aparecerá cuando MailHerd esté [registrado en Microsoft](registro.md). Solo funcionará en Windows y no hay ninguna versión publicada.

## Qué cuentas admite

Cuentas personales de Microsoft: Outlook.com, Hotmail y Live. Las de empresa o centro educativo quedan fuera de esta primera versión.

No tendrás que registrar nada ni crear una contraseña de aplicación. Tampoco escribirás tu contraseña en MailHerd: la pide Microsoft en su página.

## Cómo se conectará

1. Pulsa **Añadir cuenta de Outlook**. Se abre tu navegador en la página de Microsoft.
2. Elige la cuenta, entra y acepta el permiso para **MailHerd**.
3. Vuelve a MailHerd. El inventario empieza solo.

Tienes cinco minutos. Puedes pulsar **Cancelar conexión** en cualquier momento.

## Qué lee y qué no

MailHerd lee la dirección del remitente, la fecha de recepción, si el mensaje está leído y a qué hilo pertenece.

El permiso, `Mail.ReadBasic`, no incluye el cuerpo, la vista previa ni los adjuntos, y no sirve para enviar, mover, marcar ni borrar. Sí incluye el asunto, pero MailHerd no lo solicita.

Con ese permiso Microsoft no indica el tamaño de los mensajes. En estas cuentas la ventana muestra **Sin dato**, no un cero.

## Cómo cuenta los mensajes

- Cada mensaje está en una sola carpeta y cuenta una vez.
- Quedan fuera el correo no deseado y los elementos eliminados, con sus subcarpetas. También la bandeja de salida, los problemas de sincronización y el historial de conversaciones.
- No cuenta las carpetas ocultas ni las de búsqueda, que repiten mensajes de otras.
- Los borradores y los enviados sí cuentan.

## Desconectar y retirar el permiso

**Desconectar** borra el acceso de este equipo y conserva el inventario. **Borrar** elimina también los inventarios. Tu correo no cambia.

**El permiso sigue en tu cuenta de Microsoft hasta que lo quites tú**, porque Microsoft no ofrece a las aplicaciones una forma de retirarlo. Se quita en [account.live.com/consent/Manage](https://account.live.com/consent/Manage). MailHerd te ofrece abrir esa página al desconectar.

El acceso guardado y los inventarios quedan protegidos en la carpeta de tu usuario, como en las demás cuentas. Esto no protege frente a un programa que ya se ejecute con tu usuario ni frente a quien use tu sesión abierta.

## Si algo no funciona

| Qué ocurre | Qué hacer |
| --- | --- |
| No aparece el botón de Outlook. | Esa versión todavía no lleva el registro de Microsoft. |
| Has entrado con otra cuenta al conectar de nuevo. | Repite y elige la cuenta que ya tenías en MailHerd. |
| Han pasado cinco minutos sin terminar. | Pulsa otra vez el botón. |
| El acceso ha caducado. | Pulsa **Conectar de nuevo**. Ocurre si quitas el permiso, si cambia la seguridad de tu cuenta o si pasan unos 90 días sin usar MailHerd. |
| Microsoft ha pedido esperar. | No hagas nada. MailHerd sigue solo. |
| No se ha conectado y el permiso puede quedar en tu cuenta. | Quítalo en la página de permisos de Microsoft si no vas a usarlo. |

## Qué falta comprobar

- Registrar MailHerd en Microsoft.
- Leer una cuenta real. Todas las pruebas usan un servidor simulado que responde como indica la documentación de Microsoft.
- Probar un buzón grande y varias cuentas a la vez.
