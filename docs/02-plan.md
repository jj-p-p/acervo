# Acervo: plan de implementación

Convenciones: "principal" es la sesión que coordina; "pista X" es un subagente que trabaja en
su propio worktree y rama sin tocar archivos de otra pista. Una tarea está lista cuando
cumple su criterio, tiene pruebas que fallan si el código se rompe (validadas por mutación) y
fue revisada.

## Fase 0: cimientos (principal)

| Tarea | Listo cuando |
|---|---|
| Visión, arquitectura, ADR-0001 a ADR-0013 | En `docs/`. |
| Prueba de concepto de Windows ML con YuNet y SFace | Corre en CPU y GPU (hecho: ver ADR-0010). |
| Workspace de Cargo y contratos: `acervo-meta/src/lib.rs`, `acervo-core/src/{model,platform,hash}.rs` | `cargo test --workspace` en verde. |
| Contrato de la interfaz: `src/api/types.ts`, `src/api/backend.ts` | Tipos y comandos definidos. |

## Fase 1: pistas paralelas

Cada pista es dueña exclusiva de sus archivos. Si una pista necesita cambiar un contrato,
no lo cambia: lo anota en su informe y el principal decide.

### Pista A: lector de metadatos (`crates/acervo-meta/`)

| Tarea | Listo cuando |
|---|---|
| Detección por firma de todos los `Format` | Pruebas por formato con cabeceras mínimas. |
| TIFF/EXIF: IFD0, ExifIFD, GPS, SubIFDs, vistas previas, `UserComment`, subsegundos, `OffsetTime*` | EXIF construidos byte a byte en ambos órdenes de bytes. |
| JPEG (APP1, SOF), PNG (`eXIf`, IHDR), WebP (VP8/VP8L/VP8X, `EXIF`), GIF, BMP | Pruebas con archivos mínimos. |
| ISO-BMFF: HEIF/AVIF (`iinf`/`iloc`, `ispe`), CR3 (`CMT1-4`), MP4/MOV (`mvhd`, `tkhd`, `©xyz`, `keys`/`ilst` creationdate) | Pruebas con cajas construidas. |
| RAF, ORF/RW2 (firmas especiales), AVCHD MDPM, AVI `IDIT`, XML de Sony | Pruebas con bytes construidos. |
| Robustez: entradas truncadas, offsets fuera de rango, bucles de IFD, tamaños enormes | Prueba de "fuzz" determinista sin pánicos. |

### Pista B: análisis y plan (`acervo-core`: `scan`, `dedupe`, `dates`, `naming`, `phash`, `plan`, `pipeline`)

| Tarea | Listo cuando |
|---|---|
| Escaneo con exclusiones, sin seguir enlaces ni uniones | Pruebas sobre árboles temporales. |
| Fechas: prioridades ADR-0006, patrones de nombre, validación | Tabla de casos. |
| Nombres y reparto de sufijos determinista (ADR-0003) | Pruebas de colisión y de orden. |
| Duplicados con confirmación byte a byte (ADR-0004) | Incluye biblioteca existente y grupo con hash igual y bytes distintos (doble de `FsOps`). |
| dHash y grupos de parecidas con índice por bloques | Pruebas de distancia y de no comparar todo contra todo. |
| Plan: parejas RAW + JPG, compañeros, categorías, decisiones, carpetas excluidas, resumen | Pruebas por regla de ADR-0005. |
| `pipeline::analyze` paralelo con progreso y cancelación | Prueba con `Platform` falso. |

### Pista C: persistencia y ejecución (`acervo-core`: `db`, `library`, `query`, `execute`, `adjust`, `xmp`)

| Tarea | Listo cuando |
|---|---|
| Esquema SQLite con migraciones, WAL, `synchronous=FULL` | Prueba de creación y reapertura. |
| `Library::create/open`, `index()`, recuperación al abrir | Pruebas con diario a medias. |
| `execute` copiar/mover con verificación, cuarentena, espacio libre, cancelación | Pruebas de punta a punta con planes construidos a mano y `FsOps` con fallas inyectadas. |
| `undo_batch` | Deja el origen bit a bit como estaba. |
| `adjust` (desfase y fecha fija) con renombre de compañeros y `.xmp` | Pruebas y su deshacer. |
| Consultas y facetas | Pruebas de cada filtro. |
| XMP: escritura, lectura, XMP ajeno intacto | Pruebas de ida y vuelta. |
| Etiquetas, calificación, personas y caras en la base | Pruebas de API de `db`. |

### Pista D: Windows (`crates/acervo-win/`) y matemática de caras (`acervo-core::faces`)

| Tarea | Listo cuando |
|---|---|
| `FsOps` con `CopyFileExW`/`MoveFileExW` sin reemplazo, espacio libre, mismo volumen | Pruebas: falla si existe, preserva fecha. |
| `Platform` con WIC (escala, orientación, JPEG) y Shell para video; zona horaria | Pruebas de ida y vuelta y de orientación. |
| `FaceEngine` con Windows ML (GPU con caída a CPU) | Prueba con los modelos reales. |
| `faces`: tensores de entrada, decodificación YuNet, NMS, alineación, coseno, agrupamiento | Pruebas numéricas. |

