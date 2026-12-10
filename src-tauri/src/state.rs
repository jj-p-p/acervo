//! Shared state of the application.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};
use std::time::{Duration, Instant};

use acervo_core::geo::GeoIndex;
use acervo_core::library::Library;
use acervo_core::model::{JobControl, LogLevel, Progress};
use acervo_win::{WinFaceEngine, WinFs, WinPlatform};
use serde::Serialize;
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Emitter, Manager};

use crate::activity::{JobLog, LogBatch};
use crate::config::{cache_dir, config_path, logs_dir, Config, Settings};
use crate::power::KeepAwake;
use crate::taskbar;
use crate::session::ImportSession;

/// Evento `job-progress` (contrato `JobProgress`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub job: &'static str,
    pub stage: &'static str,
    pub done: u64,
    pub total: u64,
    pub detail: Option<String>,
    /// Bytes processed and total of the stage (0 and 0 if not applicable).
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// The job is paused (ADR-0017). Completed by `AppState::emit_progress`.
    pub paused: bool,
}

impl JobProgress {
    pub fn new(job: &'static str, stage: &'static str, done: u64, total: u64, detail: Option<String>) -> Self {
        Self { job, stage, done, total, detail, bytes_done: 0, bytes_total: 0, paused: false }
    }

    pub fn from_core(job: &'static str, p: Progress) -> Self {
        Self {
            job,
            stage: p.stage,
            done: p.done,
            total: p.total,
            detail: p.detail,
            bytes_done: p.bytes_done,
            bytes_total: p.bytes_total,
            paused: false,
        }
    }
}

/// Face engine: created the first time it is needed. If it fails, the error is stored
/// and faces are disabled without affecting the rest.
#[derive(Default)]
pub struct FaceSlot {
    pub engine: Option<Arc<WinFaceEngine>>,
    pub error: Option<String>,
    pub tried_gpu: Option<bool>,
}

pub struct AppState {
    pub config: Mutex<Config>,
    pub config_path: PathBuf,
    pub cache: PathBuf,
    pub resources: OnceLock<PathBuf>,
    library: RwLock<Option<Arc<Library>>>,
    /// Changes every time a library is opened or closed (stops the job in progress).
    pub generation: AtomicU64,
    pub session: Mutex<Option<ImportSession>>,
    /// Control of the long job in progress (analysis, execution, undo, release): cancel,
    /// pause and activity log (ADR-0017).
    pub cancel: Arc<JobControl>,
    /// Last progress emitted, to emit it again on pause or resume.
    last_progress: Mutex<Option<JobProgress>>,
    /// Progress event limiter (ADR-0024).
    throttle: Mutex<ProgressThrottle>,
    /// Free space of the library's disk, queried recently (a sleeping or network
    /// disk can take seconds to respond).
    free_space: Mutex<Option<(PathBuf, u64, Instant)>>,
    /// Activity log of the job in progress.
    job_log: Mutex<Option<Arc<JobLog>>>,
    busy: AtomicBool,
    /// Last state shown in the taskbar (percentage, pause, title), so as not to
    /// touch the window on every event.
    taskbar_shown: Mutex<Option<(Option<u8>, bool, String)>>,
    pub platform: WinPlatform,
    pub fs: WinFs,
    pub faces: Mutex<FaceSlot>,
    /// Serializes the creation of the face engine without taking `faces` (which queries the state).
    faces_init: Mutex<()>,
    pub faces_paused: AtomicBool,
    pub faces_running: AtomicBool,
    /// Video playback: decisions and compatible copies (ADR-0021).
    pub videos: Arc<crate::video::Videos>,
    /// Machine capabilities for enhancing videos (ADR-0022), probed once.
    pub enhance_caps: crate::enhance::CapsCache,
    geo: OnceLock<Option<GeoIndex>>,
    pub app: OnceLock<AppHandle>,
    /// Sending of `job-progress` to the interface. It is installed at startup (`lib.rs`); this way the
    /// code that reserves jobs does not drag the window into the tests.
    pub progress_sink: OnceLock<Box<dyn Fn(JobProgress) + Send + Sync>>,
}

/// Closes the job's activity log on leaving scope.
pub struct LogGuard<'a>(&'a AppState);

impl Drop for LogGuard<'_> {
    fn drop(&mut self) {
        self.0.cancel.set_log_sink(None);
        let log = self.0.job_log.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(log) = log {
            log.finish();
        }
    }
}

