# ADR-0022: mejorar la calidad de videos

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0007, ADR-0016 y ADR-0021.

## Contexto

La biblioteca tiene muchos videos antiguos: MTS, AVI y MPG de cámaras de video (576i y 1080i
entrelazados) y 3GP/MP4 de teléfonos viejos (de 176x144 a 720x576), con ruido. El usuario
quiere una opción para mejorarlos. Su equipo tiene una NVIDIA GeForce RTX 5060 (controlador
32.0.16.2101).

Restricciones: sin dependencias nuevas (ni crates, ni paquetes npm, ni FFmpeg, ni descargas
de modelos), local, y los originales nunca se modifican. Ya usamos Media Foundation para leer
y codificar (ADR-0021) y el crate `windows` expone Direct3D 11.

## Decisión

### 1. La cadena de mejora

```
Media Foundation (lector)  ->  NV12 en memoria, al tamaño codificado, ya girado
  -> GPU: etapa 1 ... etapa N (textura a textura, D3D11)
  -> NV12 en memoria  ->  codificador H.264 o HEVC de Media Foundation (hardware si hay) + AAC
```

- El lector usa el procesador de video de Media Foundation solo para convertir el formato
  del decodificador a NV12 y girar (rotación del MP4); **no escala ni desentrelaza**: los
  campos llegan intactos, con la relación de aspecto del píxel del original.
- Cada **etapa** implementa `acervo_win::enhance::EnhanceStage` (`process(&GpuFrame) ->
  GpuFrame`, más dos consultas opcionales sobre la superresolución). El plan
  (`acervo_core::enhance::plan`, lógica pura y probada) dice qué etapas hay
  (`Stage::VideoProcessor` o `Stage::Model`) y `build_chain` las arma.
- La salida es NV12 BT.709 de rango limitado; el códec declara primarios, matriz y
  transferencia BT.709. La entrada SD (576 líneas o menos) se toma como BT.601.
- Audio: el mismo camino que la copia compatible (PCM a AAC 128 kb/s). Si el audio no se
  puede convertir, el video queda sin audio en vez de no existir.
- Vigilancia: corre en un hilo propio con el mismo vigía que la copia compatible
  (`transcode::watched`): 60 s sin avanzar es colgado; cancelar no espera más de 5 s.

### 2. Procesador de video D3D11 y superresolución RTX

`VideoProcessorStage` usa `ID3D11VideoProcessor` en la GPU de alto rendimiento
(`EnumAdapterByGpuPreference`):

- **Desentrelazado**: se elige el índice de conversión con el mejor desentrelazado que ofrece
  el controlador (compensación de movimiento, adaptativo, bob o mezcla) y se le pasan los
  cuadros anteriores que pide (`PastFrames`, hasta 4; la etapa guarda copias propias). El
  orden de campos sale de cada muestra (`MFSampleExtension_Interlaced` y
  `BottomFieldFirst`) o, si no lo dice, del tipo (`MF_MT_INTERLACE_MODE`). Un cuadro por cada
  cuadro de entrada (25p desde 50i): duplicar la cadencia queda para después.
- **Reducción de ruido**: filtro `NOISE_REDUCTION` si `FilterCaps` lo ofrece. "Suave" es el
  valor por defecto del controlador y "fuerte" el punto medio entre ese y el máximo
  (`enhance::filter_level`).
- **Escalado**: del rectángulo codificado al tamaño de salida (la proporción del píxel se
  corrige aquí). Procesamiento automático del controlador apagado: solo se aplica lo pedido.
- **RTX Video Super Resolution**: `VideoProcessorSetStreamExtension` con el GUID
  `{D43CE1B3-1F4B-48AC-BAEE-C3C25375E6F7}` y la estructura `{version 1, method 2, enable 1}`
  (la misma que usan Chromium, mpv y VLC). Solo actúa al agrandar.
- **Intel**: extensión VPE `{EDD1D4B9-8659-4CBC-A4D6-9831A2163AC3}` (versión 3, modo
  preproceso, escalado de superresolución). **Sin probar en hardware Intel**: si el
  controlador la rechaza, se usa el escalado común y se informa.

**Medido en este equipo** (RTX 5060, controlador 32.0.16.2101, prueba
`rtx_super_resolution_acts_from_the_measured_minimum_input`):

- El controlador acepta la extensión y la superresolución actúa con salida NV12 (no hace falta
  pasar por RGB): el cuadro sale distinto del escalado común (diferencia media de luma de 7 a
  9 niveles con un patrón de prueba).
