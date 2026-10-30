//! Pruebas de la organización de E/S del análisis: lectores por disco, presupuesto de
//! memoria, lectura única, cancelación, determinismo y avance por bytes.

use super::*;
use crate::model::{DateTime, MediaMeta, RgbImage};
use crate::platform::StdFs;
use acervo_meta::Preview;
use std::collections::HashSet;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

/// `FsOps` sobre `StdFs` que simula discos por carpeta de primer nivel (`ssd*`, `hdd*`,
/// otra = desconocido), cuenta lecturas y aperturas, y puede demorar cada lectura.
#[derive(Default)]
struct DiskFs {
    reads: AtomicUsize,
    hashes: AtomicUsize,
    device_queries: AtomicUsize,
    /// Bytes leídos y todavía no entregados a la miniatura (lo controla `CountPlatform`).
    outstanding: Arc<AtomicU64>,
    peak: AtomicU64,
    /// Semilla para demoras pseudoaleatorias por archivo (0 = sin demora).
    jitter_seed: u64,
    /// Rutas leídas, en orden de lectura por disco.
    order: Mutex<Vec<PathBuf>>,
    /// Pausa el trabajo al completar esa cantidad de lecturas (pruebas de pausa).
    pause_after: Option<(usize, Arc<Cancel>)>,
}

fn top_dir(p: &Path) -> String {
    // .../<raíz temporal>/<disco>/...: el nombre de la carpeta que empieza con ssd/hdd/otro.
    p.ancestors()
        .filter_map(|a| a.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .find(|n| n.starts_with("ssd") || n.starts_with("hdd") || n.starts_with("unk"))
        .unwrap_or_default()
}

impl FsOps for DiskFs {
    fn copy_no_replace(&self, s: &Path, d: &Path) -> io::Result<()> {
        StdFs.copy_no_replace(s, d)
    }
    fn rename_no_replace(&self, s: &Path, d: &Path) -> io::Result<()> {
        StdFs.rename_no_replace(s, d)
    }
    fn remove_file(&self, p: &Path) -> io::Result<()> {
        StdFs.remove_file(p)
    }
    fn create_dir_all(&self, p: &Path) -> io::Result<()> {
        StdFs.create_dir_all(p)
    }
    fn same_volume(&self, a: &Path, b: &Path) -> io::Result<bool> {
        StdFs.same_volume(a, b)
    }
    fn free_space(&self, p: &Path) -> io::Result<u64> {
        StdFs.free_space(p)
    }
    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }
    fn hash_file(&self, p: &Path) -> io::Result<Hash32> {
        self.hashes.fetch_add(1, Ordering::SeqCst);
        StdFs.hash_file(p)
    }
    fn files_equal(&self, a: &Path, b: &Path) -> io::Result<bool> {
        StdFs.files_equal(a, b)
    }
    fn read_all(&self, p: &Path) -> io::Result<Vec<u8>> {
        let n = self.reads.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some((k, c)) = &self.pause_after {
            if n == *k {
                c.set_paused(true);
            }
        }
        if self.jitter_seed != 0 {
            let mut x = self.jitter_seed ^ (p.to_string_lossy().len() as u64 * 0x9e37_79b9);
            for b in p.to_string_lossy().bytes() {
                x = (x ^ b as u64).wrapping_mul(0x100_0000_01b3);
            }
            std::thread::sleep(Duration::from_micros(x % 3000));
        }
        let data = std::fs::read(p)?;
        let now = self.outstanding.fetch_add(data.len() as u64, Ordering::SeqCst) + data.len() as u64;
        self.peak.fetch_max(now, Ordering::SeqCst);
        self.order.lock().unwrap().push(p.to_path_buf());
        Ok(data)
    }
    fn device_key(&self, p: &Path) -> Option<String> {
        self.device_queries.fetch_add(1, Ordering::SeqCst);
        let d = top_dir(p);
        (!d.starts_with("unk")).then_some(d)
    }
    fn is_rotational(&self, p: &Path) -> Option<bool> {
        let d = top_dir(p);
        if d.starts_with("ssd") {
            Some(false)
        } else if d.starts_with("hdd") {
            Some(true)
        } else {
            None
        }
    }
}

