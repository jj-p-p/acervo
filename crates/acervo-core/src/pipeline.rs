//! Análisis de los archivos escaneados (docs/01-arquitectura.md, pasos 2 a 4).
//!
//! Solo lectura sobre los orígenes: hash, metadatos y miniatura. Lo único que se escribe son
//! las miniaturas en la caché (`thumbs_dir`), direccionadas por hash de contenido.
//!
//! Organización para que el disco sea el único límite:
//! - **Lectores por disco físico.** Los archivos se agrupan por disco (`FsOps::device_key`) y
//!   cada disco tiene sus propios lectores, todos en paralelo: uno solo en un disco mecánico
//!   (dos lectores a la vez obligan al cabezal a saltar y rinden menos que uno) y varios en un
//!   SSD. Cada lector recorre sus archivos en orden de ruta, que aproxima el orden físico.
//! - **Lectura única.** Los archivos de hasta [`READ_ONCE_MAX`] se leen enteros una sola vez;
//!   de ese búfer salen el hash, los metadatos y la miniatura. Los mayores (videos) los
//!   hashea el lector en streaming y el resto va por ruta.
//! - **Hilos de CPU aparte.** Los lectores solo leen; hash, metadatos, decodificación y dHash
//!   los hace un grupo de hilos de CPU. La memoria en vuelo está acotada
//!   ([`DEFAULT_IN_FLIGHT`]): un lector espera si los hilos de CPU no dan abasto.
//! - **Determinismo.** Cada resultado se guarda en la posición de su archivo de entrada: el
//!   orden de llegada no influye en nada.
//! - **Pausa y caché (ADR-0017).** Lectores e hilos de CPU respetan la pausa entre archivos.
//!   Con una [`AnalysisCache`], los archivos cuya ruta, tamaño y fecha coinciden se toman de
//!   ella sin leerlos, y cada resultado nuevo se guarda allí a medida que sale.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::Duration;

use crate::analysis_cache::{self, AnalysisCache};
use crate::model::{Analyzed, Cancel, FileClass, Hash32, LibraryIndex, MediaKind, NearGroup, Progress, SourceFile};
use crate::platform::{FsOps, Platform};

/// Lado mayor de las miniaturas de la caché.
pub const THUMB_PX: u32 = 320;
/// Lado mayor al releer una miniatura existente solo para el dHash.
const REREAD_PX: u32 = 64;
/// Archivos hasta este tamaño se leen enteros a memoria una sola vez.
pub const READ_ONCE_MAX: u64 = 256 * 1024 * 1024;
/// Tope por defecto de bytes leídos y todavía no procesados.
pub const DEFAULT_IN_FLIGHT: u64 = 512 * 1024 * 1024;
/// Lectores por disco sin penalización por búsqueda (SSD).
pub const SSD_READERS: usize = 4;
/// Lectores por disco mecánico o desconocido.
pub const HDD_READERS: usize = 1;

pub struct AnalyzeContext<'a> {
    pub platform: &'a dyn Platform,
    pub fs: &'a dyn FsOps,
    pub library: &'a LibraryIndex,
    pub library_root: &'a Path,
    pub thumbs_dir: &'a Path,
    /// Hilos de CPU (hash, metadatos, miniaturas). 0 = automático: núcleos lógicos menos
    /// dos, mínimo dos.
    pub threads: usize,
    /// Tope de bytes leídos a memoria y todavía no procesados. 0 = [`DEFAULT_IN_FLIGHT`].
    pub max_in_flight: u64,
    /// Caché persistente del análisis, si hay (ADR-0017).
    pub cache: Option<&'a AnalysisCache>,
}

#[derive(Debug, Default)]
pub struct Analysis {
    /// Medios y compañeros analizados, en el orden recibido (sin los que fallaron).
    pub analyzed: Vec<Analyzed>,
    /// Archivos que no son medios ni compañeros.
    pub others: Vec<SourceFile>,
    /// Archivos que no se pudieron leer y fallos de comparación.
    pub errors: Vec<(PathBuf, String)>,
    pub near_groups: Vec<NearGroup>,
    pub library_items_by_content: HashMap<u32, i64>,
    /// `true` si se canceló: el análisis está incompleto y no debe usarse para un plan.
    pub cancelled: bool,
}

