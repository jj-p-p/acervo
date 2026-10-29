# ADR-0021: reproducción de videos en el visor

Estado: aceptada. Fecha: 2026-10-29. Complementa ADR-0001, ADR-0009 y ADR-0013.

## Contexto

El visor reproduce los videos con `<video>` de WebView2, que los pide por el protocolo
`acervo://` (`/video/<id>`, con `Range`). Muchos videos del usuario no se veían: el visor
mostraba un recuadro negro o el aviso genérico "no se puede reproducir". La biblioteca tiene
1916 MP4, 709 MOV, 61 MTS, 41 AVI, 26 MPG, 1 MPEG y 1 3GP.

WebView2 (Chromium) reproduce MP4 y WebM con H.264, VP8/VP9 y AV1, con audio AAC, MP3, Opus o
FLAC. HEVC solo con la extensión HEVC de Windows y decodificación por hardware. No abre
MPEG-TS (MTS/M2TS de AVCHD), AVI, MPEG-PS (MPG/MPEG), WMV ni MKV, ni códecs como MPEG-2,
MPEG-4 parte 2 (DivX/Xvid), Motion JPEG, H.263, AC-3, AMR o PCM dentro de MOV. Además, los MOV
se servían como `video/quicktime`, que WebView2 rechaza aunque el contenido sea H.264.

Restricción: sin dependencias nuevas (nada de un ejecutable de FFmpeg al lado). Windows trae
Media Foundation, que lee y decodifica la mayoría de esos formatos y codifica H.264 y AAC, y
ya lo usamos a través del crate `windows`.

## Decisión

### 1. Tipo MIME

MOV, 3GP y 3G2 son la misma familia ISO BMFF que MP4: se sirven como `video/mp4`
(`protocol::video_mime`). Con eso los MOV H.264 de cámaras y teléfonos se reproducen tal cual.

### 2. Sondeo y decisión

`acervo-win::transcode::probe` abre el archivo con `IMFSourceReader` (en un hilo propio, con
plazo de 20 s) y lee el subtipo de la primera pista de video y de audio, el tamaño codificado,
la rotación (`MF_MT_VIDEO_ROTATION`) y la duración (`MF_PD_DURATION`).
`acervo-core::video::decide` (lógica pura, probada) decide:

| Caso | Decisión |
|---|---|
| WebM | original |
| MP4/M4V/MOV/3GP con video H.264, HEVC, VP9 o AV1 y audio AAC, MP3, Opus, FLAC o sin audio | original |
| MP4/MOV con otro códec (MPEG-4 parte 2, Motion JPEG, H.263, MPEG-2...) o audio PCM, AMR, AC-3, ALAC... | copia compatible |
| MTS, M2TS, AVI, MPG, MPEG, WMV, MKV y cualquier otro contenedor | copia compatible |
| Media Foundation no lo abre y es MP4/MOV sin caja `moov` (copia o grabación cortada) | no se puede: "el archivo está incompleto" |
| Media Foundation no lo abre y es MP4/MOV/WebM | original (que lo intente `<video>`) |
| Media Foundation no lo abre, otro contenedor | no se puede, con el error de Windows |

HEVC se intenta directo porque en equipos con la extensión y hardware se reproduce sin
costo; si `<video>` falla, el visor pide la copia (ver 4). Si Media Foundation tampoco tiene
el decodificador HEVC, la copia falla y queda "Abrir con la app de Windows".

La decisión se guarda por **hash de contenido** en memoria y en
`%LOCALAPPDATA%\Acervo\cache\videos\<hash>.decision` (una línea con versión). "No se puede"
solo se guarda en memoria: puede depender de los códecs instalados y se reevalúa al
reiniciar la app.

### 3. Copia compatible

`acervo-win::transcode::transcode(src, dst, opciones, cancelar, avance)`:

