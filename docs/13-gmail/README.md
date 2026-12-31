# Conectar tus cuentas de Gmail

**Probada con una cuenta real.** Una primera cuenta real ha conectado, ha leído sus mensajes y se ha desconectado. Falta probar con más cuentas a la vez y buzones más grandes. No hay ninguna versión publicada.

Google exige revisar las aplicaciones públicas que leen el correo. Para que puedas usar MailHerd sin esperar a esa revisión, cada persona crea su propio acceso en el **modo personal** de Google. Es un acceso tuyo, y solo funciona con la cuenta que lo crea.

## Antes de empezar

- Una cuenta de Gmail. En cuentas de empresa o centro educativo puede que el administrador tenga que autorizarlo.
- Unos minutos por cada cuenta. Si tienes cuatro cuentas de Gmail, repite el recorrido con cada una.

## Pasos para cada cuenta

1. En MailHerd, elige **Añadir cuenta de Gmail**. Sus botones abren las páginas de Google en tu navegador.
2. Comprueba arriba a la derecha que has entrado con la cuenta que quieres conectar.
3. En la [página de modo personal](https://console.cloud.google.com/auth/overview/personal), deja que Google cree un proyecto nuevo y elige **Aplicación de escritorio**.
4. Descarga el archivo con los datos del cliente. No lo compartas ni lo subas a ningún sitio.
5. Activa la **API de Gmail** en ese mismo proyecto.
6. Vuelve a MailHerd y pulsa **Elegir archivo y conectar**.
7. Autoriza el acceso en el navegador. MailHerd pedirá ver metadatos, como remitente, fecha y etiquetas. No pedirá leer el contenido ni modificar el correo.

Google te enviará un correo de alerta de seguridad por el nuevo acceso. Puede llamarlo `personal-mode-app` en lugar de MailHerd. Es normal si acabas de hacer estos pasos.

Después puedes borrar el archivo descargado. MailHerd guardará lo necesario con la protección de tu usuario del sistema.

## Si tienes muchas cuentas

Puedes crear un solo proyecto para usuarios externos y utilizar el mismo archivo en todas. A cambio, la preparación tiene más pasos y Google mostrará un aviso de aplicación no verificada al conectar cada cuenta. Admite menos de cien usuarios. Publica el proyecto en producción. En modo de prueba, el acceso caduca a los siete días.

Un proyecto creado en modo personal no puede convertirse en uno externo.

## Si algo no funciona

| Qué ocurre | Qué revisar |
| --- | --- |
| Google indica `client_user_mismatch` | Has entrado con una cuenta distinta de la que creó el proyecto. |
| MailHerd dice que la API está desactivada | Repite el paso 5 en el mismo proyecto y espera unos minutos. |
| El acceso deja de funcionar a los siete días | El proyecto está en modo de prueba. Usa el modo personal o publícalo en producción. |

## Comparar con Gmail

MailHerd cuenta mensajes. Gmail suele mostrar conversaciones, que pueden agrupar varios mensajes, así que su cifra puede ser menor. Para comparar los no leídos, busca `is:unread in:anywhere` en Gmail y suma los mensajes sin leer de cada conversación.

## Retirar el acceso

Desconecta la cuenta en MailHerd. MailHerd pide a Google que retire el permiso, pero puede tardar en aplicarse. Compruébalo en [tu cuenta de Google](https://myaccount.google.com/connections) y elimínalo si sigue ahí.

Los inventarios guardados quedan en la carpeta de tu usuario, cifrados con una clave que protege Windows. No tienes que recordar ninguna contraseña.

- **Protege** si alguien copia la carpeta, accede a una copia de seguridad o usa el equipo con otro usuario.
- **No protege** frente a un programa que ya se ejecute con tu usuario ni frente a quien use tu sesión abierta.
- **Si la clave se pierde**, por ejemplo al copiar la carpeta a otro equipo, MailHerd te pregunta antes de empezar de nuevo. Los inventarios se pueden volver a leer desde Gmail.

Borra desde MailHerd los que no necesites, sobre todo en un equipo compartido. En otros sistemas aún no se cifran, por lo que no se pueden conectar cuentas de Gmail.

## Qué falta comprobar

- Un buzón grande y varias cuentas reales a la vez. En la primera cuenta, los mensajes sin leer coincidieron con Gmail y el permiso desapareció de Google al desconectar.
- Qué partes del archivo son necesarias y cómo se protegen en cada sistema.
- El límite de Google sobre copias permanentes de datos y su efecto en los informes guardados.

Referencias: [modo personal](https://support.google.com/cloud/answer/15544987) · [audiencia y caducidad](https://support.google.com/cloud/answer/15549945) · [aplicaciones sin verificar](https://support.google.com/cloud/answer/7454865) · [política de datos de Gmail](https://developers.google.com/workspace/workspace-api-user-data-developer-policy)
