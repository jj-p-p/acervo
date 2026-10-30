//! Tipos compartidos entre los módulos del núcleo y con `src-tauri`.
//!
//! CONTRATO: todas las pistas dependen de este archivo. Cambiarlo exige coordinar.

use std::path::PathBuf;

pub use acervo_meta::{DateTime, Format, MediaKind, MediaMeta, Timestamp};
use serde::{Deserialize, Serialize};

/// BLAKE3 de 32 bytes del contenido completo de un archivo.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Hash32(pub [u8; 32]);

impl Hash32 {
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 64 || !s.is_ascii() {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
            let hex = std::str::from_utf8(chunk).ok()?;
            out[i] = u8::from_str_radix(hex, 16).ok()?;
        }
        Some(Self(out))
    }
}

impl std::fmt::Debug for Hash32 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Hash32({})", &self.to_hex()[..12])
    }
}

/// Imagen RGB de 8 bits por canal, filas contiguas sin relleno (`data.len() == w*h*3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Archivo compañero de un medio (ADR-0005).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionKind {
    /// `C0001M01.XML` de Sony XAVC S.
    SonyXml,
    Thm,
    Aae,
    Xmp,
    Srt,
    /// Video corto de una Live Photo (`.MOV` con la misma raíz que la imagen).
    LiveVideo,
}

/// Clasificación de un archivo encontrado en el escaneo, por extensión.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileClass {
    /// Medio con el tipo que sugiere su extensión (la firma real la confirma `acervo-meta`).
    Media(MediaKind),
    /// Posible compañero; la asociación real la decide el plan.
    Companion(CompanionKind),
    /// Cualquier otro archivo: se cuenta pero no se importa.
    Other,
}

/// Archivo encontrado al escanear las carpetas de origen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// Ruta absoluta.
    pub path: PathBuf,
    pub size: u64,
    /// Última modificación en segundos Unix (UTC), si se pudo leer.
    pub mtime: Option<i64>,
    /// Extensión en minúsculas, sin punto (`"arw"`); vacía si no tiene.
    pub ext: String,
    pub class: FileClass,
}

/// Resultado del análisis de un archivo de medio o compañero.
#[derive(Clone, Debug)]
pub struct Analyzed {
    pub file: SourceFile,
    pub hash: Hash32,
    /// Metadatos si se pudieron leer.
    pub meta: Option<MediaMeta>,
    /// Motivo si la lectura de metadatos falló (se muestra en el informe, no impide importar).
    pub meta_error: Option<String>,
    /// Fecha del XML de Sony compañero, si existe (`C0001.MP4` → `C0001M01.XML`).
    pub sidecar_time: Option<Timestamp>,
    /// dHash de la miniatura (solo imágenes y RAW decodificables).
    pub dhash: Option<u64>,
    /// Ancho y alto de la miniatura decodificada (para comparar proporciones), ya orientada.
    pub thumb_dims: Option<(u32, u32)>,
    /// Clase de equivalencia de contenido confirmada byte a byte (ver `dedupe`). Dos
    /// archivos con el mismo `content_id` son idénticos. Lo asigna `dedupe::confirm`.
    pub content_id: u32,
}

impl Analyzed {
    /// Tipo de medio según la firma real si hay metadatos; si no, según la extensión.
    pub fn media_kind(&self) -> Option<MediaKind> {
        if let Some(k) = self.meta.as_ref().and_then(|m| m.format.kind()) {
            return Some(k);
        }
        match self.file.class {
            FileClass::Media(k) => Some(k),
            _ => None,
        }
    }
}

/// Cómo se resolvió la fecha de un ítem (ADR-0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateSource {
    Exif,
    ExifDigitized,
    Video,
    SonyXml,
    FileName,
    FileNameAndMtime,
    /// Nombre con solo fecha, sin una modificación del mismo día que dé la hora: queda a
    /// las 00:00:00.
    FileNameDateOnly,
    /// Fijada o ajustada a mano por el usuario.
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedDate {
    /// Hora de pared local.
    pub dt: DateTime,
    pub source: DateSource,
}

