# ADR-0020: caras en videos, más alcance del detector y asignación automática

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0010 (reconocimiento facial).

## Contexto

Hasta ahora las caras se buscaban solo en fotos: el trabajador marcaba los videos como
procesados sin mirarlos, así que una persona nunca aparecía en sus videos y el filtro
"videos de Ana" no devolvía nada. Además, el usuario reportó dos problemas en fotos:

- El detector **no ve caras** en algunas fotos (grupos, caras chicas o de perfil).
- La app **vuelve a preguntar el nombre** de alguien ya nombrado: caras muy parecidas a
  "Alexandra Velis" seguían saliendo como grupos "Sin nombre".

Restricciones: sin dependencias nuevas (se usa Media Foundation del crate `windows`, ya
presente), nunca colgarse con videos dañados (la biblioteca tiene MP4/MOV sin `moov`) y no
perder nunca un nombre que puso el usuario.

## Decisión

### 1. Fotogramas de video con Media Foundation

`Platform::video_frames(ruta, max_px, tolerancia_ms, elegir)` (`acervo-win/src/video.rs`)
abre el archivo con `IMFSourceReader` y su procesador de video (`MF_SOURCE_READER_ENABLE_
VIDEO_PROCESSING`, salida RGB32), informa la duración (`MF_PD_DURATION`) para que el núcleo
elija los instantes, y por cada uno busca (`SetCurrentPosition`) y decodifica hacia adelante
hasta llegar (máximo 45 muestras tras el cuadro clave). Cada fotograma:

- se recorta a la apertura visible (`MF_MT_MINIMUM_DISPLAY_APERTURE`, p. ej. 1080 de 1088),
- se ensancha según la relación de aspecto del píxel (HDV 1440x1080 se ve 1920x1080),
- se reduce a 1280 px de lado mayor,
- se gira según `MF_MT_VIDEO_ROTATION` (90 = girar en sentido horario, como un video
  vertical de teléfono). El sentido se comprobó contra la miniatura del Shell de un MP4
  escrito con esa rotación (prueba `rotated_video_frames_match_the_shell_thumbnail`).

**Robustez.** Todo corre en un hilo propio en modo de fondo (`THREAD_MODE_BACKGROUND_BEGIN`:
menos prioridad de CPU y de disco) con un tope total de 90 s por video. Si se pasa, se pide
al hilo que se detenga, el ítem queda como fallido y el trabajador sigue (Media Foundation no
se puede abortar desde afuera: en el peor caso queda un hilo terminando por su cuenta). Un
archivo sin `moov`, basura, vacío o inexistente falla al abrirse, en milisegundos. Si un
video truncado entrega algunos fotogramas y luego falla, se usan los que hubo.

`tolerancia_ms`: al muestrear se acepta un cuadro hasta 1 s antes del instante pedido (no se
decodifica de más tras cada cuadro clave). Con 0 se entrega el primer cuadro en o después del
instante: así se vuelve exactamente al fotograma de una cara para regenerar su recorte.

### 2. Qué fotogramas mirar

`video_faces::frame_times(duración)`: se salta el 5 % de cada borde (fundidos, cámara
apuntando al piso), el tramo central se divide en `n = ceil(tramo / 4 s)` partes, con `n`
entre 1 y **12**, y se toma el centro de cada parte. Un clip de 2 s da 1 fotograma; uno de
20 s, 5; uno de 1 min o más, 12. Sin duración conocida se mira el primer cuadro.

Por qué 12 y 4 s: una persona que aparece en un video casero suele estar varios segundos;
cada 4 s es suficiente para verla de frente al menos una vez. El tope acota el costo de un
video al de una docena de fotos, sea cual sea su duración (los videos largos son pocos).

### 3. Una cara por persona y por video

La misma persona sale en muchos fotogramas. `video_faces::dedup` agrupa las detecciones de
todo el video por líder, en orden de calidad descendente (calidad = puntaje de YuNet por el
lado de la caja, saturado en 112 px, la entrada de SFace): cada cara se une al grupo de
centroide más parecido si el coseno alcanza **0,40** (el mismo umbral de agrupamiento
general; dentro de un video la luz y la cámara se mantienen y la misma persona suele superarlo
de lejos), **y si ese grupo no tiene ya una cara del mismo fotograma** (dos caras simultáneas
son dos personas, aunque se parezcan: gemelos). Cada grupo se guarda como una sola cara:
caja y fotograma de su mejor cara, y como vector el **centroide** de todas (más estable frente
a gestos y perfiles que un solo fotograma).

