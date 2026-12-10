//! Types shared among the core modules and with `src-tauri`.
//!
//! CONTRACT: all tracks depend on this file. Changing it requires coordination.

use std::path::PathBuf;

pub use acervo_meta::{DateTime, Format, MediaKind, MediaMeta, Timestamp};
use serde::{Deserialize, Serialize};

/// 32-byte BLAKE3 of a file's whole content.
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

/// 8-bit-per-channel RGB image, contiguous rows without padding (`data.len() == w*h*3`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// Companion file of a media file (ADR-0005).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionKind {
    /// `C0001M01.XML` de Sony XAVC S.
    SonyXml,
    Thm,
    Aae,
    Xmp,
    Srt,
    /// Short video of a Live Photo (`.MOV` with the same stem as the image).
    LiveVideo,
}

/// Classification of a file found in the scan, by extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileClass {
    /// Media file with the kind its extension suggests (the real signature is confirmed by `acervo-meta`).
    Media(MediaKind),
    /// Possible companion; the real association is decided by the plan.
    Companion(CompanionKind),
    /// Any other file: it is counted but not imported.
    Other,
}

/// File found when scanning the source folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// Ruta absoluta.
    pub path: PathBuf,
    pub size: u64,
    /// Last modification in Unix seconds (UTC), if it could be read.
    pub mtime: Option<i64>,
    /// Lowercase extension, without a dot (`"arw"`); empty if it has none.
    pub ext: String,
    pub class: FileClass,
}

/// Result of analyzing a media or companion file.
#[derive(Clone, Debug)]
pub struct Analyzed {
    pub file: SourceFile,
    pub hash: Hash32,
    /// Metadata if it could be read.
    pub meta: Option<MediaMeta>,
    /// Reason if reading the metadata failed (shown in the report, does not prevent importing).
    pub meta_error: Option<String>,
    /// Date from the companion Sony XML, if it exists (`C0001.MP4` → `C0001M01.XML`).
    pub sidecar_time: Option<Timestamp>,
    /// dHash of the thumbnail (only decodable images and RAW).
    pub dhash: Option<u64>,
    /// Width and height of the decoded thumbnail (to compare aspect ratios), already oriented.
    pub thumb_dims: Option<(u32, u32)>,
    /// Content equivalence class confirmed byte by byte (see `dedupe`). Two
    /// files with the same `content_id` are identical. Assigned by `dedupe::confirm`.
    pub content_id: u32,
}

impl Analyzed {
    /// Media kind according to the real signature if there is metadata; otherwise, by extension.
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

/// How an item's date was resolved (ADR-0006).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DateSource {
    Exif,
    ExifDigitized,
    Video,
    SonyXml,
    FileName,
    FileNameAndMtime,
    /// Name with date only, without a same-day modification that gives the time: it stays at
    /// 00:00:00.
    FileNameDateOnly,
    /// Set or adjusted by hand by the user.
    Manual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedDate {
    /// Hora de pared local.
    pub dt: DateTime,
    pub source: DateSource,
}

/// Result of resolving the date: the date usable for naming (if any) and, if there is none,
/// a suggestion (modification date) to show in the interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateResolution {
    pub date: Option<ResolvedDate>,
    pub suggestion: Option<DateTime>,
}

/// Destination folder of an item inside the library.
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

/// Reason a file does not enter the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExclusionReason {
    /// Byte-identical to another file of the batch that is imported.
    Duplicate,
    /// Byte-identical to a file already in the library.
    AlreadyInLibrary,
    /// JPG/HEIC twin of a RAW that is imported (ADR-0005).
    RawTwin,
    /// Look-alike dismissed by the user.
    NearDuplicateDiscarded,
    /// Export or edit derived from the master: same capture and camera, same image
    /// (ADR-0015).
    Export,
    /// Rescaled or recompressed version of the master, without a capture date in common
    /// (WhatsApp, social networks), with fewer pixels (ADR-0015).
    Resized,
    /// RAW discarded because the policy keeps its JPG ("Solo el JPG" setting, ADR-0016).
    /// `keeper` is the JPG that stayed in the library.
    RawDiscarded,
    /// Companion (`.xmp`, `.aae`, XML, Live Photo video...) of a file that was left out.
    /// Never proposed for deletion: it stays in place. `keeper` is its primary.
    CompanionOfExcluded,
    /// It is in a folder the user excluded in the review.
    ExcludedFolder,
}