/// Resultado de resolver la fecha: la fecha usable para nombrar (si hay) y, si no la hay,
/// una sugerencia (fecha de modificación) para mostrar en la interfaz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateResolution {
    pub date: Option<ResolvedDate>,
    pub suggestion: Option<DateTime>,
}

/// Carpeta de destino de un ítem dentro de la biblioteca.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// `AAAA/MM/`
    Dated,
    /// `Capturas/AAAA/MM/`
    Screenshot,
    /// `Sin fecha/`
    Undated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportMode {
    Copy,
    Move,
}

/// Motivo por el que un archivo no entra a la biblioteca.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    /// Idéntico byte a byte a otro archivo del lote que sí se importa.
    Duplicate,
    /// Idéntico byte a byte a un archivo que ya está en la biblioteca.
    AlreadyInLibrary,
    /// JPG/HEIC gemelo de un RAW que se importa (ADR-0005).
    RawTwin,
    /// Parecida descartada por el usuario.
    NearDuplicateDiscarded,
    /// Exportación o edición derivada del maestro: misma captura y cámara, misma imagen
    /// (ADR-0015).
    Export,
    /// Versión reescalada o recomprimida del maestro, sin fecha de captura en común
    /// (WhatsApp, redes), con menos píxeles (ADR-0015).
    Resized,
    /// RAW descartado porque la política conserva su JPG (ajuste "Solo el JPG", ADR-0016).
    /// `keeper` es el JPG que quedó en la biblioteca.
    RawDiscarded,
    /// Compañero (`.xmp`, `.aae`, XML, video de Live Photo…) de un archivo que quedó fuera.
    /// Nunca se propone para eliminar: queda en su lugar. `keeper` es su principal.
    CompanionOfExcluded,
    /// Está en una carpeta que el usuario excluyó en la revisión.
    ExcludedFolder,
}

/// Archivo que ya está en la biblioteca, para detectar duplicados, nombres ocupados y clones
/// de lo ya importado (ADR-0015: sus ítems son miembros anclados de su familia).
#[derive(Clone, Debug)]
pub struct LibraryFile {
    pub item_id: i64,
    /// Ruta relativa a la biblioteca con separador `/`.
    pub rel_path: String,
    pub size: u64,
    pub hash: Hash32,
    /// Nombre del archivo de origen al importarlo (`_DSC0003.ARW`): su raíz sirve para
    /// emparejar gemelos RAW + JPG que lleguen después.
    pub original_name: String,
    pub kind: Option<MediaKind>,
    /// Formato según la firma, si se conoce.
    pub format: Option<Format>,
    pub category: Option<Category>,
    /// Fecha con la que se nombró (hora de pared local) y su fuente.
    pub capture: Option<DateTime>,
    pub date_source: Option<DateSource>,
    /// Captura EXIF (original o digitalizada) con subsegundo, para las reglas de familia.
    pub exif_capture: Option<(DateTime, Option<u16>)>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub software: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub dhash: Option<u64>,
    /// Ancho y alto de la miniatura ya orientada.
    pub thumb_dims: Option<(u32, u32)>,
    pub family_id: Option<i64>,
    pub version_kind: Option<VersionKind>,
    pub is_master: bool,
}

impl LibraryFile {
    /// Un archivo con solo lo mínimo (identidad y contenido); el resto vacío.
    pub fn basic(item_id: i64, rel_path: &str, size: u64, hash: Hash32) -> Self {
        Self {
            item_id,
            rel_path: rel_path.to_string(),
            size,
            hash,
            original_name: String::new(),
            kind: None,
            format: None,
            category: None,
            capture: None,
            date_source: None,
            exif_capture: None,
            make: None,
            model: None,
            serial: None,
            software: None,
            width: None,
            height: None,
            dhash: None,
            thumb_dims: None,
            family_id: None,
            version_kind: None,
            is_master: true,
        }
    }
}

/// Lo que el plan necesita saber de la biblioteca existente.
#[derive(Clone, Debug, Default)]
pub struct LibraryIndex {
    pub files: Vec<LibraryFile>,
    /// Raíces ocupadas, en minúsculas: `"2019/03/2019-03-12 18.42.07"`. Incluye las de los
    /// compañeros y `.xmp`.
    pub taken_stems: std::collections::HashSet<String>,
}