/// Marks a long job in progress; releases it on leaving scope (also if the job
/// panics) and emits the last progress if the limiter had held it back. While it
/// exists, the machine does not go to sleep and the taskbar shows progress; when dropped
/// everything returns to normal.
pub struct BusyGuard<'a> {
    state: &'a AppState,
    _awake: KeepAwake,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.state.flush_progress();
        self.state.busy.store(false, Ordering::SeqCst);
        self.state.clear_taskbar();
    }
}

/// Minimum interval between `job-progress` events of the same stage (about 10 per second).
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Decides which progress updates are emitted: always the first, changes of job, stage or pause, and
/// the end of the stage (`done >= total`); the rest, at most one every [`PROGRESS_INTERVAL`].
#[derive(Default)]
pub struct ProgressThrottle {
    last: Option<(&'static str, &'static str, bool, Instant)>,
    /// There is a held-back progress update that has not been emitted yet.
    pub held: bool,
}

impl ProgressThrottle {
    pub fn should_emit(&mut self, p: &JobProgress, now: Instant) -> bool {
        let emit = match self.last {
            None => true,
            Some((job, stage, paused, at)) => {
                job != p.job
                    || stage != p.stage
                    || paused != p.paused
                    || (p.total > 0 && p.done >= p.total)
                    || now.saturating_duration_since(at) >= PROGRESS_INTERVAL
            }
        };
        if emit {
            self.last = Some((p.job, p.stage, p.paused, now));
        }
        self.held = !emit;
        emit
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

impl AppState {
    pub fn new() -> Self {
        let config_path = config_path();
        Self {
            config: Mutex::new(Config::load(&config_path)),
            config_path,
            cache: cache_dir(),
            resources: OnceLock::new(),
            library: RwLock::new(None),
            generation: AtomicU64::new(0),
            session: Mutex::new(None),
            cancel: Arc::new(JobControl::new(false)),
            last_progress: Mutex::new(None),
            throttle: Mutex::new(ProgressThrottle::default()),
            free_space: Mutex::new(None),
            job_log: Mutex::new(None),
            busy: AtomicBool::new(false),
            taskbar_shown: Mutex::new(None),
            platform: WinPlatform,
            fs: WinFs,
            faces: Mutex::new(FaceSlot::default()),
            faces_init: Mutex::new(()),
            faces_paused: AtomicBool::new(false),
            faces_running: AtomicBool::new(false),
            videos: Arc::new(crate::video::Videos::default()),
            enhance_caps: crate::enhance::CapsCache::default(),
            geo: OnceLock::new(),
            app: OnceLock::new(),
            progress_sink: OnceLock::new(),
        }
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.cache.join("thumbs")
    }

    pub fn previews_dir(&self) -> PathBuf {
        self.cache.join("previews")
    }

    pub fn faces_dir(&self) -> PathBuf {
        self.cache.join("faces")
    }

    /// Compatible copies of videos and playback decisions (ADR-0021).
    pub fn videos_dir(&self) -> PathBuf {
        self.cache.join("videos")
    }

    /// There is a long job in progress (analysis, import, undo, release).
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Persistent analysis cache (ADR-0017).
    pub fn analysis_cache_path(&self) -> PathBuf {
        self.cache.join("analisis.db")
    }

    pub fn settings(&self) -> Settings {
        self.config().settings.clone()
    }

    pub fn config(&self) -> MutexGuard<'_, Config> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn save_config(&self) -> Result<(), String> {
        self.config().save(&self.config_path).map_err(|e| format!("no se pudo guardar la configuración: {e}"))
    }

    pub fn session(&self) -> MutexGuard<'_, Option<ImportSession>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn library(&self) -> Option<Arc<Library>> {
        self.library.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn require_library(&self) -> Result<Arc<Library>, String> {
        self.library().ok_or_else(|| "no hay una biblioteca abierta".to_string())
    }

    pub fn library_with_generation(&self) -> Option<(Arc<Library>, u64)> {
        let g = self.library.read().unwrap_or_else(|e| e.into_inner());
        g.clone().map(|l| (l, self.generation.load(Ordering::SeqCst)))
    }

    pub fn set_library(&self, lib: Option<Arc<Library>>) {
        let mut g = self.library.write().unwrap_or_else(|e| e.into_inner());
        *g = lib;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Reserves the only long job allowed at a time.
    pub fn begin_job(&self) -> Result<BusyGuard<'_>, String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("hay otro trabajo en curso; espera a que termine o cancélalo".into());
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.cancel.set_paused(false);
        *self.last_progress.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.throttle.lock().unwrap_or_else(|e| e.into_inner()).reset();
        Ok(BusyGuard { state: self, _awake: KeepAwake::new() })
    }

    /// Progress of the job in progress, if there is one (so the interface resumes it after
    /// reloading).
    pub fn current_job(&self) -> Option<JobProgress> {
        if !self.is_busy() {
            return None;
        }
        self.last_progress.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Emits a progress update, limited to about 10 per second (ADR-0024). The last one is always
    /// stored for pausing, resuming or resuming after reload.
    pub fn emit_progress(&self, mut p: JobProgress) {
        p.paused = self.cancel.is_paused();
        *self.last_progress.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
        if self.is_busy() {
            self.show_taskbar(&p);
        }
        let emit = self.throttle.lock().unwrap_or_else(|e| e.into_inner()).should_emit(&p, Instant::now());
        if emit {
            if let Some(sink) = self.progress_sink.get() {
                sink(p);
            }
        }
    }

    /// Emits the last progress if the limiter had held it back (when the job ends).
    fn flush_progress(&self) {
        let held = std::mem::take(&mut self.throttle.lock().unwrap_or_else(|e| e.into_inner()).held);
        if !held {
            return;
        }
        let last = self.last_progress.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let (Some(p), Some(sink)) = (last, self.progress_sink.get()) {
            sink(p);
        }
    }

    /// Free space of the disk of `root`, queried at most every 30 s.
    pub fn free_space_cached(&self, root: &std::path::Path) -> u64 {
        const FRESH: Duration = Duration::from_secs(30);
        if let Some((r, free, at)) = self.free_space.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            if r == root && at.elapsed() < FRESH {
                return *free;
            }
        }
        let free = acervo_core::platform::FsOps::free_space(&self.fs, root).unwrap_or(0);
        *self.free_space.lock().unwrap_or_else(|e| e.into_inner()) = Some((root.to_path_buf(), free, Instant::now()));
        free
    }

    /// Forgets the stored free space (after an import or when changing library).
    pub fn forget_free_space(&self) {
        *self.free_space.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Percentage on the taskbar button and in the window title. It only touches the
    /// window when what is visible changes.
    fn show_taskbar(&self, p: &JobProgress) {
        let pct = taskbar::percent(p);
        let title = taskbar::title(p);
        let next = (pct, p.paused, title.clone());
        {
            let mut shown = self.taskbar_shown.lock().unwrap_or_else(|e| e.into_inner());
            if shown.as_ref() == Some(&next) {
                return;
            }
            *shown = Some(next);
        }
        let Some(win) = self.app.get().and_then(|a| a.get_webview_window("main")) else {
            return;
        };
        let status = match (pct, p.paused) {
            (_, true) => ProgressBarStatus::Paused,
            (None, false) => ProgressBarStatus::Indeterminate,
            (Some(_), false) => ProgressBarStatus::Normal,
        };
        let _ = win.set_progress_bar(ProgressBarState { status: Some(status), progress: pct.map(u64::from) });
        let _ = win.set_title(&title);
    }

    fn clear_taskbar(&self) {
        let had = self.taskbar_shown.lock().unwrap_or_else(|e| e.into_inner()).take().is_some();
        if !had {
            return;
        }
        if let Some(win) = self.app.get().and_then(|a| a.get_webview_window("main")) {
            let _ = win.set_progress_bar(ProgressBarState { status: Some(ProgressBarStatus::None), progress: None });
            let _ = win.set_title(taskbar::APP_TITLE);
        }
    }

    /// Pauses or resumes the job in progress; notes it in the log and emits the
    /// last progress again with the new state so the interface shows it right away.
    pub fn set_paused(&self, paused: bool) {
        if !self.busy.load(Ordering::SeqCst) || !self.cancel.set_paused(paused) {
            return;
        }
        self.cancel.info(if paused {
            "En pausa: el archivo en curso termina y se verifica antes de detenerse"
        } else {
            "Reanudado"
        });
        let last = self.last_progress.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(p) = last {
            self.emit_progress(p);
        }
    }

    /// Starts a job's activity log: its own file and sending to the interface.
    /// It is closed when the guard is dropped.
    pub fn start_log(&self, job: &'static str) -> LogGuard<'_> {
        let app = self.app.get().cloned();
        let emit = Box::new(move |b: LogBatch| {
            if let Some(app) = &app {
                let _ = app.emit("job-log", b);
            }
        });
        let platform = self.platform;
        let log = JobLog::start(&logs_dir(), job, emit, Box::new(move |u| acervo_core::platform::Platform::utc_to_local(&platform, u)));
        let sink = log.clone();
        self.cancel.set_log_sink(Some(Arc::new(move |l: LogLevel, t: &str| sink.line(l, t))));
        *self.job_log.lock().unwrap_or_else(|e| e.into_inner()) = Some(log);
        LogGuard(self)
    }

    /// Geographic index of the resources (loaded once; `None` if the data is missing).
    pub fn geo(&self) -> Option<&GeoIndex> {
        self.geo
            .get_or_init(|| {
                let dir = self.resources.get()?.join("geo");
                let cities = std::fs::read_to_string(dir.join("cities.tsv")).ok()?;
                let countries = std::fs::read_to_string(dir.join("countries-es.tsv")).ok()?;
                GeoIndex::from_tsv(&cities, &countries).ok()
            })
            .as_ref()
    }

    pub fn models_dir(&self) -> Option<PathBuf> {
        self.resources.get().map(|r| r.join("models"))
    }

    /// Shared face engine, created the first time (or again if GPU use changed).
    /// It is created without taking `faces`: loading the models takes time and `faces_status` must not wait.
    pub fn face_engine(&self, prefer_gpu: bool) -> Option<Arc<WinFaceEngine>> {
        let slot = || self.faces.lock().unwrap_or_else(|e| e.into_inner());
        {
            let g = slot();
            if g.tried_gpu == Some(prefer_gpu) {
                return g.engine.clone();
            }
        }
        let _init = self.faces_init.lock().unwrap_or_else(|e| e.into_inner());
        {
            // Another thread may have created it while waiting for the turn.
            let g = slot();
            if g.tried_gpu == Some(prefer_gpu) {
                return g.engine.clone();
            }
        }
        let built = match self.models_dir() {
            None => Err("no se encontraron los modelos de caras".to_string()),
            Some(dir) => WinFaceEngine::new(&dir, prefer_gpu)
                .map(Arc::new)
                .map_err(|e| format!("el reconocimiento de caras no está disponible: {e}")),
        };
        let mut g = slot();
        g.tried_gpu = Some(prefer_gpu);
        match built {
            Ok(e) => {
                g.engine = Some(e);
                g.error = None;
            }
            Err(e) => {
                crate::crashlog::line(&format!("caras: {e}"));
                g.engine = None;
                g.error = Some(e);
            }
        }
        g.engine.clone()
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(stage: &'static str, done: u64, total: u64) -> JobProgress {
        JobProgress::new("analyze", stage, done, total, None)
    }

    #[test]
    fn progress_is_throttled_but_stage_changes_and_the_end_always_pass() {
        let mut t = ProgressThrottle::default();
        let t0 = Instant::now();
        assert!(t.should_emit(&p("scan", 1, 100), t0), "el primero pasa");
        assert!(!t.should_emit(&p("scan", 2, 100), t0 + Duration::from_millis(10)));
        assert!(t.held, "queda retenido");
        assert!(!t.should_emit(&p("scan", 3, 100), t0 + Duration::from_millis(90)));
        assert!(t.should_emit(&p("scan", 4, 100), t0 + Duration::from_millis(101)), "pasado el intervalo");
        assert!(!t.held);
        assert!(t.should_emit(&p("analyze", 0, 50), t0 + Duration::from_millis(102)), "cambio de etapa");
        assert!(t.should_emit(&p("analyze", 50, 50), t0 + Duration::from_millis(103)), "fin de la etapa");
        let mut paused = p("analyze", 50, 50);
        paused.paused = true;
        assert!(t.should_emit(&paused, t0 + Duration::from_millis(104)), "pausa");
        t.reset();
        assert!(t.should_emit(&p("analyze", 1, 50), t0 + Duration::from_millis(105)), "tras reiniciar");
    }
}
