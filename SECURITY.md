# Seguridad y privacidad

No hay versiones ejecutables publicadas. Evita incluir en incidencias, ejemplos, capturas o trazas cualquier mensaje real, dirección personal, token, cadena de conexión o configuración privada.

Si detectas una vulnerabilidad, envía un [aviso privado en GitHub](https://github.com/jesusjbriceno/mailherd/security/advisories/new). No publiques detalles técnicos del fallo en una incidencia. Describe el alcance y la reproducción con datos ficticios.

Consulta el [modelo de amenazas](docs/04-security/amenazas.md) y los [ensayos propuestos](docs/04-security/pruebas.md). Ya tienen pruebas automatizadas el alcance de solo lectura con `gmail.metadata`, la lectura de Outlook limitada a `Mail.ReadBasic`, la autorización OAuth con PKCE y retorno por loopback, la lectura IMAP de solo lectura con TLS en el puerto 993 y contraseña de aplicación, las credenciales y contraseñas protegidas con DPAPI, los inventarios cifrados con SQLCipher en Windows y el aislamiento por cuenta. Las pruebas de IMAP y Outlook usan servidores simulados; todavía no se han probado con cuentas reales. No hay una auditoría de seguridad independiente y el resto de controles sigue pendiente de implementación y de ensayos con simuladores. Este documento no certifica una instalación.

El directorio .local/ está excluido del seguimiento para notas de trabajo. No es un almacén seguro. Mantén credenciales fuera del árbol de trabajo. Si se filtra una, revócala y sustitúyela antes de limpiar los archivos.
