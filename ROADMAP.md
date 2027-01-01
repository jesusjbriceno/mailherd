# Hoja de ruta

Las versiones son objetivos de planificación. No se ha publicado una versión funcional.

| Paquete | Entrega | Estado |
| --- | --- | --- |
| MH-P00 | Estructura, instrucciones y registro de decisiones | Documentado |
| MH-P01 | Visión, alcance y casos de uso | Documentado |
| MH-P02 | Requisitos funcionales y no funcionales con pruebas trazables | Documentado |
| MH-P03 | [Identidad y recursos gráficos](docs/02-brand/identidad.md) | Recursos disponibles |
| MH-P04 | [Política de marca](docs/02-brand/marca.md) y [contribución](CONTRIBUTING.md) | Documentado |
| MH-P05 | [Viabilidad de proveedores](docs/03-providers/viabilidad.md) | Evaluación documental |
| MH-P06 | [Modelo de amenazas](docs/04-security/amenazas.md) y [pruebas propuestas](docs/04-security/pruebas.md) | Documentado |
| MH-P07 | [Evaluación técnica](docs/05-technology/evaluacion.md) y [mediciones](docs/05-technology/mediciones.md) | Referencia local medida |
| MH-P08 | [Arquitectura y contratos](docs/06-architecture/arquitectura.md) | Diseño propuesto |
| MH-P09 | [Capacidades por cuenta](docs/07-capabilities/modelo.md) | Modelo y ensayos sintéticos |
| MH-P10 | [Motor de reglas](docs/08-rules/motor.md) | Simulación sintética |
| MH-P11 | [Interfaz](docs/09-interface/README.md) | Prototipo local navegable |
| MH-P12 | [Contrato de agentes](docs/10-agents/contrato.md) | Simulación local |
| MH-P13 | [Entorno reproducible](docs/11-environment/README.md) | Verificación local |
| MH-P14 | [Especificación ejecutable del inventario](docs/12-poc/README.md) | Simulación local |
| MH-P15 | Revisión independiente de MH-P00 a MH-P14 | Completada |
| MH-P16 | [Aplicación de escritorio](docs/adr/0003-aplicacion-de-escritorio.md) y [acceso a Gmail](docs/13-gmail/README.md) | Decisión condicionada y borrador |
| MH-P17 | [Motor en Rust](crates/engine/src/lib.rs) y [prototipo de escritorio](apps/desktop/src/main.rs) | Recuperación, actualización y desinstalación probadas en Windows. Falta la firma |
| MH-P18 | [Conexión con Gmail de solo lectura](crates/service/src/lib.rs) y sus pantallas | Una cuenta real conecta, lee sus mensajes y se desconecta. Falta probar varias cuentas y un buzón grande |
| MH-P19 | [Conexión IMAP de solo lectura](docs/14-imap/README.md) y sus pantallas | Conector y ventana terminados. Probados solo con un servidor simulado. Falta probar con una cuenta real |
| MH-P20 | [Paquete para Microsoft Store](docs/15-store/README.md) | En preparación. Falta la cuenta de desarrollador y la identidad definitiva |
| MH-P21 | [Conexión con Outlook de solo lectura](docs/16-outlook/README.md) y sus pantallas | Conector y ventana terminados para cuentas personales. Probados solo con un servidor simulado. Falta [registrar MailHerd en Microsoft](docs/16-outlook/registro.md) y probar con una cuenta real |
| MH-P22 | [Detalle del inventario](apps/desktop/ui/app.js): remitentes con buscador, meses y todas las cuentas juntas | Terminado y [medido con un buzón grande simulado](docs/05-technology/mediciones.md#inventario-con-un-buzón-grande). Falta verlo con un buzón grande real |
| MH-P23 | [Reglas en modo simulación](docs/08-rules/motor.md#simulación-en-la-aplicación) sobre el inventario de una cuenta | Terminado y probado con datos inventados. No guarda reglas ni conoce los mensajes destacados. Falta verlo en Windows |

## Próxima tarea

Enviar el paquete MSIX a Microsoft Store con audiencia privada y registrar MailHerd en Microsoft para poder conectar Outlook. Con esa instalación firmada se probarán los conectores de IMAP y Outlook con cuentas reales.

Queda pendiente probar varias cuentas reales de Gmail a la vez y un buzón grande real.

## Hitos funcionales tentativos

- 0.1.0 — aplicación instalable en Windows con inventario de solo lectura para varias cuentas Gmail.
- 0.2.0 — sincronización de cambios, macOS y Linux.
- 0.3.0 y 0.4.0 — incorporación progresiva de IMAP y Outlook.
- 0.5.0 — simulación de reglas y excepciones.
- 0.6.0 y 0.7.0 — organización reversible, retención y cuarentena.
- 0.8.0 y 0.9.0 — automatización, agentes e IA opcional.
- Sin fecha — versión alojada con inicio de sesión.
- 1.0.0 — distribución estable tras verificar seguridad, instalación, actualización y recuperación.
