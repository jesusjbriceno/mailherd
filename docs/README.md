# Documentación de MailHerd

Para retomar el proyecto, lee en orden estos documentos.

1. [Origen y decisiones](00-overview/decisiones.md) explica el problema y separa acuerdos de hipótesis.
2. [Visión y alcance](01-product/vision.md) define a quién sirve, qué debe resolver y cómo evaluar el primer hito.
3. [Requisitos](01-product/requisitos.md) enlaza los [casos de aceptación](01-product/aceptacion.md) y el [inventario de prueba](01-product/inventario.csv).
4. [Identidad visual](02-brand/identidad.md) describe a Argos, la paleta y la revisión de recursos.
5. [Política de marca](02-brand/marca.md) y [contribuciones](../CONTRIBUTING.md) explican cómo presentar un fork y proponer cambios.
6. [Viabilidad de proveedores](03-providers/viabilidad.md) compara los permisos y límites del inventario y define ensayos con simuladores.
7. [Modelo de amenazas](04-security/amenazas.md) y [pruebas de seguridad](04-security/pruebas.md) relacionan riesgos, controles y evidencias pendientes.
8. [Evaluación técnica](05-technology/evaluacion.md) y [mediciones locales](05-technology/mediciones.md) separan alternativas de resultados reproducibles.
9. [Arquitectura del inventario](06-architecture/arquitectura.md) reúne contratos, diagramas y escenarios de recuperación del inventario.
10. [Capacidades por cuenta](07-capabilities/modelo.md) y [ensayos sintéticos](07-capabilities/pruebas.md) explican cuándo se puede realizar una operación.
11. [Motor de reglas](08-rules/motor.md) y [laboratorio](08-rules/pruebas.md) muestran cómo explicar propuestas y conflictos por mensaje.
12. [Prototipo de interfaz](09-interface/README.md) explica cómo explorar el inventario y las simulaciones en el navegador.
13. [Contrato de agentes](10-agents/contrato.md) describe permisos, consultas agregadas y propuestas inactivas.
14. [Entorno reproducible](11-environment/README.md) reúne comandos, verificación y relevo entre entornos.
15. [Especificación ejecutable](12-poc/README.md) detalla las pruebas del inventario de solo lectura.
16. [Aplicación de escritorio](adr/0003-aplicacion-de-escritorio.md) explica por qué se eligen Rust y Tauri y qué falta por demostrar.
17. [Conectar Gmail](13-gmail/README.md) es la guía para habilitar cada cuenta.
18. [Conectar IMAP](14-imap/README.md) es la guía para añadir una cuenta IMAP.
19. [Publicar en Microsoft Store](15-store/README.md) explica cómo se crea el paquete y qué falta para enviarlo.
20. [Conectar Outlook](16-outlook/README.md) explica cómo se añadirá una cuenta personal y qué falta para poder hacerlo.
21. [Hoja de ruta](../ROADMAP.md) identifica la siguiente entrega.
22. [Instrucciones para agentes](../AGENTS.md) recoge las reglas de trabajo y verificación.

## Código

- [apps/desktop](../apps/desktop/src/main.rs): aplicación Tauri con ventana y bandeja del sistema.
- [crates/service](../crates/service/src/lib.rs): cuentas, permisos y un hilo de lectura por cuenta.
- [crates/gmail](../crates/gmail/src/lib.rs): conector de Gmail de solo lectura y autorización OAuth.
- [crates/imap](../crates/imap/src/lib.rs): conector IMAP de solo lectura, probado con un servidor simulado.
- [crates/outlook](../crates/outlook/src/lib.rs): conector de Outlook de solo lectura, probado con un servidor simulado.
- [crates/oauth](../crates/oauth/src/lib.rs): retorno del navegador que comparten Gmail y Outlook.
- [crates/engine](../crates/engine/src/lib.rs): inventario reanudable sobre SQLite.
- [crates/vault](../crates/vault/src/lib.rs): credenciales y clave del inventario protegidas por el sistema operativo.

El estado de cada propuesta debe ser explícito. Una decisión aceptada orienta el desarrollo. Solo una implementación verificada puede anunciarse como disponible.