/// Escritura atómica para las plataformas falsas de las pruebas: como la real, nunca deja ver
/// una miniatura a medio escribir a otro hilo.
#[cfg(test)]
pub(crate) fn write_atomic_for_tests(out: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = out.with_extension(format!("tmp{n}"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, out)
}

/// Ruta de la miniatura en caché: `<thumbs>/<2 primeros hex>/<hash>.jpg`.
pub fn thumb_path(thumbs_dir: &Path, hash: &Hash32) -> PathBuf {
    let hex = hash.to_hex();
    thumbs_dir.join(&hex[..2]).join(format!("{hex}.jpg"))
}

/// XML compañero de Sony (`C0001.MP4` → `C0001M01.XML` en la misma carpeta).
fn sony_xml_for(path: &Path) -> Option<PathBuf> {
    let stem = path.file_stem()?.to_str()?;
    let xml = path.with_file_name(format!("{stem}M01.XML"));
    xml.is_file().then_some(xml)
}

/// Hilos de CPU efectivos.
pub fn cpu_threads(requested: usize) -> usize {
    if requested > 0 {
        return requested;
    }
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).saturating_sub(2).max(2)
}

/// Lo que el lector entrega a los hilos de CPU.
enum Payload {
    /// Contenido completo en memoria.
    Bytes(Vec<u8>),
    /// Archivo grande: el lector ya calculó el hash en streaming; lo demás va por ruta.
    Streamed(Hash32),
}

struct Item {
    index: usize,
    payload: Result<Payload, String>,
    /// Bytes reservados en el presupuesto, a devolver al terminar.
    reserved: u64,
}

/// Presupuesto de memoria en vuelo. Una reserva mayor que el tope pasa si no hay nada más
/// reservado, para que un archivo grande nunca quede esperando para siempre.
struct Budget {
    cap: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

impl Budget {
    fn new(cap: u64) -> Self {
        Self { cap, used: Mutex::new(0), freed: Condvar::new() }
    }

    /// Reserva `n` bytes; devuelve `false` si se canceló mientras esperaba.
    fn acquire(&self, n: u64, cancel: &Cancel) -> bool {
        let mut used = self.used.lock().unwrap();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            if *used == 0 || *used + n <= self.cap {
                *used += n;
                return true;
            }
            used = self.freed.wait_timeout(used, Duration::from_millis(50)).unwrap().0;
        }
    }

    fn release(&self, n: u64) {
        if n == 0 {
            return;
        }
        *self.used.lock().unwrap() -= n;
        self.freed.notify_all();
    }

    #[cfg(test)]
    fn used(&self) -> u64 {
        *self.used.lock().unwrap()
    }
}

/// Reserva del presupuesto que se devuelve al soltarse, también ante un pánico (ADR-0024).
struct Reserved<'a>(&'a Budget, u64);

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        self.0.release(self.1);
    }
}

/// Un grupo de lectura: los archivos de un disco, en orden de ruta, y cuántos lectores.
#[derive(Debug, PartialEq, Eq)]
struct DiskGroup {
    key: String,
    readers: usize,
    /// Índices en el vector de trabajo.
    files: Vec<usize>,
}

/// Agrupa por disco físico. La identidad del disco se consulta una vez por carpeta.
fn disk_groups(work: &[SourceFile], fs: &dyn FsOps) -> Vec<DiskGroup> {
    let mut by_dir: HashMap<PathBuf, (String, bool)> = HashMap::new();
    let mut groups: Vec<DiskGroup> = Vec::new();
    let mut pos: HashMap<String, usize> = HashMap::new();
    for (i, f) in work.iter().enumerate() {
        let dir = f.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let (key, rotational) = by_dir
            .entry(dir)
            .or_insert_with_key(|d| {
                let key = fs.device_key(d).unwrap_or_else(|| drive_of(d));
                // Desconocido cuenta como mecánico: un lector nunca rinde peor que varios.
                (key, fs.is_rotational(d).unwrap_or(true))
            })
            .clone();
        let g = *pos.entry(key.clone()).or_insert_with(|| {
            groups.push(DiskGroup {
                key: key.clone(),
                readers: if rotational { HDD_READERS } else { SSD_READERS },
                files: Vec::new(),
            });
            groups.len() - 1
        });
        groups[g].files.push(i);
    }
    for g in &mut groups {
        g.files.sort_by_cached_key(|&i| crate::scan::path_key(&work[i].path));
    }
    groups.sort_by(|a, b| a.key.cmp(&b.key));
    groups
}

