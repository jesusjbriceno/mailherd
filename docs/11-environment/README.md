# MH-P13 · Entorno reproducible

Necesitas Git, Node.js 24.24.0 y un navegador moderno para revisar el panel. El laboratorio usa módulos integrados de Node. No requiere instalar paquetes, iniciar Docker, crear una base externa ni proporcionar credenciales. Esta versión de Node reproduce MH-P07; el producto usa Rust, Tauri y SQLite según el [ADR 0003](../adr/0003-aplicacion-de-escritorio.md).

## Preparación

En Windows usa Git para Windows y la distribución correspondiente de [Node.js](https://nodejs.org/dist/v24.24.0/). Abre PowerShell después de instalarlos. En macOS y Linux usa Git y la distribución para tu arquitectura. Si ya utilizas nvm en macOS, Linux o WSL, ejecuta `nvm install` y `nvm use` desde el clon para leer [.nvmrc](../../.nvmrc). En WSL utiliza Node de Linux y comprueba su ubicación con `command -v node`.

Para una copia nueva ejecuta lo siguiente. Hace falta un clon con Git, porque el verificador consulta los archivos seguidos. Un archivo ZIP descargado no basta. Si ya tienes el trabajo local, conserva ese árbol y empieza por las comprobaciones.

~~~sh
git clone --branch develop https://github.com/jesusjbriceno/mailherd.git
cd mailherd
~~~

~~~sh
git status -sb
git log -1 --oneline
git --version
node --version
node tools/verify.mjs
~~~

Si falta el verificador, comprueba la rama y el commit antes de instalar nada. La base de desarrollo es `develop`, según [AGENTS.md](../../AGENTS.md).

## Comandos desde la raíz

| Atajo con npm | Comando directo | Efecto |
| --- | --- | --- |
| `npm run verify` | `node tools/verify.mjs` | Comprueba versión, sintaxis, JSON, enlaces locales, estructura básica de SVG, instantánea, HTML autónomo en memoria y pruebas de los cuatro laboratorios. |
| `npm run demo` | `node tools/bench/ui-bundle.mjs --check` | Genera o reemplaza la copia local en `.local/MailHerd.html`. Ábrela en el navegador. |
| `npm run bench` | `node tools/bench/inventory.mjs` | Ejecuta por separado las ocho mediciones con almacenamiento temporal. |

Si PowerShell no permite ejecutar el lanzador de npm, usa el comando directo. Para actualizar deliberadamente los datos del panel, ejecuta `node tools/bench/ui-data.mjs` y revisa el cambio en [sample.js](../09-interface/sample.js). La verificación falla si detecta una instantánea desactualizada.

El [verificador](../../tools/verify.mjs) considera archivos seguidos y nuevos sin ignorar. Comprueba los enlaces relativos simples usados en los documentos y las referencias HTML estáticas. No visita destinos externos ni valida visualmente los SVG. Complementa el resultado con el [recorrido de interfaz](../09-interface/README.md). Para comparar rendimiento conserva todas las muestras y las condiciones del [protocolo](../05-technology/mediciones.md).

## Motor y aplicación de escritorio

El [motor](../../crates/engine/src/lib.rs) y la [aplicación](../../apps/desktop/src/main.rs) son la base de la decisión [ADR 0003](../adr/0003-aplicacion-de-escritorio.md). Todavía no hay una versión publicada. Hacen falta Rust estable, un compilador de C, Perl y make para compilar SQLCipher y OpenSSL.

| Comando | Efecto |
| --- | --- |
| `cargo fmt --all --check` | Comprueba el formato del código Rust. |
| `cargo clippy --locked --all-targets -- -D warnings` | Revisa el código Rust sin admitir avisos. |
| `cargo test --locked` | Prueba los módulos Rust, con cierres forzados de un proceso real. No necesita la interfaz. |
| `cargo run -p mailherd-desktop` | Abre la aplicación de escritorio durante el desarrollo desde la raíz. |
| `tauri build --bundles nsis` | Genera el instalador desde `apps/desktop` en Windows con la CLI de Tauri 2. |

La aplicación de escritorio necesita las bibliotecas gráficas del sistema. En Windows usa WebView2; en Linux no compila sin GTK y WebKit, por lo que no se ha ejecutado allí.

La compilación cruzada desde Linux con `x86_64-pc-windows-gnullvm` añade `--config tauri.gnullvm.conf.json`, que incluye la biblioteca de WebView2. Antes hay que ejecutar una vez `cargo build --release` para el mismo destino, porque ese paso genera la biblioteca. Es una vía de ensayo. El instalador no está firmado y Smart App Control puede bloquearlo.

## Integración y relevo

El [flujo de GitHub Actions](../../.github/workflows/verify.yml) ejecuta las pruebas rápidas y del motor y genera la demo en Linux, Windows y macOS. El trabajo usa permisos de lectura, sin credenciales de Git persistentes. La preparación del ejecutor necesita red. Las mediciones de carga quedan fuera del flujo.

Al cambiar de entorno o de agente, comunicar rama, revisión, cambios sin confirmar, versión de Node, pruebas y fallos pendientes. En un árbol compartido, coordinar quién modifica cada archivo antes de preparar el índice. Revisar `git status -sbuall`, `git diff --check` y `git diff --cached --check`. Inspeccionar también los archivos nuevos y confirmar que no se incluyen informes privados ni datos reales. Tras consolidar, repetir la verificación en un clon limpio de la revisión publicada.
