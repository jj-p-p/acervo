//! Analysis of the scanned files (docs/01-arquitectura.md, steps 2 to 4).
//!
//! Read-only on the sources: hash, metadata and thumbnail. The only things written are
//! the thumbnails in the cache (`thumbs_dir`), addressed by content hash.
//!
//! Organization so that the disk is the only limit:
//! - **Readers per physical disk.** Files are grouped by disk (`FsOps::device_key`) and
//!   each disk has its own readers, all in parallel: a single one on a mechanical disk
//!   (two readers at once force the head to jump and perform worse than one) and several on an
//!   SSD. Each reader walks its files in path order, which approximates physical order.
//! - **Single read.** Files up to [`READ_ONCE_MAX`] are read whole just once;
//!   the hash, metadata and thumbnail come from that buffer. Larger ones (videos) are
//!   hashed by the reader in streaming and the rest goes by path.
//! - **Separate CPU threads.** Readers only read; hash, metadata, decoding and dHash
//!   are done by a pool of CPU threads. In-flight memory is bounded
//!   ([`DEFAULT_IN_FLIGHT`]): a reader waits if the CPU threads cannot keep up.
//! - **Determinism.** Each result is stored at the position of its input file: the
//!   order of arrival has no influence.
//! - **Pause and cache (ADR-0017).** Readers and CPU threads honor the pause between files.
//!   With an [`AnalysisCache`], files whose path, size and date match are taken from
//!   it without reading them, and each new result is saved there as it comes out.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Condvar, Mutex};
use std::time::Duration;

use crate::analysis_cache::{self, AnalysisCache};
use crate::model::{Analyzed, Cancel, FileClass, Hash32, LibraryIndex, MediaKind, NearGroup, Progress, SourceFile};
use crate::platform::{FsOps, Platform};

/// Long side of the cache thumbnails.
pub const THUMB_PX: u32 = 320;
/// Long side when rereading an existing thumbnail only for the dHash.
const REREAD_PX: u32 = 64;
/// Files up to this size are read whole into memory just once.
pub const READ_ONCE_MAX: u64 = 256 * 1024 * 1024;
/// Default cap on bytes read and not yet processed.
pub const DEFAULT_IN_FLIGHT: u64 = 512 * 1024 * 1024;
/// Readers per disk with no seek penalty (SSD).
pub const SSD_READERS: usize = 4;
/// Readers per mechanical or unknown disk.
pub const HDD_READERS: usize = 1;

pub struct AnalyzeContext<'a> {
    pub platform: &'a dyn Platform,
    pub fs: &'a dyn FsOps,
    pub library: &'a LibraryIndex,
    pub library_root: &'a Path,
    pub thumbs_dir: &'a Path,
    /// CPU threads (hash, metadata, thumbnails). 0 = automatic: logical cores minus
    /// two, minimum two.
    pub threads: usize,
    /// Cap on bytes read into memory and not yet processed. 0 = [`DEFAULT_IN_FLIGHT`].
    pub max_in_flight: u64,
    /// Persistent analysis cache, if any (ADR-0017).
    pub cache: Option<&'a AnalysisCache>,
}

#[derive(Debug, Default)]
pub struct Analysis {
    /// Media and companions analyzed, in the order received (excluding those that failed).
    pub analyzed: Vec<Analyzed>,
    /// Files that are neither media nor companions.
    pub others: Vec<SourceFile>,
    /// Files that could not be read and comparison failures.
    pub errors: Vec<(PathBuf, String)>,
    pub near_groups: Vec<NearGroup>,
    pub library_items_by_content: HashMap<u32, i64>,
    /// `true` if cancelled: the analysis is incomplete and must not be used for a plan.
    pub cancelled: bool,
}