/// Unidad de una ruta (`c:`), o la ruta entera en minúsculas si no tiene.
pub(crate) fn drive_of(p: &Path) -> String {
    match p.components().next() {
        Some(std::path::Component::Prefix(pre)) => pre.as_os_str().to_string_lossy().to_lowercase(),
        _ => String::from("?"),
    }
}

/// Lee un archivo para el análisis: entero si es chico, hasheado en streaming si no.
fn read_payload(path: &Path, size: u64, fs: &dyn FsOps) -> Result<Payload, String> {
    if size <= READ_ONCE_MAX {
        fs.read_all(path).map(Payload::Bytes).map_err(|e| e.to_string())
    } else {
        fs.hash_file(path).map(Payload::Streamed).map_err(|e| e.to_string())
    }
}

/// Procesa un archivo ya leído: hash, metadatos, XML de Sony, miniatura y dHash.
fn process(file: SourceFile, payload: Payload, ctx: &AnalyzeContext) -> Analyzed {
    let (hash, bytes) = match payload {
        Payload::Bytes(b) => (crate::hash::hash_bytes(&b), Some(b)),
        Payload::Streamed(h) => (h, None),
    };
    let mut a = Analyzed {
        hash,
        meta: None,
        meta_error: None,
        sidecar_time: None,
        dhash: None,
        thumb_dims: None,
        content_id: 0,
        file,
    };
    if !matches!(a.file.class, FileClass::Media(_)) {
        return a;
    }
    // La misma extensión que usaría `read_meta` con la ruta.
    let ext = a.file.path.extension().and_then(|e| e.to_str()).unwrap_or("").to_string();
    let meta = match &bytes {
        Some(b) => acervo_meta::read_meta_from(Cursor::new(b.as_slice()), &ext),
        None => acervo_meta::read_meta(&a.file.path),
    };
    match meta {
        Ok(m) => a.meta = Some(m),
        Err(e) => a.meta_error = Some(e.to_string()),
    }
    let kind = a.media_kind();
    if kind == Some(MediaKind::Video) {
        a.sidecar_time = sony_xml_for(&a.file.path).and_then(|x| acervo_meta::read_sony_xml(&x));
    }
    if let Some(kind) = kind {
        let out = thumb_path(ctx.thumbs_dir, &a.hash);
        let img = if out.is_file() {
            ctx.platform.decode(&out, MediaKind::Image, &[], REREAD_PX)
        } else if let Some(b) = &bytes {
            ctx.platform.thumbnail_from_bytes(b, &a.file.path, kind, a.meta.as_ref(), &out, THUMB_PX)
        } else {
            let previews = a.meta.as_ref().map(|m| m.previews.as_slice()).unwrap_or(&[]);
            ctx.platform.thumbnail(&a.file.path, kind, previews, &out, THUMB_PX)
        };
        // Una miniatura fallida no impide importar: solo deja al archivo sin dHash.
        if let Ok(img) = img {
            if kind != MediaKind::Video && img.width > 0 && img.height > 0 {
                a.dhash = Some(crate::phash::dhash(&img));
                a.thumb_dims = Some((img.width, img.height));
            }
        }
    }
    a
}

/// "1.5 GB" aproximado, para el registro.
pub(crate) fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Avance serializado: los eventos salen en orden y los contadores nunca retroceden.
struct Tally {
    done: u64,
    bytes: u64,
}

