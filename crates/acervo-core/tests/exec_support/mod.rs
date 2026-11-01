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

/// Con la fecha de modificación que registra el escaneo (sin ella, mover en el mismo volumen
/// relee el archivo; ADR-0019).
pub fn stamped(mut a: Analyzed) -> Analyzed {
    a.file.mtime = acervo_core::scan::file_stamp(&a.file.path).unwrap().mtime;
    a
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

/// Con un solo hilo: los dobles de `FsOps` fallan por número de llamada, y con varios hilos
/// ese número no corresponde siempre al mismo archivo. Lo paralelo se prueba en `exec_parallel`.
pub fn run(env: &Env, b: &PlanBuilder, mode: ImportMode, fs: &dyn FsOps) -> acervo_core::execute::ImportReport {
    let src = std::slice::from_ref(&env.src);
    acervo_core::execute::execute_with_workers(&env.lib, &b.plan, &b.analyzed, mode, src, fs, &no_progress, &not_cancelled(), 1)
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
    /// Tras el N-ésimo renombre (desde 1) se agrega un byte al DESTINO (simula que el usuario
    /// editó el archivo justo cuando se movía).
    pub edit_after_rename: Option<usize>,
    pub copies: AtomicUsize,
    pub renames: AtomicUsize,
    pub removed: Mutex<Vec<PathBuf>>,
    /// La N-ésima eliminación (desde 1) falla sin tocar el archivo.
    pub fail_remove: Option<usize>,
    /// Archivos que se leyeron completos con `hash_file`, en orden.
    pub hashed: Mutex<Vec<PathBuf>>,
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
            edit_after_rename: None,
            copies: AtomicUsize::new(0),
            renames: AtomicUsize::new(0),
            removed: Mutex::new(Vec::new()),
            fail_remove: None,
            hashed: Mutex::new(Vec::new()),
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
        StdFs.rename_no_replace(src, dst)?;
        if self.edit_after_rename == Some(n) {
            let mut b = std::fs::read(dst)?;
            b.push(b'!');
            std::fs::write(dst, b)?;
        }
        Ok(())
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        let mut removed = self.removed.lock().unwrap();
        if self.fail_remove == Some(removed.len() + 1) {
            removed.push(PathBuf::new());
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "acceso denegado (prueba)"));
        }
        removed.push(path.to_path_buf());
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
        self.hashed.lock().unwrap().push(path.to_path_buf());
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

    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<acervo_core::platform::CopyCheck> {
        // La verificación real de una pasada; con `stale_cache`, el disco ve otro contenido.
        let mut c = StdFs.check_copy(copy, original)?;
        if self.stale_cache {
            c.hash = Hash32([0; 32]);
        }
        Ok(c)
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

/// Tope de toda espera de las pruebas de concurrencia: una regresión hace fallar la prueba
/// en vez de colgarla.
pub const LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Compuerta: mientras está cerrada, las copias esperan (como mucho [`LIMIT`]; después
/// fallan, para que la prueba no se cuelgue).
pub struct Gate {
    open: Mutex<bool>,
    cv: std::sync::Condvar,
}

impl Gate {
    pub fn new(open: bool) -> Gate {
        Gate { open: Mutex::new(open), cv: std::sync::Condvar::new() }
    }

    pub fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.cv.notify_all();
    }

    fn wait(&self) -> io::Result<()> {
        let g = self.open.lock().unwrap();
        let (g, _) = self.cv.wait_timeout_while(g, LIMIT, |open| !*open).unwrap();
        if *g {
            Ok(())
        } else {
            Err(io::Error::other("la compuerta de la prueba no se abrió a tiempo"))
        }
    }
}

/// `FsOps` para la importación en paralelo: delega en `StdFs` y permite, por NOMBRE del
/// archivo de origen (no por orden, que con varios hilos no es fijo), hacer fallar la copia,
/// dañarla, hacer que la relectura del disco físico vea otro contenido o entrar en pánico al
/// verificar. Registra los eventos y cuántas operaciones pesadas hubo a la vez.
pub struct ParFs {
    pub other_volumes: Vec<PathBuf>,
    /// Lo que informa `is_rotational` (y por lo tanto los turnos por disco).
    pub rotational: Option<bool>,
    pub fail_copy: Vec<String>,
    /// La copia queda escrita con un byte cambiado.
    pub corrupt_copy: Vec<String>,
    /// La relectura del disco físico ve un byte cambiado en la copia (se cambia de verdad
    /// justo antes de releerla).
    pub corrupt_on_disk: Vec<String>,
    /// Pánico al releer la copia (simula un corte a mitad de una unidad).
    pub panic_on_check: Vec<String>,
    /// Espera dentro de cada copia, para que las operaciones se superpongan.
    pub copy_delay: std::time::Duration,
    pub gate: Gate,
    /// Eventos en orden real: `copia+ N`, `copia- N`, `relee N`, `elimina N`.
    pub events: Mutex<Vec<String>>,
    pub in_flight: AtomicUsize,
    pub max_in_flight: AtomicUsize,
    pub removed: Mutex<Vec<PathBuf>>,
}

impl Default for ParFs {
    fn default() -> Self {
        ParFs {
            other_volumes: Vec::new(),
            rotational: Some(false),
            fail_copy: Vec::new(),
            corrupt_copy: Vec::new(),
            corrupt_on_disk: Vec::new(),
            panic_on_check: Vec::new(),
            copy_delay: std::time::Duration::ZERO,
            gate: Gate::new(true),
            events: Mutex::new(Vec::new()),
            in_flight: AtomicUsize::new(0),
            max_in_flight: AtomicUsize::new(0),
            removed: Mutex::new(Vec::new()),
        }
    }
}

/// Cuenta una operación pesada mientras vive.
struct Heavy<'a>(&'a ParFs);

