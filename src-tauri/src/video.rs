//! Reproducción de videos en el visor (ADR-0021): decide si el original se reproduce tal
//! cual o si hace falta una copia compatible (H.264 + AAC en MP4), prepara esa copia con
//! Media Foundation (a pedido o, si el usuario lo activa, en segundo plano) y la guarda en la
//! caché de la app con un tope de tamaño. Los originales nunca se modifican.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use acervo_core::db::blob_hash;
use acervo_core::model::{Hash32, MediaKind};
use acervo_core::video::{self, container_of, decide, decide_unreadable, Container, Playback};
use acervo_win::transcode::{self, TranscodeOptions, PROBE_TIMEOUT};
use serde::Serialize;

use crate::protocol::{cache_entries, prune_selection};
use crate::state::AppState;

/// Tope de la caché de copias compatibles.
pub const PROXY_CACHE_CAP: u64 = 10 << 30;
/// En segundo plano solo se llena hasta esta fracción del tope: nunca se desalojan copias
/// para hacer otras que nadie pidió.
pub const BACKGROUND_FILL: f64 = 0.8;
/// Conversiones simultáneas como máximo.
pub const MAX_RUNNING: usize = 2;
/// Un temporal abandonado (cierre de la app a mitad) se borra pasado este tiempo.
const STALE_TMP: Duration = Duration::from_secs(3600);

/// Estado de la copia compatible de un video (contrato `ProxyStatus`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyStatus {
    /// "none", "running", "ready" o "failed".
    pub state: &'static str,
    /// Fracción hecha (0..1); negativa si no se conoce la duración.
    pub progress: f64,
    pub error: Option<String>,
}

impl ProxyStatus {
    fn of(state: &'static str) -> Self {
        Self { state, progress: if state == "ready" { 1.0 } else { 0.0 }, error: None }
    }
}

/// Cómo reproducir un video (contrato `VideoPlayback`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackInfo {
    /// "direct", "proxy" o "unsupported".
    pub mode: &'static str,
    pub reason: Option<String>,
    pub proxy: ProxyStatus,
}

pub fn playback_info(p: &Playback, proxy: ProxyStatus) -> PlaybackInfo {
    match p {
        Playback::Direct => PlaybackInfo { mode: "direct", reason: None, proxy },
        Playback::Proxy { reason } => PlaybackInfo { mode: "proxy", reason: Some(reason.clone()), proxy },
        Playback::Unsupported { reason } => PlaybackInfo { mode: "unsupported", reason: Some(reason.clone()), proxy },
    }
}

struct Job {
    cancel: Arc<AtomicBool>,
    /// Avance en milésimas; `u64::MAX` = desconocido.
    progress: Arc<AtomicU64>,
    error: Mutex<Option<String>>,
    finished: AtomicBool,
    background: bool,
}

