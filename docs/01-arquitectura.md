# Acervo: arquitectura

Fecha: 2026-10-27. Las decisiones no triviales están en `docs/decisiones/`.

## Vista general

```
┌──────────────────────── src/ (React + TS) ────────────────────────┐
│ Bienvenida · Biblioteca (cuadrícula, filtros) · Visor · Importar   │
│ (asistente + revisión del plan) · Personas · Historial · Ajustes   │
└──────────── invoke / eventos ─────────── acervo://  (miniaturas,  │
                                             vistas previas, video)│
┌──────────────────────── src-tauri (shell) ────────────────────────┐
│ comandos, trabajos en segundo plano, protocolo acervo://,          │
│ estado de la sesión de importación, instancia única                │
└───────┬──────────────────────────┬────────────────────────────────┘
        │                          │
┌───────▼────────── crates/acervo-core ──────────┐  ┌──── crates/acervo-win ────┐
│ scan · hash · dedupe · dates · naming · plan   │  │ WIC: decodificar, escalar, │
│ execute (diario, deshacer, recuperación) · db  │◄─┤ orientar, JPEG            │
│ query · xmp · phash · faces (matemática)       │  │ Shell: miniaturas de video │
│ geo · pipeline (orquesta con `Platform`)       │  │ Windows ML: YuNet + SFace  │
└───────┬────────────────────────────────────────┘  │ fsops: copiar/mover sin    │
        │                                           │ reemplazo, zona horaria,   │
┌───────▼────────── crates/acervo-meta ──────────┐  │ espacio libre, volumen     │
│ Lectura de metadatos sin dependencias: TIFF/   │  └────────────────────────────┘
│ EXIF, JPEG, PNG, WebP, GIF, BMP, HEIF/AVIF/CR3,│
│ RAW TIFF (ARW, CR2, NEF, DNG, ORF, RW2, PEF…), │
│ RAF, MP4/MOV/3GP, AVCHD MTS (MDPM), AVI, XML   │
│ de Sony                                        │
└────────────────────────────────────────────────┘
```

Regla de dependencias: `acervo-meta` no depende de nada. `acervo-core` depende de
`acervo-meta`, `rusqlite` (SQLite empaquetado), `blake3`, `serde` y `thiserror`, y es
portable: todo lo que toca Windows entra por el trait `Platform` y el trait `FsOps`, con
implementaciones falsas en las pruebas. `acervo-win` implementa esos traits con el crate
`windows` de Microsoft. `src-tauri` une todo.

## Biblioteca en disco

```
<Biblioteca>/
  2019/
    03/
      2019-03-12 18.42.07.arw        RAW (su JPG gemelo no entra)
      2019-03-12 18.42.07.xmp        pareja de metadatos (solo si el usuario agregó algo)
      2019-03-12 18.42.07_2.jpg      otra cámara, mismo segundo
      2019-03-12 18.45.10.mts        video AVCHD de la a6000 (fecha del MDPM)
      2019-03-12 18.50.00.mp4        XAVC S
      2019-03-12 18.50.00.xml        su compañero C0001M01.XML renombrado
  Capturas/2021/07/2021-07-01 10.00.00.png
  Sin fecha/foto rara.jpg
  .acervo/                           oculta
    acervo.db                        SQLite (WAL)
    cuarentena/<lote>/<ruta original> solo en modo mover
```

- Nombre: `AAAA-MM-DD hh.mm.ss` + sufijo `_2`, `_3`… si el nombre base ya está tomado +
  extensión en minúsculas (`.jpeg`, `.jpe` y `.jfif` pasan a `.jpg`, `.tif` a `.tiff`).
- La unicidad se garantiza por **raíz del nombre** (sin extensión) dentro de la carpeta, para
  que cada archivo tenga su propio `.xmp` y sus compañeros sin ambigüedad.
- El orden para repartir sufijos en un mismo segundo es determinista: subsegundo, cámara
  (marca, modelo, número de serie), ruta original.
