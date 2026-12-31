# MH-P11 · Prototipo de interfaz

Abre [index.html](index.html) desde el clon local en un navegador moderno con JavaScript. No requiere instalar paquetes, iniciar un servidor ni conectar cuentas. El enlace al fichero en GitHub muestra código fuente. Las ilustraciones y el motor deben conservar sus rutas relativas en el clon.

El prototipo utiliza HTML, CSS y JavaScript para validar los recorridos. La [aplicación de escritorio](../adr/0003-aplicacion-de-escritorio.md) usa Rust y Tauri. La [identidad visual](../02-brand/identidad.md) aporta los SVG, la paleta y las familias tipográficas preferidas. Cuando no están instaladas se utiliza la fuente del sistema.

## Recorrido de revisión

1. **Resumen.** Personal corresponde a A. Comprueba los doce mensajes, cuatro sin leer y dos protegidos. Los 11 KiB son un subtotal estimado. Abre Volumen para comprobar que falta un tamaño. El selector superior cambia de cuenta. La luna cambia el tema.
2. **Inventario y análisis.** Filtra por remitente, estado, tipo o ID. Desde el gráfico de remitentes entra en la lista filtrada. Compara m01 y m02 del mismo hilo. Abre cada fila para ver por qué una factura está protegida y una oferta se propone para archivo.
3. **Cuentas.** Simula la interrupción de Personal tras el primer lote. Comprueba que se ven seis mensajes y que el resumen identifica la cobertura parcial. Reanuda antes de continuar. Trabajo corresponde a B y reutiliza los identificadores m01 y m02.
4. **Reglas.** Crea una regla de tipo Oferta con acción Proteger. Guarda la versión y comprueba que las propuestas de Personal pasan de tres a dos. La propuesta de archivo de m02 se omite aunque su regla sigue coincidiendo. Cambia a Trabajo para comprobar que mantiene su versión inicial.
5. **Simulador.** Filtra por protegidos y abre m02. Revisa las condiciones y excepciones. En Reglas restaura la primera versión como una copia nueva. Prueba después una regla que mueva la oferta a otro destino. El simulador debe explicar el conflicto con el archivo y omitir ambos efectos.
6. **Suscripciones y cuarentena.** Marca el boletín como revisado. Aparta y recupera una copia de práctica. Estas marcas no tramitan bajas ni modifican el inventario.
7. **Actividad y configuración.** Revisa los eventos de la cuenta activa y restablece la demo. Bienvenida ofrece accesos a los recorridos principales. En pantallas estrechas usa el menú lateral y Escape para cerrarlo.

## Alcance de los datos

Los cambios de reglas, el historial y los eventos solo viven en memoria. Recargar descarta los cambios. Usa únicamente datos ficticios en el editor. El ejemplo de cuarentena y el cambio de cobertura son simulaciones visuales, sin persistencia ni recuperación remota.

El navegador y [MH-P10](../08-rules/motor.md) utilizan el mismo [evaluador](../../tools/bench/rule-core.js). La ficha de capacidades es un perfil simulado de solo lectura. No implementa autenticación ni aplica el modelo completo de MH-P09. La clasificación de los mensajes procede de anotaciones sintéticas. La simulación se limita a la cuenta activa y no ejecuta acciones. Las propuestas locales de clasificación y revisión informativa se distinguen de los cambios remotos incompatibles.

## Mantenimiento

La [instantánea](sample.js) se genera desde los datos de [rules.mjs](../../tools/bench/rules.mjs) para evitar peticiones de red al abrir desde disco. Si cambian el CSV, el ejemplo de reglas o el corte, ejecutar `node tools/bench/ui-data.mjs` desde la raíz y revisar el diff. Estas comprobaciones se ejecutan con Node 24.24.0.

~~~sh
node tools/bench/ui-data.mjs --check
node tools/bench/rules.test.mjs
node tools/bench/capabilities.mjs
node --check docs/09-interface/panel.js
~~~

Para obtener una copia autónoma en `.local/MailHerd.html`, ejecutar `node tools/bench/ui-bundle.mjs --check`. El [generador](../../tools/bench/ui-bundle.mjs) comprueba la instantánea, incrusta recursos locales y recalcula la política de scripts. Sobrescribe únicamente la copia de revisión cuando se usa con ese indicador. No publicar el directorio de trabajo local.

Revisar ambos temas, el recorrido de teclado, la legibilidad móvil y el comportamiento con datos incompletos antes de cambiar el diseño. Queda pendiente evaluar accesibilidad con lector de pantalla, otros navegadores, listas voluminosas y la integración real con autorización y trabajos.