/// Decisiones y conversiones de video de la app.
#[derive(Default)]
pub struct Videos {
    decisions: Mutex<HashMap<Hash32, Playback>>,
    jobs: Mutex<HashMap<Hash32, Arc<Job>>>,
    tmp_seq: AtomicU64,
    /// Recorrido en segundo plano: (generación, último id visto, cantidad de videos).
    cursor: Mutex<(u64, i64, i64)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn proxy_path(dir: &Path, hash: &Hash32) -> PathBuf {
    dir.join(video::proxy_file_name(hash))
}

fn ext_of(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Sondea el archivo y decide. Un MP4/MOV sin caja `moov` se reconoce aparte para dar un
/// mensaje claro y no intentar convertirlo.
pub fn probe_decision(path: &Path) -> Playback {
    let ext = ext_of(path);
    match transcode::probe(path, PROBE_TIMEOUT) {
        Ok(p) => decide(&ext, &p),
        Err(e) => {
            let incomplete = container_of(&ext) == Container::Mp4
                && matches!(acervo_meta::read_meta(path), Err(acervo_meta::MetaError::Corrupt(m)) if m.contains("moov"));
            decide_unreadable(&ext, incomplete, &e.to_string())
        }
    }
}

/// Recorta la caché de copias: borra las `.mp4` más antiguas hasta `cap` (sin tocar
/// `keep`) y los temporales abandonados.
pub fn prune_videos_dir(dir: &Path, cap: u64, keep: Option<&Path>) {
    let entries: Vec<_> = cache_entries(dir, "mp4").into_iter().filter(|e| Some(e.path.as_path()) != keep).collect();
    let keep_size = keep.and_then(|k| std::fs::metadata(k).ok()).map(|m| m.len()).unwrap_or(0);
    for p in prune_selection(entries, cap.saturating_sub(keep_size)) {
        if p.parent() == Some(dir) {
            let _ = std::fs::remove_file(p);
        }
    }
    let now = SystemTime::now();
    for e in cache_entries(dir, "tmp") {
        if now.duration_since(e.modified).map(|d| d > STALE_TMP).unwrap_or(false) && e.path.parent() == Some(dir) {
            let _ = std::fs::remove_file(e.path);
        }
    }
}

fn cache_size(dir: &Path) -> u64 {
    cache_entries(dir, "mp4").iter().map(|e| e.size).sum()
}

impl Videos {
    /// Decisión para este contenido: memoria, archivo en la caché o sondeo.
    pub fn decision(&self, dir: &Path, path: &Path, hash: &Hash32) -> Playback {
        if let Some(d) = lock(&self.decisions).get(hash) {
            return d.clone();
        }
        let file = dir.join(video::decision_file_name(hash));
        let d = match std::fs::read_to_string(&file).ok().as_deref().and_then(video::decision_from_text) {
            Some(d) => d,
            None => {
                let d = probe_decision(path);
                // "No se puede" no se guarda en disco: puede depender de los códecs instalados
                // (o de un disco que no respondió), y se vuelve a evaluar al reiniciar la app.
                if !matches!(d, Playback::Unsupported { .. }) && std::fs::create_dir_all(dir).is_ok() {
                    let tmp = file.with_extension("decision.tmp");
                    if std::fs::write(&tmp, video::decision_to_text(&d)).is_ok() && std::fs::rename(&tmp, &file).is_err() {
                        let _ = std::fs::remove_file(&tmp);
                    }
                }
                d
            }
        };
        lock(&self.decisions).insert(*hash, d.clone());
        d
    }

    pub fn status(&self, dir: &Path, hash: &Hash32) -> ProxyStatus {
        if let Some(job) = lock(&self.jobs).get(hash) {
            if let Some(e) = lock(&job.error).clone() {
                return ProxyStatus { state: "failed", progress: 0.0, error: Some(e) };
            }
            if !job.finished.load(Ordering::SeqCst) {
                let p = job.progress.load(Ordering::Relaxed);
                return ProxyStatus { state: "running", progress: if p == u64::MAX { -1.0 } else { p as f64 / 1000.0 }, error: None };
            }
        }
        if proxy_path(dir, hash).is_file() {
            ProxyStatus::of("ready")
        } else {
            ProxyStatus::of("none")
        }
    }

    /// Marca la copia como recién usada (la poda borra primero las más antiguas).
    pub fn touch(&self, dir: &Path, hash: &Hash32) {
        if let Ok(f) = std::fs::File::options().write(true).open(proxy_path(dir, hash)) {
            let _ = f.set_modified(SystemTime::now());
        }
    }

    fn running(&self) -> usize {
        lock(&self.jobs).values().filter(|j| !j.finished.load(Ordering::SeqCst)).count()
    }

    /// Empieza a preparar la copia si hace falta. Idempotente: si ya está lista o en curso,
    /// solo devuelve el estado. Un intento fallido anterior se reintenta.
    pub fn prepare(self: &Arc<Self>, dir: &Path, src: &Path, hash: Hash32, background: bool) -> Result<ProxyStatus, String> {
        let st = self.status(dir, &hash);
        if st.state == "ready" || st.state == "running" {
            return Ok(st);
        }
        let mut jobs = lock(&self.jobs);
        if jobs.values().filter(|j| !j.finished.load(Ordering::SeqCst)).count() >= MAX_RUNNING {
            if !background {
                // La que pide el usuario tiene prioridad sobre las de segundo plano.
                if let Some(j) = jobs.values().find(|j| j.background && !j.finished.load(Ordering::SeqCst)) {
                    j.cancel.store(true, Ordering::SeqCst);
                }
            }
            if jobs.values().filter(|j| !j.finished.load(Ordering::SeqCst) && !j.cancel.load(Ordering::SeqCst)).count() >= MAX_RUNNING {
                return Err("ya hay otras conversiones de video en curso; espera a que terminen".into());
            }
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("no se pudo crear la caché de videos: {e}"))?;
        let job = Arc::new(Job {
            cancel: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(AtomicU64::new(0)),
            error: Mutex::new(None),
            finished: AtomicBool::new(false),
            background,
        });
        jobs.insert(hash, job.clone());
        drop(jobs);
        let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
        let final_path = proxy_path(dir, &hash);
        let tmp = dir.join(format!("{}.{}-{seq}.tmp", video::proxy_file_name(&hash), std::process::id()));
        let (me, src, dir) = (self.clone(), src.to_path_buf(), dir.to_path_buf());
        let spawned = std::thread::Builder::new().name("acervo-copia-video".into()).spawn(move || {
            // Mientras se prepara un video que se está mirando, el equipo no se suspende.
            let _awake = (!background).then(crate::power::KeepAwake::new);
            let progress = job.progress.clone();
            let opts = TranscodeOptions { low_priority: background, ..TranscodeOptions::default() };
            // Un pánico en la conversión termina como error: el visor no queda esperando.
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                transcode::transcode(
                    &src,
                    &tmp,
                    opts,
                    job.cancel.clone(),
                    Arc::new(move |f: f64| progress.store(if f < 0.0 { u64::MAX } else { (f * 1000.0) as u64 }, Ordering::Relaxed)),
                )
            }))
            .unwrap_or_else(|_| Err(std::io::Error::other("fallo interno de la conversión")));
            let outcome = r.and_then(|_| {
                if job.cancel.load(Ordering::SeqCst) {
                    return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "conversión cancelada"));
                }
                std::fs::rename(&tmp, &final_path)
            });
            match outcome {
                Ok(()) => {
                    prune_videos_dir(&dir, PROXY_CACHE_CAP, Some(&final_path));
                    job.finished.store(true, Ordering::SeqCst);
                    me.forget(&hash, &job);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    let cancelled = e.kind() == std::io::ErrorKind::Interrupted || job.cancel.load(Ordering::SeqCst);
                    *lock(&job.error) = Some(format!("no se pudo preparar una copia compatible: {e}"));
                    job.finished.store(true, Ordering::SeqCst);
                    // Una cancelación o un fallo en segundo plano no dejan rastro: abrirlo
                    // en el visor lo vuelve a intentar.
                    if cancelled || job.background {
                        me.forget(&hash, &job);
                    }
                }
            }
        });
        if let Err(e) = spawned {
            lock(&self.jobs).remove(&hash);
            return Err(format!("no se pudo iniciar la conversión: {e}"));
        }
        Ok(ProxyStatus { state: "running", progress: 0.0, error: None })
    }

    /// Quita el trabajo del mapa si sigue siendo ese.
    fn forget(&self, hash: &Hash32, job: &Arc<Job>) {
        let mut jobs = lock(&self.jobs);
        if jobs.get(hash).is_some_and(|j| Arc::ptr_eq(j, job)) {
            jobs.remove(hash);
        }
    }

    pub fn cancel(&self, hash: &Hash32) {
        if let Some(job) = lock(&self.jobs).remove(hash) {
            job.cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn cancel_background(&self) {
        let mut jobs = lock(&self.jobs);
        jobs.retain(|_, j| {
            if j.background && !j.finished.load(Ordering::SeqCst) {
                j.cancel.store(true, Ordering::SeqCst);
                false
            } else {
                true
            }
        });
    }
}

/// Ítem de video por id: (ruta, hash).
fn video_item(state: &AppState, id: i64) -> Result<(PathBuf, Hash32), String> {
    match crate::serve::item(state, id) {
        Some((path, MediaKind::Video, hash)) => Ok((path, hash)),
        Some(_) => Err("no es un video".into()),
        None => Err("no se encontró el video".into()),
    }
}

type St<'a> = tauri::State<'a, Arc<AppState>>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("el trabajo terminó de forma inesperada: {e}"))?
}

