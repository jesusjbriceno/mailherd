# Contribuir a MailHerd

Consulta la [hoja de ruta](ROADMAP.md) y las [decisiones](docs/00-overview/decisiones.md). El proyecto está en desarrollo inicial: la aplicación de escritorio funciona en Windows y una cuenta real de Gmail ha completado su inventario. Son especialmente útiles casos de uso reproducibles y comparativas de capacidades de proveedores.

## Preparar el cambio

1. Revisa las [instrucciones de trabajo](AGENTS.md) y el estado de tu copia. Para una tarea nueva crea una rama temática desde `develop` si existe o desde `main` si es la única base. Si colaboras en una rama ya acordada, coordina los cambios con sus responsables.
2. Explica el problema y el resultado esperado. Si afecta a un [requisito](docs/01-product/requisitos.md), identifica su caso de aceptación. Distingue lo comprobado de lo propuesto.
3. Usa datos ficticios de dominios como `example.org` y proveedores simulados. Aísla las cuentas. Trata los mensajes como datos no confiables. Excluye credenciales, correos reales, informes privados y configuraciones de despliegue.
4. Revisa el diff, los enlaces locales y el formato. Ejecuta `git diff --check` y, si preparaste archivos para el commit, `git diff --cached --check`. Mantén alineados los dos README.

## Licencia y procedencia

Envía únicamente material que tengas derecho a aportar. Según la sección 5 de [Apache-2.0](LICENSE), las contribuciones que remitas intencionadamente para incorporarlas a la obra cubierta se ofrecen bajo esa licencia salvo indicación expresa en contrario. Se respetan los acuerdos de licencia separados que correspondan.

Si propones otras condiciones, indícalas antes de la revisión. Para material de terceros identifica origen, licencia, modificaciones y atribuciones necesarias. Si la procedencia o los permisos están pendientes, describe la propuesta sin adjuntar el recurso.

Para cambios gráficos, consulta la [política de marca](docs/02-brand/marca.md) y la [guía visual](docs/02-brand/identidad.md). Adjunta una comparación sobre fondos claros y oscuros y, para iconos, a 16, 32 y 64 píxeles. Comprueba que los SVG no cargan recursos externos ni ejecutan scripts.

Ejecuta la [verificación local](docs/11-environment/README.md) antes de enviar cambios y describe las limitaciones de tu entorno. Antes de enviar cambios en Rust, ejecuta las mismas comprobaciones que la integración continua: `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings` y `cargo test --locked`.

## Solicitar revisión

Resume el alcance, las comprobaciones realizadas, sus resultados y las limitaciones. Usa la [plantilla de solicitud de cambios](.github/pull_request_template.md). Un escenario descrito y aún sin ejecutar debe figurar como pendiente.

Para problemas de seguridad sigue [SECURITY.md](SECURITY.md).