- La caché de miniaturas y vistas previas vive fuera de la biblioteca, en
  `%LOCALAPPDATA%\Acervo\cache\`, direccionada por hash de contenido.
- La configuración (bibliotecas conocidas, tema) vive en `%APPDATA%\Acervo\config.json`.

## Flujo de importación

1. **Escaneo** (`scan`): recorre las carpetas de origen sin seguir enlaces simbólicos ni
   uniones. Excluye la propia biblioteca, `.acervo`, `$RECYCLE.BIN`, `System Volume
   Information`, `AppData`, `node_modules`, `.git`, `Windows`, `Program Files*`,
   `ProgramData` y las carpetas ocultas o de sistema. Clasifica por extensión: medio
   (imagen, RAW, video), compañero (`.xml`, `.thm`, `.aae`, `.xmp`, `.srt`) u otro.
2. **Análisis por archivo** (en paralelo, 4 hilos por defecto): hash BLAKE3 de todo el
   archivo, metadatos (`acervo-meta`), fecha del XML de Sony si existe, miniatura de 320 px y
   dHash de 64 bits para imágenes (vía `Platform`). Los archivos cuya ruta, tamaño y fecha de
   modificación coinciden con la caché persistente del análisis (`analysis_cache`,
   ADR-0017) se toman de ella sin leerlos; cada resultado nuevo se guarda allí por lotes.
3. **Confirmación de duplicados** (`dedupe`): se agrupan por (tamaño, hash), incluidos los
   archivos que ya están en la biblioteca, y cada miembro se **compara byte a byte** con el
   primero del grupo. Solo los grupos confirmados son duplicados; si una comparación
   difiriera, el grupo se separa.
4. **Parecidas** (`phash`): imágenes no idénticas con distancia de Hamming de dHash ≤ 6 y
   proporción similar se agrupan para revisión. Sin decisión del usuario, se importan todas.
5. **Plan** (`plan`, función pura): resuelve fechas, parejas RAW + JPG, compañeros, categoría
   (normal, captura, sin fecha) y nombre de destino. El usuario lo revisa, puede excluir
   carpetas y decidir las parecidas; cada cambio vuelve a calcular el plan.
6. **Ejecución** (`execute`): verifica espacio libre y luego aplica el plan con el diario en
   SQLite (estado `pendiente` antes de tocar el disco, `hecha` al terminar). Cuatro hilos
   trabajan a la vez, cada uno con un principal y sus compañeros, con turnos por disco físico
   (uno si es mecánico) para copiar y releer (ADR-0018).
   - Copiar: `origen → destino.acervo-parcial` (falla si existe), releer y comparar hash,
     renombrar sin reemplazo al destino final.
   - Mover en el mismo volumen: renombrar sin reemplazo (el contenido no cambia), comprobando
     antes y después que tamaño y fecha de modificación son los del análisis; si el análisis
     no tiene la fecha, se relee y se compara el hash (ADR-0019). La relectura completa queda
     disponible a pedido con Verificar biblioteca (Historial).
   - Mover con el origen en otro disco: se copia con verificación y el original **no se
     toca**. Acervo nunca elimina un original.
   - Lo que no entra (duplicados, JPG gemelos, parecidas descartadas) en modo mover va a
     `.acervo/cuarentena/<lote>/` reproduciendo la ruta original; en modo copiar no se toca.
7. **Registro**: cada medio importado queda en `items`; lo excluido queda en `excluded` con el
   motivo, para el informe.
8. **Después**: geolocalización inversa de los que tienen GPS, y en segundo plano miniaturas
   faltantes y caras.

**Deshacer** un lote recorre el diario al revés: los movimientos vuelven a su ruta original
(sin reemplazo) y las copias propias se eliminan solo si su hash sigue coincidiendo. **Al
abrir** la biblioteca, las operaciones que quedaron `pendientes` (corte de luz, cierre
forzado) se reconcilian: se mira qué existe en el disco y se completa o revierte cada una.

**Pausa y registro (ADR-0017).** Análisis, importación y Eliminar clones se pueden pausar y
reanudar; la pausa se respeta entre archivos (en la importación, entre unidades: lo que está
en curso termina con su verificación, ADR-0018) y cancelar en pausa termina enseguida. Cada
uno de esos trabajos deja un registro de actividad en un archivo por trabajo y lo muestra en la interfaz.

## Resolución de fecha (ADR-0006)

Por orden de prioridad, usando la mejor evidencia de **todas** las copias idénticas de un
archivo:

1. EXIF `DateTimeOriginal` (o `CreateDate` si falta), hora local de la cámara.
2. Contenedor de video: XML de Sony (`CreationDate` con zona horaria), MDPM del AVCHD (hora
   local), `com.apple.quicktime.creationdate` (con zona horaria) o `mvhd` (UTC, se convierte
   a la hora local de esa fecha con las reglas de Windows).
3. Nombre del archivo con fecha y hora (`IMG_20190312_184207`, `PXL_…`, `Screenshot_…`,
   `WhatsApp Image 2019-03-12 at 18.42.07`, `VID-…`, `20190312_184207`).
4. Nombre con solo fecha (`IMG-20190312-WA0001`) + hora de modificación del archivo, solo si
   la fecha de modificación cae el mismo día.
5. Solo fecha de modificación: **no** se usa para nombrar. El archivo va a `Sin fecha/` y la
   fecha queda como sugerencia en la interfaz.

## Contratos entre módulos

Los tipos compartidos viven en `crates/acervo-core/src/model.rs` y
`crates/acervo-meta/src/lib.rs`. Resumen:

- `acervo_meta::read_meta(path) -> Result<MediaMeta, MetaError>`: detecta el formato por
  firma (no por extensión) y devuelve fecha de captura (`Timestamp` con base local o UTC y
  desfase opcional), cámara, dimensiones, orientación, GPS, duración, exposición y vistas
  previas JPEG incrustadas (RAW). `read_sony_xml(path) -> Option<Timestamp>`.
- `Platform` (core, implementado en win): `utc_to_local(unix) -> DateTime`,
  `thumbnail(path, kind, previews, out_jpeg, max_px) -> Result<RgbImage>`,
  `decode(path, kind, max_px) -> Result<RgbImage>`.
- `FsOps` (core, implementado en win): `copy_no_replace`, `rename_no_replace`, `remove_file`,
  `create_dir_all`, `same_volume`, `free_space`, `hash_file`, `files_equal`, y con
  implementación por defecto `flush_file`, `flush_dir`, `hash_file_uncached`,
  `copy_no_replace_unflushed`, `check_copy` (relectura sin caché y comparación en una pasada,
  ADR-0018), `file_stamp` (tamaño y fecha sin leer, ADR-0019), `read_all`, `device_key`,
  `is_rotational`.
- `FaceEngine` (core, implementado en win): `detect(&RgbImage) -> Vec<f32 outputs>`,
  `embed(&RgbImage 112x112) -> [f32; 128]`. La matemática (entrada, decodificación de
  YuNet, NMS, alineación, similitud, agrupamiento) es pura y está en `core::faces`.

## Seguridad de la interfaz

- CSP estricta: sin red, solo `self`, `ipc:` y el protocolo `acervo:`.
- El protocolo `acervo://` sirve por **identificador** (hash o id de ítem), nunca por ruta:
  la interfaz no puede pedir archivos arbitrarios del disco.
- Los videos que `<video>` no reproduce se convierten con Media Foundation a una copia H.264 +
  AAC en la caché de la app (`/proxy/<id>`), sin tocar el original (ADR-0021).
- "Mejorar calidad" genera una versión nueva del video (desentrelazado, ruido, superresolución
  RTX con el procesador de video D3D11) que entra a la biblioteca con diario y se deshace desde
  el Historial; el original no se toca (ADR-0022).
- Las rutas que vienen de la interfaz (carpetas de origen, biblioteca) se canonicalizan y se
  validan en Rust; las operaciones destructivas no existen como comando.
- Sin `assetProtocol`, sin `shell` ni `fs` de Tauri; solo `dialog` (elegir carpetas) y
  `opener` (abrir carpeta en el Explorador o un video en la app del sistema).