#[tauri::command]
pub async fn video_playback(state: St<'_>, id: i64) -> Result<PlaybackInfo, String> {
    let state = state.inner().clone();
    blocking(move || {
        let (path, hash) = video_item(&state, id)?;
        let dir = state.videos_dir();
        let d = state.videos.decision(&dir, &path, &hash);
        let st = state.videos.status(&dir, &hash);
        if st.state == "ready" {
            state.videos.touch(&dir, &hash);
        }
        Ok(playback_info(&d, st))
    })
    .await
}

#[tauri::command]
pub async fn video_prepare(state: St<'_>, id: i64) -> Result<ProxyStatus, String> {
    let state = state.inner().clone();
    blocking(move || {
        let (path, hash) = video_item(&state, id)?;
        let dir = state.videos_dir();
        if let Playback::Unsupported { reason } = state.videos.decision(&dir, &path, &hash) {
            return Err(format!("no se puede convertir: {reason}"));
        }
        state.videos.prepare(&dir, &path, hash, false)
    })
    .await
}

// Asíncronos: `video_item` consulta la base, y un comando síncrono la esperaría en el hilo de
// la ventana (ADR-0024).
#[tauri::command]
pub async fn video_status(state: St<'_>, id: i64) -> Result<ProxyStatus, String> {
    let state = state.inner().clone();
    blocking(move || {
        let (_, hash) = video_item(&state, id)?;
        Ok(state.videos.status(&state.videos_dir(), &hash))
    })
    .await
}

