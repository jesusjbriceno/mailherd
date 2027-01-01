# Conectar una cuenta IMAP

**En desarrollo. Probada solo con un servidor simulado.** Todavía no se ha conectado ninguna cuenta real. Solo funciona en Windows y no hay ninguna versión publicada.

IMAP es el sistema que usan muchos proveedores para leer el buzón desde un cliente de correo. MailHerd se conecta en modo de solo lectura para contar tus mensajes sin cambiar nada.

## Antes de empezar

- Una cuenta de correo cuyo proveedor permita IMAP.
- El nombre del servidor IMAP. Te lo da tu proveedor. No hace falta escribir el puerto.
- Tu dirección de correo y, si tu usuario no es la dirección, el nombre de usuario que te dio tu proveedor.
- Una contraseña de aplicación. Muchos proveedores no aceptan la contraseña normal en aplicaciones externas y piden una clave aparte. Se crea en tu proveedor, se puede anular cuando quieras y no cambia tu contraseña principal.
- Windows. En otros sistemas MailHerd no puede guardar la contraseña protegida y rechaza la conexión.

**Una contraseña IMAP permite entrar en todo tu buzón, aunque MailHerd solo lea.** Crea una contraseña de aplicación en tu proveedor y úsala solo aquí. Se guarda protegida en este equipo.

Gmail tiene su propia conexión con permisos de solo lectura. Si tienes Gmail, usa **Añadir cuenta de Gmail**; no escribas aquí un servidor de Gmail. Outlook tiene [su propia conexión](../16-outlook/README.md), que todavía no se puede usar.

## Cómo conectar

1. Pulsa **Añadir otra cuenta (IMAP)**.
2. Escribe tu dirección de correo, el servidor IMAP y la contraseña de aplicación. Si tu nombre de usuario no es tu dirección, abre **Opciones** y escríbelo.
3. Pulsa **Conectar**. MailHerd comprueba la conexión, guarda la contraseña protegida en este equipo y empieza el inventario.
4. Mientras comprueba la conexión verás **Comprobando la conexión…**. Puedes pulsar **Cancelar** o Escape para detenerla. Si algo falla, los demás datos se quedan y la contraseña hay que escribirla otra vez.

La conexión siempre va cifrada por el puerto 993. MailHerd comprueba el certificado y el nombre del servidor antes de enviar la contraseña. No hay forma de conectar sin cifrar ni de aceptar un certificado no válido.

## Qué lee y qué no

MailHerd lee la dirección del remitente, la fecha de recepción, si el mensaje está leído o sin leer y el tamaño que indica el servidor.

No lee asuntos, cuerpos ni adjuntos. Tampoco cambia tu correo: no marca mensajes como leídos, no mueve, no borra y no envía nada. Antes de abrir cada carpeta pide al servidor que la deje en solo lectura y se detiene si el servidor no lo confirma.

## Cómo cuenta los mensajes

- Cuenta cada mensaje en cada carpeta donde aparece. Si un mismo correo está copiado en dos carpetas, cuenta dos veces. MailHerd no puede saber si las dos copias son el mismo mensaje.
- Deja fuera las carpetas que el servidor marca como virtuales (por ejemplo, Todas o Destacados), spam y papelera. Esas carpetas solo se excluyen cuando el servidor las marca como tales; si no las marca, se cuentan como una carpeta más. En la conexión de Gmail, el spam y la papelera quedan fuera siempre.
- Si el servidor se niega a abrir una carpeta que no es la bandeja de entrada, MailHerd la deja fuera y sigue con las demás. Si no puede abrir la bandeja de entrada, el recorrido falla.
- IMAP no tiene hilos. En las cuentas IMAP la ventana no muestra la cifra de hilos para no enseñar un cero falso.
- Si el servidor no da una fecha de recepción válida, el mensaje se cuenta igual y queda sin periodo.

## Desconectar y anular la contraseña

Desconectar en MailHerd borra la contraseña de este equipo y deja de leer la cuenta. MailHerd no puede anularla en tu proveedor. **Si era una contraseña de aplicación, anúlala también allí.**

Al borrar la cuenta desde MailHerd se borran la contraseña y los inventarios de este equipo. Tu correo no cambia.

Los inventarios guardados quedan en la carpeta de tu usuario, cifrados con una clave que protege Windows. La contraseña de IMAP también se guarda protegida con Windows. Esto no protege frente a un programa que ya se ejecute con tu usuario ni frente a quien use tu sesión abierta. Si la clave se pierde, por ejemplo al copiar la carpeta a otro equipo, MailHerd te pregunta antes de empezar de nuevo.

## Si algo no funciona

| Qué ocurre | Qué revisar |
| --- | --- |
| MailHerd rechaza los datos antes de conectar. | Revisa la dirección, el servidor y que la contraseña no esté vacía. No uses espacios ni caracteres de control. |
| Has escrito un servidor de Gmail. | Usa **Añadir cuenta de Gmail**. Gmail tiene su propia conexión. |
| Has escrito un servidor de Outlook. | Outlook tiene [su propia conexión](../16-outlook/README.md). Todavía no se puede usar. |
| Este sistema no puede guardar la contraseña protegida. | Usa Windows. En otros sistemas no se pueden conectar cuentas. |
| El certificado del servidor no es válido o no coincide con su nombre. | Escribe el nombre exacto del servidor que te da tu proveedor. No continúes si no coincide. |
| No se ha podido conectar con el servidor. | Revisa el nombre del servidor, la conexión a internet y que el servidor use el puerto 993 con cifrado. |
| El servidor ha rechazado el usuario o la contraseña. | Revisa el nombre de usuario y la contraseña de aplicación. Comprueba que tu proveedor pide una contraseña de aplicación y que no la has anulado. |
| El servidor no ha abierto la carpeta en solo lectura. | MailHerd no se conecta en ese caso. El servidor no cumple lo que MailHerd necesita. |
| El servidor no permite conectar como MailHerd necesita. | Prueba otro servidor o proveedor. Revisa que ofrezca IMAP con inicio de sesión normal o `AUTHENTICATE PLAIN`. |
| La conexión se ha interrumpido. | Revisa la conexión a internet. MailHerd volverá a intentarlo. |
| El servidor ha rechazado el acceso durante la lectura. | Es posible que la contraseña haya caducado o se haya anulado. Crea otra y usa **Conectar de nuevo**. |
| El servidor ha pedido esperar. | Espera unos minutos. MailHerd volverá a intentarlo. |
| El servidor ha enviado una respuesta no válida. | Inténtalo de nuevo. Si se repite, puede que el servidor no sea compatible. |
| No se ha podido leer la contraseña guardada. | Conecta de nuevo la cuenta. Si has copiado la carpeta a otro equipo, la contraseña protegida no se puede leer. |
| La dirección o el servidor no son los de esa cuenta. | No se ha cambiado nada. Usa los mismos datos de la cuenta que quieres reconectar. |
| MailHerd no reconoce el tipo de esta cuenta. | No se ha cambiado nada. Esta versión no puede leer esa cuenta. |
| No se ha podido guardar en el disco. | Revisa el espacio libre y vuelve a intentarlo. |

## Qué falta comprobar

- Todavía no se ha probado con una cuenta real. Todas las pruebas son con un servidor IMAP simulado y cifrado.
- Falta probar en Windows con un servidor real, con varias cuentas, varias carpetas y un buzón grande.
- Falta comprobar cómo marca cada servidor su spam, su papelera y sus carpetas virtuales, y cómo responde cuando se niega a abrir una carpeta.
- La prueba con una cuenta real necesita autorización específica y no se hace durante el desarrollo.
