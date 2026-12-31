# ADR 0003 · Aplicación de escritorio con Rust y Tauri

**Estado aceptado con condición · 30 de diciembre de 2026.** El ensayo funcional en Windows está superado con datos sintéticos. Falta comprobar la distribución firmada.

## Contexto y evidencia

MailHerd debe poder instalarse sin terminal, servidor ni conocimientos técnicos. El inventario inicial es largo. Con la cuota y el coste recogidos en [MH-P05](../03-providers/viabilidad.md), Gmail permite unas 300 lecturas de metadatos por minuto y cuenta. Un buzón de 50 000 mensajes ocupa casi tres horas, así que la aplicación tiene que seguir trabajando con la ventana cerrada y reanudar tras un corte.

El 30 de diciembre se midió Electron 45.8.3 en Linux con el panel de [MH-P11](../09-interface/README.md). La memoria proporcional fue de 150 MB sin ventana, 206 MB con el panel abierto y 169 MB después de cerrarlo. El paquete base para Windows ocupa 159 MB comprimido. Es una sola medida por caso y no sustituye al ensayo en Windows.

## Alternativas

| Opción | A favor | En contra |
| --- | --- | --- |
| Rust con Tauri 2 | Motor sin entorno añadido, instalador pequeño, reutiliza la interfaz web | Usa el navegador de cada sistema y obliga a probar la interfaz en todos. El motor de reglas se reescribe |
| Electron | Reutiliza los laboratorios y se ve igual en cada sistema | Peso, memoria en segundo plano y una versión mayor cada ocho semanas |
| Go con Wails | Binario autónomo | Sin ventaja clara sobre Rust para este caso |
| Python con Qt | Interfaz nativa | Empaquetado más delicado y se rehace la interfaz |
| .NET | Multiplataforma con bibliotecas de terceros | Se descarta por preferencia, no por un límite técnico |
| Web o PWA | Sin instalación | Requiere un servicio publicado con inicio de sesión propio. Sin él, las cuentas quedan expuestas |

## Decisión

Adoptamos Rust con Tauri 2 y SQLite local. Empezamos por Windows x64 y mantenemos macOS y Linux como objetivos.

- El motor es una biblioteca independiente de la interfaz. Contiene cuentas, inventario, trabajos y persistencia.
- La interfaz solo invoca operaciones acotadas. No recibe credenciales, cursores ni acceso a la red o a los archivos.
- La aplicación permanece en la bandeja del sistema con la sesión del usuario. No se instala como servicio de Windows ni necesita permisos de administrador.
- No hay servidor. Una versión alojada queda aplazada y necesitará inicio de sesión desde su primera entrega.
- El inventario se cifra en reposo con SQLCipher (licencia de estilo BSD) y OpenSSL (Apache-2.0), ambos compilados con el motor. El motor enlaza `bcrypt` en Windows. En Windows Sandbox, con datos ficticios, el instalador 0.1.6 convirtió un inventario de la 0.1.0 interrumpido a medias, lo completó y no dejó texto legible en los archivos de datos. También se probó la pérdida de la clave: cerrar el aviso lo conserva todo.

## Consecuencias

Los [ADR 0001](0001-proceso-modular.md) y [0002](0002-confirmacion-de-lotes.md) siguen vigentes. El proceso modular vive ahora dentro de la aplicación. Los laboratorios de JavaScript quedan como referencia y sus resultados esperados se comprueban también en Rust.

Tauri genera instaladores EXE y MSI. Microsoft Store exige que estos formatos lleven firma del editor. Queda por comprobar un paquete MSIX, que la tienda firma sin coste. Hasta entonces, las compilaciones de prueba no están firmadas y Windows puede avisar o bloquearlas.

## Condición y revisión

El ensayo usa datos sintéticos y cuatro cuentas ficticias. Debe instalarse sin permisos de administrador, terminar por completo el proceso a mitad del inventario, reabrir y terminar con doce mensajes, actualizarse conservando los datos y desinstalarse. Si falla algo esencial sin solución razonable, volver a comparar con Electron. Revisar también si la interfaz diverge entre sistemas o si la distribución firmada resulta inviable.

### Resultado del 30 de diciembre

Probado en Windows 11 Pro con la [aplicación](../../apps/desktop/src/main.rs) compilada desde Linux y ejecutada sin instalar.

