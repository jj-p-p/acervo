//! Soporte compartido de las pruebas de punta a punta de la pista C. Todo ocurre en
//! carpetas temporales (`tempfile`); ninguna prueba toca rutas reales del usuario.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use acervo_core::hash::{hash_bytes, hash_file};
use acervo_core::library::Library;
use acervo_core::model::*;
use acervo_core::platform::{FsOps, StdFs};
use acervo_meta::{Exposure, Format as MFormat, Gps, MediaMeta, RawKind, TimeBasis, TimeOrigin, Timestamp};

pub struct Env {
    pub dir: tempfile::TempDir,
    pub src: PathBuf,
    pub lib: Library,
}

impl Env {
    pub fn new() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("origen");
        std::fs::create_dir_all(&src).unwrap();
        let lib = Library::create(&dir.path().join("Biblioteca")).unwrap();
        Env { dir, src, lib }
    }

    /// Escribe un archivo de origen y devuelve su ruta absoluta.
    pub fn file(&self, rel: &str, data: &[u8]) -> PathBuf {
        let p = self.src.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }

    pub fn reopen(&mut self, fs: &dyn FsOps) -> acervo_core::execute::RecoveryReport {
        let root = self.lib.root().to_path_buf();
        // Cerrar la conexión antes de reabrir.
        let placeholder = Library::create(&self.dir.path().join(format!("tmp{}", rand_id()))).unwrap();
        drop(std::mem::replace(&mut self.lib, placeholder));
        let (lib, report) = Library::open(&root, fs).unwrap();
        self.lib = lib;
        report
    }
}

fn rand_id() -> usize {
    static N: AtomicUsize = AtomicUsize::new(0);
    N.fetch_add(1, Ordering::SeqCst)
}

pub fn dt(y: i32, mo: u8, d: u8, h: u8, mi: u8, s: u8) -> DateTime {
    DateTime::new(y, mo, d, h, mi, s).unwrap()
}

/// Metadatos verosímiles.
pub fn meta(format: MFormat, capture: Option<DateTime>) -> MediaMeta {
    let mut m = MediaMeta::empty(format);
    m.capture = capture.map(|dt| Timestamp {
        dt,
        basis: TimeBasis::Local,
        offset_minutes: None,
        subsec_ms: None,
        origin: TimeOrigin::ExifOriginal,
    });
    m.make = Some("SONY".into());
    m.model = Some("ILCE-6000".into());
    m.width = Some(6000);
    m.height = Some(4000);
    m.orientation = Some(1);
    m.exposure = Exposure { iso: Some(200), exposure_time: Some((1, 250)), f_number: Some(5.6), focal_mm: Some(35.0) };
    m
}

pub fn analyzed(path: &Path, kind: MediaKind, meta: Option<MediaMeta>) -> Analyzed {
    let bytes = std::fs::read(path).unwrap();
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    Analyzed {
        file: SourceFile { path: path.to_path_buf(), size: bytes.len() as u64, mtime: None, ext, class: FileClass::Media(kind) },
        hash: hash_bytes(&bytes),
        meta,
        meta_error: None,
        sidecar_time: None,
        dhash: Some(0x0123_4567_89ab_cdef),
        thumb_dims: None,
        content_id: 0,
    }
}

pub fn companion(path: &Path, kind: CompanionKind) -> Analyzed {
    let mut a = analyzed(path, MediaKind::Image, None);
    a.file.class = FileClass::Companion(kind);
    a
}

/// Constructor de planes a mano.
#[derive(Default)]
pub struct PlanBuilder {
    pub analyzed: Vec<Analyzed>,
    pub plan: Plan,
}

impl PlanBuilder {
    pub fn import(&mut self, a: Analyzed, dest: &str, category: Category, date: Option<DateTime>) -> usize {
        let action = PlanAction::Import {
            dest_rel: dest.to_string(),
            category,
            date: date.map(|dt| ResolvedDate { dt, source: DateSource::Exif }),
        };
        self.push(a, action)
    }

    pub fn companion(&mut self, a: Analyzed, primary: usize, kind: CompanionKind, dest: &str) -> usize {
        self.push(a, PlanAction::Companion { primary, kind, dest_rel: dest.to_string() })
    }

    pub fn exclude(&mut self, a: Analyzed, reason: ExclusionReason, keeper: Option<usize>) -> usize {
        self.push(a, PlanAction::Exclude { reason, keeper, library_item: None })
    }

    /// Marca la entrada `idx` como miembro de la familia `id` del plan.
    pub fn family(&mut self, idx: usize, id: u32, kind: VersionKind, master: bool) {
        self.plan.entries[idx].family = Some(FamilyRef { id, kind, master, library_item: None });
    }

    fn push(&mut self, a: Analyzed, action: PlanAction) -> usize {
        let idx = self.analyzed.len();
        self.plan.entries.push(PlanEntry {
            source_index: idx,
            source: a.file.path.clone(),
            size: a.file.size,
            hash: a.hash,
            action,
            family: None,
        });
        self.analyzed.push(a);
        idx
    }
}

pub fn no_progress(_: Progress) {}

pub fn not_cancelled() -> acervo_core::model::Cancel {
    acervo_core::model::Cancel::new(false)
}