/// Atomic write for the fake platforms of the tests: like the real one, it never lets another thread see
/// a half-written thumbnail.
#[cfg(test)]
pub(crate) fn write_atomic_for_tests(out: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = out.with_extension(format!("tmp{n}"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, out)
}

/// Path of the cached thumbnail: `<thumbs>/<first 2 hex>/<hash>.jpg`.
pub fn thumb_path(thumbs_dir: &Path, hash: &Hash32) -> PathBuf {
    let hex = hash.to_hex();
    thumbs_dir.join(&hex[..2]).join(format!("{hex}.jpg"))
}

/// Companion Sony XML (`C0001.MP4` → `C0001M01.XML` in the same folder).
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

/// What the reader hands to the CPU threads.
enum Payload {
    /// Contenido completo en memoria.
    Bytes(Vec<u8>),
    /// Large file: the reader already computed the hash in streaming; the rest goes by path.
    Streamed(Hash32),
}

struct Item {
    index: usize,
    payload: Result<Payload, String>,
    /// Bytes reserved in the budget, to be returned when finished.
    reserved: u64,
}

/// In-flight memory budget. A reservation larger than the cap goes through if nothing else is
/// reserved, so that a large file never waits forever.
struct Budget {
    cap: u64,
    used: Mutex<u64>,
    freed: Condvar,
}

impl Budget {
    fn new(cap: u64) -> Self {
        Self { cap, used: Mutex::new(0), freed: Condvar::new() }
    }

    /// Reserves `n` bytes; returns `false` if cancelled while waiting.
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

/// Budget reservation that is returned on drop, also on a panic (ADR-0024).
struct Reserved<'a>(&'a Budget, u64);

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        self.0.release(self.1);
    }
}

/// A read group: the files of one disk, in path order, and how many readers.
#[derive(Debug, PartialEq, Eq)]
struct DiskGroup {
    key: String,
    readers: usize,
    /// Indexes into the work vector.
    files: Vec<usize>,
}

/// Groups by physical disk. The disk identity is queried once per folder.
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
                // Unknown counts as mechanical: one reader never performs worse than several.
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

/// Drive of a path (`c:`), or the whole lowercase path if it has none.
pub(crate) fn drive_of(p: &Path) -> String {
    match p.components().next() {
        Some(std::path::Component::Prefix(pre)) => pre.as_os_str().to_string_lossy().to_lowercase(),
        _ => String::from("?"),
    }
}

/// Reads a file for the analysis: whole if small, hashed in streaming if not.
fn read_payload(path: &Path, size: u64, fs: &dyn FsOps) -> Result<Payload, String> {
    if size <= READ_ONCE_MAX {
        fs.read_all(path).map(Payload::Bytes).map_err(|e| e.to_string())
    } else {
        fs.hash_file(path).map(Payload::Streamed).map_err(|e| e.to_string())
    }
}

/// Processes an already-read file: hash, metadata, Sony XML, thumbnail and dHash.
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
    // The same extension `read_meta` would use with the path.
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
        // A failed thumbnail does not prevent importing: it only leaves the file without a dHash.
        if let Ok(img) = img {
            if kind != MediaKind::Video && img.width > 0 && img.height > 0 {
                a.dhash = Some(crate::phash::dhash(&img));
                a.thumb_dims = Some((img.width, img.height));
            }
        }
    }
    a
}

/// Approximate "1.5 GB", for the log.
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

/// Serialized progress: events come out in order and the counters never go backwards.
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
    // Cache: what did not change is not read. The progress totals count only what is read,
    // so that the remaining time measures real work.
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
                    // Pause between files; cancelling interrupts it.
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
                    // The queue is emptied without processing so the readers can finish.
                    continue;
                }
                let (size, detail) = (file.size, file.path.to_string_lossy().into_owned());
                let path = file.path.clone();
                let r = match item.payload {
                    // A panic on a file (a codec, an odd format) is an error of that
                    // file, not the end of the analysis (ADR-0024).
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

    /// Fake `Platform`: the "thumbnail" is an 8x6 image whose content depends on the file's
    /// bytes, and it writes it to the cache like any file.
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
        // Ten distinct contents repeated: same content_id across copies.
        let mut ids: Vec<u32> = a.analyzed.iter().filter(|x| x.file.ext == "jpg").map(|x| x.content_id).collect();
        assert_eq!(a.analyzed[0].content_id, a.analyzed[10].content_id);
        assert_ne!(a.analyzed[0].content_id, a.analyzed[1].content_id);
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 10);
        // Thumbnails per content, in the cache by hash, and dHash computed.
        for x in a.analyzed.iter().filter(|x| x.file.ext == "jpg") {
            assert!(thumb_path(&thumbs, &x.hash).is_file());
            assert_eq!(x.thumb_dims, Some((8, 6)));
            assert!(x.dhash.is_some());
        }
        // The companion has no thumbnail or metadata.
        let xmp = a.analyzed.iter().find(|x| x.file.ext == "xmp").unwrap();
        assert!(xmp.dhash.is_none() && xmp.meta.is_none() && xmp.meta_error.is_none());
        // Second pass: it reuses the cache instead of regenerating.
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
        // `acervo-meta` does not recognize these bytes: the error remains, but it was analyzed anyway.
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
        // The read itself is done by acervo-meta (track A); here we only check that it does not fail.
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
        // Seeds 10 and 11 give almost equal images at double size.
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