- **Solo actúa con entradas de al menos unos 172 800 píxeles** (480x360 y 640x352 sí; 480x352,
  640x240, 352x288 y 320x240 salen idénticos al escalado común). NVIDIA no lo documenta. Por eso,
  si el video es más chico (`RTX_VSR_MIN_PIXELS`), el plan agrega una etapa previa que lo
  agranda con el escalado común hasta ese mínimo (con desentrelazado y ruido) y la
  superresolución trabaja después sobre esa imagen (`enhance::vsr_input_size`). Si ni así
  queda margen para agrandar (176x144 al doble), se usa el escalado común y se explica.
- Con un 320x240 llevado a 1440x1080 (prueba de integración), la etapa previa a 480x360 hace
  que la superresolución actúe (diferencia medida 2,97).

**Comprobación por video**: aceptar la extensión no garantiza que actúe (por ejemplo, con la
"Mejora de video RTX: superresolución" apagada en el panel de NVIDIA). Además, **el controlador
la aplica a un solo video a la vez**: medido con dos mejoras simultáneas, una actúa y la otra
sale igual al escalado común. Un video reproducido a la vez en otra app (o en el visor, si
WebView2 usa la superresolución) puede quitársela a la mejora. Por eso, en el tercer cuadro y
luego uno de cada 300 se procesa la misma entrada con un procesador gemelo sin la extensión y
se comparan las salidas (`mean_abs_diff > 0,05`); se informa el mayor efecto medido (un cuadro
negro o liso da 0 aunque actúe). El informe y el registro dicen si la superresolución actuó; si no,
la interfaz sugiere revisar el panel de NVIDIA.

### 3. Sin superresolución

Si el equipo no la tiene (GPU AMD, NVIDIA anterior a RTX 20, controlador viejo) o el usuario
la apaga, la cadena es la misma con el escalado del controlador. Sin procesador de video D3D11
no se ofrece la mejora. Sin codificador HEVC se usa H.264. Cada caída queda en las notas del
plan, que la interfaz muestra antes de empezar.

### 4. Lugar para un modelo ONNX (pendiente)

`Upscaler::Model { name, factor }` y `Stage::Model` ya existen en el contrato; `build_chain`
devuelve "todavía no está disponible". El plan previsto:

- Modelo: **Real-ESRGAN realesr-general-x4v3** (licencia BSD-3), x4, liviano para video.
- Exportación a ONNX por nosotros a partir de los pesos oficiales, cargándolos con
  `torch.load(..., weights_only=True)` en un entorno aislado de `uv` con `exclude-newer` y
  bloqueo con hashes; se versiona el `.onnx` con su hash y su licencia en
  `THIRD-PARTY-NOTICES.md`. **Pendiente de aprobación del usuario** (descarga de pesos y
  dependencias de Python solo para exportar, nunca en la app).
- Ejecución con Windows ML en la GPU, como el reconocimiento de caras (`ml.rs`): una etapa
  `ModelStage` que recibe la textura (tras desentrelazar y reducir ruido en una primera etapa
  del procesador de video, sin escalar), la pasa a tensor RGB, ejecuta el modelo por mosaicos
  y deja una textura x4 que una última etapa del procesador de video lleva al tamaño de salida
  y a NV12. Nada más de la cadena cambia.

### 5. El resultado es una versión del original

- Nuevo tipo de versión `enhanced` (ADR-0016), etiqueta **"mejorada"**:
  `2008/05/2008-05-10 14.00.00 (mejorada).mp4`, `(mejorada 2)`… junto a la raíz del maestro
  de la familia. Si el original no tenía familia, se crea una con él como maestro. Nunca es
  maestro ni clon (`RetentionPolicy::rule(Enhanced) = always`), y un ajuste de fecha de la
  familia la renombra con su etiqueta.
- Hereda del original fecha, categoría, cámara, lugar, calificación, favorito, descripción y
  etiquetas; tamaño y duración son los de la salida. No se buscan caras en ella
  (`faces_state = 1`): serían las mismas del original.
- **Diario** (ADR-0007), módulo `acervo_core::derived`: lote `enhance`, operación `generate`
  `pending` antes de tocar el disco; el archivo se escribe como `<destino>.acervo-parcial`; se
  lleva al disco físico, se calcula su BLAKE3, se registran el ítem (pendiente) y la familia,
  se renombra sin reemplazar y se cierra el diario con el ítem visible. Si algo falla, el
  parcial se elimina por la salvaguarda y la operación queda `failed`.
- **Recuperación**: una `generate` pendiente se completa si el destino tiene el hash del
  diario (el hash se registra antes de renombrar); si no, se elimina el parcial y el ítem.
- **Deshacer** el lote quita cada archivo generado solo si su contenido sigue siendo el del
  diario y el original sigue en su lugar (`OwnFile::Generated`); el original del que salió
  nunca se toca. La familia creada para la mejora se deshace. Una importación no se puede
  deshacer antes que las mejoras de sus videos.
