//! Respuestas del protocolo `acervo://` (rutas y validación en `protocol.rs`).

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use acervo_core::db::{blob_hash, kind_from_str};
use acervo_core::faces;
use acervo_core::model::{Hash32, MediaKind, RgbImage};
use acervo_core::pipeline::{thumb_path, THUMB_PX};
use acervo_core::platform::Platform;
use rusqlite::OptionalExtension;
use tauri::http::{header, Request, Response, StatusCode};

use crate::protocol::{
    face_crop, native_image_mime, parse_range, parse_route, prune_cache_dir, video_mime, InFlight, Pool, Route, Semaphore,
};
use crate::state::AppState;

/// Decodificaciones grandes (vista previa, resolución completa, caras) a la vez (ADR-0024).
static HEAVY: Semaphore = Semaphore::new(2);

fn in_flight() -> &'static InFlight {
    static F: std::sync::OnceLock<InFlight> = std::sync::OnceLock::new();
    F.get_or_init(InFlight::new)
}

/// Hilos del protocolo: uno para medios grandes (vista previa, completa, caras) y otro para
/// lo liviano (miniaturas y bloques de video), para que una decodificación lenta no frene la
/// grilla.
pub struct Pools {
    media: Pool,
    light: Pool,
}

impl Pools {
    pub fn new() -> Self {
        Self { media: Pool::new("acervo-medios", 4), light: Pool::new("acervo-protocolo", 8) }
    }

    /// Atiende la petición en el grupo que le toca. Siempre responde: un pánico es un 500.
    pub fn dispatch(&self, state: std::sync::Arc<AppState>, req: Request<Vec<u8>>, respond: impl FnOnce(Response<Vec<u8>>) + Send + 'static) {
        let media = matches!(parse_route(req.uri().path()), Some(Route::Preview(_) | Route::Full(_) | Route::Face(_)));
        let job = Box::new(move || {
            let resp = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&state, &req)))
                .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR, "fallo interno"));
            respond(resp);
        });
        if media {
            self.media.submit(job);
        } else {
            self.light.submit(job);
        }
    }
}

impl Default for Pools {
    fn default() -> Self {
        Self::new()
    }
}

/// Tope de la caché de vistas previas.
pub const PREVIEW_CACHE_CAP: u64 = 2 << 30;
pub const PREVIEW_PX: u32 = 2048;
/// Tope de la caché de imágenes a resolución completa (RAW y formatos que WebView2 no muestra).
pub const FULL_CACHE_CAP: u64 = 4 << 30;
/// Lado mayor máximo a resolución completa: protege la memoria ante panorámicas enormes
/// (12000 px de lado son a lo sumo 432 MB en RGB, y hay dos a la vez como mucho).
pub const FULL_MAX_PX: u32 = 12000;
/// Una imagen nativa más pesada que esto no se carga entera en memoria para el zoom: se
/// sirve su versión decodificada en caché.
pub const FULL_NATIVE_MAX_BYTES: u64 = 64 << 20;
pub const FACE_PX: u32 = 160;

fn status(code: StatusCode, msg: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(msg.as_bytes().to_vec())
        .unwrap_or_default()
}

fn jpeg(path: &Path) -> Response<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Response::builder()
            .header(header::CONTENT_TYPE, "image/jpeg")
            .header(header::CACHE_CONTROL, "private, max-age=31536000, immutable")
            .body(bytes)
            .unwrap_or_default(),
        Err(_) => status(StatusCode::NOT_FOUND, "no encontrado"),
    }
}