pub fn run(env: &Env, b: &PlanBuilder, mode: ImportMode, fs: &dyn FsOps) -> acervo_core::execute::ImportReport {
    acervo_core::execute::execute(&env.lib, &b.plan, &b.analyzed, mode, std::slice::from_ref(&env.src), fs, &no_progress, &not_cancelled())
        .unwrap()
}

/// Mapa ruta relativa → hash de todo el árbol (sin `.acervo`).
pub fn snapshot(root: &Path) -> BTreeMap<String, Hash32> {
    let mut out = BTreeMap::new();
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Hash32>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.file_name().map(|n| n == ".acervo").unwrap_or(false) {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                out.insert(rel, hash_file(&p).unwrap());
            }
        }
    }
    walk(root, root, &mut out);
    out
}

/// `FsOps` de prueba: delega en `StdFs` y permite inyectar fallas y simular volúmenes.
pub struct TestFs {
    /// Carpetas que están en "otro volumen" (todo lo demás es el volumen principal).
    pub other_volumes: Vec<PathBuf>,
    /// La N-ésima copia (desde 1) falla.
    pub fail_copy: Option<usize>,
    /// La N-ésima copia (desde 1) queda con un byte cambiado.
    pub corrupt_copy: Option<usize>,
    /// Tras la N-ésima copia (desde 1) se agrega un byte al ORIGEN (simula que el usuario lo
    /// editó justo después de copiarlo).
    pub tamper_source_after_copy: Option<usize>,
    /// El N-ésimo renombre (desde 1) falla.
    pub fail_rename: Option<usize>,
    /// Los renombres con estos números (desde 1) fallan.
    pub fail_renames: Vec<usize>,
    pub free: u64,
    /// La lectura sin caché ve otro contenido que la lectura normal (simula datos que el
    /// sistema todavía no escribió en el disco).
    pub stale_cache: bool,
    /// Vaciar una carpeta al disco falla.
    pub fail_flush_dir: bool,
    pub copies: AtomicUsize,
    pub renames: AtomicUsize,
    pub removed: Mutex<Vec<PathBuf>>,
}

impl Default for TestFs {
    fn default() -> Self {
        TestFs {
            other_volumes: Vec::new(),
            fail_copy: None,
            corrupt_copy: None,
            tamper_source_after_copy: None,
            fail_rename: None,
            fail_renames: Vec::new(),
            free: u64::MAX / 2,
            stale_cache: false,
            fail_flush_dir: false,
            copies: AtomicUsize::new(0),
            renames: AtomicUsize::new(0),
            removed: Mutex::new(Vec::new()),
        }
    }
}

impl TestFs {
    fn volume(&self, p: &Path) -> usize {
        self.other_volumes.iter().position(|v| p.starts_with(v)).map(|i| i + 1).unwrap_or(0)
    }
}

impl FsOps for TestFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let n = self.copies.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_copy == Some(n) {
            return Err(io::Error::other("falla inyectada en la copia"));
        }
        StdFs.copy_no_replace(src, dst)?;
        if self.corrupt_copy == Some(n) {
            let mut b = std::fs::read(dst)?;
            if let Some(x) = b.last_mut() {
                *x ^= 0xff;
            } else {
                b.push(1);
            }
            std::fs::write(dst, b)?;
        }
        if self.tamper_source_after_copy == Some(n) {
            let mut b = std::fs::read(src)?;
            b.push(b'!');
            std::fs::write(src, b)?;
        }
        Ok(())
    }

    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let n = self.renames.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_rename == Some(n) || self.fail_renames.contains(&n) {
            return Err(io::Error::other("falla inyectada en el renombre"));
        }
        if self.volume(src) != self.volume(dst) {
            return Err(io::Error::other("no se puede renombrar entre volúmenes"));
        }
        StdFs.rename_no_replace(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.removed.lock().unwrap().push(path.to_path_buf());
        StdFs.remove_file(path)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        StdFs.create_dir_all(path)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        Ok(self.volume(a) == self.volume(b))
    }

    fn free_space(&self, _path: &Path) -> io::Result<u64> {
        Ok(self.free)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn hash_file(&self, path: &Path) -> io::Result<Hash32> {
        hash_file(path)
    }

    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        acervo_core::hash::files_equal(a, b)
    }

    fn flush_dir(&self, dir: &Path) -> io::Result<()> {
        if self.fail_flush_dir {
            return Err(io::Error::other("falla inyectada al vaciar la carpeta"));
        }
        StdFs.flush_dir(dir)
    }

    fn hash_file_uncached(&self, path: &Path) -> io::Result<Hash32> {
        if self.stale_cache {
            return Ok(Hash32([0; 32]));
        }
        StdFs.hash_file_uncached(path)
    }
}

pub fn gps_meta(mut m: MediaMeta, lat: f64, lon: f64) -> MediaMeta {
    m.gps = Some(Gps { lat, lon, alt: None });
    m
}

pub fn raw_meta(capture: Option<DateTime>) -> MediaMeta {
    meta(MFormat::Raw(RawKind::TiffBased), capture)
}

pub fn jpeg_meta(capture: Option<DateTime>) -> MediaMeta {
    meta(MFormat::Jpeg, capture)
}

pub fn video_meta(capture: Option<DateTime>) -> MediaMeta {
    let mut m = meta(MFormat::Mts, capture);
    m.duration_ms = Some(12_000);
    m
}
