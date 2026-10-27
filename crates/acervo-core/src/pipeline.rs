//! Análisis de los archivos escaneados (docs/01-arquitectura.md, pasos 2 a 4).
//!
//! Solo lectura sobre los orígenes: hash, metadatos y miniatura. Lo único que se escribe son
//! las miniaturas en la caché (`thumbs_dir`), direccionadas por hash de contenido.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::model::{Analyzed, Cancel, FileClass, Hash32, LibraryIndex, MediaKind, NearGroup, Progress, SourceFile};
use crate::platform::{FsOps, Platform};

/// Lado mayor de las miniaturas de la caché.
pub const THUMB_PX: u32 = 320;
/// Lado mayor al releer una miniatura existente solo para el dHash.
const REREAD_PX: u32 = 64;

pub struct AnalyzeContext<'a> {
    pub platform: &'a dyn Platform,
    pub fs: &'a dyn FsOps,
    pub library: &'a LibraryIndex,
    pub library_root: &'a Path,
    pub thumbs_dir: &'a Path,
    /// Hilos de trabajo (mínimo 1).
    pub threads: usize,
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

fn analyze_one(file: SourceFile, ctx: &AnalyzeContext) -> Result<Analyzed, (PathBuf, String)> {
    let hash = ctx.fs.hash_file(&file.path).map_err(|e| (file.path.clone(), e.to_string()))?;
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
        return Ok(a);
    }
    match acervo_meta::read_meta(&a.file.path) {
        Ok(m) => a.meta = Some(m),
        Err(e) => a.meta_error = Some(e.to_string()),
    }
    let kind = a.media_kind();
    if kind == Some(MediaKind::Video) {
        a.sidecar_time = sony_xml_for(&a.file.path).and_then(|x| acervo_meta::read_sony_xml(&x));
    }
    if let Some(kind) = kind {
        let out = thumb_path(ctx.thumbs_dir, &a.hash);
        let previews = a.meta.as_ref().map(|m| m.previews.as_slice()).unwrap_or(&[]);
        let img = if out.is_file() {
            ctx.platform.decode(&out, MediaKind::Image, &[], REREAD_PX)
        } else {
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
    Ok(a)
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
    let total = work.len() as u64;
    let slots: Vec<Mutex<Option<SourceFile>>> = work.into_iter().map(|f| Mutex::new(Some(f))).collect();
    type Slot = Mutex<Option<Result<Analyzed, (PathBuf, String)>>>;
    let results: Vec<Slot> = (0..slots.len()).map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let done = AtomicU64::new(0);

    std::thread::scope(|s| {
        for _ in 0..ctx.threads.max(1) {
            s.spawn(|| loop {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= slots.len() {
                    break;
                }
                let file = slots[i].lock().unwrap().take().expect("cada archivo se toma una vez");
                let detail = file.path.to_string_lossy().into_owned();
                let r = analyze_one(file, ctx);
                *results[i].lock().unwrap() = Some(r);
                let d = done.fetch_add(1, Ordering::Relaxed) + 1;
                progress(Progress { stage: "analyze", done: d, total, detail: Some(detail) });
            });
        }
    });

    for r in results {
        match r.into_inner().unwrap() {
            Some(Ok(a)) => out.analyzed.push(a),
            Some(Err(e)) => out.errors.push(e),
            None => {}
        }
    }
    if cancel.load(Ordering::Relaxed) {
        out.cancelled = true;
        return out;
    }

    progress(Progress { stage: "dedupe", done: 0, total: 1, detail: None });
    match crate::dedupe::confirm(&mut out.analyzed, ctx.library, ctx.library_root, ctx.fs) {
        Ok(r) => {
            out.library_items_by_content = r.library_items_by_content;
            out.errors.extend(r.errors);
        }
        Err(e) => out.errors.push((ctx.library_root.to_path_buf(), e.to_string())),
    }
    progress(Progress { stage: "dedupe", done: 1, total: 1, detail: None });

    progress(Progress { stage: "near", done: 0, total: 1, detail: None });
    out.near_groups = crate::phash::near_groups(&out.analyzed);
    progress(Progress { stage: "near", done: 1, total: 1, detail: None });
    out
}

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
            std::fs::write(out, [seed])?;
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