impl<'a> Heavy<'a> {
    fn new(fs: &'a ParFs) -> Self {
        let n = fs.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        fs.max_in_flight.fetch_max(n, Ordering::SeqCst);
        Heavy(fs)
    }
}

impl Drop for Heavy<'_> {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn flip_last_byte(p: &Path) -> io::Result<()> {
    let mut b = std::fs::read(p)?;
    match b.last_mut() {
        Some(x) => *x ^= 0xff,
        None => b.push(1),
    }
    std::fs::write(p, b)
}

impl ParFs {
    fn volume(&self, p: &Path) -> usize {
        self.other_volumes.iter().position(|v| p.starts_with(v)).map(|i| i + 1).unwrap_or(0)
    }

    fn event(&self, e: String) {
        self.events.lock().unwrap().push(e);
    }

    pub fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

impl FsOps for ParFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let name = name_of(src);
        let _h = Heavy::new(self);
        self.event(format!("copia+ {name}"));
        self.gate.wait()?;
        std::thread::sleep(self.copy_delay);
        let r = if self.fail_copy.contains(&name) {
            Err(io::Error::other("falla inyectada en la copia"))
        } else {
            StdFs.copy_no_replace(src, dst).and_then(|()| {
                if self.corrupt_copy.contains(&name) {
                    flip_last_byte(dst)
                } else {
                    Ok(())
                }
            })
        };
        self.event(format!("copia- {name}"));
        r
    }

    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        if self.volume(src) != self.volume(dst) {
            return Err(io::Error::other("no se puede renombrar entre volúmenes"));
        }
        StdFs.rename_no_replace(src, dst)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.event(format!("elimina {}", name_of(path)));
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
        Ok(u64::MAX / 2)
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

    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<acervo_core::platform::CopyCheck> {
        let name = name_of(original);
        let _h = Heavy::new(self);
        self.event(format!("relee {name}"));
        if self.panic_on_check.contains(&name) {
            panic!("corte inyectado al releer {name}");
        }
        if self.corrupt_on_disk.contains(&name) {
            flip_last_byte(copy)?;
        }
        StdFs.check_copy(copy, original)
    }

    fn is_rotational(&self, _path: &Path) -> Option<bool> {
        self.rotational
    }
}

/// Rutas relativas de los archivos del árbol (sin `.acervo`), sin leerlos: sirve para mirar
/// una biblioteca mientras otra importación escribe en ella (un parcial puede desaparecer
/// entre listarlo y abrirlo).
pub fn list_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.file_name().map(|n| n == ".acervo").unwrap_or(false) {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(root, root, &mut out);
    out.sort();
    out
}

/// `StdFs` tal cual (las funciones reales de `acervo_core::hash`, incluida la copia con hash
/// y la verificación sin caché), pero con el origen en "otro volumen": la importación en modo
/// mover copia, verifica byte a byte y elimina el origen (ADR-0023).
pub struct CrossFs;

impl FsOps for CrossFs {
    fn copy_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        StdFs.copy_no_replace(src, dst)
    }
    fn copy_no_replace_unflushed(&self, src: &Path, dst: &Path) -> io::Result<()> {
        StdFs.copy_no_replace_unflushed(src, dst)
    }
    fn copy_no_replace_unflushed_hashed(&self, src: &Path, dst: &Path) -> io::Result<Hash32> {
        StdFs.copy_no_replace_unflushed_hashed(src, dst)
    }
    fn check_copy(&self, copy: &Path, original: &Path) -> io::Result<acervo_core::platform::CopyCheck> {
        StdFs.check_copy(copy, original)
    }
    fn rename_no_replace(&self, src: &Path, dst: &Path) -> io::Result<()> {
        StdFs.rename_no_replace(src, dst)
    }
    fn remove_file(&self, path: &Path) -> io::Result<()> {
        StdFs.remove_file(path)
    }
    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        StdFs.create_dir_all(path)
    }
    fn same_volume(&self, _: &Path, _: &Path) -> io::Result<bool> {
        Ok(false)
    }
    fn free_space(&self, _: &Path) -> io::Result<u64> {
        Ok(u64::MAX / 2)
    }
    fn exists(&self, path: &Path) -> bool {
        StdFs.exists(path)
    }
    fn hash_file(&self, path: &Path) -> io::Result<Hash32> {
        StdFs.hash_file(path)
    }
    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        StdFs.files_equal(a, b)
    }
    fn file_stamp(&self, path: &Path) -> io::Result<acervo_core::platform::FileStamp> {
        StdFs.file_stamp(path)
    }
}