/// Ítem por id: (ruta relativa, tipo, hash).
pub(crate) fn item(state: &AppState, id: i64) -> Option<(PathBuf, MediaKind, Hash32)> {
    let lib = state.library()?;
    let row: Option<(String, String, Vec<u8>)> = lib
        .db()
        .conn()
        .query_row("SELECT rel_path, kind, hash FROM items WHERE id = ?1 AND pending = 0", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()
        .ok()?;
    let (rel, kind, hash) = row?;
    Some((lib.abs(&rel), kind_from_str(&kind)?, blob_hash(hash)))
}

/// Archivo con ese contenido: un ítem de la biblioteca o un archivo de la importación en
/// revisión.
fn file_with_hash(state: &AppState, hash: &Hash32) -> Option<(PathBuf, MediaKind)> {
    if let Some(lib) = state.library() {
        let row: Option<(String, String)> = lib
            .db()
            .conn()
            .query_row("SELECT rel_path, kind FROM items WHERE hash = ?1 LIMIT 1", [hash.0.to_vec()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()
            .ok()?;
        if let Some((rel, kind)) = row {
            return Some((lib.abs(&rel), kind_from_str(&kind)?));
        }
    }
    let g = state.session();
    let a = g.as_ref()?.analyzed_by_hash(hash)?;
    Some((a.file.path.clone(), a.media_kind()?))
}

fn previews_of(path: &Path, kind: MediaKind) -> Vec<acervo_meta::Preview> {
    if kind == MediaKind::Raw {
        acervo_meta::read_meta(path).map(|m| m.previews).unwrap_or_default()
    } else {
        Vec::new()
    }
}

fn thumb(state: &AppState, hex: &str) -> Response<Vec<u8>> {
    let Some(hash) = Hash32::from_hex(hex) else { return status(StatusCode::BAD_REQUEST, "hash inválido") };
    let out = thumb_path(&state.thumbs_dir(), &hash);
    let _once = (!out.is_file()).then(|| in_flight().enter(format!("thumb/{hex}")));
    if !out.is_file() {
        let Some((path, kind)) = file_with_hash(state, &hash) else {
            return status(StatusCode::NOT_FOUND, "no encontrado");
        };
        if let Err(e) = state.platform.thumbnail(&path, kind, &previews_of(&path, kind), &out, THUMB_PX) {
            return status(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string());
        }
    }
    jpeg(&out)
}

fn preview(state: &AppState, id: i64) -> Response<Vec<u8>> {
    let Some((path, kind, hash)) = item(state, id) else { return status(StatusCode::NOT_FOUND, "no encontrado") };
    let dir = state.previews_dir();
    let out = dir.join(format!("{}.jpg", hash.to_hex()));
    let _once = (!out.is_file()).then(|| in_flight().enter(format!("preview/{}", hash.to_hex())));
    if !out.is_file() {
        let _heavy = HEAVY.acquire();
        let made = match kind {
            MediaKind::Video => state.platform.thumbnail(&path, kind, &[], &out, 1280).map(|_| ()),
            _ => std::fs::create_dir_all(&dir).and_then(|_| {
                let img = state.platform.decode(&path, kind, &previews_of(&path, kind), PREVIEW_PX)?;
                state.platform.encode_jpeg(&img, &out, 88)
            }),
        };
        if let Err(e) = made {
            return status(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string());
        }
        prune_cache_dir(&dir, PREVIEW_CACHE_CAP);
    }
    jpeg(&out)
}

/// Imagen a resolución completa para el zoom del visor. Los formatos que WebView2 muestra se
/// sirven tal cual desde la biblioteca (sin recomprimir); el resto se decodifica completo una
/// vez y se guarda en caché como JPEG de alta calidad.
fn full(state: &AppState, id: i64) -> Response<Vec<u8>> {
    let Some((path, kind, hash)) = item(state, id) else { return status(StatusCode::NOT_FOUND, "no encontrado") };
    if kind == MediaKind::Video {
        return status(StatusCode::NOT_FOUND, "es un video");
    }
    let small_enough = std::fs::metadata(&path).map(|m| m.len() <= FULL_NATIVE_MAX_BYTES).unwrap_or(false);
    if kind == MediaKind::Image && small_enough {
        if let Some(mime) = native_image_mime(&path) {
            return match std::fs::read(&path) {
                Ok(bytes) => Response::builder()
                    .header(header::CONTENT_TYPE, mime)
                    .header(header::CACHE_CONTROL, "no-store")
                    .body(bytes)
                    .unwrap_or_default(),
                Err(_) => status(StatusCode::NOT_FOUND, "no encontrado"),
            };
        }
    }
    let dir = state.cache.join("full");
    let out = dir.join(format!("{}.jpg", hash.to_hex()));
    let _once = (!out.is_file()).then(|| in_flight().enter(format!("full/{}", hash.to_hex())));
    if !out.is_file() {
        let _heavy = HEAVY.acquire();
        let made = std::fs::create_dir_all(&dir).and_then(|_| {
            let img = state.platform.decode(&path, kind, &previews_of(&path, kind), FULL_MAX_PX)?;
            state.platform.encode_jpeg(&img, &out, 92)
        });
        if let Err(e) = made {
            return status(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string());
        }
        prune_cache_dir(&dir, FULL_CACHE_CAP);
    }
    jpeg(&out)
}

/// Guarda en `out` el recorte cuadrado (con margen) de la cara de caja normalizada `bbox`
/// dentro de `img`, reducido a [`FACE_PX`].
pub fn save_face_crop(platform: &dyn Platform, img: &RgbImage, bbox: [f32; 4], out: &Path) -> std::io::Result<()> {
    let (x, y, w, h) = face_crop(img.width, img.height, bbox[0], bbox[1], bbox[2], bbox[3], 0.25)
        .ok_or_else(|| std::io::Error::other("cara fuera de la imagen"))?;
    let mut crop = Vec::with_capacity((w * h * 3) as usize);
    for row in y..y + h {
        let start = ((row * img.width + x) * 3) as usize;
        crop.extend_from_slice(&img.data[start..start + (w * 3) as usize]);
    }
    let crop = RgbImage { width: w, height: h, data: crop };
    let small = faces::resize(&crop, FACE_PX, FACE_PX);
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    platform.encode_jpeg(&small, out, 85)
}

fn face(state: &AppState, id: i64) -> Response<Vec<u8>> {
    let Some(lib) = state.library() else { return status(StatusCode::NOT_FOUND, "no encontrado") };
    let out = state.faces_dir().join(format!("{id}.jpg"));
    let _once = (!out.is_file()).then(|| in_flight().enter(format!("face/{id}")));
    if !out.is_file() {
        let Ok(Some(info)) = lib.db().face_info(id) else { return status(StatusCode::NOT_FOUND, "no encontrado") };
        let _heavy = HEAVY.acquire();
        let path = lib.abs(&info.rel_path);
        let made = (|| -> std::io::Result<()> {
            let img = match (info.kind, info.frame_ms) {
                // Cara de un video: el mismo fotograma de donde salió (ADR-0020).
                (MediaKind::Video, Some(ms)) => state
                    .platform
                    .video_frames(&path, crate::worker::VIDEO_FRAME_PX, 0, &|_| vec![ms])?
                    .into_iter()
                    .next()
                    .map(|f| f.image)
                    .ok_or_else(|| std::io::Error::other("no se pudo leer el fotograma"))?,
                _ => state.platform.decode(&path, info.kind, &previews_of(&path, info.kind), crate::worker::FACES_DECODE_PX)?,
            };
            save_face_crop(&state.platform, &img, [info.x, info.y, info.w, info.h], &out)
        })();
        if let Err(e) = made {
            return status(StatusCode::UNPROCESSABLE_ENTITY, &e.to_string());
        }
    }
    jpeg(&out)
}

fn video(state: &AppState, id: i64, range: Option<&str>) -> Response<Vec<u8>> {
    let Some((path, kind, _)) = item(state, id) else { return status(StatusCode::NOT_FOUND, "no encontrado") };
    if kind != MediaKind::Video {
        return status(StatusCode::NOT_FOUND, "no es un video");
    }
    file_range(&path, video_mime(&path), range)
}

/// Copia compatible de un video (ADR-0021); 404 si todavía no existe.
fn proxy(state: &AppState, id: i64, range: Option<&str>) -> Response<Vec<u8>> {
    let Some((_, kind, hash)) = item(state, id) else { return status(StatusCode::NOT_FOUND, "no encontrado") };
    if kind != MediaKind::Video {
        return status(StatusCode::NOT_FOUND, "no es un video");
    }
    let path = crate::video::proxy_path(&state.videos_dir(), &hash);
    file_range(&path, "video/mp4", range)
}

/// Sirve un rango de bytes de un archivo.
fn file_range(path: &Path, mime: &str, range: Option<&str>) -> Response<Vec<u8>> {
    let Ok(mut f) = std::fs::File::open(path) else { return status(StatusCode::NOT_FOUND, "no encontrado") };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    // Sin encabezado Range se responde igual con el primer bloque (206): un video puede pesar
    // gigas y no se carga entero en memoria.
    let r = match parse_range(Some(range.unwrap_or("bytes=0-")), len) {
        Ok(Some(r)) => r,
        _ => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Vec::new())
                .unwrap_or_default()
        }
    };
    let n = (r.end - r.start + 1) as usize;
    let mut buf = vec![0u8; n];
    if f.seek(SeekFrom::Start(r.start)).and_then(|_| f.read_exact(&mut buf)).is_err() {
        return status(StatusCode::INTERNAL_SERVER_ERROR, "no se pudo leer el video");
    }
    Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_RANGE, format!("bytes {}-{}/{len}", r.start, r.end))
        .header(header::CACHE_CONTROL, "no-store")
        .body(buf)
        .unwrap_or_default()
}

/// Atiende una petición del protocolo.
pub fn handle(state: &AppState, req: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if req.method() != tauri::http::Method::GET {
        return status(StatusCode::METHOD_NOT_ALLOWED, "solo GET");
    }
    match parse_route(req.uri().path()) {
        Some(Route::Thumb(h)) => thumb(state, &h),
        Some(Route::Preview(id)) => preview(state, id),
        Some(Route::Full(id)) => full(state, id),
        Some(Route::Face(id)) => face(state, id),
        Some(Route::Video(id)) => {
            let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
            video(state, id, range)
        }
        Some(Route::Proxy(id)) => {
            let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok());
            proxy(state, id, range)
        }
        None => status(StatusCode::NOT_FOUND, "ruta desconocida"),
    }
}