/// File already in the library, to detect duplicates, occupied names and clones
/// of what was already imported (ADR-0015: its items are anchored members of their family).
#[derive(Clone, Debug)]
pub struct LibraryFile {
    pub item_id: i64,
    /// Path relative to the library with `/` separator.
    pub rel_path: String,
    pub size: u64,
    pub hash: Hash32,
    /// Name of the source file when it was imported (`_DSC0003.ARW`): its stem is used to
    /// pair RAW + JPG twins that arrive later.
    pub original_name: String,
    pub kind: Option<MediaKind>,
    /// Format according to the signature, if known.
    pub format: Option<Format>,
    pub category: Option<Category>,
    /// Date it was named with (local wall-clock time) and its source.
    pub capture: Option<DateTime>,
    pub date_source: Option<DateSource>,
    /// EXIF capture (original or digitized) with subsecond, for the family rules.
    pub exif_capture: Option<(DateTime, Option<u16>)>,
    pub make: Option<String>,
    pub model: Option<String>,
    pub serial: Option<String>,
    pub software: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub dhash: Option<u64>,
    /// Width and height of the already-oriented thumbnail.
    pub thumb_dims: Option<(u32, u32)>,
    pub family_id: Option<i64>,
    pub version_kind: Option<VersionKind>,
    pub is_master: bool,
}

impl LibraryFile {
    /// A file with only the minimum (identity and content); the rest empty.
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

/// What the plan needs to know about the existing library.
#[derive(Clone, Debug, Default)]
pub struct LibraryIndex {
    pub files: Vec<LibraryFile>,
    /// Occupied stems, in lowercase: `"2019/03/2019-03-12 18.42.07"`. Includes those of
    /// companions and `.xmp` files.
    pub taken_stems: std::collections::HashSet<String>,
}

/// An action of the plan for a source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanAction {
    /// Entra a la biblioteca en `dest_rel` (relativa, separador `/`).
    Import {
        dest_rel: String,
        category: Category,
        date: Option<ResolvedDate>,
    },
    /// Companion that accompanies entry `primary` (index in `Plan::entries`).
    Companion { primary: usize, kind: CompanionKind, dest_rel: String },
    /// Does not enter. `keeper` is the index of the entry that does enter (duplicate, RAW twin,
    /// look-alike) or `None` (already in the library, excluded folder).
    Exclude { reason: ExclusionReason, keeper: Option<usize>, library_item: Option<i64> },
}

/// Kind of version inside a family (ADR-0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind {
    Raw,
    CameraJpeg,
    Export,
    Resized,
    /// Version enhanced by Acervo (ADR-0022): the app generates it from a video in the
    /// library; it never comes from an import nor is it a master.
    Enhanced,
}

/// Retention rule of a version kind (ADR-0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepRule {
    /// It is a clone unless it is the master.
    Never,
    /// Kept as an extra version while there is room (`max_extras`).
    AsExtra,
    /// All of this kind are kept.
    Always,
}

/// Version retention policy (ADR-0016). By default: only the best version.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPolicy {
    /// Order of preference; it must contain the four kinds without repeating.
    pub priority: Vec<VersionKind>,
    pub raw: KeepRule,
    pub camera_jpeg: KeepRule,
    pub export: KeepRule,
    pub resized: KeepRule,
    /// Maximum extra versions besides the master; `None` = no limit.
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
            // Enhanced versions do not come from an import: they are never clones.
            VersionKind::Enhanced => KeepRule::Always,
        }
    }

    /// `true` if `priority` contains the four kinds exactly once.
    pub fn is_valid(&self) -> bool {
        let mut seen = self.priority.clone();
        seen.sort();
        seen.dedup();
        seen.len() == 4 && self.priority.len() == 4
    }
}

/// Membership of a plan entry in a family (ADR-0015/0016).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FamilyRef {
    pub id: u32,
    pub kind: VersionKind,
    /// It is the master of the family (the other kept ones are extra versions).
    pub master: bool,
    /// Library item that is the master of this family, if the family already exists in
    /// it: `execute` joins the entry to that item's family.
    pub library_item: Option<i64>,
}

/// A plan entry: a source file and what will be done with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanEntry {
    /// Index in the `Analyzed` vector the plan received.
    pub source_index: usize,
    pub source: PathBuf,
    pub size: u64,
    pub hash: Hash32,
    pub action: PlanAction,
    /// Family it belongs to, if it has other versions (also for clones).
    pub family: Option<FamilyRef>,
}