/// `Platform` que cuenta qué camino se usó y puede ser lento (CPU ocupada).
#[derive(Default)]
struct CountPlatform {
    by_path: AtomicUsize,
    from_bytes: AtomicUsize,
    slow_ms: u64,
    outstanding: Option<Arc<AtomicU64>>,
    /// Entra en pánico con los archivos cuyo primer byte es este (un códec roto).
    panic_on: Option<u8>,
}

fn image_from(seed: u8) -> RgbImage {
    let mut data = Vec::new();
    for y in 0..6u8 {
        for x in 0..8u8 {
            let v = seed.wrapping_mul(29).wrapping_add(x * 21).wrapping_add(y * 5);
            data.extend_from_slice(&[v, v, v]);
        }
    }
    RgbImage { width: 8, height: 6, data }
}

impl Platform for CountPlatform {
    fn utc_to_local(&self, unix: i64) -> DateTime {
        DateTime::from_unix(unix)
    }
    fn thumbnail(&self, path: &Path, _: MediaKind, _: &[Preview], out: &Path, _: u32) -> io::Result<RgbImage> {
        self.by_path.fetch_add(1, Ordering::SeqCst);
        let seed = std::fs::read(path)?.first().copied().unwrap_or(0);
        std::fs::create_dir_all(out.parent().unwrap())?;
        crate::pipeline::write_atomic_for_tests(out, &[seed])?;
        Ok(image_from(seed))
    }
    fn thumbnail_from_bytes(
        &self,
        bytes: &[u8],
        _: &Path,
        _: MediaKind,
        _: Option<&MediaMeta>,
        out: &Path,
        _: u32,
    ) -> io::Result<RgbImage> {
        self.from_bytes.fetch_add(1, Ordering::SeqCst);
        if self.slow_ms > 0 {
            std::thread::sleep(Duration::from_millis(self.slow_ms));
        }
        if let Some(o) = &self.outstanding {
            o.fetch_sub(bytes.len() as u64, Ordering::SeqCst);
        }
        let seed = bytes.first().copied().unwrap_or(0);
        if self.panic_on == Some(seed) {
            panic!("códec roto");
        }
        std::fs::create_dir_all(out.parent().unwrap())?;
        crate::pipeline::write_atomic_for_tests(out, &[seed])?;
        Ok(image_from(seed))
    }
    fn decode(&self, path: &Path, _: MediaKind, _: &[Preview], _: u32) -> io::Result<RgbImage> {
        Ok(image_from(std::fs::read(path)?[0]))
    }
    fn encode_jpeg(&self, _: &RgbImage, _: &Path, _: u8) -> io::Result<()> {
        Ok(())
    }
}

fn source(path: &Path) -> SourceFile {
    let ext = path.extension().unwrap().to_str().unwrap().to_ascii_lowercase();
    let size = std::fs::metadata(path).unwrap().len();
    SourceFile { path: path.to_path_buf(), size, mtime: Some(0), class: crate::scan::classify(&ext), ext }
}

/// Árbol con tres "discos" (SSD, HDD, desconocido), varias carpetas y contenidos repetidos.
fn tree(root: &Path, per_disk: usize, size: usize) -> Vec<SourceFile> {
    let mut files = Vec::new();
    for disk in ["ssd0", "hdd0", "unk0"] {
        for i in 0..per_disk {
            let p = root.join(disk).join(format!("d{}", i % 3)).join(format!("f{i:03}.jpg"));
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            let mut data = vec![(i % 7) as u8; size];
            data[size - 1] = (i % 7) as u8;
            std::fs::write(&p, &data).unwrap();
            files.push(source(&p));
        }
    }
    files
}

#[allow(clippy::too_many_arguments)]
fn ctx_run(
    files: Vec<SourceFile>,
    fs: &DiskFs,
    plat: &CountPlatform,
    thumbs: &Path,
    threads: usize,
    cap: u64,
    progress: &(dyn Fn(Progress) + Sync),
    cancel: &Cancel,
) -> Analysis {
    let lib = LibraryIndex::default();
    let ctx = AnalyzeContext {
        platform: plat,
        fs,
        library: &lib,
        library_root: Path::new("Z:/no-existe"),
        thumbs_dir: thumbs,
        threads,
        max_in_flight: cap,
        cache: None,
    };
    analyze(files, &ctx, progress, cancel)
}