/// Analiza en paralelo, confirma duplicados byte a byte y agrupa parecidas.
pub fn analyze(
    files: Vec<SourceFile>,
    ctx: &AnalyzeContext,
    progress: &(dyn Fn(Progress) + Sync),
    cancel: &Cancel,
) -> Analysis {
    let mut out = Analysis::default();
    let mut work = Vec::new();
    for f in files {
        if matches!(f.class, FileClass::Other) {
            out.others.push(f);
        } else {
            work.push(f);
        }
    }
    let bytes_all: u64 = work.iter().map(|f| f.size).sum();
    cancel.info(&format!(
        "Análisis: {} archivos de medios y compañeros ({}), {} otros archivos",
        work.len(),
        human_bytes(bytes_all),
        out.others.len()
    ));
    // Caché: lo que no cambió no se lee. Los totales del avance cuentan solo lo que se lee,
    // para que el tiempo restante mida trabajo de verdad.
    let mut cached: Vec<Option<Analyzed>> = (0..work.len()).map(|_| None).collect();
    if let Some(cache) = ctx.cache {
        for (i, f) in work.iter().enumerate() {
            if !analysis_cache::cacheable(f) {
                continue;
            }
            if let Some(mut a) = cache.get(f, ctx.thumbs_dir) {
                if analysis_cache::is_video(&a) {
                    a.sidecar_time = sony_xml_for(&a.file.path).and_then(|x| acervo_meta::read_sony_xml(&x));
                }
                cached[i] = Some(a);
            }
        }
        let hits = cached.iter().filter(|c| c.is_some()).count();
        if hits > 0 {
            cancel.info(&format!("{hits} archivos tomados de la caché de análisis, sin releerlos"));
        }
    }
    let total = cached.iter().filter(|c| c.is_none()).count() as u64;
    let bytes_total: u64 = work.iter().zip(&cached).filter(|(_, c)| c.is_none()).map(|(f, _)| f.size).sum();
    let mut groups = disk_groups(&work, ctx.fs);
    for g in &mut groups {
        g.files.retain(|&i| cached[i].is_none());
    }
    groups.retain(|g| !g.files.is_empty());
    for g in &groups {
        let n = g.readers.max(1);
        cancel.info(&format!(
            "Disco {}: {} archivos por leer con {n} {}",
            g.key,
            g.files.len(),
            if n == 1 { "lector" } else { "lectores" }
        ));
    }
    let budget = Budget::new(if ctx.max_in_flight == 0 { DEFAULT_IN_FLIGHT } else { ctx.max_in_flight });
    let slots: Vec<Mutex<Option<SourceFile>>> = work.into_iter().map(|f| Mutex::new(Some(f))).collect();
    type Slot = Mutex<Option<Result<Analyzed, (PathBuf, String)>>>;
    let results: Vec<Slot> = cached.into_iter().map(|c| Mutex::new(c.map(Ok))).collect();
    let tally = Mutex::new(Tally { done: 0, bytes: 0 });
    let (tx, rx) = mpsc::channel::<Item>();
    let rx = Mutex::new(rx);

    std::thread::scope(|s| {
        for g in &groups {
            let next = std::sync::Arc::new(AtomicUsize::new(0));
            for _ in 0..g.readers.max(1) {
                let tx = tx.clone();
                let next = next.clone();
                let (slots, budget) = (&slots, &budget);
                s.spawn(move || loop {
                    // Pausa entre archivos; cancelar la interrumpe.
                    if !cancel.wait_if_paused() {
                        break;
                    }
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&index) = g.files.get(k) else { break };
                    let (size, path) = {
                        let slot = slots[index].lock().unwrap();
                        let f = slot.as_ref().expect("el lector ve el archivo antes que la CPU");
                        (f.size, f.path.clone())
                    };
                    let reserved = if size <= READ_ONCE_MAX { size } else { 0 };
                    if !budget.acquire(reserved, cancel) {
                        break;
                    }
                    let payload = read_payload(&path, size, ctx.fs);
                    if tx.send(Item { index, payload, reserved }).is_err() {
                        budget.release(reserved);
                        break;
                    }
                });
            }
        }
        drop(tx);

        for _ in 0..cpu_threads(ctx.threads) {
            let (slots, results, budget, tally, rx) = (&slots, &results, &budget, &tally, &rx);
            s.spawn(move || loop {
                let item = match rx.lock().unwrap().recv() {
                    Ok(item) => item,
                    Err(_) => break,
                };
                let reserved = Reserved(budget, item.reserved);
                let file = slots[item.index].lock().unwrap().take().expect("cada archivo se procesa una vez");
                if !cancel.wait_if_paused() {
                    // Se vacía la cola sin procesar para que los lectores terminen.
                    continue;
                }
                let (size, detail) = (file.size, file.path.to_string_lossy().into_owned());
                let path = file.path.clone();
                let r = match item.payload {
                    // Un pánico con un archivo (un códec, un formato raro) es un error de ese
                    // archivo, no el fin del análisis (ADR-0024).
                    Ok(p) => match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process(file, p, ctx))) {
                        Ok(a) => {
                            if let Some(cache) = ctx.cache {
                                let had_thumb = matches!(a.file.class, FileClass::Media(_))
                                    && a.media_kind().is_some()
                                    && thumb_path(ctx.thumbs_dir, &a.hash).is_file();
                                cache.put(&a, had_thumb);
                            }
                            match &a.meta_error {
                                Some(e) => cancel.warn(&format!("Sin metadatos legibles en {detail}: {e}")),
                                None => cancel.info(&format!("Analizado {detail}")),
                            }
                            Ok(a)
                        }
                        Err(_) => {
                            let e = "fallo interno al analizar el archivo".to_string();
                            cancel.error(&format!("No se pudo analizar {detail}: {e}"));
                            Err((path, e))
                        }
                    },
                    Err(e) => {
                        cancel.error(&format!("No se pudo leer {detail}: {e}"));
                        Err((path, e))
                    }
                };
                drop(reserved);
                *results[item.index].lock().unwrap() = Some(r);
                let mut t = tally.lock().unwrap();
                t.done += 1;
                t.bytes += size;
                progress(Progress {
                    stage: "analyze",
                    done: t.done,
                    total,
                    detail: Some(detail),
                    bytes_done: t.bytes,
                    bytes_total,
                });
            });
        }
    });

    if let Some(cache) = ctx.cache {
        if let Err(e) = cache.flush() {
            cancel.warn(&format!("No se pudo guardar la caché de análisis: {e}"));
        }
    }
    for r in results {
        match r.into_inner().unwrap() {
            Some(Ok(a)) => out.analyzed.push(a),
            Some(Err(e)) => out.errors.push(e),
            None => {}
        }
    }
    if cancel.load(Ordering::Relaxed) {
        out.cancelled = true;
        cancel.warn(&format!("Análisis cancelado con {} archivos analizados", out.analyzed.len()));
        return out;
    }

    progress(Progress { stage: "dedupe", done: 0, total: 1, ..Default::default() });
    let dedupe_progress = |p: crate::dedupe::ConfirmProgress| {
        progress(Progress {
            stage: "dedupe",
            done: p.groups_done,
            total: p.groups_total.max(1),
            bytes_done: p.bytes_done,
            bytes_total: p.bytes_total,
            ..Default::default()
        })
    };
    match crate::dedupe::confirm_par(
        &mut out.analyzed,
        ctx.library,
        ctx.library_root,
        ctx.fs,
        0,
        &dedupe_progress,
        &|| cancel.is_cancelled(),
    ) {
        Ok(Some(r)) => {
            out.library_items_by_content = r.library_items_by_content;
            out.errors.extend(r.errors);
        }
        Ok(None) => {
            out.cancelled = true;
            cancel.warn("Análisis cancelado durante la comparación byte a byte");
            return out;
        }
        Err(e) => out.errors.push((ctx.library_root.to_path_buf(), e.to_string())),
    }
    {
        let mut per: HashMap<u32, usize> = HashMap::new();
        for a in &out.analyzed {
            *per.entry(a.content_id).or_default() += 1;
        }
        let repeated: usize = per.values().filter(|&&n| n > 1).map(|n| n - 1).sum();
        cancel.info(&format!(
            "Comparación byte a byte: {repeated} copias idénticas dentro del lote, {} contenidos ya en la biblioteca",
            out.library_items_by_content.len()
        ));
    }

    progress(Progress { stage: "near", done: 0, total: 1, ..Default::default() });
    let near_progress = |d: u64, t: u64| progress(Progress { stage: "near", done: d, total: t.max(1), ..Default::default() });
    match crate::phash::near_groups_par(&out.analyzed, ctx.threads, &near_progress, &|| cancel.is_cancelled()) {
        Some((groups, _)) => out.near_groups = groups,
        None => {
            out.cancelled = true;
            return out;
        }
    }
    cancel.info(&format!("{} grupos de fotos parecidas para revisar", out.near_groups.len()));
    for (p, e) in &out.errors {
        cancel.error(&format!("Problema con {}: {e}", p.display()));
    }
    progress(Progress { stage: "near", done: 1, total: 1, ..Default::default() });
    out
}