#[tauri::command]
pub async fn video_cancel(state: St<'_>, id: i64) -> Result<(), String> {
    let state = state.inner().clone();
    blocking(move || {
        let (_, hash) = video_item(&state, id)?;
        state.videos.cancel(&hash);
        Ok(())
    })
    .await
}

/// Paso del trabajador en segundo plano: si el usuario lo activó, no hay un trabajo largo en
/// curso ni otra conversión, y la caché tiene lugar, revisa los siguientes videos y empieza
/// la copia del primero que la necesite (con prioridad baja), en su propio hilo.
pub fn background_pass(state: &AppState) {
    let videos = &state.videos;
    let enabled = state.settings().video_proxies_background;
    if !enabled || state.is_busy() {
        videos.cancel_background();
        return;
    }
    if videos.running() > 0 {
        return;
    }
    let dir = state.videos_dir();
    if cache_size(&dir) as f64 >= PROXY_CACHE_CAP as f64 * BACKGROUND_FILL {
        return;
    }
    let Some((lib, generation)) = state.library_with_generation() else { return };
    let conn = lib.db().conn();
    let Ok(count) = conn.query_row("SELECT COUNT(*) FROM items WHERE kind = 'video' AND pending = 0", [], |r| r.get::<_, i64>(0)) else {
        return;
    };
    let after = {
        let mut c = lock(&videos.cursor);
        if c.0 != generation || c.2 != count {
            *c = (generation, 0, count);
        }
        c.1
    };
    let rows: Vec<(i64, String, Vec<u8>)> = conn
        .prepare("SELECT id, rel_path, hash FROM items WHERE kind = 'video' AND pending = 0 AND id > ?1 ORDER BY id LIMIT 8")
        .and_then(|mut s| s.query_map([after], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect())
        .unwrap_or_default();
    drop(conn);
    for (id, rel, hash) in rows {
        lock(&videos.cursor).1 = id;
        let hash = blob_hash(hash);
        let path = lib.abs(&rel);
        if matches!(videos.decision(&dir, &path, &hash), Playback::Proxy { .. }) && videos.status(&dir, &hash).state == "none" {
            let _ = videos.prepare(&dir, &path, hash, true);
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_info_maps_modes() {
        let none = ProxyStatus::of("none");
        assert_eq!(playback_info(&Playback::Direct, none.clone()).mode, "direct");
        let p = playback_info(&Playback::Proxy { reason: "AC-3".into() }, none.clone());
        assert_eq!((p.mode, p.reason.as_deref()), ("proxy", Some("AC-3")));
        assert_eq!(playback_info(&Playback::Unsupported { reason: "x".into() }, none).mode, "unsupported");
        assert_eq!(ProxyStatus::of("ready").progress, 1.0);
    }

    #[test]
    fn status_reports_ready_only_for_an_existing_copy() {
        let dir = tempfile::tempdir().unwrap();
        let v = Videos::default();
        let h = Hash32([7; 32]);
        assert_eq!(v.status(dir.path(), &h).state, "none");
        std::fs::write(proxy_path(dir.path(), &h), b"mp4").unwrap();
        assert_eq!(v.status(dir.path(), &h).state, "ready");
    }

    #[test]
    fn decisions_are_cached_on_disk_and_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let h = Hash32([9; 32]);
        // Una decisión guardada se usa sin abrir el archivo (que ni existe).
        std::fs::write(dir.path().join(video::decision_file_name(&h)), video::decision_to_text(&Playback::Proxy { reason: "AVI".into() })).unwrap();
        let v = Videos::default();
        let d = v.decision(dir.path(), Path::new("Z:/no/existe.avi"), &h);
        assert_eq!(d, Playback::Proxy { reason: "AVI".into() });
        std::fs::remove_file(dir.path().join(video::decision_file_name(&h))).unwrap();
        assert_eq!(v.decision(dir.path(), Path::new("Z:/no/existe.avi"), &h), d, "segunda vez desde memoria");
    }

    #[test]
    fn an_unreadable_file_is_unsupported_only_for_this_session() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("roto.avi");
        std::fs::write(&src, b"no es un video").unwrap();
        let cache = dir.path().join("cache");
        let h = Hash32([1; 32]);
        let d = Videos::default().decision(&cache, &src, &h);
        assert!(matches!(d, Playback::Unsupported { .. }), "{d:?}");
        assert!(!cache.join(video::decision_file_name(&h)).exists(), "no se guarda en disco");
    }

    #[test]
    fn an_mp4_without_moov_is_reported_as_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("cortado.mp4");
        // ftyp + mdat sin moov.
        let mut b = Vec::new();
        b.extend_from_slice(&16u32.to_be_bytes());
        b.extend_from_slice(b"ftypisom\0\0\0\0");
        b.extend_from_slice(&4008u32.to_be_bytes());
        b.extend_from_slice(b"mdat");
        b.extend(std::iter::repeat_n(0x5au8, 4000));
        std::fs::write(&src, &b).unwrap();
        match probe_decision(&src) {
            Playback::Unsupported { reason } => assert!(reason.contains("incompleto"), "{reason}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn pruning_keeps_the_new_copy_and_clears_stale_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("viejo.mp4");
        let new = dir.path().join("nuevo.mp4");
        std::fs::write(&old, vec![0u8; 600]).unwrap();
        std::fs::write(&new, vec![0u8; 600]).unwrap();
        // El nuevo es más antiguo en disco, pero es el que se acaba de hacer: no se toca.
        let t = SystemTime::now() - Duration::from_secs(10_000);
        std::fs::File::options().write(true).open(&new).unwrap().set_modified(t).unwrap();
        let stale = dir.path().join("x.mp4.1-0.tmp");
        std::fs::write(&stale, b"a").unwrap();
        std::fs::File::options().write(true).open(&stale).unwrap().set_modified(t).unwrap();
        let fresh = dir.path().join("y.mp4.1-1.tmp");
        std::fs::write(&fresh, b"a").unwrap();
        prune_videos_dir(dir.path(), 1000, Some(&new));
        assert!(new.exists());
        assert!(!old.exists());
        assert!(!stale.exists());
        assert!(fresh.exists(), "un temporal reciente puede ser una conversión en curso");
    }

    #[test]
    fn cancel_and_failed_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let v = Arc::new(Videos::default());
        let h = Hash32([3; 32]);
        let src = dir.path().join("roto.mts");
        std::fs::write(&src, b"basura").unwrap();
        let cache = dir.path().join("cache");
        assert_eq!(v.prepare(&cache, &src, h, false).unwrap().state, "running");
        // Termina en error enseguida y el estado lo dice, con mensaje.
        let start = std::time::Instant::now();
        loop {
            let s = v.status(&cache, &h);
            if s.state == "failed" {
                assert!(s.error.unwrap().contains("copia compatible"));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no terminó");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(cache_entries(&cache, "tmp").is_empty(), "no quedan temporales");
        // Cancelar olvida el trabajo.
        v.cancel(&h);
        assert_eq!(v.status(&cache, &h).state, "none");
    }
}