/// Una acción del plan para un archivo de origen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanAction {
    /// Entra a la biblioteca en `dest_rel` (relativa, separador `/`).
    Import {
        dest_rel: String,
        category: Category,
        date: Option<ResolvedDate>,
    },
    /// Compañero que acompaña a la entrada `primary` (índice en `Plan::entries`).
    Companion { primary: usize, kind: CompanionKind, dest_rel: String },
    /// No entra. `keeper` es el índice de la entrada que sí entra (duplicado, gemelo RAW,
    /// parecida) o `None` (ya en la biblioteca, carpeta excluida).
    Exclude { reason: ExclusionReason, keeper: Option<usize>, library_item: Option<i64> },
}

/// Tipo de versión dentro de una familia (ADR-0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind {
    Raw,
    CameraJpeg,
    Export,
    Resized,
    /// Versión mejorada por Acervo (ADR-0022): la genera la app a partir de un video de la
    /// biblioteca; nunca sale de una importación ni es maestro.
    Enhanced,
}

/// Regla de conservación de un tipo de versión (ADR-0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepRule {
    /// Es clon salvo que sea el maestro.
    Never,
    /// Se conserva como versión extra mientras haya cupo (`max_extras`).
    AsExtra,
    /// Se conservan todos los de este tipo.
    Always,
}

/// Política de conservación de versiones (ADR-0016). Por defecto: solo la mejor versión.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPolicy {
    /// Orden de preferencia; debe contener los cuatro tipos sin repetir.
    pub priority: Vec<VersionKind>,
    pub raw: KeepRule,
    pub camera_jpeg: KeepRule,
    pub export: KeepRule,
    pub resized: KeepRule,
    /// Máximo de versiones extra además del maestro; `None` = sin límite.
    pub max_extras: Option<u32>,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            priority: vec![VersionKind::Raw, VersionKind::CameraJpeg, VersionKind::Export, VersionKind::Resized],
            raw: KeepRule::Never,
            camera_jpeg: KeepRule::Never,
            export: KeepRule::Never,
            resized: KeepRule::Never,
            max_extras: Some(0),
        }
    }
}

impl RetentionPolicy {
    pub fn rule(&self, kind: VersionKind) -> KeepRule {
        match kind {
            VersionKind::Raw => self.raw,
            VersionKind::CameraJpeg => self.camera_jpeg,
            VersionKind::Export => self.export,
            VersionKind::Resized => self.resized,
            // Las mejoradas no salen de una importación: nunca son clones.
            VersionKind::Enhanced => KeepRule::Always,
        }
    }

    /// `true` si `priority` contiene los cuatro tipos exactamente una vez.
    pub fn is_valid(&self) -> bool {
        let mut seen = self.priority.clone();
        seen.sort();
        seen.dedup();
        seen.len() == 4 && self.priority.len() == 4
    }
}

/// Pertenencia de una entrada del plan a una familia (ADR-0015/0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FamilyRef {
    pub id: u32,
    pub kind: VersionKind,
    /// Es el maestro de la familia (los demás conservados son versiones extra).
    pub master: bool,
    /// Ítem de la biblioteca que es el maestro de esta familia, si la familia ya existe en
    /// ella: `execute` une la entrada a la familia de ese ítem.
    pub library_item: Option<i64>,
}

/// Una entrada del plan: un archivo de origen y qué se hará con él.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanEntry {
    /// Índice en el vector de `Analyzed` que recibió el plan.
    pub source_index: usize,
    pub source: PathBuf,
    pub size: u64,
    pub hash: Hash32,
    pub action: PlanAction,
    /// Familia a la que pertenece, si tiene otras versiones (también para los clones).
    pub family: Option<FamilyRef>,
}

/// Grupo de parecidas para revisión (índices en `Analyzed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearGroup {
    pub id: u32,
    pub members: Vec<usize>,
}