| Comprobación | Resultado |
| --- | --- |
| Cierre forzado a mitad y reapertura | Conserva 6, 2, 6 y 2 mensajes y termina con 12, 2, 12 y 2 |
| Memoria privada en la bandeja, sin ventana | 5,8 MB y ningún proceso del navegador |
| Memoria privada con la ventana abierta | 5,9 MB propios y 153 MB del navegador integrado |
| Puertos en escucha | Ninguno |
| Segunda ejecución y salida completa | Un solo proceso y ninguno al salir |
| Instalador | 2,8 MB. Una compilación mínima anterior se instaló sin permisos de administrador |
| Desinstalación | Bloqueada en esa compilación mínima. Smart App Control estaba activo e impidió ejecutar el desinstalador temporal sin firma |

Es una medida por caso, con datos sintéticos. Las cifras de Electron son de Linux y usan otra métrica, por lo que no se comparan de forma directa.

Ese mismo día, Smart App Control bloqueó también la aplicación en una compilación posterior, con cambios menores en el motor. La tabla corresponde a la compilación anterior. Sin firma, que el programa se ejecute depende de cada compilación.

El bloqueo no depende de Tauri. Afecta a cualquier instalador sin firma, así que la firma es un requisito de la primera versión pública. La vía preferida es un paquete MSIX firmado por Microsoft Store, aún sin comprobar con esta aplicación. No se debe desactivar Smart App Control para probar. La actualización y la desinstalación se ensayan en Windows Sandbox.

#### Instalación, actualización y desinstalación

Probado en Windows Sandbox con los instaladores 0.1.0 y 0.1.1 de la misma revisión, sin firma y con las cuatro cuentas ficticias.

| Comprobación | Resultado |
| --- | --- |
| Instalación de 0.1.0 | Correcta |
| Cierre forzado a mitad | Conserva 6, 2, 6 y 2 mensajes |
| Actualización a 0.1.1 | Los archivos de la base de datos no cambian |
| Reapertura | Continúa los mismos cuatro recorridos y termina con 12, 2, 12 y 2. La base supera la comprobación de integridad |
| Desinstalación | Retira programa, registro y procesos. Conserva los datos locales |

El entorno aislado permitió ejecutar los instaladores sin firma. No demuestra que funcionen en un equipo con Smart App Control ni sustituye la prueba del paquete firmado. La memoria no se volvió a medir en esta compilación.

La versión 0.1.3, con la conexión a Gmail, superó el mismo recorrido desde la 0.1.0. Sin red y con un acceso ficticio, también se comprobó que:

- pasan 162 pruebas del motor, del conector, de la autorización y de las credenciales, incluida la protección con el sistema de Windows,
- el archivo de Google se elige con el selector del sistema,
- durante la autorización se abre un único puerto en 127.0.0.1, que se cierra al cancelar sin dejar credenciales.

Después, una cuenta real completó la autorización con Google, la lectura y la desconexión.

### Firma, 31 de diciembre

Control de aplicaciones bloqueó también dentro de Windows Sandbox un instalador sin firma que esa misma mañana se había instalado allí. No se conoce la causa del cambio. Windows Sandbox deja de ser una vía fiable para probar instaladores sin firma.

| Vía | Coste | Resultado para este proyecto |
| --- | --- | --- |
| Microsoft Store con MSIX | Gratis | **Elegida.** Microsoft firma el paquete y no hay avisos por falta de firma |
| Certificado para código abierto de Certum | 49 € | Alternativa para la descarga directa. Windows puede avisar hasta que gane reputación |
| SignPath Foundation | Gratis | Exige una versión ya publicada |
| Certificado OV | 150 a 300 $ al año | Más caro, con los mismos avisos iniciales |
| Azure Artifact Signing | Unos 10 $ al mes | No admite a particulares de la Unión Europea |

Precios y condiciones consultados ese día. La guía de [publicación en la Store](../15-store/README.md) recoge los pasos y lo que falta.

## Referencias

- [Instaladores de Tauri para Windows](https://v2.tauri.app/distribute/windows-installer/) · [Tauri y Microsoft Store](https://v2.tauri.app/distribute/microsoft-store/) · [Versiones del navegador integrado](https://v2.tauri.app/reference/webview-versions/)
- [Firma de aplicaciones en Windows](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options) · [Versiones de Electron](https://www.electronjs.org/docs/latest/tutorial/electron-timelines)