#[test]
fn groups_by_disk_with_one_reader_per_hdd_and_unknown() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 9, 4);
    let fs = DiskFs::default();
    let mut shuffled = files.clone();
    shuffled.reverse();
    let groups = disk_groups(&shuffled, &fs);
    assert_eq!(groups.len(), 3);
    let by_key: HashMap<&str, &DiskGroup> = groups.iter().map(|g| (g.key.as_str(), g)).collect();
    assert_eq!(by_key["ssd0"].readers, SSD_READERS);
    assert_eq!(by_key["hdd0"].readers, HDD_READERS);
    assert_eq!(SSD_READERS, 4);
    assert_eq!(HDD_READERS, 1);
    // Sin identidad de disco, se agrupa por unidad y cuenta como mecánico.
    let unk = groups.iter().find(|g| g.key != "ssd0" && g.key != "hdd0").unwrap();
    assert_eq!(unk.readers, HDD_READERS);
    for g in &groups {
        assert_eq!(g.files.len(), 9);
        let keys: Vec<String> = g.files.iter().map(|&i| crate::scan::path_key(&shuffled[i].path)).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted, "cada disco se recorre en orden de ruta");
    }
    // Una consulta de disco por carpeta, no por archivo: 3 discos x 3 carpetas.
    assert_eq!(fs.device_queries.load(Ordering::SeqCst), 9);
}

#[test]
fn reads_each_file_once_and_never_rereads_it_for_hash_meta_or_thumbnail() {
    let t = tempfile::tempdir().unwrap();
    let mut files = tree(t.path(), 6, 64);
    let xmp = t.path().join("ssd0").join("a.xmp");
    std::fs::write(&xmp, b"<x/>").unwrap();
    files.push(source(&xmp));
    let fs = DiskFs::default();
    let plat = CountPlatform::default();
    let a = ctx_run(files, &fs, &plat, &t.path().join("th"), 3, 0, &|_| {}, &Cancel::new(false));
    assert!(a.errors.is_empty(), "{:?}", a.errors);
    assert_eq!(a.analyzed.len(), 19);
    assert_eq!(fs.reads.load(Ordering::SeqCst), 19, "una lectura por archivo");
    assert_eq!(fs.hashes.load(Ordering::SeqCst), 0, "el hash sale del búfer, no de releer");
    // Contenidos repetidos: la miniatura se genera una vez por contenido distinto y desde
    // memoria; nunca por ruta.
    assert_eq!(plat.by_path.load(Ordering::SeqCst), 0);
    // Seis contenidos distintos (i % 7 con i < 6): al menos una miniatura por contenido; dos
    // copias simultáneas pueden generarla dos veces, nunca ninguna.
    assert!(plat.from_bytes.load(Ordering::SeqCst) >= 6);
    // El hash calculado desde el búfer es el mismo que el del archivo.
    for x in &a.analyzed {
        assert_eq!(x.hash, crate::hash::hash_file(&x.file.path).unwrap());
    }
}

#[test]
fn large_files_are_hashed_by_streaming_and_thumbnailed_by_path() {
    let t = tempfile::tempdir().unwrap();
    let p = t.path().join("hdd0").join("video.jpg");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, [5u8, 6, 7]).unwrap();
    let fs = DiskFs::default();
    // Tamaño declarado por encima del umbral: el lector no lo carga a memoria.
    match read_payload(&p, READ_ONCE_MAX + 1, &fs).unwrap() {
        Payload::Streamed(h) => assert_eq!(h, crate::hash::hash_file(&p).unwrap()),
        Payload::Bytes(_) => panic!("un archivo grande no se lee entero"),
    }
    assert_eq!((fs.hashes.load(Ordering::SeqCst), fs.reads.load(Ordering::SeqCst)), (1, 0));
    match read_payload(&p, READ_ONCE_MAX, &fs).unwrap() {
        Payload::Bytes(b) => assert_eq!(b, vec![5, 6, 7]),
        Payload::Streamed(_) => panic!("hasta el umbral se lee entero"),
    }
    // El procesamiento de un archivo en streaming genera la miniatura por ruta.
    let plat = CountPlatform::default();
    let lib = LibraryIndex::default();
    let thumbs = t.path().join("th");
    let ctx = AnalyzeContext {
        platform: &plat,
        fs: &fs,
        library: &lib,
        library_root: Path::new("Z:/x"),
        thumbs_dir: &thumbs,
        threads: 1,
        max_in_flight: 0,
        cache: None,
    };
    let h = crate::hash::hash_file(&p).unwrap();
    let a = process(source(&p), Payload::Streamed(h), &ctx);
    assert_eq!(a.hash, h);
    assert_eq!((plat.by_path.load(Ordering::SeqCst), plat.from_bytes.load(Ordering::SeqCst)), (1, 0));
    assert!(a.dhash.is_some());
}

