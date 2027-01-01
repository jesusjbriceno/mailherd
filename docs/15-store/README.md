# Publicar en Microsoft Store

**En preparación. MailHerd no está en la Store.** El paquete se crea y se prueba en cada propuesta de cambios con una identidad de ensayo. Falta la identidad definitiva, que asigna Microsoft al reservar el nombre.

La Store firma el paquete MSIX sin coste, así que Windows no muestra avisos por falta de firma. La comparación con otras vías está en la [decisión de escritorio](../adr/0003-aplicacion-de-escritorio.md).

## Qué hace la persona responsable

Estos pasos piden identidad y aceptar condiciones. No se automatizan ni se delegan.

1. Abre la cuenta en [storedeveloper.microsoft.com](https://storedeveloper.microsoft.com) y elige **Individual**. Es gratis. Pide un documento de identidad y un selfi.
2. En [Partner Center](https://partner.microsoft.com/dashboard), crea un producto **MSIX o PWA** y reserva el nombre **MailHerd**.
3. En la identidad del producto, copia `Package/Identity/Name`, `Package/Identity/Publisher` y `PublisherDisplayName`. No son secretos: aparecen en el paquete publicado.
4. Antes de enviar nada, revisa qué datos de contacto se harán públicos. Microsoft indica que el teléfono y la dirección no suelen mostrarse, pero algunos desarrolladores particulares han visto lo contrario en el formulario. Si ocurre, detente ahí.
5. Envía el primer paquete con **audiencia privada** y tu propia cuenta de Microsoft como única persona invitada. Si el primer envío es público, después no se puede cambiar a privado.

## Crear el paquete

En Windows, con Rust y el SDK de Windows instalados, desde la raíz:

```powershell
cargo build --release --locked -p mailherd-desktop --features tauri/custom-protocol
tools\msix\pack.ps1 -Exe target\release\MailHerd.exe -Out MailHerd.msix -IdentityName "<Name>" -Publisher "<Publisher>" -PublisherName "<PublisherDisplayName>"
```

La Store no admite versiones que empiecen por cero. El paquete suma uno al primer número: la 0.1.0 de MailHerd se envía como 1.1.0.0. Cada envío necesita un número mayor que el anterior.

El trabajo [Windows package](../../.github/workflows/package.yml) repite estos pasos en una máquina desechable de GitHub. Después [instala el paquete y lo usa](../../tools/msix/check.ps1): cuentas de ejemplo, formulario IMAP con un servidor inexistente, cierre, reapertura y desinstalación. Esa prueba usa un certificado temporal y no debe ejecutarse en un equipo personal.

### Resultado del 31 de diciembre

El paquete se instaló, cargó las cuentas de ejemplo y conservó los inventarios al reabrir. Con un servidor IMAP inexistente, el formulario explicó el error, vació la contraseña y no la guardó.

Los datos quedan en la carpeta privada del paquete. **Al desinstalar, Windows los borra**, a diferencia del instalador anterior, que los conservaba.

Esta prueba no pasa por la Store ni demuestra que el paquete funcione con Smart App Control activado.

## Textos para el formulario

### Descripción

> MailHerd te ayuda a entender tus buzones sin salir de tu equipo. Conecta tus cuentas y verás cuántos mensajes tienes, cuántos están sin leer, cuánto ocupan y quién te escribe más, cuenta por cuenta o todas juntas. Busca cualquier remitente y mira cuántos mensajes recibes cada mes.
>
> Solo lee. No envía, mueve ni borra correo, y no solicita asuntos, cuerpos ni adjuntos. El inventario se guarda cifrado en tu equipo y no pasa por ningún servidor de MailHerd.
>
> Puedes probarlo con cuentas de ejemplo antes de conectar la tuya. Es software libre.
>
> Para conectar Gmail tienes que crear tu propio acceso de Google; la aplicación te guía. Otras cuentas se conectan por IMAP con una contraseña de aplicación. Outlook todavía no está disponible.

### Descripción breve

> Descubre qué llena tus buzones, sin que tu correo salga de tu equipo.

### Otros campos

| Campo | Valor |
| --- | --- |
| Categoría | Productividad |
| Precio | Gratis |
| Idioma | Español |
| Accede a información personal | Sí |
| Política de privacidad | `https://github.com/jesusjbriceno/mailherd/blob/develop/PRIVACY.md` |
| Asistencia | `https://github.com/jesusjbriceno/mailherd/issues` |

Las capturas deben mostrar solo cuentas de ejemplo.

### Justificación de runFullTrust

> MailHerd is a Win32 desktop app built with Rust and Tauri. It needs full trust because it is not a UWP app: it stays in the notification area, keeps an encrypted local database, protects its key with Windows DPAPI, and receives the Google sign-in response on a temporary port on 127.0.0.1. It does not require administrator rights, change system settings or read the user's documents, except for the Google client file the user picks.

### Notas para la certificación

> No account is needed to test MailHerd. On first launch choose "Probar con cuentas de ejemplo" to load four invented mailboxes; no network is used. Closing the window keeps the app in the notification area; "Salir por completo" ends it. The interface is in Spanish. Connecting Gmail or an IMAP mailbox is optional and strictly read-only.

## Qué falta

- Abrir la cuenta, reservar el nombre y crear el paquete con la identidad definitiva.
- Instalarlo desde la Store en un Windows con Smart App Control activado.
- Probar una actualización desde la Store.
- Conectar una cuenta IMAP real antes de abrirlo al público.
- [Registrar MailHerd en Microsoft](../16-outlook/registro.md) y conectar una cuenta real de Outlook. Después hay que cambiar la frase sobre Outlook en la descripción y añadirlo a las notas para la certificación.

Referencias: [opciones de firma](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) · [alta individual](https://learn.microsoft.com/en-us/windows/apps/publish/whats-new-individual-developer) · [audiencia privada](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/visibility-options) · [requisitos del paquete](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/app-package-requirements) · [datos de contacto y privacidad](https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/support-info)
