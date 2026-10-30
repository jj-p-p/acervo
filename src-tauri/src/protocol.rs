//! Protocolo `acervo://` (en Windows, `http://acervo.localhost/...`). Sirve medios solo por
//! identificador (hash de contenido o id de ítem o de cara), nunca por una ruta que venga en
//! la URL: la interfaz no puede pedir archivos arbitrarios del disco.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::SystemTime;

/// Recurso pedido.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    Thumb(String),
    Preview(i64),
    /// Imagen a resolución completa (zoom del visor).
    Full(i64),
    Video(i64),
    /// Copia compatible de un video (ADR-0021).
    Proxy(i64),
    Face(i64),
}

/// Interpreta la ruta de la URL (`/thumb/<64 hex>`, `/preview/<id>`, `/full/<id>`, `/video/<id>`,
/// `/proxy/<id>`, `/face/<id>`). Rechaza todo lo demás, incluidos `..`, barras extra, mayúsculas en el hash
/// e ids no positivos.
pub fn parse_route(path: &str) -> Option<Route> {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut parts = path.strip_prefix('/')?.split('/');
    let kind = parts.next()?;
    let arg = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let id = || arg.parse::<i64>().ok().filter(|&n| n > 0 && arg.bytes().all(|b| b.is_ascii_digit()));
    match kind {
        "thumb" if arg.len() == 64 && arg.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) => {
            Some(Route::Thumb(arg.to_string()))
        }
        "preview" => id().map(Route::Preview),
        "full" => id().map(Route::Full),
        "video" => id().map(Route::Video),
        "proxy" => id().map(Route::Proxy),
        "face" => id().map(Route::Face),
        _ => None,
    }
}

/// Tipo MIME de una imagen que WebView2 muestra tal cual, con su orientación EXIF; `None`
/// si hay que decodificarla (RAW, HEIC, TIFF y demás).
pub fn native_image_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jpe" | "jfif" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        _ => None,
    }
}

/// Rango de bytes a servir (inclusivo).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

/// Bytes máximos por respuesta de video: toda petición (abierta, cerrada o de sufijo) se
/// recorta a un bloque; el `Content-Range` dice lo que se entregó (ADR-0024).
pub const VIDEO_CHUNK: u64 = 4 << 20;

/// Interpreta un encabezado `Range` de un solo rango para un archivo de `len` bytes.
/// `Ok(None)` = sin rango (respuesta completa); `Err(())` = rango no satisfacible (416).
#[allow(clippy::result_unit_err)]
pub fn parse_range(header: Option<&str>, len: u64) -> Result<Option<ByteRange>, ()> {
    let Some(h) = header else { return Ok(None) };
    let spec = h.trim().strip_prefix("bytes=").ok_or(())?;
    // Varios rangos ("0-1,4-5") no se interpretan como números y caen en el error de abajo.
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    if len == 0 {
        return Err(());
    }
    let r = if a.is_empty() {
        // Sufijo: los últimos N bytes.
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        let start = len.saturating_sub(n);
        ByteRange { start, end: (len - 1).min(start.saturating_add(VIDEO_CHUNK - 1)) }
    } else {
        let start: u64 = a.parse().map_err(|_| ())?;
        if start >= len {
            return Err(());
        }
        let end = if b.is_empty() {
            len - 1
        } else {
            let e: u64 = b.parse().map_err(|_| ())?;
            if e < start {
                return Err(());
            }
            e.min(len - 1)
        };
        ByteRange { start, end: end.min(start.saturating_add(VIDEO_CHUNK - 1)) }
    };
    Ok(Some(r))
}

/// Tipo MIME de un video por su extensión. MOV y 3GP son la misma familia ISO BMFF que MP4
/// y se anuncian como `video/mp4`: WebView2 rechaza `video/quicktime` aunque el contenido
/// sea H.264 que sabe reproducir (ADR-0021).
pub fn video_mime(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("mp4" | "m4v" | "mov" | "3gp" | "3g2") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("mts" | "m2ts") => "video/mp2t",
        Some("avi") => "video/x-msvideo",
        _ => "application/octet-stream",
    }
}

/// Archivo de la caché con su tamaño y fecha de modificación.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheEntry {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
}

/// Qué archivos borrar para que el total no supere `cap`: los más antiguos primero.
pub fn prune_selection(mut entries: Vec<CacheEntry>, cap: u64) -> Vec<PathBuf> {
    let total: u64 = entries.iter().map(|e| e.size).sum();
    if total <= cap {
        return Vec::new();
    }
    entries.sort_by(|a, b| a.modified.cmp(&b.modified).then_with(|| a.path.cmp(&b.path)));
    let mut excess = total - cap;
    let mut out = Vec::new();
    for e in entries {
        if excess == 0 {
            break;
        }
        excess = excess.saturating_sub(e.size);
        out.push(e.path);
    }
    out
}