#[test]
fn memory_in_flight_stays_under_the_cap_when_the_cpu_is_slow() {
    let t = tempfile::tempdir().unwrap();
    // 30 archivos de 10 KB en un SSD (4 lectores rápidos) y CPU lenta (1 hilo, 5 ms).
    let files: Vec<SourceFile> = tree(t.path(), 30, 10_000).into_iter().filter(|f| top_dir(&f.path) == "ssd0").collect();
    // Contenidos únicos, para que cada uno genere miniatura (y descuente lo pendiente).
    for (i, f) in files.iter().enumerate() {
        let mut d = std::fs::read(&f.path).unwrap();
        d[0] = i as u8;
        std::fs::write(&f.path, d).unwrap();
    }
    let fs = DiskFs::default();
    let plat = CountPlatform { slow_ms: 5, outstanding: Some(fs.outstanding.clone()), ..Default::default() };
    let cap = 25_000;
    let a = ctx_run(files, &fs, &plat, &t.path().join("th"), 1, cap, &|_| {}, &Cancel::new(false));
    assert_eq!(a.analyzed.len(), 30);
    let peak = fs.peak.load(Ordering::SeqCst);
    // Lo leído y no procesado nunca supera el tope (más un archivo en tránsito hacia la CPU,
    // que ya se descontó del presupuesto pero no del contador de la prueba).
    assert!(peak <= cap + 10_000, "pico {peak} con tope {cap}");
    assert!(peak >= 20_000, "con 4 lectores rápidos el tope debe llenarse: pico {peak}");
}

#[test]
fn budget_lets_one_oversized_file_through_and_blocks_otherwise() {
    let b = Budget::new(100);
    let cancel = Cancel::new(false);
    assert!(b.acquire(500, &cancel), "nada reservado: un archivo mayor que el tope pasa");
    assert_eq!(b.used(), 500);
    let waited = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            assert!(b.acquire(10, &cancel));
            assert!(waited.load(Ordering::SeqCst), "debía esperar a que se liberara");
        });
        std::thread::sleep(Duration::from_millis(80));
        waited.store(true, Ordering::SeqCst);
        b.release(500);
    });
    assert_eq!(b.used(), 10);
    // Cancelar destraba una espera.
    let b = Budget::new(10);
    assert!(b.acquire(10, &cancel));
    let cancel2 = Cancel::new(false);
    std::thread::scope(|s| {
        let h = s.spawn(|| b.acquire(5, &cancel2));
        std::thread::sleep(Duration::from_millis(60));
        cancel2.store(true, Ordering::SeqCst);
        assert!(!h.join().unwrap());
    });
}

#[test]
fn cancelling_stops_reading_quickly() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 200, 32);
    let total = files.len();
    let fs = DiskFs { jitter_seed: 7, ..Default::default() };
    let plat = CountPlatform::default();
    let cancel = Cancel::new(false);
    let seen = AtomicUsize::new(0);
    let progress = |_: Progress| {
        if seen.fetch_add(1, Ordering::SeqCst) == 20 {
            cancel.store(true, Ordering::SeqCst);
        }
    };
    let started = std::time::Instant::now();
    let a = ctx_run(files, &fs, &plat, &t.path().join("th"), 2, 0, &progress, &cancel);
    assert!(a.cancelled);
    let reads = fs.reads.load(Ordering::SeqCst);
    assert!(reads < total / 2, "leyó {reads} de {total} tras cancelar");
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// Huella comparable de un análisis.
fn fingerprint(a: &Analysis) -> Vec<(PathBuf, Hash32, Option<u64>, u32)> {
    a.analyzed.iter().map(|x| (x.file.path.clone(), x.hash, x.dhash, x.content_id)).collect()
}

