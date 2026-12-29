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

## Próxima tarea

Contrastar el primer prototipo de backend con [MH-P14](docs/12-poc/README.md). Validar persistencia, recuperación y aislamiento con dobles antes de cualquier ensayo autorizado con Gmail.

## Hitos funcionales tentativos

- 0.1.0 — inventario Gmail de solo lectura.
- 0.2.0 — varias cuentas Gmail con aislamiento de datos.
- 0.3.0 y 0.4.0 — incorporación progresiva de IMAP y Outlook.
- 0.5.0 — simulación de reglas y excepciones.
- 0.6.0 y 0.7.0 — organización reversible, retención y cuarentena.
- 0.8.0 y 0.9.0 — automatización, agentes e IA opcional.
- 1.0.0 — distribución estable tras verificar seguridad, instalación, actualización y recuperación.
