//! Caché persistente del análisis (ADR-0017).
//!
//! Guarda, por archivo de origen, lo que el análisis calculó (hash, metadatos, dHash, medidas
//! de la miniatura) para que volver a analizar las mismas carpetas, después de cancelar o de
//! cerrar la app, no relea lo que no cambió. La clave es la ruta normalizada
//! ([`crate::scan::path_key`]) junto con el tamaño y la fecha de modificación: si cualquiera
//! de los tres cambia, el archivo se vuelve a leer.
//!
//! Es solo una optimización del análisis. La ejecución y Eliminar clones siguen verificando
//! cada archivo contra el hash o byte a byte como siempre: un dato viejo en la caché hace
//! fallar la verificación de ese archivo, nunca pasa por bueno.
//!
//! Robustez: SQLite en modo WAL, escrituras por lotes (cada [`BATCH`] resultados o cada
//! [`FLUSH_EVERY`]), de modo que un cierre abrupto pierde a lo sumo el último lote. Un archivo
//! dañado o de un esquema que no se entiende se descarta y se empieza de cero; una versión
//! distinta del motor de análisis vacía las entradas.

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::model::{Analyzed, DateTime, FileClass, Format, Hash32, MediaKind, MediaMeta, SourceFile, Timestamp};
use acervo_meta::{Exposure, Gps, Preview, RawKind, TimeBasis, TimeOrigin};

/// Esquema de la base de la caché.
pub const SCHEMA: i64 = 1;
/// Revisión del análisis: cambiarla invalida todo lo guardado (por ejemplo, si cambia cómo se
/// leen los metadatos o cómo se calcula el dHash). Se combina con la versión del núcleo.
pub const ANALYSIS_REV: u32 = 1;
/// Resultados acumulados antes de escribirlos en una transacción.
pub const BATCH: usize = 256;
/// Tiempo máximo que un resultado espera en memoria antes de escribirse.
pub const FLUSH_EVERY: Duration = Duration::from_secs(5);

fn engine() -> String {
    format!("{}+{}", env!("CARGO_PKG_VERSION"), ANALYSIS_REV)
}

struct Row {
    key: String,
    size: u64,
    mtime: i64,
    hash: Hash32,
    data: String,
}

struct Pending {
    rows: Vec<Row>,
    since: Option<Instant>,
}

pub struct AnalysisCache {
    conn: Mutex<Connection>,
    pending: Mutex<Pending>,
}

impl std::fmt::Debug for AnalysisCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AnalysisCache")
    }
}