#[test]
fn result_does_not_depend_on_arrival_order() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 25, 16);
    let mut runs = Vec::new();
    for (seed, threads) in [(0u64, 1usize), (3, 4), (11, 8), (97, 2)] {
        let th = t.path().join(format!("th{seed}"));
        let fs = DiskFs { jitter_seed: seed, ..Default::default() };
        let plat = CountPlatform::default();
        let a = ctx_run(files.clone(), &fs, &plat, &th, threads, 0, &|_| {}, &Cancel::new(false));
        runs.push(fingerprint(&a));
    }
    // Mismo orden que la entrada, sea cual sea el orden de llegada.
    let input: Vec<PathBuf> = files.iter().map(|f| f.path.clone()).collect();
    for r in &runs {
        assert_eq!(r.iter().map(|x| x.0.clone()).collect::<Vec<_>>(), input);
        assert_eq!(r, &runs[0]);
    }
}

#[test]
fn byte_progress_is_monotonic_and_ends_at_the_total() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 40, 100);
    let expected_bytes: u64 = files.iter().map(|f| f.size).sum();
    let fs = DiskFs { jitter_seed: 5, ..Default::default() };
    let plat = CountPlatform::default();
    let events = Mutex::new(Vec::new());
    let progress = |p: Progress| events.lock().unwrap().push(p);
    ctx_run(files.clone(), &fs, &plat, &t.path().join("th"), 6, 0, &progress, &Cancel::new(false));
    let ev: Vec<Progress> = events.into_inner().unwrap().into_iter().filter(|p| p.stage == "analyze").collect();
    assert_eq!(ev.len(), files.len());
    let mut last = (0, 0);
    for p in &ev {
        assert_eq!((p.total, p.bytes_total), (files.len() as u64, expected_bytes));
        assert!(p.done > last.0 && p.bytes_done > last.1, "retrocede: {last:?} -> {} {}", p.done, p.bytes_done);
        last = (p.done, p.bytes_done);
    }
    assert_eq!(last, (files.len() as u64, expected_bytes));
}

#[test]
fn every_disk_is_read_and_each_disk_in_path_order_with_one_reader() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 12, 8);
    let fs = DiskFs::default();
    let plat = CountPlatform::default();
    ctx_run(files, &fs, &plat, &t.path().join("th"), 2, 0, &|_| {}, &Cancel::new(false));
    let order = fs.order.into_inner().unwrap();
    let disks: HashSet<String> = order.iter().map(|p| top_dir(p)).collect();
    assert_eq!(disks.len(), 3);
    // En un disco mecánico (un lector) el orden de lectura es exactamente el de las rutas.
    let hdd: Vec<String> = order.iter().filter(|p| top_dir(p) == "hdd0").map(|p| crate::scan::path_key(p)).collect();
    let mut sorted = hdd.clone();
    sorted.sort();
    assert_eq!(hdd, sorted);
}

#[test]
fn cpu_threads_default_leaves_two_cores_free() {
    assert_eq!(cpu_threads(5), 5);
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    assert_eq!(cpu_threads(0), n.saturating_sub(2).max(2));
}

// ------------------------------------------------------------------ pausa y caché (ADR-0017)
//
// Toda espera de estas pruebas está acotada (`recv_timeout`): si una mutación rompe la pausa o
// la cancelación, la prueba falla en segundos en vez de colgarse.

use crate::analysis_cache::AnalysisCache;
use std::sync::mpsc;

const LIMIT: Duration = Duration::from_secs(30);

fn ctx_run_cached(
    files: Vec<SourceFile>,
    fs: &DiskFs,
    plat: &CountPlatform,
    thumbs: &Path,
    cache: Option<&AnalysisCache>,
    progress: &(dyn Fn(Progress) + Sync),
    cancel: &Cancel,
) -> Analysis {
    let lib = LibraryIndex::default();
    let ctx = AnalyzeContext {
        platform: plat,
        fs,
        library: &lib,
        library_root: Path::new("Z:/no-existe"),
        thumbs_dir: thumbs,
        threads: 2,
        max_in_flight: 0,
        cache,
    };
    analyze(files, &ctx, progress, cancel)
}

/// Corre el análisis en otro hilo.
fn spawn_analysis(
    files: Vec<SourceFile>,
    thumbs: PathBuf,
    fs: Arc<DiskFs>,
    cancel: Arc<Cancel>,
) -> mpsc::Receiver<Analysis> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let plat = CountPlatform::default();
        let a = ctx_run_cached(files, &fs, &plat, &thumbs, None, &|_| {}, &cancel);
        let _ = tx.send(a);
    });
    rx
}

