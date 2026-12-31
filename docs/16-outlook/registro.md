# Registrar MailHerd en Microsoft

**Pendiente.** El [conector de Outlook](README.md) está terminado, pero sin este registro no se puede conectar ninguna cuenta. Estos pasos son para quien mantiene el proyecto. Quien use MailHerd no tendrá que registrar nada.

Microsoft exige que cada aplicación tenga un identificador para pedir acceso al correo. MailHerd usará uno solo, público y sin contraseña. El identificador no es secreto. Cada persona autoriza su propia cuenta en el navegador y su acceso se guarda solo en su equipo.

## Antes de empezar

El registro necesita un directorio de Microsoft Entra. Si tu cuenta no tiene uno, Microsoft lo crea con el alta gratuita de Azure, que puede pedir teléfono y tarjeta. El plan gratuito de Entra es suficiente. No contrates nada más.

## Pasos

1. Entra en [entra.microsoft.com](https://entra.microsoft.com) y abre **Registros de aplicaciones**, **Nuevo registro**.
2. Nombre: **MailHerd**. Es lo que verá cada persona al autorizar.
3. Tipos de cuenta admitidos: **Solo cuentas personales de Microsoft**.
4. URI de redirección: plataforma **Cliente público o nativo (móvil y escritorio)**, con el valor `http://localhost`. No añadas el puerto.
5. Registra la aplicación y copia el **Id. de aplicación (cliente)**.
6. En **Permisos de API**, añade de **Microsoft Graph**, como permisos **delegados**: `Mail.ReadBasic`, `openid`, `email` y `offline_access`. Quita `User.Read` si aparece.

No crees ningún secreto ni certificado de cliente. No añadas `Mail.Read`, `Mail.ReadWrite` ni `Mail.Send`.

El único dato que hace falta para MailHerd es el identificador del paso 5. Va en `OUTLOOK_CLIENT_ID`, en [outlook_connector.rs](../../crates/service/src/outlook_connector.rs). Mientras esté vacío, la ventana no ofrece Outlook.

## Qué permite

`Mail.ReadBasic` permite leer los datos básicos de los mensajes, sin cuerpo, vista previa ni adjuntos. El permiso incluye el asunto, pero MailHerd no lo solicita. No permite enviar, mover ni borrar correo.

Las cuentas de empresa y centros educativos quedan fuera de esta primera versión. Suelen necesitar permiso del administrador y que Microsoft verifique a quien publica la aplicación.

Referencias: [registrar una aplicación](https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app) · [redirección local](https://learn.microsoft.com/en-us/entra/identity-platform/reply-url#localhost-exceptions) · [permisos](https://learn.microsoft.com/en-us/graph/permissions-reference#mailreadbasic) · [verificación del editor](https://learn.microsoft.com/en-us/entra/identity-platform/publisher-verification-overview)