/// Decisiones del usuario sobre el plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanDecisions {
    /// Índices (en `Analyzed`) de parecidas que el usuario descartó.
    pub discard_near: std::collections::BTreeSet<usize>,
    /// Carpetas excluidas (rutas absolutas): todo lo que esté debajo no se importa.
    pub excluded_dirs: Vec<PathBuf>,
    /// Índices (en `Analyzed`) que el usuario marcó a mano para conservar como versión extra
    /// aunque la política los deje como clon (ADR-0016).
    pub force_keep: std::collections::BTreeSet<usize>,
    /// Índices que el usuario marcó a mano como clon aunque la política los conserve. Nunca
    /// puede dejar una familia sin versiones conservadas: el plan lo ignora en ese caso.
    pub force_clone: std::collections::BTreeSet<usize>,
    /// Maestro elegido a mano para una familia: índice del miembro que debe ser maestro.
    pub forced_masters: std::collections::BTreeSet<usize>,
    /// Política de conservación de versiones de esta importación (ADR-0016).
    pub policy: RetentionPolicy,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanSummary {
    pub scanned: u64,
    pub to_import: u64,
    pub to_import_bytes: u64,
    pub companions: u64,
    pub duplicates: u64,
    pub already_in_library: u64,
    pub raw_twins: u64,
    /// RAW descartados frente a su JPG (ajuste "Solo el JPG").
    pub raw_discarded: u64,
    /// Compañeros de algo que quedó fuera: quedan en su lugar y nunca se eliminan.
    pub companions_excluded: u64,
    pub exports: u64,
    pub resized: u64,
    /// Bytes de todos los clones (duplicados, gemelos, exportaciones, reescaladas).
    pub clone_bytes: u64,
    pub near_groups: u64,
    pub near_discarded: u64,
    pub undated: u64,
    pub screenshots: u64,
    pub excluded_folder: u64,
    pub other_files: u64,
    pub images: u64,
    pub raws: u64,
    pub videos: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub entries: Vec<PlanEntry>,
    pub near_groups: Vec<NearGroup>,
    pub summary: PlanSummary,
}

/// Avance de un trabajo largo, para la interfaz.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// Etapa: "scan", "analyze", "dedupe", "near", "plan", "execute", "undo", "faces",
    /// "thumbs", "adjust", "recover", "verify".
    pub stage: &'static str,
    pub done: u64,
    pub total: u64,
    /// Ruta o texto de lo que se está procesando.
    pub detail: Option<String>,
    /// Bytes procesados y totales de la etapa, para estimar el tiempo restante cuando los
    /// archivos tienen tamaños muy distintos (fotos y videos). 0 y 0 si no aplica.
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Nivel de una línea del registro de actividad.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// Destino de las líneas del registro de actividad (ADR-0017).
pub type LogSink = std::sync::Arc<dyn Fn(LogLevel, &str) + Send + Sync>;

/// Control de un trabajo largo compartido entre la interfaz y el trabajo (ADR-0017):
/// cancelación, pausa y registro de actividad.
///
/// La pausa se respeta **entre archivos**: quien trabaja llama a [`JobControl::wait_if_paused`]
/// antes de empezar cada archivo, nunca en medio de una escritura o de su verificación.
/// Cancelar despierta a quien esté esperando en pausa.
///
/// Conserva `load`/`store` de la bandera de cancelación que reemplaza, con el mismo sentido.
pub struct JobControl {
    cancelled: std::sync::atomic::AtomicBool,
    paused: std::sync::Mutex<bool>,
    wake: std::sync::Condvar,
    log: std::sync::RwLock<Option<LogSink>>,
}

impl JobControl {
    pub const fn new(cancelled: bool) -> Self {
        Self {
            cancelled: std::sync::atomic::AtomicBool::new(cancelled),
            paused: std::sync::Mutex::new(false),
            wake: std::sync::Condvar::new(),
            log: std::sync::RwLock::new(None),
        }
    }

    /// `true` si se pidió cancelar.
    pub fn load(&self, order: std::sync::atomic::Ordering) -> bool {
        self.cancelled.load(order)
    }

