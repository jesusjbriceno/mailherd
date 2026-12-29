# ADR 0001 · Proceso modular para el primer inventario

**Estado propuesto · 29 de diciembre de 2026.** Pendiente de validar con el prototipo.

## Contexto y evidencia

El [primer hito](../01-product/vision.md) debe funcionar con una cuenta sin depender de agentes o servicios de IA. La [evaluación técnica](../05-technology/evaluacion.md) ofrece una referencia de escritura local con un único escritor. Falta medir la interacción entre consultas y trabajo en segundo plano.

## Alternativas y decisión propuesta

Una operación íntegra dentro de una petición del cliente dependería de mantenerla abierta. Separar API, ejecutores y cola en servicios distintos exige coordinar su instalación, permisos y recuperación. Proponemos un proceso con [módulos separados](../06-architecture/arquitectura.md), trabajos duraderos, cola acotada y un escritor por base local. El cliente puede cerrar la sesión de visualización sin cancelar el trabajo autorizado.

## Consecuencias y revisión

El proceso comparte recursos y dominio de fallo. Limitar trabajo en curso y recuperar reservas tras reiniciar. Revisar si hay requisitos de aislamiento entre procesos, contención sostenida o latencia de lectura fuera del presupuesto acordado. La prueba deberá medir concurrencia, memoria, recuperación y coste operativo. Lenguaje, motor de datos y despliegue continúan abiertos.
