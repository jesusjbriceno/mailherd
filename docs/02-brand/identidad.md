# MH-P03 · Identidad visual de MailHerd

MailHerd comparte con Universo Invisible la paleta, las tipografías y los contornos de tinta. Argos y su sobre amarillo identifican el producto incluso cuando se omite la firma del catálogo.

## Nombre y voz

Escribe **MailHerd** con M y H mayúsculas. Usa el nombre en tinta sobre papel o en papel sobre tinta. Reserva el lema para superficies amplias.

| Idioma | Lema | Crédito |
| --- | --- | --- |
| Español | Tu correo. Tus reglas. Tu infraestructura. | Un proyecto de Universo Invisible. |
| Inglés | Your mail. Your rules. Your infrastructure. | A project by Universo Invisible. |

En una bienvenida, Argos puede acompañar una instrucción concreta como «Elige una cuenta para empezar». Si un inventario se interrumpe, prioriza el dato y la acción disponible. Por ejemplo, «Se han procesado 6 mensajes. Vuelve a conectar la cuenta para continuar». Evita que la mascota tape recuentos, alertas o controles.

## Argos

Border collie de pelaje tinta y papel, con una oreja erguida y otra caída. Lleva un sobre amarillo en la boca. En cuerpo entero se ve el collar coral. Conserva la orientación de las orejas, las manchas y la expresión de la referencia aprobada. Descarta el sobre turquesa de los bocetos iniciales.

Usa la figura completa en bienvenida y estados vacíos. En listas densas deja el espacio al correo. Si la ilustración repite el texto contiguo, utiliza un atributo alt vacío. Cuando identifique por sí sola el producto, usa «MailHerd». Para describir el personaje en un catálogo, usa «Argos, un border collie con un sobre amarillo y collar coral».

## Color y composición

Los valores están disponibles en [mailherd.css](../../assets/brand/mailherd.css). La clase `.mailherd` define variables locales. Añade `data-theme="dark"` al mismo elemento para usar la propuesta oscura. El archivo no descarga fuentes ni aplica estilos globales.

| Color | Valor | Aplicación |
| --- | --- | --- |
| Tinta | `#242B46` | Texto, dibujo y fondo oscuro |
| Papel | `#FFFDF8` | Fondo claro y texto sobre tinta |
| Amarillo | `#F5D34E` | Sobre, acción principal y foco sobre tinta |
| Coral | `#ED6B61` | Collar y detalles |
| Azul | `#C7E5EC` | Planos secundarios y texto auxiliar sobre tinta |
| Gris | `#50566B` | Texto auxiliar sobre papel |
| Rojo de foco | `#B53E36` | Indicador de teclado sobre papel |
| Rojo de interacción | `#A93832` | Enlaces al pasar el puntero sobre papel |

En superficies editoriales usa Space Grotesk para títulos y DM Sans para lectura. Prefiere fuentes locales y comprueba la familia efectiva antes de exportar un logotipo. Si faltan, la documentación web puede usar la fuente del sistema. Mantén esquinas rectas, bordes de tinta de 1 a 3 px y sombras puntuales desplazadas sin desenfoque.

### Contraste de colores planos

| Primer plano | Fondo | Relación aproximada |
| --- | --- | --- |
| Tinta | Papel | 13,69 a 1 |
| Tinta | Amarillo | 9,48 a 1 |
| Gris | Papel | 7,16 a 1 |
| Rojo de foco | Papel | 5,57 a 1 |
| Azul | Tinta | 10,50 a 1 |

El amarillo sobre papel solo alcanza 1,44 a 1. Usa tinta para el texto de un botón amarillo y separa el indicador de foco del botón con un espacio del color del fondo. Sobre tinta el rojo de foco queda en 2,46 a 1, por lo que la variante oscura utiliza amarillo. Acompaña cada estado con texto o un símbolo distinguible.

## Recursos disponibles

Los SVG son trazados manuales basados en la lámina aprobada. Las letras son curvas. El lema permanece como texto traducible en cada README. En modo oscuro, un contorno fino de color papel rodea a Argos y al sobre. El nombre también va en papel. Conserva los colores del pelaje y las proporciones del isotipo en todos los fondos.

| Pieza | Fondo claro | Fondo oscuro | Una tinta |
| --- | --- | --- | --- |
| Horizontal | [Color](../../assets/brand/mailherd.svg) | [Inversa](../../assets/brand/mailherd-dark.svg) | [Monocroma](../../assets/brand/mailherd-mono.svg) |
| Vertical | [Color](../../assets/brand/mailherd-stacked.svg) | [Inversa](../../assets/brand/mailherd-stacked-dark.svg) | [Monocroma](../../assets/brand/mailherd-stacked-mono.svg) |
| Isotipo | [Color](../../assets/brand/argos-head.svg) | [Inversa](../../assets/brand/argos-head-dark.svg) | [Monocromo](../../assets/brand/argos-head-mono.svg) |

[Argos de cuerpo entero](../../assets/brand/argos.svg) funciona sobre papel o azul claro. El [favicon](../../assets/brand/favicon.svg) usa el mismo trazado del isotipo sobre un cuadrado amarillo de esquinas redondeadas. Un borde de tinta separa el sobre del fondo.

## Revisión de variantes

Abre el [visor de revisión](revision.html) desde el clon local y selecciona una pieza SVG, PNG o WebP. Compara los dos fondos y los tamaños de icono al 100 % de zoom. El visor funciona sin servidor y no modifica los archivos.

La lámina aprobada sirve para cotejar el dibujo. Conserva cada pieza por separado y evita publicar como vector un PNG incrustado en un SVG.

| Pieza | Comprobación antes de integrarla |
| --- | --- |
| Argos independiente | Transparencia limpia sobre papel y tinta, sin restos de paneles ni recortes de orejas o patas. |
| Logotipo horizontal y vertical | Nombre legible, proporciones intactas y separación suficiente entre texto y dibujo. |
| Isotipo y favicon | Comparar a 16, 32 y 64 px reales. Simplificar detalles interiores si se pierde la silueta. |
| Variantes clara, oscura y monocroma | Comprobar la separación entre pelaje, contorno y fondo, incluso sin color. |
| Cabeceras de GitHub | Probar ambos README en vistas estrechas y amplias, con texto alternativo localizado y sin duplicar el lema. |

Consulta la [política de marca](marca.md) para presentar un fork, atribuir el origen del proyecto o consultar la reutilización de una pieza.