/// Espera a que el contador de lecturas deje de moverse y lo devuelve.
fn settled_reads(fs: &DiskFs) -> usize {
    let mut last = fs.reads.load(Ordering::SeqCst);
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(100));
        let now = fs.reads.load(Ordering::SeqCst);
        if now == last {
            return now;
        }
        last = now;
    }
    panic!("las lecturas no se detienen en pausa");
}

#[test]
fn paused_before_start_reads_nothing_until_resumed() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 10, 16);
    let n = files.len();
    let fs = Arc::new(DiskFs::default());
    let cancel = Arc::new(Cancel::new(false));
    cancel.set_paused(true);
    let rx = spawn_analysis(files, t.path().join("th"), fs.clone(), cancel.clone());
    assert!(rx.recv_timeout(Duration::from_millis(400)).is_err(), "en pausa no debe terminar");
    assert_eq!(fs.reads.load(Ordering::SeqCst), 0, "en pausa no se lee nada");
    cancel.set_paused(false);
    let a = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    assert!(!a.cancelled);
    assert_eq!(a.analyzed.len(), n);
}

#[test]
fn pause_mid_run_stops_reading_and_resume_gives_the_same_result() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 40, 16);
    let n = files.len();
    let cancel = Arc::new(Cancel::new(false));
    let fs = Arc::new(DiskFs { jitter_seed: 3, pause_after: Some((10, cancel.clone())), ..Default::default() });
    let rx = spawn_analysis(files.clone(), t.path().join("th"), fs.clone(), cancel.clone());
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "pausado no termina");
    let paused_reads = settled_reads(&fs);
    // Solo terminan las lecturas que ya estaban en curso (a lo sumo una por lector).
    assert!(paused_reads <= 10 + SSD_READERS + 2, "leyó {paused_reads} de {n} pese a la pausa");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fs.reads.load(Ordering::SeqCst), paused_reads, "sigue leyendo en pausa");
    cancel.set_paused(false);
    let a = rx.recv_timeout(LIMIT).expect("al reanudar termina");
    assert!(!a.cancelled);
    assert_eq!(fs.reads.load(Ordering::SeqCst), n, "cada archivo se lee una sola vez");
    // Mismo resultado que sin pausa.
    let plain = ctx_run(files, &DiskFs::default(), &CountPlatform::default(), &t.path().join("th2"), 2, 0, &|_| {}, &Cancel::new(false));
    assert_eq!(fingerprint(&a), fingerprint(&plain));
}

#[test]
fn cancel_while_paused_ends_the_analysis_as_cancelled() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 40, 16);
    let n = files.len();
    let cancel = Arc::new(Cancel::new(false));
    let fs = Arc::new(DiskFs { pause_after: Some((5, cancel.clone())), ..Default::default() });
    let rx = spawn_analysis(files, t.path().join("th"), fs.clone(), cancel.clone());
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    let paused_reads = settled_reads(&fs);
    cancel.cancel();
    let a = rx.recv_timeout(LIMIT).expect("cancelar despierta la pausa");
    assert!(a.cancelled);
    assert_eq!(fs.reads.load(Ordering::SeqCst), paused_reads, "tras cancelar no se lee más");
    assert!(paused_reads < n);
}

type Events = Arc<Mutex<Vec<Progress>>>;

fn counting_events() -> (Events, impl Fn(Progress) + Sync) {
    let ev: Events = Arc::new(Mutex::new(Vec::new()));
    let e2 = ev.clone();
    (ev, move |p: Progress| e2.lock().unwrap().push(p))
}