/// Recorta la caché de `dir` (solo archivos `.jpg` directamente dentro, que son de la app)
/// hasta `cap` bytes. Nunca toca nada fuera de `dir`.
pub fn prune_cache_dir(dir: &Path, cap: u64) {
    prune_cache_dir_ext(dir, cap, "jpg");
}

/// Archivos `.<ext>` directamente dentro de `dir`.
pub fn cache_entries(dir: &Path, ext: &str) -> Vec<CacheEntry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.filter_map(|e| e.ok())
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let p = e.path();
            let ok = p.extension().and_then(|x| x.to_str()) == Some(ext);
            let modified = m.modified().ok()?;
            (m.is_file() && ok).then_some(CacheEntry { path: p, size: m.len(), modified })
        })
        .collect()
}

/// Como `prune_cache_dir`, para los archivos `.<ext>` de `dir`.
pub fn prune_cache_dir_ext(dir: &Path, cap: u64, ext: &str) {
    let entries = cache_entries(dir, ext);
    for p in prune_selection(entries, cap) {
        if p.parent() == Some(dir) {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Recorte de una cara con margen, en píxeles de la imagen: caja normalizada `(x, y, w, h)`
/// agrandada un `margin` por lado y ajustada a los bordes. `None` si queda vacía.
pub fn face_crop(img_w: u32, img_h: u32, x: f32, y: f32, w: f32, h: f32, margin: f32) -> Option<(u32, u32, u32, u32)> {
    if ![x, y, w, h, margin].iter().all(|v| v.is_finite()) || w <= 0.0 || h <= 0.0 || margin < 0.0 {
        return None;
    }
    let (iw, ih) = (img_w as f32, img_h as f32);
    let (bw, bh) = (w * iw, h * ih);
    let side = bw.max(bh) * (1.0 + 2.0 * margin);
    let cx = (x + w / 2.0) * iw;
    let cy = (y + h / 2.0) * ih;
    let x0 = (cx - side / 2.0).max(0.0).floor();
    let y0 = (cy - side / 2.0).max(0.0).floor();
    let x1 = (cx + side / 2.0).min(iw).ceil();
    let y1 = (cy + side / 2.0).min(ih).ceil();
    if !(x1 > x0 && y1 > y0 && side.is_finite()) {
        return None;
    }
    Some((x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

type Job = Box<dyn FnOnce() + Send + 'static>;

/// Grupo fijo de hilos con una cola: el protocolo no crea un hilo por petición (ADR-0024).
/// Un pánico en una tarea no mata al hilo.
pub struct Pool {
    tx: Mutex<mpsc::Sender<Job>>,
}

impl Pool {
    pub fn new(name: &str, threads: usize) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..threads.max(1) {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("{name}-{i}")).spawn(move || loop {
                let job = lock(&rx).recv();
                match job {
                    Ok(job) => {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    }
                    Err(_) => break,
                }
            });
        }
        Self { tx: Mutex::new(tx) }
    }

    /// Encola una tarea. Si el grupo ya no existe, la corre en este hilo.
    pub fn submit(&self, job: Job) {
        if let Err(mpsc::SendError(job)) = lock(&self.tx).send(job) {
            job();
        }
    }
}

/// Semáforo contable simple (decodificaciones pesadas a la vez).
pub struct Semaphore {
    free: Mutex<usize>,
    cv: Condvar,
}

pub struct Permit<'a>(&'a Semaphore);

impl Semaphore {
    pub const fn new(n: usize) -> Self {
        Self { free: Mutex::new(n), cv: Condvar::new() }
    }

    pub fn acquire(&self) -> Permit<'_> {
        let mut g = lock(&self.free);
        while *g == 0 {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        *g -= 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *lock(&self.0.free) += 1;
        self.0.cv.notify_one();
    }
}

/// Claves en preparación: dos peticiones del mismo recurso no lo decodifican dos veces; la
/// segunda espera y después lo encuentra en la caché.
pub struct InFlight {
    keys: Mutex<HashSet<String>>,
    cv: Condvar,
}

pub struct InFlightGuard<'a> {
    owner: &'a InFlight,
    key: String,
}

impl InFlight {
    pub fn new() -> Self {
        Self { keys: Mutex::new(HashSet::new()), cv: Condvar::new() }
    }

    pub fn enter(&self, key: String) -> InFlightGuard<'_> {
        let mut g = lock(&self.keys);
        while g.contains(&key) {
            g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        g.insert(key.clone());
        InFlightGuard { owner: self, key }
    }
}

impl Default for InFlight {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        lock(&self.owner.keys).remove(&self.key);
        self.owner.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    /// Máximo de tareas simultáneas observado al encolar 12 tareas lentas.
    fn max_concurrency(run: impl Fn(Box<dyn FnOnce() + Send>) + Sync, n: usize) -> usize {
        let now = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = mpsc::channel();
        for _ in 0..n {
            let (now, max, done_tx) = (now.clone(), max.clone(), done_tx.clone());
            run(Box::new(move || {
                let c = now.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(c, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(30));
                now.fetch_sub(1, Ordering::SeqCst);
                let _ = done_tx.send(());
            }));
        }
        for _ in 0..n {
            done_rx.recv_timeout(Duration::from_secs(10)).expect("las tareas terminan");
        }
        max.load(Ordering::SeqCst)
    }

    #[test]
    fn the_pool_bounds_concurrency_and_survives_panics() {
        let pool = Pool::new("prueba", 3);
        pool.submit(Box::new(|| panic!("tarea rota")));
        let max = max_concurrency(|j| pool.submit(j), 12);
        assert!((2..=3).contains(&max), "a lo sumo 3 a la vez: {max}");
    }

    #[test]
    fn the_semaphore_bounds_heavy_work() {
        let sem = Arc::new(Semaphore::new(2));
        let max = max_concurrency(
            |j| {
                let sem = sem.clone();
                std::thread::spawn(move || {
                    let _p = sem.acquire();
                    j();
                });
            },
            8,
        );
        assert_eq!(max, 2);
    }

    #[test]
    fn requests_for_the_same_key_wait_for_each_other() {
        let f = Arc::new(InFlight::new());
        let same = max_concurrency(
            |j| {
                let f = f.clone();
                std::thread::spawn(move || {
                    let _g = f.enter("full/1".into());
                    j();
                });
            },
            4,
        );
        assert_eq!(same, 1, "la misma clave, de a una");
        let seq = AtomicUsize::new(0);
        let different = max_concurrency(
            |j| {
                let f = f.clone();
                let k = format!("full/{}", seq.fetch_add(1, Ordering::SeqCst));
                std::thread::spawn(move || {
                    let _g = f.enter(k);
                    j();
                });
            },
            4,
        );
        assert!(different > 1, "claves distintas no se esperan: {different}");
    }

    const H: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn routes_accept_only_identifiers() {
        assert_eq!(parse_route(&format!("/thumb/{H}")), Some(Route::Thumb(H.into())));
        assert_eq!(parse_route(&format!("/thumb/{H}?v=1")), Some(Route::Thumb(H.into())));
        assert_eq!(parse_route("/preview/12"), Some(Route::Preview(12)));
        assert_eq!(parse_route("/full/12"), Some(Route::Full(12)));
        assert_eq!(parse_route("/full/0"), None);
        assert_eq!(parse_route("/full/12/x"), None);
        assert_eq!(parse_route("/video/3"), Some(Route::Video(3)));
        assert_eq!(parse_route("/proxy/4"), Some(Route::Proxy(4)));
        assert_eq!(parse_route("/face/9"), Some(Route::Face(9)));
        for bad in [
            "/thumb/../../etc",
            &format!("/thumb/{}", H.to_uppercase()),
            &format!("/thumb/{}", &H[1..]),
            &format!("/thumb/{H}/x"),
            "/preview/0",
            "/preview/-1",
            "/preview/+5",
            "/preview/1e3",
            "/video/",
            "/proxy/0",
            "/proxy/x",
            "/file/C:/x.jpg",
            "preview/1",
            "/",
            "",
        ] {
            assert_eq!(parse_route(bad), None, "{bad}");
        }
    }

    #[test]
    fn ranges_follow_rfc_7233_for_single_ranges() {
        assert_eq!(parse_range(None, 100), Ok(None));
        assert_eq!(parse_range(Some("bytes=0-9"), 100), Ok(Some(ByteRange { start: 0, end: 9 })));
        assert_eq!(parse_range(Some("bytes=90-200"), 100), Ok(Some(ByteRange { start: 90, end: 99 })));
        assert_eq!(parse_range(Some("bytes=-10"), 100), Ok(Some(ByteRange { start: 90, end: 99 })));
        assert_eq!(parse_range(Some("bytes=-500"), 100), Ok(Some(ByteRange { start: 0, end: 99 })));
        assert_eq!(parse_range(Some("bytes=50-"), 100), Ok(Some(ByteRange { start: 50, end: 99 })));
        // Toda forma se recorta a un bloque: abierta, cerrada y de sufijo.
        let big = VIDEO_CHUNK * 3;
        assert_eq!(parse_range(Some("bytes=0-"), big), Ok(Some(ByteRange { start: 0, end: VIDEO_CHUNK - 1 })));
        assert_eq!(
            parse_range(Some(&format!("bytes=10-{}", big - 1)), big),
            Ok(Some(ByteRange { start: 10, end: 10 + VIDEO_CHUNK - 1 }))
        );
        assert_eq!(
            parse_range(Some(&format!("bytes=-{}", big)), big),
            Ok(Some(ByteRange { start: 0, end: VIDEO_CHUNK - 1 }))
        );
        assert_eq!(
            parse_range(Some("bytes=-10"), big),
            Ok(Some(ByteRange { start: big - 10, end: big - 1 })),
            "un sufijo chico entra completo"
        );
        assert_eq!(
            parse_range(Some(&format!("bytes=0-{}", u64::MAX)), big),
            Ok(Some(ByteRange { start: 0, end: VIDEO_CHUNK - 1 }))
        );
        for bad in ["bytes=100-", "bytes=5-2", "bytes=-0", "bytes=a-b", "items=0-1", "bytes=0-1,4-5", "bytes=-"] {
            assert_eq!(parse_range(Some(bad), 100), Err(()), "{bad}");
        }
        assert_eq!(parse_range(Some("bytes=0-0"), 0), Err(()));
    }

    #[test]
    fn video_types_by_extension() {
        assert_eq!(video_mime(Path::new("a.MP4")), "video/mp4");
        // MOV y 3GP se anuncian como MP4: WebView2 no acepta video/quicktime.
        assert_eq!(video_mime(Path::new("a.mov")), "video/mp4");
        assert_eq!(video_mime(Path::new("a.MOV")), "video/mp4");
        assert_eq!(video_mime(Path::new("a.3gp")), "video/mp4");
        assert_eq!(video_mime(Path::new("a.webm")), "video/webm");
        assert_eq!(video_mime(Path::new("a.mts")), "video/mp2t");
        assert_eq!(video_mime(Path::new("a")), "application/octet-stream");
    }

    fn entry(name: &str, size: u64, age: u64) -> CacheEntry {
        CacheEntry { path: PathBuf::from(name), size, modified: SystemTime::UNIX_EPOCH + Duration::from_secs(1000 - age) }
    }

    #[test]
    fn pruning_removes_the_oldest_until_under_the_cap() {
        let e = vec![entry("nuevo", 40, 1), entry("viejo", 30, 9), entry("medio", 30, 5)];
        assert!(prune_selection(e.clone(), 100).is_empty());
        assert_eq!(prune_selection(e.clone(), 99), vec![PathBuf::from("viejo")]);
        assert_eq!(prune_selection(e.clone(), 40), vec![PathBuf::from("viejo"), PathBuf::from("medio")]);
        assert_eq!(prune_selection(e, 0).len(), 3);
    }

    #[test]
    fn pruning_a_directory_only_touches_its_own_jpgs() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("previews");
        std::fs::create_dir(&cache).unwrap();
        std::fs::write(cache.join("a.jpg"), vec![0u8; 100]).unwrap();
        std::fs::write(cache.join("nota.txt"), vec![0u8; 500]).unwrap();
        std::fs::create_dir(cache.join("sub")).unwrap();
        std::fs::write(cache.join("sub").join("b.jpg"), vec![0u8; 500]).unwrap();
        std::fs::write(dir.path().join("fuera.jpg"), vec![0u8; 500]).unwrap();
        prune_cache_dir(&cache, 0);
        assert!(!cache.join("a.jpg").exists());
        assert!(cache.join("nota.txt").exists());
        assert!(cache.join("sub").join("b.jpg").exists());
        assert!(dir.path().join("fuera.jpg").exists());
    }

    #[test]
    fn pruning_by_extension_leaves_other_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.mp4"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.path().join("b.decision"), vec![0u8; 500]).unwrap();
        std::fs::write(dir.path().join("c.jpg"), vec![0u8; 500]).unwrap();
        prune_cache_dir_ext(dir.path(), 0, "mp4");
        assert!(!dir.path().join("a.mp4").exists());
        assert!(dir.path().join("b.decision").exists());
        assert!(dir.path().join("c.jpg").exists());
        assert_eq!(cache_entries(dir.path(), "jpg").len(), 1);
    }

    #[test]
    fn face_crops_are_square_with_margin_and_clamped() {
        // Caja de 100x100 en el centro de 1000x1000, 20 % de margen: 140 px.
        assert_eq!(face_crop(1000, 1000, 0.45, 0.45, 0.1, 0.1, 0.2), Some((430, 430, 140, 140)));
        // En la esquina se recorta al borde.
        let (x, y, w, h) = face_crop(1000, 500, 0.0, 0.0, 0.1, 0.2, 0.2).unwrap();
        assert_eq!((x, y), (0, 0));
        assert!(w <= 1000 && h <= 500 && w > 0 && h > 0);
        assert_eq!(face_crop(1000, 1000, 2.0, 2.0, 0.1, 0.1, 0.2), None);
        assert_eq!(face_crop(1000, 1000, 0.5, 0.5, f32::NAN, 0.1, 0.2), None);
    }
}