/// Group of look-alikes for review (indexes in `Analyzed`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NearGroup {
    pub id: u32,
    pub members: Vec<usize>,
}

/// User decisions about the plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanDecisions {
    /// Indexes (in `Analyzed`) of look-alikes the user dismissed.
    pub discard_near: std::collections::BTreeSet<usize>,
    /// Excluded folders (absolute paths): everything under them is not imported.
    pub excluded_dirs: Vec<PathBuf>,
    /// Indexes (in `Analyzed`) the user marked by hand to keep as an extra version
    /// even if the policy leaves them as a clone (ADR-0016).
    pub force_keep: std::collections::BTreeSet<usize>,
    /// Indexes the user marked by hand as a clone even if the policy keeps them. It can
    /// never leave a family without kept versions: the plan ignores it in that case.
    pub force_clone: std::collections::BTreeSet<usize>,
    /// Master chosen by hand for a family: index of the member that must be the master.
    pub forced_masters: std::collections::BTreeSet<usize>,
    /// Version retention policy of this import (ADR-0016).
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
    /// RAW discarded in favor of its JPG ("Solo el JPG" setting).
    pub raw_discarded: u64,
    /// Companions of something left out: they stay in place and are never deleted.
    pub companions_excluded: u64,
    pub exports: u64,
    pub resized: u64,
    /// Bytes of all clones (duplicates, twins, exports, rescaled).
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

/// Progress of a long job, for the interface.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    /// Etapa: "scan", "analyze", "dedupe", "near", "plan", "execute", "undo", "faces",
    /// "thumbs", "adjust", "recover", "verify".
    pub stage: &'static str,
    pub done: u64,
    pub total: u64,
    /// Path or text of what is being processed.
    pub detail: Option<String>,
    /// Bytes processed and total of the stage, to estimate the remaining time when
    /// files have very different sizes (photos and videos). 0 and 0 if not applicable.
    pub bytes_done: u64,
    pub bytes_total: u64,
}

/// Level of an activity log line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// Destination of the activity log lines (ADR-0017).
pub type LogSink = std::sync::Arc<dyn Fn(LogLevel, &str) + Send + Sync>;

/// Control of a long job shared between the interface and the job (ADR-0017):
/// cancellation, pause and activity log.
///
/// Pause is honored **between files**: whoever works calls [`JobControl::wait_if_paused`]
/// before starting each file, never in the middle of a write or its verification.
/// Cancelling wakes whoever is waiting in pause.
///
/// Keeps the `load`/`store` of the cancellation flag it replaces, with the same meaning.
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

    /// `true` if cancellation was requested.
    pub fn load(&self, order: std::sync::atomic::Ordering) -> bool {
        self.cancelled.load(order)
    }

    /// Requests cancellation (`true`) or clears it (`false`). Cancelling wakes whoever
    /// is paused.
    pub fn store(&self, cancelled: bool, order: std::sync::atomic::Ordering) {
        self.cancelled.store(cancelled, order);
        if cancelled {
            // Taking the lock orders the notification with the waiter's check.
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

    /// Pauses or resumes. Returns `true` if the state changed.
    pub fn set_paused(&self, paused: bool) -> bool {
        let mut g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        let changed = *g != paused;
        *g = paused;
        if !paused {
            self.wake.notify_all();
        }
        changed
    }

    /// Waits while the job is paused. Returns `true` if it should continue and `false`
    /// if it was cancelled (before or during the wait).
    pub fn wait_if_paused(&self) -> bool {
        let mut g = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        while *g && !self.is_cancelled() {
            g = self.wake.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        !self.is_cancelled()
    }

    /// Installs (or removes) the destination of the activity log.
    pub fn set_log_sink(&self, sink: Option<LogSink>) {
        *self.log.write().unwrap_or_else(|e| e.into_inner()) = sink;
    }

    /// Adds a line to the activity log, if there is a destination. Never fails.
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

/// Historical name of a job's control (it used to be just the cancellation flag).
pub type Cancel = JobControl;

#[cfg(test)]
mod job_control_tests {
    use super::*;
    use std::sync::mpsc;
    use std::sync::Arc;
    use std::time::Duration;

    /// Runs `wait_if_paused` in another thread and returns the channel with its result.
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