#[cfg(test)]
mod io_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DateTime, RgbImage};
    use crate::platform::StdFs;
    use acervo_meta::Preview;
    use std::io;

    /// `Platform` falso: la "miniatura" es una imagen 8x6 cuyo contenido depende de los bytes
    /// del archivo, y la escribe en la caché como un archivo cualquiera.
    struct FakePlatform {
        thumbs: AtomicUsize,
        decodes: AtomicUsize,
        fail_on: Option<String>,
    }

    fn fake_image(seed: u8) -> RgbImage {
        let mut data = Vec::new();
        for y in 0..6u8 {
            for x in 0..8u8 {
                let v = seed.wrapping_mul(31).wrapping_add(x * 20).wrapping_add(y * 3);
                data.extend_from_slice(&[v, v, v]);
            }
        }
        RgbImage { width: 8, height: 6, data }
    }

    impl Platform for FakePlatform {
        fn utc_to_local(&self, unix: i64) -> DateTime {
            DateTime::from_unix(unix)
        }
        fn thumbnail(&self, path: &Path, _: MediaKind, _: &[Preview], out: &Path, _: u32) -> io::Result<RgbImage> {
            if self.fail_on.as_deref().is_some_and(|f| path.to_string_lossy().contains(f)) {
                return Err(io::Error::other("códec no disponible"));
            }
            self.thumbs.fetch_add(1, Ordering::SeqCst);
            let seed = std::fs::read(path)?.first().copied().unwrap_or(0);
            std::fs::create_dir_all(out.parent().unwrap())?;
            crate::pipeline::write_atomic_for_tests(out, &[seed])?;
            Ok(fake_image(seed))
        }
        fn decode(&self, path: &Path, _: MediaKind, _: &[Preview], _: u32) -> io::Result<RgbImage> {
            self.decodes.fetch_add(1, Ordering::SeqCst);
            let seed = std::fs::read(path)?[0];
            Ok(fake_image(seed))
        }
        fn encode_jpeg(&self, _: &RgbImage, _: &Path, _: u8) -> io::Result<()> {
            Ok(())
        }
    }

    fn platform() -> FakePlatform {
        FakePlatform { thumbs: AtomicUsize::new(0), decodes: AtomicUsize::new(0), fail_on: None }
    }

    fn src(path: &Path) -> SourceFile {
        let ext = path.extension().unwrap().to_str().unwrap().to_ascii_lowercase();
        let meta = std::fs::metadata(path).unwrap();
        SourceFile { path: path.to_path_buf(), size: meta.len(), mtime: Some(0), class: crate::scan::classify(&ext), ext }
    }

    fn write(dir: &Path, rel: &str, data: &[u8]) -> PathBuf {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    fn run(files: Vec<SourceFile>, plat: &FakePlatform, thumbs: &Path, threads: usize, cancel: &Cancel) -> Analysis {
        let lib = LibraryIndex::default();
        let ctx = AnalyzeContext {
            platform: plat,
            fs: &StdFs,
            library: &lib,
            library_root: Path::new("Z:/no-existe"),
            thumbs_dir: thumbs,
            threads,
            max_in_flight: 0,
            cache: None,
        };
        analyze(files, &ctx, &|_| {}, cancel)
    }

    #[test]
    fn analyzes_in_parallel_dedupes_and_keeps_order() {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("src");
        let thumbs = t.path().join("thumbs");
        let mut files = Vec::new();
        for i in 0..40u8 {
            files.push(src(&write(&s, &format!("d{}/f{i:02}.jpg", i % 3), &[i % 10, 1, 2, 3])));
        }
        files.push(src(&write(&s, "x/notas.txt", b"hola")));
        files.push(src(&write(&s, "x/a.xmp", b"<x/>")));
        let plat = platform();
        let a = run(files.clone(), &plat, &thumbs, 4, &Cancel::new(false));
        assert!(!a.cancelled);
        assert_eq!(a.others.len(), 1);
        assert_eq!(a.analyzed.len(), 41);
        assert!(a.errors.is_empty(), "{:?}", a.errors);
        // Orden de entrada preservado.
        let expected: Vec<&PathBuf> = files.iter().filter(|f| f.ext != "txt").map(|f| &f.path).collect();
        let got: Vec<&PathBuf> = a.analyzed.iter().map(|x| &x.file.path).collect();
        assert_eq!(got, expected);
        // Diez contenidos distintos repetidos: mismo content_id entre copias.
        let mut ids: Vec<u32> = a.analyzed.iter().filter(|x| x.file.ext == "jpg").map(|x| x.content_id).collect();
        assert_eq!(a.analyzed[0].content_id, a.analyzed[10].content_id);
        assert_ne!(a.analyzed[0].content_id, a.analyzed[1].content_id);
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 10);
        // Miniaturas por contenido, en la caché por hash, y dHash calculado.
        for x in a.analyzed.iter().filter(|x| x.file.ext == "jpg") {
            assert!(thumb_path(&thumbs, &x.hash).is_file());
            assert_eq!(x.thumb_dims, Some((8, 6)));
            assert!(x.dhash.is_some());
        }
        // El compañero no tiene miniatura ni metadatos.
        let xmp = a.analyzed.iter().find(|x| x.file.ext == "xmp").unwrap();
        assert!(xmp.dhash.is_none() && xmp.meta.is_none() && xmp.meta_error.is_none());
        // Segunda pasada: reutiliza la caché en vez de regenerar.
        let plat2 = platform();
        let b = run(files, &plat2, &thumbs, 2, &Cancel::new(false));
        assert_eq!(plat2.thumbs.load(Ordering::SeqCst), 0);
        assert_eq!(plat2.decodes.load(Ordering::SeqCst), 40);
        assert_eq!(b.analyzed[5].dhash, a.analyzed[5].dhash);
    }

    #[test]
    fn unreadable_files_and_thumbnail_failures_do_not_abort() {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("src");
        let ok = src(&write(&s, "a.jpg", &[1]));
        let bad_codec = src(&write(&s, "raro.arw", &[2]));
        let mut gone = src(&write(&s, "borrado.jpg", &[3]));
        gone.path = s.join("no-existe.jpg");
        let mut plat = platform();
        plat.fail_on = Some("raro".into());
        let a = run(vec![ok, bad_codec, gone], &plat, &t.path().join("th"), 2, &Cancel::new(false));
        assert_eq!(a.analyzed.len(), 2);
        assert_eq!(a.errors.len(), 1);
        assert!(a.errors[0].0.ends_with("no-existe.jpg"));
        let raw = a.analyzed.iter().find(|x| x.file.ext == "arw").unwrap();
        assert!(raw.dhash.is_none());
        // `acervo-meta` no reconoce estos bytes: queda el error, pero se analizó igual.
        assert!(raw.meta.is_none() && raw.meta_error.is_some());
    }

    #[test]
    fn sony_xml_sidecar_is_looked_up_for_videos() {
        let t = tempfile::tempdir().unwrap();
        let s = t.path().join("CLIP");
        write(&s, "C0001M01.XML", br#"<CreationDate value="2016-07-02T10:11:12+01:00"/>"#);
        let v = src(&write(&s, "C0001.MP4", &[9]));
        assert_eq!(sony_xml_for(&v.path), Some(s.join("C0001M01.XML")));
        let other = src(&write(&s, "C0002.MP4", &[8]));
        assert_eq!(sony_xml_for(&other.path), None);
        // La lectura misma la hace acervo-meta (pista A); aquí solo se comprueba que no falla.
        let a = run(vec![v], &platform(), &t.path().join("th"), 1, &Cancel::new(false));
        assert_eq!(a.analyzed.len(), 1);
    }

    #[test]
    fn cancel_marks_analysis_incomplete() {
        let t = tempfile::tempdir().unwrap();
        let f = src(&write(t.path(), "a.jpg", &[1]));
        let a = run(vec![f], &platform(), &t.path().join("th"), 2, &Cancel::new(true));
        assert!(a.cancelled);
        assert!(a.analyzed.is_empty());
    }

    #[test]
    fn near_groups_are_computed() {
        let t = tempfile::tempdir().unwrap();
        // Semillas 10 y 11 dan imágenes casi iguales en el doble.
        let f1 = src(&write(t.path(), "a.jpg", &[10, 0]));
        let f2 = src(&write(t.path(), "b.jpg", &[10, 1]));
        let a = run(vec![f1, f2], &platform(), &t.path().join("th"), 1, &Cancel::new(false));
        assert_eq!(a.near_groups.len(), 1);
        assert_eq!(a.near_groups[0].members, vec![0, 1]);
    }

    #[test]
    fn thumb_path_layout() {
        let h = Hash32([0xAB; 32]);
        let p = thumb_path(Path::new("C:/cache"), &h);
        assert_eq!(p, Path::new("C:/cache").join("ab").join(format!("{}.jpg", h.to_hex())));
    }
}