fn try_open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    let ok: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if ok != "ok" {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version != 0 && version != SCHEMA {
        return Err(rusqlite::Error::InvalidQuery);
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS entries (
             path  TEXT PRIMARY KEY,
             size  INTEGER NOT NULL,
             mtime INTEGER NOT NULL,
             hash  BLOB NOT NULL,
             data  TEXT NOT NULL
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS info (k TEXT PRIMARY KEY, v TEXT NOT NULL);",
    )?;
    conn.pragma_update(None, "user_version", SCHEMA)?;
    let stored: Option<String> = conn.query_row("SELECT v FROM info WHERE k = 'engine'", [], |r| r.get(0)).optional()?;
    if stored.as_deref() != Some(engine().as_str()) {
        conn.execute("DELETE FROM entries", [])?;
        conn.execute("INSERT OR REPLACE INTO info (k, v) VALUES ('engine', ?1)", [engine()])?;
    }
    Ok(conn)
}

impl AnalysisCache {
    /// Abre (o crea) la caché. Si el archivo está dañado o es de un esquema desconocido, se
    /// descarta y se crea de nuevo: es un archivo propio de la app, solo optimización.
    pub fn open(path: &Path) -> std::io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let conn = match try_open(path) {
            Ok(c) => c,
            Err(_) => {
                for suffix in ["", "-wal", "-shm"] {
                    let mut p = path.as_os_str().to_owned();
                    p.push(suffix);
                    let p = std::path::PathBuf::from(p);
                    if p.exists() {
                        std::fs::remove_file(&p)?;
                    }
                }
                try_open(path).map_err(std::io::Error::other)?
            }
        };
        Ok(Self { conn: Mutex::new(conn), pending: Mutex::new(Pending { rows: Vec::new(), since: None }) })
    }

    /// Resultado guardado para `file` si su ruta, tamaño y fecha de modificación coinciden,
    /// la entrada se puede leer y, si tenía miniatura, la miniatura sigue en `thumbs_dir`.
    /// `content_id` queda en 0 (lo asigna `dedupe`).
    pub fn get(&self, file: &SourceFile, thumbs_dir: &Path) -> Option<Analyzed> {
        let mtime = file.mtime?;
        let key = crate::scan::path_key(&file.path);
        let row: Option<(i64, i64, Vec<u8>, String)> = {
            let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            conn.query_row("SELECT size, mtime, hash, data FROM entries WHERE path = ?1", [&key], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()
            .ok()?
        };
        let (size, m, hash, data) = row?;
        if size as u64 != file.size || m != mtime {
            return None;
        }
        let hash = Hash32(hash.try_into().ok()?);
        let v: Value = serde_json::from_str(&data).ok()?;
        let had_thumb = v.get("thumb")?.as_bool()?;
        if had_thumb && !crate::pipeline::thumb_path(thumbs_dir, &hash).is_file() {
            return None;
        }
        let meta = match v.get("meta")? {
            Value::Null => None,
            m => Some(meta_from_json(m)?),
        };
        let meta_error = opt_str(v.get("meta_error")?)?;
        let dhash = match v.get("dhash")? {
            Value::Null => None,
            d => Some(d.as_u64()?),
        };
        let thumb_dims = match v.get("dims")? {
            Value::Null => None,
            d => {
                let a = d.as_array()?;
                Some((u32::try_from(a.first()?.as_u64()?).ok()?, u32::try_from(a.get(1)?.as_u64()?).ok()?))
            }
        };
        Some(Analyzed {
            file: file.clone(),
            hash,
            meta,
            meta_error,
            sidecar_time: None,
            dhash,
            thumb_dims,
            content_id: 0,
        })
    }

    /// Agrega un resultado. Se escribe en lote; ver [`AnalysisCache::flush`]. Los archivos sin
    /// fecha de modificación no se guardan (no hay cómo saber si cambiaron).
    pub fn put(&self, a: &Analyzed, had_thumb: bool) {
        let Some(mtime) = a.file.mtime else { return };
        let data = json!({
            "meta": a.meta.as_ref().map(meta_to_json).unwrap_or(Value::Null),
            "meta_error": a.meta_error,
            "dhash": a.dhash,
            "dims": a.thumb_dims.map(|(w, h)| json!([w, h])),
            "thumb": had_thumb,
        })
        .to_string();
        let row = Row { key: crate::scan::path_key(&a.file.path), size: a.file.size, mtime, hash: a.hash, data };
        let due = {
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            p.rows.push(row);
            let since = *p.since.get_or_insert_with(Instant::now);
            p.rows.len() >= BATCH || since.elapsed() >= FLUSH_EVERY
        };
        if due {
            let _ = self.flush();
        }
    }

    /// Escribe lo pendiente en una transacción.
    pub fn flush(&self) -> rusqlite::Result<usize> {
        let rows = {
            let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            p.since = None;
            std::mem::take(&mut p.rows)
        };
        if rows.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction()?;
        {
            let mut st = tx.prepare_cached(
                "INSERT OR REPLACE INTO entries (path, size, mtime, hash, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for r in &rows {
                st.execute(params![r.key, r.size as i64, r.mtime, r.hash.0.to_vec(), r.data])?;
            }
        }
        tx.commit()?;
        Ok(rows.len())
    }

    /// Entradas guardadas (para pruebas y diagnóstico).
    pub fn len(&self) -> usize {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for AnalysisCache {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

/// `true` si la caché puede servir a este archivo (medios y compañeros).
pub fn cacheable(f: &SourceFile) -> bool {
    !matches!(f.class, FileClass::Other) && f.mtime.is_some()
}

// ------------------------------------------------------------------ codificación de metadatos

fn opt_str(v: &Value) -> Option<Option<String>> {
    match v {
        Value::Null => Some(None),
        Value::String(s) => Some(Some(s.clone())),
        _ => None,
    }
}

fn opt<T>(v: Option<&Value>, f: impl Fn(&Value) -> Option<T>) -> Option<Option<T>> {
    match v {
        None | Some(Value::Null) => Some(None),
        Some(x) => f(x).map(Some),
    }
}

fn format_str(f: Format) -> String {
    match f {
        Format::Raw(k) => format!(
            "raw:{}",
            match k {
                RawKind::TiffBased => "tiff",
                RawKind::Cr3 => "cr3",
                RawKind::Raf => "raf",
                RawKind::Other => "other",
            }
        ),
        other => format!("{other:?}").to_lowercase(),
    }
}

fn format_from(s: &str) -> Option<Format> {
    Some(match s {
        "jpeg" => Format::Jpeg,
        "png" => Format::Png,
        "gif" => Format::Gif,
        "bmp" => Format::Bmp,
        "tiff" => Format::Tiff,
        "webp" => Format::Webp,
        "heif" => Format::Heif,
        "avif" => Format::Avif,
        "jxl" => Format::Jxl,
        "raw:tiff" => Format::Raw(RawKind::TiffBased),
        "raw:cr3" => Format::Raw(RawKind::Cr3),
        "raw:raf" => Format::Raw(RawKind::Raf),
        "raw:other" => Format::Raw(RawKind::Other),
        "mp4" => Format::Mp4,
        "mts" => Format::Mts,
        "avi" => Format::Avi,
        "mkv" => Format::Mkv,
        "wmv" => Format::Wmv,
        "mpeg" => Format::Mpeg,
        "unknown" => Format::Unknown,
        _ => return None,
    })
}

const ORIGINS: [(TimeOrigin, &str); 8] = [
    (TimeOrigin::ExifOriginal, "exif_original"),
    (TimeOrigin::ExifDigitized, "exif_digitized"),
    (TimeOrigin::ExifModified, "exif_modified"),
    (TimeOrigin::QuickTimeMvhd, "mvhd"),
    (TimeOrigin::AppleCreationDate, "apple"),
    (TimeOrigin::AvchdMdpm, "mdpm"),
    (TimeOrigin::AviIdit, "idit"),
    (TimeOrigin::SonyXml, "sony_xml"),
];

fn ts_to_json(t: &Timestamp) -> Value {
    let d = t.dt;
    json!({
        "dt": [d.year, d.month, d.day, d.hour, d.minute, d.second],
        "utc": t.basis == TimeBasis::Utc,
        "off": t.offset_minutes,
        "sub": t.subsec_ms,
        "origin": ORIGINS.iter().find(|(o, _)| *o == t.origin).map(|(_, s)| *s),
    })
}

fn ts_from_json(v: &Value) -> Option<Timestamp> {
    let a = v.get("dt")?.as_array()?;
    let n = |i: usize| a.get(i).and_then(Value::as_i64);
    let u8_ = |i: usize| n(i).and_then(|x| u8::try_from(x).ok());
    let dt = DateTime {
        year: i32::try_from(n(0)?).ok()?,
        month: u8_(1)?,
        day: u8_(2)?,
        hour: u8_(3)?,
        minute: u8_(4)?,
        second: u8_(5)?,
    };
    let origin_s = v.get("origin")?.as_str()?;
    Some(Timestamp {
        dt,
        basis: if v.get("utc")?.as_bool()? { TimeBasis::Utc } else { TimeBasis::Local },
        offset_minutes: opt(v.get("off"), |x| i16::try_from(x.as_i64()?).ok())?,
        subsec_ms: opt(v.get("sub"), |x| u16::try_from(x.as_u64()?).ok())?,
        origin: ORIGINS.iter().find(|(_, s)| *s == origin_s)?.0,
    })
}

pub(crate) fn meta_to_json(m: &MediaMeta) -> Value {
    let mut o = Map::new();
    o.insert("format".into(), json!(format_str(m.format)));
    o.insert("capture".into(), m.capture.as_ref().map(ts_to_json).unwrap_or(Value::Null));
    o.insert("digitized".into(), m.digitized.as_ref().map(ts_to_json).unwrap_or(Value::Null));
    o.insert("modified".into(), m.modified.as_ref().map(ts_to_json).unwrap_or(Value::Null));
    o.insert("make".into(), json!(m.make));
    o.insert("model".into(), json!(m.model));
    o.insert("serial".into(), json!(m.serial));
    o.insert("lens".into(), json!(m.lens));
    o.insert("software".into(), json!(m.software));
    o.insert("width".into(), json!(m.width));
    o.insert("height".into(), json!(m.height));
    o.insert("orientation".into(), json!(m.orientation));
    o.insert("gps".into(), m.gps.map(|g| json!([g.lat, g.lon, g.alt])).unwrap_or(Value::Null));
    o.insert("duration_ms".into(), json!(m.duration_ms));
    let e = &m.exposure;
    o.insert(
        "exposure".into(),
        json!({
            "iso": e.iso,
            "time": e.exposure_time.map(|(a, b)| json!([a, b])),
            "f": e.f_number,
            "focal": e.focal_mm,
        }),
    );
    o.insert(
        "previews".into(),
        Value::Array(m.previews.iter().map(|p| json!([p.offset, p.len, p.width, p.height])).collect()),
    );
    o.insert("user_comment".into(), json!(m.user_comment));
    Value::Object(o)
}

pub(crate) fn meta_from_json(v: &Value) -> Option<MediaMeta> {
    let s = |k: &str| opt_str(v.get(k).unwrap_or(&Value::Null));
    let u32_ = |x: &Value| u32::try_from(x.as_u64()?).ok();
    let f32_ = |x: &Value| x.as_f64().map(|f| f as f32);
    let e = v.get("exposure")?;
    let previews = v
        .get("previews")?
        .as_array()?
        .iter()
        .map(|p| {
            let a = p.as_array()?;
            Some(Preview {
                offset: a.first()?.as_u64()?,
                len: a.get(1)?.as_u64()?,
                width: opt(a.get(2), u32_)?,
                height: opt(a.get(3), u32_)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(MediaMeta {
        format: format_from(v.get("format")?.as_str()?)?,
        capture: opt(v.get("capture"), ts_from_json)?,
        digitized: opt(v.get("digitized"), ts_from_json)?,
        modified: opt(v.get("modified"), ts_from_json)?,
        make: s("make")?,
        model: s("model")?,
        serial: s("serial")?,
        lens: s("lens")?,
        software: s("software")?,
        width: opt(v.get("width"), u32_)?,
        height: opt(v.get("height"), u32_)?,
        orientation: opt(v.get("orientation"), |x| u16::try_from(x.as_u64()?).ok())?,
        gps: opt(v.get("gps"), |g| {
            let a = g.as_array()?;
            Some(Gps { lat: a.first()?.as_f64()?, lon: a.get(1)?.as_f64()?, alt: opt(a.get(2), Value::as_f64)? })
        })?,
        duration_ms: opt(v.get("duration_ms"), Value::as_u64)?,
        exposure: Exposure {
            iso: opt(e.get("iso"), u32_)?,
            exposure_time: opt(e.get("time"), |t| {
                let a = t.as_array()?;
                Some((u32_(a.first()?)?, u32_(a.get(1)?)?))
            })?,
            f_number: opt(e.get("f"), f32_)?,
            focal_mm: opt(e.get("focal"), f32_)?,
        },
        previews,
        user_comment: s("user_comment")?,
    })
}

/// Tipo de medio que el análisis le daría a un resultado (para buscar el XML de Sony).
pub(crate) fn is_video(a: &Analyzed) -> bool {
    a.media_kind() == Some(MediaKind::Video) && matches!(a.file.class, FileClass::Media(_))
}

#[cfg(test)]
mod tests;