En la base, `faces.frame_ms` (migración 4, NULL en fotos) guarda el instante del fotograma.
El recorte de la cara se guarda en la caché al detectarla (sale del fotograma ya
decodificado); si la caché se borra, `acervo://face/<id>` vuelve a extraer ese mismo
fotograma con tolerancia 0.

### 4. Cola: fotos primero, videos después

La cola de caras entrega primero todas las fotos pendientes y después los videos (`ORDER BY
kind = 'video', id`), y un lote lleva a lo sumo 2 videos (cada uno cuesta una docena de fotos;
así el agrupamiento y el avance se actualizan seguido y la pausa responde rápido). Se eligió
"después" y no intercalado porque el usuario nombra personas a partir de las fotos, que son
la mayoría y dan más caras por segundo de cómputo; cuando llegan los videos, sus caras ya
encuentran personas con nombre. La pausa, `faces_enabled` y el cambio de biblioteca se
respetan entre ítems, igual que con fotos.

La migración 4 también devuelve a la cola los videos que las versiones anteriores marcaron
como procesados sin mirarlos (los que no tienen caras).

### 5. Más alcance del detector (fotos y fotogramas)

Antes: una sola pasada de YuNet (entrada fija de 640x640) sobre la foto decodificada a 1280
px. En una foto de 6000 px, eso es una escala de ~0,11: una cara de menos de ~150 px reales
queda por debajo de lo que YuNet ve (~15 px en su entrada).

Ahora (`faces::detect_faces_tiled`):

- La foto se decodifica a **2048 px** (orientada según EXIF, como antes: `decode_still`
  aplica la orientación y no gira dos veces lo que el códec ya enderezó).
- **Pasada entera** (caras grandes) y **segunda pasada por mosaicos** de 1024 px con 160 px
  de solape (2048x1365 da 3x2 mosaicos), solo si la imagen supera 1280 px. Cada mosaico se ve
  a escala 0,625: el doble de resolución que antes. En un mosaico se descartan las caras
  cortadas por un borde interior (otro mosaico o la pasada entera las ve enteras) y al final
  todo se une con NMS (IoU 0,3). Costo: 7 evaluaciones de YuNet en vez de 1 por foto; YuNet es
  liviano (unos milisegundos en GPU, decenas en CPU) y el vector de SFace por cara no cambia.
- **Umbral de puntaje 0,75** (antes 0,8). Recupera caras de perfil o con poca luz; las
  detecciones falsas que entren se descartan desde Personas ("No es una cara").
- Lado mínimo de caja: 24 px de la imagen decodificada (sin cambio; por debajo el vector de
  SFace no es confiable y ensucia los grupos).

Las pruebas lo miden con un motor falso que solo "ve" caras de al menos 12 px del tensor: una
cara de 30 px en una foto de 2048 no se encuentra en una pasada y sí con mosaicos, una sola
vez y en el lugar correcto; una cara de 300 px que cruza mosaicos sale una sola vez.

**Volver a analizar la biblioteca.** `faces::DETECTOR_VERSION` (ahora 2) se guarda en
`settings.faces_detector_version`. Al empezar cada paso, si la biblioteca se analizó con una
versión menor (sin marca = 1), todos los ítems vuelven a la cola una sola vez.

**Sin perder nombres.** `Db::replace_faces` empareja cada cara anterior con la nueva que mejor
le corresponde, uno a uno: en fotos por solape de cajas (IoU ≥ 0,4); en videos, donde la cara
puede salir de otro fotograma, por similitud de vectores (coseno ≥ 0,5). La nueva hereda la
persona, el descarte y los rechazos. Una cara con nombre que la nueva búsqueda no encuentra
**se conserva tal cual**. Las caras sin nombre y sin pareja se borran, y sus recortes en caché
también.

### 6. No volver a preguntar por alguien con nombre

Causa del problema: las caras libres se agrupaban entre sí sin mirar a las personas con
nombre; la sugerencia (coseno ≥ 0,45 contra el centroide de la persona) se calculaba, pero
"Sin nombre" mostraba igual el grupo y preguntaba "¿Quién es?".

Ahora:

- **Asignación automática** (`worker::auto_assignments`, al reagrupar): una cara libre se
  asigna sola a una persona si el coseno contra el centroide de sus caras **confirmadas** es
  ≥ **0,55** y le saca ≥ **0,10** a la segunda persona más parecida. Nunca a una persona
  rechazada para esa cara, nunca sobre una cara descartada o ya nombrada. Se marca
  `faces.auto_assigned = 1` (migración 4): esas caras no cuentan para el centroide (un error no
  arrastra a otros) y vuelven a "confirmadas" si el usuario las asigna a mano. Se reescriben
  los `.xmp` de los ítems afectados. 0,55 es estricto: SFace recomienda 0,363 para "misma
  persona" entre dos caras sueltas, y contra un centroide la misma persona da valores más
  altos que entre pares.
- **Las caras con sugerencia ya no forman grupos "Sin nombre"**: se resuelven desde la ficha de
  la persona sugerida ("¿Es Alexandra?"). Nombrar o descartar un grupo solo toca sus caras sin
  sugerencia.
- Tras nombrar un grupo, `after_people_change` reagrupa: los grupos restantes que se parecen a
  esa persona pasan a sugerencia o asignación automática en el mismo momento.
- Los rechazos se respetan siempre: ni sugerencia ni asignación automática para una persona
  rechazada en esa cara (probado).

### 7. Interfaz

- Personas: las caras de video llevan una marca (ícono de cámara de video, con el momento del
  video en el título) en grupos, sugerencias y caras de la persona.
- Detalle de un video: la sección Personas lista las caras encontradas con el momento en que
  aparecen; no se dibujan cajas sobre el reproductor.
- Biblioteca: el filtro por persona ya buscaba en la tabla de caras, así que devuelve los
  videos donde aparece, combinable con el filtro de tipo ("videos de Ana": persona + Videos).

## Consecuencias

- Analizar caras cuesta más: unas 7 pasadas de YuNet por foto y hasta 12 fotogramas por
  video. Corre en segundo plano, con pausa, y los videos al final.
- La primera vez que se abra una biblioteca con esta versión se vuelve a buscar caras en todo;
  los nombres, descartes y rechazos se conservan.
- Puede haber más detecciones falsas por el umbral más bajo; se descartan desde Personas.
- Una asignación automática equivocada se corrige con "No es esta persona" (queda como
  rechazo y no se repite).

## Verificación

Automática (`cargo test --workspace`):

- `acervo-core/src/video_faces.rs`: instantes de muestreo (bordes, reparto, tope, duración
  desconocida) y deduplicación (una persona en varios fotogramas, personas distintas, caras
  del mismo fotograma, umbral, vectores nulos).
- `acervo-core/src/faces.rs`: mosaicos y detección con mosaicos.
- `acervo-core/src/db.rs` y `db/faces.rs`: migración 4, orden de la cola, `frame_ms`,
  reemplazo que conserva nombres, rechazos y descartes, versión del detector, grupos sin las
  caras sugeridas, asignación automática guardada.
- `acervo-core/tests/exec_query.rs`: filtro por persona que devuelve el video, combinado con el
  tipo, faceta y detalle.
- `src-tauri/src/worker.rs`: asignación automática (umbral, margen, rechazos, centroide solo
  con caras confirmadas) y tope de videos por lote.
- `acervo-win/tests/video.rs`: genera MP4 H.264 reales con el `SinkWriter` de Media Foundation
  en una carpeta temporal y comprueba instantes y orientación de los fotogramas, que no se
  repita un cuadro clave, que tolerancia 0 vuelva al mismo cuadro, la rotación contra el
  Shell, que un archivo basura, cortado (sin `moov`), vacío o inexistente falle en menos de
  10 s, y que un tope de tiempo mínimo devuelva `TimedOut` sin esperar.

Manual (no se puede automatizar sin modelos y caras reales):

1. Con una biblioteca de prueba (nunca la real) que tenga una foto de grupo con caras chicas,
   un video vertical de teléfono con una persona y un MP4 dañado: abrir Acervo y esperar a que
   Personas termine.
2. Comprobar que la foto de grupo tiene más caras que con la versión anterior, que el video
   aporta una sola cara de esa persona (con la marca de video) y que el recorte está derecho,
   y que el MP4 dañado no detuvo el avance.
3. Nombrar a la persona en una foto: sus caras parecidas de otras fotos y del video pasan a
   ella o a sus sugerencias, y no aparece otro grupo "Sin nombre" con su cara.
4. Filtrar la biblioteca por esa persona y por tipo Videos: aparece el video.