### Pista E: interfaz (`src/`, `index.html`, `package.json`, `vite.config.ts`)

| Tarea | Listo cuando |
|---|---|
| Vetado e instalación de dependencias de frontend | Informe en `docs/seguridad/`. |
| `Icon` SVG, tema claro/oscuro, layout | Sin emojis, `currentColor`. |
| Bienvenida, Biblioteca (cuadrícula virtual, línea de tiempo, filtros), Visor | Funciona contra `mock.ts`. |
| Asistente de importación y revisión del plan (todas las secciones, parecidas lado a lado) | Funciona contra `mock.ts`. |
| Personas, Historial (deshacer), Ajustes, ajuste de fecha | Funciona contra `mock.ts`. |
| Lógica TS probada con `node --test` | Pruebas en verde y validadas por mutación. |

### Pista F: lugares, supply chain, identidad y scripts

| Tarea | Listo cuando |
|---|---|
| `acervo-core::geo` y datos en `resources/geo/` con atribución | Pruebas de ciudades conocidas. |
| Vetado de crates (Rust) | Informe en `docs/seguridad/`. |
| `scripts/fetch-models.py`, `scripts/cargo-cooldown.py` | Hash verificado; lockfile limpio. |
| Ícono SVG, arte de instaladores | En `branding/`. |

## Fase 2: integración (principal)

| Tarea | Listo cuando |
|---|---|
| Fusionar las ramas de las pistas | `cargo test --workspace` y `node --test` en verde. |
| `src-tauri`: comandos, trabajos, protocolo `acervo://`, cola de caras y miniaturas | La app abre, importa, filtra y deshace. |
| Pruebas de punta a punta del núcleo completo (análisis + plan + ejecución + deshacer) | `crates/acervo-core/tests/` en verde. |
| `scripts/mutation-check.sh` | Todas las mutaciones detectadas. |
| Revisión de código | Hallazgos resueltos. |
| Instaladores NSIS y MSI | Se instalan y la app arranca. |
| Verificación manual con archivos reales | `docs/03-verificacion-manual.md` completado. |

## Pista P1: pausa, caché de análisis y registro de actividad (ADR-0017)

| Tarea | Listo cuando |
|---|---|
| `JobControl`: cancelar, pausar entre archivos y destino de registro | Pruebas de pausa, reanudar y cancelar en pausa en verde, con esperas acotadas. |
| Caché persistente del análisis | Plan idéntico con y sin caché; la segunda pasada no lee nada; caché dañada o vieja se descarta. |
| Registro de actividad (archivo por trabajo, lotes de 200 ms, rotación) | Pruebas de lotes, tope y rotación en verde. |
| Interfaz: Pausar/Reanudar, "En pausa", panel "Registro" | `pnpm test` y `pnpm build` en verde. |

## Pista X1: importación en paralelo (ADR-0018)

| Tarea | Listo cuando |
|---|---|
| Hilos por unidad (principal y compañeros) con turnos por disco y diario en transacciones cortas | Resultado idéntico con 1 y 4 hilos; compañero después de su principal; fallas aisladas. |
| Copia propia en bloques de 8 MiB y salvaguarda de una pasada (relectura sin caché + comparación) | El origen nunca se elimina si la copia del disco difiere; pruebas de `hash.rs` y `fs_ops.rs`. |
| Pausa y cancelación entre unidades; cortes a mitad | Diario consistente, recuperación y deshacer devuelven todo; esperas acotadas. |

## Pista V1: reproducción de videos (ADR-0021)

| Tarea | Listo cuando |
|---|---|
| Decisión pura (contenedor, códecs, tamaño, caché) en `acervo-core::video` | Pruebas de decisión, tamaño, rotación y nombres en verde. |
| Sondeo y copia compatible con Media Foundation (`acervo-win::transcode`) | Prueba de integración: MP4, MOV girado y WMV convertidos a H.264 legibles; dañados fallan rápido. |
| Comandos `video_*`, ruta `/proxy/<id>`, caché con tope y modo en segundo plano | Pruebas de `src-tauri` en verde. |
| Visor: estado de reproducción, avance, cancelación y respaldo con la app de Windows | `pnpm test` y `pnpm build` en verde; verificación manual 7. |

## Pista V2: mejorar la calidad de videos (ADR-0022)

| Tarea | Listo cuando |
|---|---|
| Plan puro (tamaños, escalador, mínimo de RTX, estimaciones, nombres) en `acervo-core::enhance` | Pruebas unitarias en verde. |
| Cadena D3D11 con superresolución RTX/Intel, desentrelazado y ruido (`acervo-win::enhance`) | Prueba de integración: sale el tamaño pedido con audio y la superresolución actúa en la RTX. |
| Versión `enhanced` con diario, recuperación y deshacer (`acervo-core::derived`, esquema v5) | `exec_derived` y la prueba de punta a punta en verde; original byte a byte igual. |
| Trabajo largo `video_enhance` y diálogo "Mejorar calidad" en visor y selección | `pnpm test` y `pnpm build` en verde; verificación manual 8. |
| Etapa de modelo ONNX (Real-ESRGAN realesr-general-x4v3) | Pendiente de aprobar la exportación del modelo. |