- **Esquema v5**: las restricciones `CHECK` de `items.version_kind`, `batches.kind` y
  `ops.kind` se amplían con el procedimiento documentado de SQLite (`writable_schema`,
  sección 7 de "ALTER TABLE"): se reescribe el SQL de las tres tablas, se sube
  `schema_version` y se exige `integrity_check = ok`, en la transacción de la migración. Una
  base con un esquema inesperado no se migra.

### 6. El trabajo

- `video_enhance { ids, options }` es un trabajo largo (uno a la vez, como importar): un lote,
  de a un video, con avance (fracción del video actual sobre el total de bytes de origen),
  **pausa entre videos**, cancelación (detiene el video en curso sin dejar archivos) y
  registro de actividad (`job = "enhance"`). Comprueba espacio libre (lo estimado más el margen
  de 1 GB de la importación).
- `video_enhance_preview` sondea cada video y devuelve el plan (tamaños, desentrelazado,
  escalador, notas y tamaño estimado) y las capacidades del equipo
  (`video_enhance_caps`, sondeadas una vez por sesión).
- Opciones: tamaño (el doble, hasta 1080p, hasta 4K; nunca se reduce salvo por encima de 4K),
  H.264 (por defecto) o HEVC, desentrelazar, reducir ruido (no, suave, fuerte) y usar la
  superresolución. Tasa de bits: 0,12 bits por píxel y cuadro en H.264 y 0,08 en HEVC, entre 2
  y 40 Mb/s (1080p30 en H.264, unos 7,5 Mb/s).

### 7. Interfaz

"Mejorar calidad" en el panel del visor (videos) y en la barra de selección de la biblioteca.
El diálogo muestra qué ofrece el equipo, la vista previa por video y, al empezar, el avance,
Pausar/Cancelar y el registro. Al terminar en el visor se abre la versión mejorada; la lista
"Versiones de esta toma" permite pasar al original y compararlos. El Historial muestra el lote
"Mejora de videos" con su deshacer.

## Límites conocidos

- La cadencia no se duplica al desentrelazar (50i sale 25p).
- La superresolución RTX necesita el ajuste del panel de NVIDIA y no actúa por debajo de unos
  480x360 (de ahí la etapa previa); la calidad final con entradas muy chicas es limitada.
- La superresolución RTX se aplica a un solo video a la vez en todo el equipo; las pruebas de
  integración que la usan corren de a una.
- La extensión de Intel no está probada en hardware Intel.
- Subtítulos, pistas extra y metadatos del contenedor no se copian (la fecha y el resto quedan
  en la base y en el `.xmp`).
- Un `.xmp` creado al editar la versión mejorada no se elimina al deshacer (como en una
  importación).
- Los cuadros pasan por memoria entre la GPU y el codificador; con D3D compartido entre lector,
  procesador y codificador sería más rápido (mejora futura).
- La migración v5 la comparte cualquier otra pista que cambie el esquema: al integrar, las
  migraciones se numeran en orden.

## Pruebas

- `acervo-core::enhance` (unitarias): tamaño de presentación, tamaño de salida (cajas,
  vertical, el doble, tope 4K, nunca reducir), elección del escalador, mínimo de RTX y etapa
  previa, plan con caídas y notas, tasa de bits, tamaño estimado, niveles de ruido, métrica de
  efecto, nombres `(mejorada N)` y forma de las opciones de la interfaz.
- `acervo-core::db`: migración v5 sobre una base v4 con datos (amplía, conserva, sigue
  rechazando valores ajenos, integridad) y negativa ante un esquema inesperado.
- `acervo-core/tests/exec_derived.rs`: versión en la familia con herencia de datos y
  etiquetas, deshacer exacto (instantánea byte a byte), nombres ocupados por archivos ajenos,
  solo videos, orden de deshacer frente a la importación, conservar lo cambiado o sin
  original, abandono y falla de renombre sin rastros, recuperación que descarta o completa, y
  ajuste de fecha con la etiqueta.
- `acervo-win/tests/enhance.rs` (integración, con límite de tiempo): capacidades del equipo;
  320x240 a 1440x1080 H.264 con audio, duración y original intacto, exigiendo que la
  superresolución actúe si el controlador la acepta; escalado común sin medición; HEVC;
  cancelar sin salida y avance que no retrocede; basura que falla rápido; desentrelazado que
  elimina el peine de un cuadro sintético; mínimo de RTX medido; y de punta a punta en una
  biblioteca temporal (mejorar, versión, deshacer, original idéntico). Sin GPU o sin
  codificadores, dice "OMITIDA".
- `src-tauri`: avance total, pedidos sin repetir y con tope, línea del registro.
- `src/lib/enhance.test.ts`: textos del diálogo (capacidades, plan, totales, resultado) y
  etiqueta de la versión.

Verificación manual: `docs/03-verificacion-manual.md`, sección 8.