- Lee con `IMFSourceReader` con `MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING`: el
  procesador de video de Windows decodifica, desentrelaza (AVCHD 1080i), corrige la relación
  de aspecto del píxel (AVCHD 1440x1080 con píxeles 4:3 sale 1920x1080), escala y entrega NV12.
  El audio se pide como PCM de 16 bits a 44,1 o 48 kHz, mono o estéreo (lo que acepta el
  codificador AAC de Windows).
- Escribe con `IMFSinkWriter` en MP4 (`MF_TRANSCODE_CONTAINERTYPE`): H.264 a unos 0,08 bits
  por píxel y cuadro (entre 0,5 y 6 Mb/s; 1080p30 queda en unos 5 Mb/s) y AAC a 128 kb/s
  (96 kb/s en mono). Es una vista previa: prima el tamaño sobre la fidelidad.
- **Tamaño**: el de presentación reducido para caber en 1920x1080 (1080x1920 si es vertical),
  sin agrandar, con lados pares (`video::proxy_size`).
- **Rotación**: el procesador de video gira el cuadro según `MF_MT_VIDEO_ROTATION`, así que se
  le pide el tamaño ya rotado y rotación 0. La copia sale derecha y sin rotación pendiente. Se
  comprobó que gira aunque la salida declare la misma rotación que la entrada, por eso no se
  rota además en la CPU. La prueba `rotated_phone_videos_come_out_upright` fija el sentido con
  archivos reales a 90, 180 y 270 grados (matriz `tkhd` como la de un teléfono).
- **Hardware**: se pide `MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS` (codificador del GPU si lo
  hay). Si falla al preparar o con el primer cuadro, se reintenta por software, y por último
  sin audio (si el audio no se puede convertir, la copia queda muda en vez de no existir).
- **Robustez**: todo corre en un hilo propio con `catch_unwind`. Si en 60 s no avanza, se da
  por colgada, se cancela y se abandona el hilo (Media Foundation puede quedar bloqueado en
  `ReadSample` con un archivo dañado; la app nunca espera por él). Archivos vacíos, basura o
  truncados fallan en menos de un segundo con un mensaje claro; ninguno cuelga ni cierra la app.
- Se probó `MF_MPEG4SINK_MOOV_BEFORE_MDAT` (índice al principio) y dejó copias sin cuadros
  legibles: no se usa. `<video>` pide el final del archivo por `Range` y funciona igual.

Los originales nunca se abren para escritura.

### 4. Visor

`video_playback { id }` devuelve el modo (`direct`, `proxy`, `unsupported`), el motivo y el
estado de la copia (`none`, `running`, `ready`, `failed`, con avance). El visor
(`VideoStage`, estado puro en `src/lib/videoPlayback.ts`):

- `direct`: reproduce `/video/<id>`. Si `<video>` dispara `error`, pide la copia
  (`video_prepare`) en vez de dejar un recuadro negro.
- `proxy`: si la copia está lista, reproduce `/proxy/<id>`; si no, la pide y muestra la
  miniatura con "Preparando una copia compatible… N %" (consulta `video_status` cada
  500 ms). Cerrar el visor o pasar a otro video la cancela (`video_cancel`).
- `unsupported`, fallo de la copia o error al reproducir la copia: el motivo y el botón
  "Abrir con la app de Windows" (`item_open_external`), que también está siempre en el panel.

`/proxy/<id>` se sirve por la misma ruta del protocolo, con `Range` y `video/mp4`; la CSP no
cambia (`media-src http://acervo.localhost`).

### 5. Caché

- `%LOCALAPPDATA%\Acervo\cache\videos\<hash>-v1.mp4`, junto a miniaturas y vistas previas.
  La clave es el contenido y la versión del formato (`PROXY_VERSION`): cambiar los parámetros
  invalida las copias viejas sin tocar nada más.
- Escritura atómica: la copia se escribe en `<nombre>.<pid>-<n>.tmp` y se renombra al
  terminar. Un temporal de más de una hora (cierre a mitad) se borra al podar.
