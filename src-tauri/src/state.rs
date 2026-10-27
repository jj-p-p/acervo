//! Estado compartido de la aplicación.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};

use acervo_core::geo::GeoIndex;
use acervo_core::library::Library;
use acervo_core::model::Progress;
use acervo_win::{WinFaceEngine, WinFs, WinPlatform};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::config::{cache_dir, config_path, Config, Settings};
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
}

impl JobProgress {
    pub fn new(job: &'static str, stage: &'static str, done: u64, total: u64, detail: Option<String>) -> Self {
        Self { job, stage, done, total, detail, bytes_done: 0, bytes_total: 0 }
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
    /// Cancelación del trabajo largo en curso (análisis, ejecución, deshacer, liberar).
    pub cancel: Arc<AtomicBool>,
    busy: AtomicBool,
    pub platform: WinPlatform,
    pub fs: WinFs,
    pub faces: Mutex<FaceSlot>,
    pub faces_paused: AtomicBool,
    pub faces_running: AtomicBool,
    geo: OnceLock<Option<GeoIndex>>,
    pub app: OnceLock<AppHandle>,
}

/// Marca un trabajo largo en curso; lo libera al salir del alcance.
pub struct BusyGuard<'a>(&'a AtomicBool);

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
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
            cancel: Arc::new(AtomicBool::new(false)),
            busy: AtomicBool::new(false),
            platform: WinPlatform,
            fs: WinFs,
            faces: Mutex::new(FaceSlot::default()),
            faces_paused: AtomicBool::new(false),
            faces_running: AtomicBool::new(false),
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
        Ok(BusyGuard(&self.busy))
    }

    pub fn emit_progress(&self, p: JobProgress) {
        if let Some(app) = self.app.get() {
            let _ = app.emit("job-progress", p);
        }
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