#[test]
fn with_the_cache_unchanged_files_are_not_read_again() {
    let t = tempfile::tempdir().unwrap();
    let mut files = tree(t.path(), 8, 32);
    let xmp = t.path().join("ssd0").join("a.xmp");
    std::fs::write(&xmp, b"<x/>").unwrap();
    files.push(source(&xmp));
    let n = files.len();
    let th = t.path().join("th");
    let cache = AnalysisCache::open(&t.path().join("cache.db")).unwrap();
    let plat = CountPlatform::default();

    let fs1 = DiskFs::default();
    let first = ctx_run_cached(files.clone(), &fs1, &plat, &th, Some(&cache), &|_| {}, &Cancel::new(false));
    assert_eq!(fs1.reads.load(Ordering::SeqCst), n);
    assert_eq!(cache.len(), n, "cada resultado queda guardado");

    let fs2 = DiskFs::default();
    let (ev, progress) = counting_events();
    let second = ctx_run_cached(files.clone(), &fs2, &plat, &th, Some(&cache), &progress, &Cancel::new(false));
    assert_eq!(fs2.reads.load(Ordering::SeqCst) + fs2.hashes.load(Ordering::SeqCst), 0, "nada se relee");
    assert_eq!(fingerprint(&second), fingerprint(&first));
    for (a, b) in first.analyzed.iter().zip(&second.analyzed) {
        assert_eq!((&a.meta, &a.meta_error, a.thumb_dims), (&b.meta, &b.meta_error, b.thumb_dims));
    }
    assert!(
        ev.lock().unwrap().iter().all(|p| p.stage != "analyze"),
        "sin lecturas no hay avance de lectura que medir"
    );

    // Un archivo con otro tamaño y otro con otra fecha se releen; el resto no.
    let mut changed = files.clone();
    std::fs::write(&changed[0].path, [9u8; 40]).unwrap();
    changed[0] = source(&changed[0].path);
    changed[3].mtime = Some(42);
    let fs3 = DiskFs::default();
    let (ev, progress) = counting_events();
    let third = ctx_run_cached(changed, &fs3, &plat, &th, Some(&cache), &progress, &Cancel::new(false));
    assert_eq!(fs3.reads.load(Ordering::SeqCst), 2);
    assert_eq!(third.analyzed[0].hash, crate::hash::hash_bytes(&[9u8; 40]));
    let ev = ev.lock().unwrap();
    let last = ev.iter().rfind(|p| p.stage == "analyze").unwrap();
    assert_eq!((last.done, last.total), (2, 2), "el avance cuenta solo lo que se lee");
    assert_eq!(last.bytes_total, 40 + 32);
}

#[test]
fn a_cancelled_analysis_keeps_its_work_in_the_cache() {
    let t = tempfile::tempdir().unwrap();
    let files = tree(t.path(), 60, 16);
    let n = files.len();
    let th = t.path().join("th");
    let cache = AnalysisCache::open(&t.path().join("cache.db")).unwrap();
    let plat = CountPlatform::default();
    let cancel = Cancel::new(false);
    let progress = |p: Progress| {
        if p.stage == "analyze" && p.done == 25 {
            cancel.cancel();
        }
    };
    let fs1 = DiskFs::default();
    let a = ctx_run_cached(files.clone(), &fs1, &plat, &th, Some(&cache), &progress, &cancel);
    assert!(a.cancelled);
    let kept = cache.len();
    assert!((25..n).contains(&kept), "guardados {kept} de {n}");
    // Al volver a analizar, solo se lee lo que faltó.
    let fs2 = DiskFs::default();
    let b = ctx_run_cached(files, &fs2, &plat, &th, Some(&cache), &|_| {}, &Cancel::new(false));
    assert!(!b.cancelled);
    assert_eq!(b.analyzed.len(), n);
    assert_eq!(fs2.reads.load(Ordering::SeqCst), n - kept);
}

/// Un pánico con un archivo es un error de ese archivo: el análisis termina, el resto se
/// analiza y el presupuesto de memoria se devuelve (si no, con un tope chico se colgaría).
#[test]
fn a_panic_with_one_file_is_a_per_file_error() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let t = tempfile::tempdir().unwrap();
        let files = tree(t.path(), 7, 64);
        let fs = DiskFs::default();
        let plat = CountPlatform { panic_on: Some(3), ..Default::default() };
        let a = ctx_run(files, &fs, &plat, &t.path().join("th"), 2, 64, &|_| {}, &Cancel::new(false));
        let _ = tx.send((a.analyzed.len(), a.errors.len(), a.cancelled));
    });
    let (ok, errors, cancelled) = rx.recv_timeout(Duration::from_secs(60)).expect("el análisis no se colgó");
    // 21 archivos, uno por disco con contenido 3 (i % 7 == 3): tres errores.
    assert_eq!((ok, errors, cancelled), (18, 3, false));
}
