# ADR 0002 · Confirmación conjunta de inventario y progreso

**Estado propuesto · 29 de diciembre de 2026.** Pendiente de pruebas de interrupción y concurrencia.

## Contexto y evidencia

[SYN-01 y SYN-02](../01-product/aceptacion.md) requieren reanudar sin duplicados. [T03 y T07](../04-security/pruebas.md) contemplan revocaciones y cortes. El [laboratorio](../05-technology/mediciones.md) comprobó una reversión controlada con datos sintéticos. No probó la pérdida de respuesta tras confirmar.

## Alternativas y decisión propuesta

Guardar primero el cursor puede saltar mensajes. Guardar los mensajes y avanzar después en otro paso deja contadores y posición expuestos a interrupciones. Mantener una transacción abierta durante la llamada remota prolonga los bloqueos sin controlar lo que ocurre en el proveedor.

Proponemos [confirmar localmente](../06-architecture/sincronizacion.md) observaciones, revisión, recibo, posición y estado del trabajo en una transacción condicionada por autorización y reserva vigentes. Permitir entregas repetidas y deduplicar su efecto. Las consultas externas se hacen antes de abrir la transacción.

## Consecuencias y revisión

El almacén debe poder resolver la propiedad del lote y la revocación de manera consistente. Hay que dimensionar la retención de recibos para cubrir la ventana de reintentos y rechazar versiones antiguas incluso después de purgarlos. Esta garantía se limita a la persistencia local. Las mutaciones remotas futuras necesitan conciliación propia.

Revisar si se divide la persistencia entre servicios, si el volumen de recibos supera el presupuesto o si el proveedor no permite repetir una página. Exigir evidencia equivalente de recuperación y aislamiento antes de cambiar el protocolo.
