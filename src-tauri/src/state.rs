//! Estado compartido de la aplicación.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};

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
    /// Bytes procesados y totales de la etapa (0 y 0 si no aplica).
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// El trabajo está en pausa (ADR-0017). Lo completa `AppState::emit_progress`.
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

/// Motor de caras: se crea la primera vez que hace falta. Si falla, el error queda guardado
/// y las caras se deshabilitan sin afectar al resto.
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
    /// Cambia cada vez que se abre o cierra una biblioteca (detiene el trabajo en curso).
    pub generation: AtomicU64,
    pub session: Mutex<Option<ImportSession>>,
    /// Control del trabajo largo en curso (análisis, ejecución, deshacer, liberar): cancelar,
    /// pausar y registro de actividad (ADR-0017).
    pub cancel: Arc<JobControl>,
    /// Último avance emitido, para volver a emitirlo al pausar o reanudar.
    last_progress: Mutex<Option<JobProgress>>,
    /// Registro de actividad del trabajo en curso.
    job_log: Mutex<Option<Arc<JobLog>>>,
    busy: AtomicBool,
    /// Último estado mostrado en la barra de tareas (porcentaje, pausa, título), para no
    /// tocar la ventana en cada evento.
    taskbar_shown: Mutex<Option<(Option<u8>, bool, String)>>,
    pub platform: WinPlatform,
    pub fs: WinFs,
    pub faces: Mutex<FaceSlot>,
    pub faces_paused: AtomicBool,
    pub faces_running: AtomicBool,
    /// Reproducción de videos: decisiones y copias compatibles (ADR-0021).
    pub videos: Arc<crate::video::Videos>,
    geo: OnceLock<Option<GeoIndex>>,
    pub app: OnceLock<AppHandle>,
}

/// Cierra el registro de actividad del trabajo al salir del alcance.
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

/// Marca un trabajo largo en curso; lo libera al salir del alcance (también si el trabajo
/// entra en pánico). Mientras existe, el equipo no entra en suspensión y la barra de tareas
/// muestra el avance; al soltarlo todo vuelve a la normalidad.
pub struct BusyGuard<'a> {
    state: &'a AppState,
    _awake: KeepAwake,
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.state.busy.store(false, Ordering::SeqCst);
        self.state.clear_taskbar();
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
            job_log: Mutex::new(None),
            busy: AtomicBool::new(false),
            taskbar_shown: Mutex::new(None),
            platform: WinPlatform,
            fs: WinFs,
            faces: Mutex::new(FaceSlot::default()),
            faces_paused: AtomicBool::new(false),
            faces_running: AtomicBool::new(false),
            videos: Arc::new(crate::video::Videos::default()),
            geo: OnceLock::new(),
            app: OnceLock::new(),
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

    /// Copias compatibles de videos y decisiones de reproducción (ADR-0021).
    pub fn videos_dir(&self) -> PathBuf {
        self.cache.join("videos")
    }

    /// Hay un trabajo largo en curso (análisis, importación, deshacer, liberar).
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Caché persistente del análisis (ADR-0017).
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

    /// Reserva el único trabajo largo permitido a la vez.
    pub fn begin_job(&self) -> Result<BusyGuard<'_>, String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err("hay otro trabajo en curso; espera a que termine o cancélalo".into());
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.cancel.set_paused(false);
        *self.last_progress.lock().unwrap_or_else(|e| e.into_inner()) = None;
        Ok(BusyGuard { state: self, _awake: KeepAwake::new() })
    }

    pub fn emit_progress(&self, mut p: JobProgress) {
        p.paused = self.cancel.is_paused();
        *self.last_progress.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.clone());
        if self.is_busy() {
            self.show_taskbar(&p);
        }
        if let Some(app) = self.app.get() {
            let _ = app.emit("job-progress", p);
        }
    }

    /// Porcentaje en el botón de la barra de tareas y en el título de la ventana. Solo toca la
    /// ventana cuando cambia lo que se ve.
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

    /// Pausa o reanuda el trabajo en curso; lo anota en el registro y vuelve a emitir el
    /// último avance con el estado nuevo para que la interfaz lo muestre enseguida.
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

    /// Empieza el registro de actividad de un trabajo: archivo propio y envío a la interfaz.
    /// Se cierra al soltar el guardián.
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

    /// Índice geográfico de los recursos (se carga una vez; `None` si faltan los datos).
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

    /// Motor de caras compartido, creado la primera vez (o de nuevo si cambió el uso de GPU).
    pub fn face_engine(&self, prefer_gpu: bool) -> Option<Arc<WinFaceEngine>> {
        let mut slot = self.faces.lock().unwrap_or_else(|e| e.into_inner());
        if slot.tried_gpu == Some(prefer_gpu) {
            return slot.engine.clone();
        }
        slot.tried_gpu = Some(prefer_gpu);
        let Some(dir) = self.models_dir() else {
            slot.error = Some("no se encontraron los modelos de caras".into());
            slot.engine = None;
            return None;
        };
        match WinFaceEngine::new(&dir, prefer_gpu) {
            Ok(e) => {
                slot.engine = Some(Arc::new(e));
                slot.error = None;
            }
            Err(e) => {
                slot.engine = None;
                slot.error = Some(format!("el reconocimiento de caras no está disponible: {e}"));
            }
        }
        slot.engine.clone()
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}