    /// Pide cancelar (`true`) o limpia la cancelación (`false`). Cancelar despierta a quien
    /// esté en pausa.
    pub fn store(&self, cancelled: bool, order: std::sync::atomic::Ordering) {
        self.cancelled.store(cancelled, order);
        if cancelled {
            // Tomar el candado ordena el aviso con la comprobación de quien espera.
            let _g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
            self.wake.notify_all();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        *self.paused.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pausa o reanuda. Devuelve `true` si el estado cambió.
    pub fn set_paused(&self, paused: bool) -> bool {
        let mut g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        let changed = *g != paused;
        *g = paused;
        if !paused {
            self.wake.notify_all();
        }
        changed
    }

    /// Espera mientras el trabajo esté en pausa. Devuelve `true` si hay que seguir y `false`
    /// si se canceló (antes o durante la espera).
    pub fn wait_if_paused(&self) -> bool {
        let mut g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        while *g && !self.is_cancelled() {
            g = self.wake.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        !self.is_cancelled()
    }

    /// Instala (o quita) el destino del registro de actividad.
    pub fn set_log_sink(&self, sink: Option<LogSink>) {
        *self.log.write().unwrap_or_else(|e| e.into_inner()) = sink;
    }

    /// Agrega una línea al registro de actividad, si hay destino. Nunca falla.
    pub fn log(&self, level: LogLevel, text: &str) {
        let sink = self.log.read().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(sink) = sink {
            sink(level, text);
        }
    }

    pub fn info(&self, text: &str) {
        self.log(LogLevel::Info, text);
    }

    pub fn warn(&self, text: &str) {
        self.log(LogLevel::Warn, text);
    }

    pub fn error(&self, text: &str) {
        self.log(LogLevel::Error, text);
    }
}

impl Default for JobControl {
    fn default() -> Self {
        Self::new(false)
    }
}

impl std::fmt::Debug for JobControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobControl")
            .field("cancelled", &self.is_cancelled())
            .field("paused", &self.is_paused())
            .finish()
    }
}

/// Nombre histórico del control de un trabajo (antes era solo la bandera de cancelación).
pub type Cancel = JobControl;

#[cfg(test)]
mod job_control_tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::time::Duration;

    /// Corre `wait_if_paused` en otro hilo y devuelve el canal con su resultado.
    fn waiter(c: &Arc<JobControl>) -> mpsc::Receiver<bool> {
        let (tx, rx) = mpsc::channel();
        let c = c.clone();
        std::thread::spawn(move || {
            let _ = tx.send(c.wait_if_paused());
        });
        rx
    }

    const SHORT: Duration = Duration::from_millis(150);
    const LONG: Duration = Duration::from_secs(10);

    #[test]
    fn not_paused_does_not_wait() {
        let c = Arc::new(JobControl::new(false));
        assert_eq!(waiter(&c).recv_timeout(LONG), Ok(true));
    }

    #[test]
    fn pause_blocks_until_resume() {
        let c = Arc::new(JobControl::new(false));
        assert!(c.set_paused(true));
        assert!(!c.set_paused(true), "pausar dos veces no cambia nada");
        let rx = waiter(&c);
        assert!(rx.recv_timeout(SHORT).is_err(), "en pausa no debe seguir");
        assert!(c.set_paused(false));
        assert_eq!(rx.recv_timeout(LONG), Ok(true));
    }

    #[test]
    fn cancel_wakes_a_paused_worker() {
        let c = Arc::new(JobControl::new(false));
        c.set_paused(true);
        let rx = waiter(&c);
        assert!(rx.recv_timeout(SHORT).is_err());
        c.cancel();
        assert_eq!(rx.recv_timeout(LONG), Ok(false));
        assert!(c.is_paused(), "cancelar no cambia la pausa");
    }

    #[test]
    fn cancelled_before_waiting_returns_false() {
        let c = Arc::new(JobControl::new(true));
        assert_eq!(waiter(&c).recv_timeout(LONG), Ok(false));
        c.set_paused(true);
        assert_eq!(waiter(&c).recv_timeout(LONG), Ok(false));
    }

    #[test]
    fn log_goes_to_the_sink_only_when_installed() {
        let c = JobControl::new(false);
        c.info("sin destino: se descarta");
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s2 = seen.clone();
        c.set_log_sink(Some(Arc::new(move |l, t: &str| s2.lock().unwrap().push((l, t.to_string())))));
        c.warn("hola");
        c.set_log_sink(None);
        c.error("después");
        assert_eq!(*seen.lock().unwrap(), vec![(LogLevel::Warn, "hola".to_string())]);
    }
}