- Tope de 10 GB, podado después de cada copia, más antiguas primero (`prune_selection`, igual
  que las vistas previas), sin tocar la recién hecha. Reproducir una copia actualiza su fecha,
  así que se conservan las que se usan.
- Como mucho dos conversiones a la vez; la que pide el usuario desplaza a una de segundo
  plano.

### 6. Segundo plano (opcional)

Ajuste "Copias de video compatibles en segundo plano" (`videoProxiesBackground`, desactivado
por defecto; los archivos de configuración anteriores lo leen como desactivado). Activado, el
trabajador (`worker.rs`) recorre los videos de la biblioteca y empieza la copia del siguiente
que la necesite, de a una, solo si no hay un trabajo largo en curso (análisis, importación,
deshacer, liberar), no hay otra conversión y la caché está por debajo del 80 % del tope (nunca
desaloja copias para hacer otras que nadie pidió). La conversión corre con
`THREAD_MODE_BACKGROUND_BEGIN` (prioridad baja de CPU y de disco). Si empieza un trabajo largo
o se desactiva el ajuste, se cancela.

## Límites conocidos

- Depende de los códecs de Windows. En ediciones N sin el paquete de características
  multimedia, o sin las extensiones de video (HEVC, MPEG-2), algunos formatos no se pueden
  convertir: queda "Abrir con la app de Windows".
- La copia toma la primera pista de video y de audio. Subtítulos, pistas extra y metadatos no
  se copian (es solo para ver).
- Un video que cambia de tamaño a mitad se rechaza con mensaje.
- La rotación depende de que el procesador de video de Windows la aplique (comprobado en
  Windows 11 por la prueba de integración). Si en otra versión no lo hiciera, la copia saldría
  deformada; la prueba lo detectaría.
- La conversión no es instantánea: un MTS de 5 minutos tarda del orden de un minuto (más sin
  codificador por hardware). Por eso se guarda y existe el modo en segundo plano.

## Pruebas

- `acervo-core::video`: decisión por contenedor y códecs, mensajes, video ilegible o
  incompleto, tamaño de la copia (tope, vertical, anamórfico, pares), tasa de bits, rotación,
  nombres en la caché y lectura/escritura de decisiones.
- `acervo-win::transcode` (unitarias): subtipos de Media Foundation a códecs, ubicación y
  compactado de planos NV12 con relleno.
- `acervo-win/tests/transcode.rs` (integración, con límite de tiempo): genera con Media
  Foundation un MP4 H.264 + AAC, un MOV con rotación (90, 180, 270) y un WMV; los sondea, los
  convierte y comprueba que la copia es H.264 (+ AAC) legible, con la duración, el tamaño y la
  orientación esperados (luma de las mitades del primer cuadro) y que el original no cambió.
  Basura, archivo vacío y MP4 cortado fallan en menos de 30 s sin dejar salida; cancelar no
  deja salida; el avance crece. Si el equipo no puede generar un formato, la prueba lo dice
  ("OMITIDA") y no falla.
- `src-tauri`: rutas `/proxy/<id>`, MIME de MOV y 3GP, poda por extensión, temporales
  abandonados, decisiones en caché, MP4 sin `moov`, trabajo fallido y cancelado, ajuste nuevo
  en configuraciones viejas.
- `src/lib/videoPlayback.test.ts`: transiciones del visor (original, copia, error del
  original, error de la copia, avance desconocido, avisos tardíos) y texto del avance.

Verificación manual (requiere la app y videos reales; ver `docs/03-verificacion-manual.md`):
abrir un MOV H.264, un MOV HEVC de iPhone vertical, un MTS de la a6000, un AVI y un MPG;
comprobar que el MOV se reproduce directo, que los demás muestran el avance y luego se
reproducen derechos, que cerrar el visor a mitad cancela (no queda `.tmp` en la caché) y que la
segunda vez se reproducen al instante.
