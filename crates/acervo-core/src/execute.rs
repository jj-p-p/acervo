//! Safe execution of the plan, undo and recovery (ADR-0007, ADR-0015).
//!
//! Guarantees:
//! - No existing destination is replaced (`copy_no_replace`, `rename_no_replace`).
//! - Every copy is verified by comparing its BLAKE3 with the one from the analysis before accepting it
//!   (when copying, rereading the destination; when moving across volumes, with the bytes copied, which
//!   are then reread from the physical disk before removing the source; ADR-0023); the final
//!   destination only appears by rename from `.acervo-parcial`.
//! - Moving within the same volume is a rename, which does not touch the data: before and after it is
//!   checked that size and modification date are those of the analysis (or, if the analysis
//!   has no date, the file is reread and its BLAKE3 compared); otherwise the file stays in
//!   its place (ADR-0019). Moving across volumes is a verified copy,
//!   byte-by-byte comparison against the source and, only if it matches, deletion
//!   of the source (`remove_source` operation, through the safeguard
//!   [`crate::library::remove_source_after_copy`]). Undo returns it to its disk with the
//!   same verification.
//! - Clones and excluded files are not touched during the import, in any mode.
//! - Each operation is in the journal (`ops`) as `pending` before touching the disk and as
//!   `done` afterwards, together with the item in the same transaction.
//!
//! Parallelism (ADR-0018): several threads import at once, each one a unit (a primary
//! and then its companions). Each physical disk has turns for heavy operations
//! (one if mechanical): the source's while copying, the library's while
//! rereading (a rename within the same volume takes no turn: it only touches metadata). The journal is
//! written in short transactions, never with the database held during a disk operation,
//! and the `seq` of each entry is that of a single-threaded run. The guarantees above
//! hold equally for each file.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Condvar, Mutex};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::db::{
    blob_hash, category_str, companion_str, date_source_str, fmt_capture, kind_str, mode_str,
    now_iso, reason_str, version_str, Error, Result,
};
use crate::library::{
    checked_rel, prune_empty_dirs, remove_own_file, remove_source_after_copy, remove_source_partial, Library, OwnFile,
    PARTIAL_SUFFIX,
};
use crate::model::{
    Analyzed, Cancel, Format, Hash32, ImportMode, MediaKind, Plan, PlanAction,
    Progress,
};
use crate::platform::{FileStamp, FsOps};

/// Margin of free space required in addition to what will be written.
pub const SPACE_MARGIN: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Problem {
    pub path: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub batch_id: i64,
    pub imported: u64,
    pub companions: u64,
    pub bytes: u64,
    pub failed: Vec<Problem>,
    pub cancelled: bool,
    /// Move-across-volumes mode: sources deleted after verifying their copy.
    pub sources_removed: u64,
    /// Move-across-volumes mode: imported files whose source was left in place, with the reason.
    pub sources_kept: Vec<Problem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoReport {
    pub restored: u64,
    pub removed: u64,
    pub problems: Vec<Problem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryReport {
    /// Half-done operations that were complete on disk and were considered done.
    pub completed: u64,
    /// Operations that never got done.
    pub failed: u64,
    /// Operations that were reverted to leave everything consistent.
    pub reverted: u64,
    /// Operations postponed because their disk is not connected (they stay pending).
    pub postponed: u64,
    pub problems: Vec<Problem>,
    /// SERIOUS problems the user must see: for example, a deleted source whose copy
    /// in the library is missing or does not match. Acervo touches nothing in those cases.
    pub alerts: Vec<Problem>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchInfo {
    pub id: i64,
    pub kind: String,
    pub mode: Option<ImportMode>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub state: String,
    pub items: u64,
    pub sources: Vec<String>,
}

/// Journal row.
#[derive(Clone, Debug)]
struct Op {
    id: i64,
    batch: i64,
    seq: i64,
    kind: String,
    src: String,
    dst: String,
    hash: Hash32,
    size: u64,
    state: String,
    item_id: Option<i64>,
    companion_id: Option<i64>,
    data: Option<String>,
}

fn load_ops(lib: &Library, sql_where: &str, p: impl rusqlite::Params) -> Result<Vec<Op>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT id, batch_id, kind, src, dst, hash, state, item_id, companion_id, data, seq, size FROM ops WHERE {sql_where}"
    ))?;
    let rows = stmt.query_map(p, |r| {
        Ok(Op {
            id: r.get(0)?,
            batch: r.get(1)?,
            kind: r.get(2)?,
            src: r.get(3)?,
            dst: r.get(4)?,
            hash: blob_hash(r.get(5)?),
            size: r.get::<_, Option<i64>>(11)?.unwrap_or(0).max(0) as u64,
            state: r.get(6)?,
            item_id: r.get(7)?,
            companion_id: r.get(8)?,
            data: r.get(9)?,
            seq: r.get(10)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// What is done with each plan entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Copy,
    /// Rename within the same volume.
    Move,
    /// Verified copy and then verified deletion of the source (another volume).
    CrossMove,
}

/// Name of the format stored in the database: the container's for images and the
/// extension for RAW and video (more useful for the user: "arw", "mts").
pub fn format_name(a: &Analyzed) -> String {
    let by_ext = || if a.file.ext.is_empty() { "desconocido".to_string() } else { a.file.ext.clone() };
    match a.meta.as_ref().map(|m| m.format) {
        Some(Format::Jpeg) => "jpeg".into(),
        Some(Format::Png) => "png".into(),
        Some(Format::Gif) => "gif".into(),
        Some(Format::Bmp) => "bmp".into(),
        Some(Format::Tiff) => "tiff".into(),
        Some(Format::Webp) => "webp".into(),
        Some(Format::Heif) => "heif".into(),
        Some(Format::Avif) => "avif".into(),
        Some(Format::Jxl) => "jxl".into(),
        _ => by_ext(),
    }
}

/// `1/250`, `1/3`, `2 s`, `2.5 s`.
pub fn format_exposure(t: (u32, u32)) -> Option<String> {
    let (n, d) = t;
    if n == 0 || d == 0 {
        return None;
    }
    if n < d {
        if d % n == 0 {
            Some(format!("1/{}", d / n))
        } else {
            Some(format!("{n}/{d}"))
        }
    } else {
        let s = n as f64 / d as f64;
        if (s - s.round()).abs() < 1e-9 {
            Some(format!("{} s", s.round() as u64))
        } else {
            Some(format!("{s:.1} s"))
        }
    }
}

fn file_name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn rel_parent(rel: &str) -> &str {
    rel.rfind('/').map(|i| &rel[..i]).unwrap_or("")
}

fn partial_path(lib: &Library, rel: &str) -> PathBuf {
    let mut p = lib.abs(rel);
    let mut name = p.file_name().unwrap_or_default().to_os_string();
    name.push(PARTIAL_SUFFIX);
    p.set_file_name(name);
    p
}

fn same_volume(fs: &dyn FsOps, a: &Path, b: &Path) -> bool {
    // When in doubt, "no": then it is copied and the original is not touched.
    fs.same_volume(a, b).unwrap_or(false)
}

/// Import threads (ADR-0018). With mechanical disks, one copies while another verifies
/// and the rest write to the journal; with SSDs, all work at once.
pub const EXEC_WORKERS: usize = 4;
/// Heavy disk operations (copy, reread) at once on a disk with no seek
/// penalty. On a mechanical or unknown one, a single one: two reads at once force the
/// head to jump and perform worse than one.
const SSD_SLOTS: usize = 4;

/// Turns of a physical disk: how many heavy operations can be on it at once.
struct DiskSlots {
    free: Mutex<usize>,
    freed: Condvar,
}

/// Turn taken; it is returned when released (also if the thread panics).
struct Slot<'a>(&'a DiskSlots);

impl DiskSlots {
    fn new(n: usize) -> Self {
        Self { free: Mutex::new(n.max(1)), freed: Condvar::new() }
    }

    /// Waits for a turn. A turn is never awaited while holding another or with the database held, so
    /// there are no cycles: whoever holds a turn always finishes its operation and returns it.
    fn enter(&self) -> Slot<'_> {
        let mut free = self.free.lock().unwrap_or_else(|e| e.into_inner());
        while *free == 0 {
            free = self.freed.wait(free).unwrap_or_else(|e| e.into_inner());
        }
        *free -= 1;
        Slot(self)
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        self.0.freed.notify_one();
    }
}

/// Physical disks the import touches: that of each source and the library's.
struct Disks {
    slots: Vec<DiskSlots>,
    /// Key and whether it is mechanical (or unknown), per disk, for the log.
    info: Vec<(String, bool)>,
    /// Disk of each plan entry's source.
    of_entry: Vec<usize>,
    library: usize,
}

impl Disks {
    /// The disk identity is queried once per folder, as in the analysis.
    fn new(fs: &dyn FsOps, plan: &Plan, actions: &[Option<(Action, String)>], root: &Path) -> Self {
        let mut d = Disks { slots: Vec::new(), info: Vec::new(), of_entry: vec![0; plan.entries.len()], library: 0 };
        let mut by_key: HashMap<String, usize> = HashMap::new();
        let mut by_dir: HashMap<PathBuf, usize> = HashMap::new();
        let mut disk_of = |dir: &Path, d: &mut Disks| -> usize {
            if let Some(&n) = by_dir.get(dir) {
                return n;
            }
            let key = fs.device_key(dir).unwrap_or_else(|| crate::pipeline::drive_of(dir));
            let n = *by_key.entry(key.clone()).or_insert_with(|| {
                // Unknown counts as mechanical: one turn never performs worse than several.
                let rotational = fs.is_rotational(dir).unwrap_or(true);
                d.slots.push(DiskSlots::new(if rotational { 1 } else { SSD_SLOTS }));
                d.info.push((key, rotational));
                d.slots.len() - 1
            });
            by_dir.insert(dir.to_path_buf(), n);
            n
        };
        d.library = disk_of(root, &mut d);
        for (i, e) in plan.entries.iter().enumerate() {
            if actions[i].is_some() {
                let dir = e.source.parent().unwrap_or(&e.source);
                d.of_entry[i] = disk_of(dir, &mut d);
            }
        }
        d
    }

    fn describe(&self) -> String {
        self.info
            .iter()
            .map(|(k, rot)| format!("{k} ({})", if *rot { "mecánico o desconocido, 1 a la vez" } else { "SSD, 4 a la vez" }))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What the threads of an import share.
struct Ctx<'a> {
    lib: &'a Library,
    plan: &'a Plan,
    analyzed: &'a [Analyzed],
    actions: &'a [Option<(Action, String)>],
    family_of: &'a HashMap<u32, i64>,
    /// Position of each entry in sequential order (primaries and then companions): it is
    /// the journal's `seq`, the same a single-threaded run would have.
    seq_of: &'a [usize],
    batch: i64,
    added_at: &'a str,
    fs: &'a dyn FsOps,
    cancel: &'a Cancel,
    disks: &'a Disks,
    /// Units of work: a primary followed by its companions (or an orphan companion).
    units: &'a [Vec<usize>],
    next: AtomicUsize,
    /// A serious error (the database does not respond) or a panic: nobody starts another unit.
    stop: AtomicBool,
}

/// How an entry ended.
enum Outcome {
    Imported,
    Companion,
    Failed(String),
}

struct EntryResult {
    seq: usize,
    size: u64,
    path: String,
    outcome: Outcome,
    /// Item created (imported primary), for its companions.
    item: Option<i64>,
    /// New bytes written to the library.
    bytes: u64,
    /// Move across volumes: source deleted (`Ok`) or kept with the reason.
    source: Option<std::result::Result<(), String>>,
}

enum Msg {
    Done(EntryResult),
    Fatal(Error),
}

/// If the thread ends in a panic, the others do not start another unit (like a cut).
struct StopOnPanic<'a>(&'a AtomicBool);

impl Drop for StopOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

/// Verified copy `src → <dst>.acervo-parcial → <dst>`. If anything fails, it cleans up its own partial
/// (through the safeguard) and returns the error.
///
/// When copying, the copy is reread and its BLAKE3 compared with the one from the analysis. When moving across
/// volumes, the BLAKE3 is computed while copying, over the bytes read from the source and
/// written (ADR-0023): that reread only read the system cache (or, for a file
/// larger than the cache, the whole disk again), and the verification that really reads the
/// physical disk comes later, before removing the source, comparing byte by byte against it.
fn verified_copy(ctx: &Ctx, i: usize, action: Action, dst_rel: &str, hash: Hash32) -> Result<()> {
    let (lib, fs) = (ctx.lib, ctx.fs);
    let src = &ctx.plan.entries[i].source;
    let dst = lib.abs(dst_rel);
    let tmp = partial_path(lib, dst_rel);
    if let Some(parent) = dst.parent() {
        fs.create_dir_all(parent)?;
    }
    if fs.exists(&dst) {
        return Err(Error::Io(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "el destino ya existe")));
    }
    // Source disk's turn only while its data is read.
    let copied = {
        let _slot = ctx.disks.slots[ctx.disks.of_entry[i]].enter();
        if action == Action::CrossMove {
            fs.copy_no_replace_unflushed_hashed(src, &tmp).map(Some)
        } else {
            fs.copy_no_replace_unflushed(src, &tmp).map(|()| None)
        }
    };
    let written = match copied {
        Ok(h) => h,
        Err(e) => {
            // A partial that was already there (AlreadyExists) is not from this copy: it is not touched.
            if e.kind() != std::io::ErrorKind::AlreadyExists && fs.exists(&tmp) {
                let _ = remove_own_file(lib, fs, ctx.batch, dst_rel, OwnFile::Partial);
            }
            return Err(e.into());
        }
    };
    let result = (|| -> Result<()> {
        // The data to the physical disk before verifying (review, finding 2).
        fs.flush_file(&tmp)?;
        let got = match written {
            Some(h) => h,
            None => fs.hash_file(&tmp)?,
        };
        if got != hash {
            return Err(Error::Invalid(
                "la copia no coincide con el original (el archivo cambió desde el análisis o la copia falló)".into(),
            ));
        }
        fs.rename_no_replace(&tmp, &dst)?;
        // The final name to disk. If it fails nothing is lost (the source stays in place);
        // before deleting a source it is required again, and there it is mandatory.
        if let Some(parent) = dst.parent() {
            let _ = fs.flush_dir(parent);
        }
        Ok(())
    })();
    if result.is_err() && fs.exists(&tmp) {
        let _ = remove_own_file(lib, fs, ctx.batch, dst_rel, OwnFile::Partial);
    }
    result
}

const CHANGED_LEFT_IN_PLACE: &str = "el archivo cambió desde el análisis; se dejó en su lugar";

/// Size and date the analysis recorded for the source of entry `i`, if they suffice to
/// check it without reading it: the date is needed and the analysis must be of that same file.
fn analysed_stamp(ctx: &Ctx, i: usize) -> Option<FileStamp> {
    let e = &ctx.plan.entries[i];
    let file = &ctx.analyzed.get(e.source_index)?.file;
    let mtime = file.mtime?;
    (file.path == e.source && file.size == e.size).then_some(FileStamp { size: e.size, mtime: Some(mtime), identity: None, change_time: None })
}

/// Rename of an original on the same volume into the library (ADR-0019). The rename does not
/// touch the data, so it is enough to check that the file is the analyzed one: if the analysis
/// recorded its date, size and modification date are compared before and after renaming
/// (without reading it); otherwise the moved file is reread and its BLAKE3 compared. If it is not the
/// analyzed one, it is not moved or is returned to its place.
fn verified_move(ctx: &Ctx, i: usize, dst_rel: &str, hash: Hash32) -> Result<()> {
    let (lib, fs) = (ctx.lib, ctx.fs);
    let src = &ctx.plan.entries[i].source;
    let dst = lib.abs(dst_rel);
    if let Some(parent) = dst.parent() {
        fs.create_dir_all(parent)?;
    }
    let ok = match analysed_stamp(ctx, i) {
        Some(expected) => {
            // Metadata only: no disk turn is needed.
            if !fs.file_stamp(src)?.same_size_and_date(&expected) {
                return Err(Error::Invalid(CHANGED_LEFT_IN_PLACE.into()));
            }
            fs.rename_no_replace(src, &dst)?;
            // Again on the already-moved file: closes the window between the check and the
            // rename (the rename keeps the modification date).
            fs.file_stamp(&dst).map(|s| s.same_size_and_date(&expected)).unwrap_or(false)
        }
        None => {
            // Without the analysis date, a full reread: the heavy operation, on the
            // library's disk.
            let _slot = ctx.disks.slots[ctx.disks.library].enter();
            fs.rename_no_replace(src, &dst)?;
            fs.hash_file(&dst).map(|h| h == hash).unwrap_or(false)
        }
    };
    if !ok {
        return match fs.rename_no_replace(&dst, src) {
            Ok(()) => Err(Error::Invalid(CHANGED_LEFT_IN_PLACE.into())),
            Err(e) => Err(Error::Invalid(format!(
                "el archivo cambió desde el análisis y no se pudo devolver a su lugar ({e}); quedó en {}",
                dst.display()
            ))),
        };
    }
    Ok(())
}

/// Runs the plan with [`EXEC_WORKERS`] threads. See the module's guarantees.
#[allow(clippy::too_many_arguments)]
pub fn execute(
    lib: &Library,
    plan: &Plan,
    analyzed: &[Analyzed],
    mode: ImportMode,
    sources: &[PathBuf],
    fs: &dyn FsOps,
    progress: &dyn Fn(Progress),
    cancel: &Cancel,
) -> Result<ImportReport> {
    execute_with_workers(lib, plan, analyzed, mode, sources, fs, progress, cancel, EXEC_WORKERS)
}

/// [`execute`] with a given number of threads (1 = one file at a time). The result (items,
/// paths, families, states and journal `seq`, report) does not depend on the number of threads;
/// only the order of the row identifiers and that of the log lines change.
/// `progress` is always called from the thread that calls this function.
#[allow(clippy::too_many_arguments)]
pub fn execute_with_workers(
    lib: &Library,
    plan: &Plan,
    analyzed: &[Analyzed],
    mode: ImportMode,
    sources: &[PathBuf],
    fs: &dyn FsOps,
    progress: &dyn Fn(Progress),
    cancel: &Cancel,
    workers: usize,
) -> Result<ImportReport> {
    let _job = lib.begin_job("importar")?;
    let root = lib.root().to_path_buf();
    let mut report = ImportReport::default();

    // 1. Plan validation and decision of each entry's action. What is excluded (clones,
    //    excluded folders) has no action: it is not touched.
    let mut seen_dst: HashSet<String> = HashSet::new();
    let mut actions: Vec<Option<(Action, String)>> = Vec::with_capacity(plan.entries.len());
    for e in &plan.entries {
        if e.source_index >= analyzed.len() {
            return Err(Error::Invalid("el plan no corresponde al análisis".into()));
        }
        let act = match &e.action {
            PlanAction::Import { dest_rel, .. } | PlanAction::Companion { dest_rel, .. } => {
                checked_rel(dest_rel)?;
                if dest_rel.to_lowercase().starts_with(".acervo/") || !seen_dst.insert(dest_rel.to_lowercase()) {
                    return Err(Error::Invalid(format!("destino inválido o repetido en el plan: {dest_rel}")));
                }
                let a = match mode {
                    ImportMode::Copy => Action::Copy,
                    ImportMode::Move if same_volume(fs, &e.source, &root) => Action::Move,
                    ImportMode::Move => Action::CrossMove,
                };
                Some((a, dest_rel.clone()))
            }
            PlanAction::Exclude { .. } => None,
        };
        actions.push(act);
    }

    // 2. Space: only copies write new bytes to the library volume.
    let needed: u64 = plan
        .entries
        .iter()
        .zip(&actions)
        .filter(|(_, a)| matches!(a, Some((Action::Copy | Action::CrossMove, _))))
        .map(|(e, _)| e.size)
        .sum();
    if needed > 0 {
        let free = fs.free_space(&root)?;
        if needed.saturating_add(SPACE_MARGIN) > free {
            return Err(Error::NoSpace { needed: needed + SPACE_MARGIN, free });
        }
    }

    // 3. Batch, families and record of excluded files (with their kept file and their family, for
    //    Delete clones).
    let family_of: HashMap<u32, i64>;
    let batch = {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        family_of = assign_families(&tx, plan)?;
        let srcs: Vec<String> = sources.iter().map(|s| s.display().to_string()).collect();
        tx.execute(
            "INSERT INTO batches (kind, mode, sources, state, started_at) VALUES ('import', ?1, ?2, 'running', ?3)",
            params![mode_str(mode), serde_json::to_string(&srcs).unwrap_or_default(), now_iso()],
        )?;
        let batch = tx.last_insert_rowid();
        for e in &plan.entries {
            if let PlanAction::Exclude { reason, keeper, .. } = &e.action {
                let keeper_path = keeper.and_then(|k| plan.entries.get(k)).map(|k| k.source.display().to_string());
                tx.execute(
                    "INSERT INTO excluded (batch_id, path, hash, reason, keeper, family_id, version_kind)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        batch,
                        e.source.display().to_string(),
                        e.hash.0.to_vec(),
                        reason_str(*reason),
                        keeper_path,
                        e.family.and_then(|f| family_of.get(&f.id).copied()),
                        e.family.map(|f| version_str(f.kind))
                    ],
                )?;
            }
        }
        tx.commit()?;
        batch
    };
    report.batch_id = batch;

    // 4. Journal order: primaries and then companions (`seq`). To work, each
    //    primary forms a unit with its companions, which go after it in the same
    //    thread; a companion whose primary is not imported forms a unit on its own (and fails).
    let mut order: Vec<usize> = Vec::new();
    for pass in 0..2 {
        for (i, e) in plan.entries.iter().enumerate() {
            let want = match (&e.action, &actions[i]) {
                (PlanAction::Import { .. }, Some(_)) => 0,
                (PlanAction::Companion { .. }, Some(_)) => 1,
                _ => continue,
            };
            if want == pass {
                order.push(i);
            }
        }
    }
    let mut seq_of = vec![usize::MAX; plan.entries.len()];
    let mut unit_of: HashMap<usize, usize> = HashMap::new();
    let mut units: Vec<Vec<usize>> = Vec::new();
    for (seq, &i) in order.iter().enumerate() {
        seq_of[i] = seq;
        match &plan.entries[i].action {
            PlanAction::Companion { primary, .. } if unit_of.contains_key(primary) => units[unit_of[primary]].push(i),
            PlanAction::Import { .. } => {
                unit_of.insert(i, units.len());
                units.push(vec![i]);
            }
            _ => units.push(vec![i]),
        }
    }

    let total = order.len() as u64;
    let bytes_total: u64 = order.iter().map(|&i| plan.entries[i].size).sum();
    let added_at = now_iso();
    let disks = Disks::new(fs, plan, &actions, &root);
    let workers = workers.clamp(1, units.len().max(1));
    cancel.info(&format!(
        "Importación: {total} archivos por {}, {} en total",
        if mode == ImportMode::Copy { "copiar" } else { "mover" },
        crate::pipeline::human_bytes(bytes_total)
    ));
    cancel.info(&format!("Importación con {workers} hilos; discos: {}", disks.describe()));

    // 5. The threads copy, verify and write the journal; this thread gathers the results and
    //    reports progress (always from here, in order and without going backwards).
    let ctx = Ctx {
        lib,
        plan,
        analyzed,
        actions: &actions,
        family_of: &family_of,
        seq_of: &seq_of,
        batch,
        added_at: &added_at,
        fs,
        cancel,
        disks: &disks,
        units: &units,
        next: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
    };
    let mut results: Vec<Option<EntryResult>> = (0..order.len()).map(|_| None).collect();
    let mut fatal: Option<Error> = None;
    progress(Progress { stage: "execute", done: 0, total, detail: None, bytes_done: 0, bytes_total });
    std::thread::scope(|s| {
        let _guard = StopOnPanic(&ctx.stop);
        let (tx, rx) = mpsc::channel::<Msg>();
        for _ in 0..workers {
            let tx = tx.clone();
            let ctx = &ctx;
            s.spawn(move || worker(ctx, tx));
        }
        drop(tx);
        let (mut done, mut bytes_done) = (0u64, 0u64);
        for msg in rx {
            match msg {
                Msg::Done(r) => {
                    done += 1;
                    bytes_done += r.size;
                    progress(Progress {
                        stage: "execute",
                        done,
                        total,
                        detail: Some(r.path.clone()),
                        bytes_done,
                        bytes_total,
                    });
                    let seq = r.seq;
                    results[seq] = Some(r);
                }
                Msg::Fatal(e) => {
                    fatal.get_or_insert(e);
                }
            }
        }
    });
    if let Some(e) = fatal {
        // The batch has already started: what was done is in the journal and the plan cannot be
        // executed again as is. All threads finished, so it tries to close now what
        // was left half-done with the same recovery as on opening; if the database does not
        // respond either, it stays "in progress" and recovery closes it on reopening (ADR-0024).
        cancel.error(&format!("Error grave a mitad de la importación: {}", describe(&e)));
        let recovered = match recover(lib, fs) {
            Ok(r) => {
                for a in &r.alerts {
                    cancel.error(&format!("{}: {}", a.path, a.error));
                }
                true
            }
            Err(re) => {
                cancel.error(&format!("No se pudo cerrar el lote ahora: {}", describe(&re)));
                false
            }
        };
        return Err(Error::Interrupted { batch, cause: describe(&e), recovered });
    }

    // 6. Report in journal order, identical to that of a single-threaded run.
    for r in &results {
        let Some(r) = r else {
            // Only a cancellation leaves units unstarted.
            report.cancelled = true;
            continue;
        };
        match &r.outcome {
            Outcome::Imported => report.imported += 1,
            Outcome::Companion => report.companions += 1,
            Outcome::Failed(error) => report.failed.push(Problem { path: r.path.clone(), error: error.clone() }),
        }
        report.bytes += r.bytes;
        match &r.source {
            Some(Ok(())) => report.sources_removed += 1,
            Some(Err(error)) => report.sources_kept.push(Problem { path: r.path.clone(), error: error.clone() }),
            None => {}
        }
    }
    progress(Progress { stage: "execute", done: total, total, detail: None, bytes_done: bytes_total, bytes_total });
    cancel.info(&format!(
        "Importación {}: {} importados, {} compañeros, {} con problemas",
        if report.cancelled { "cancelada" } else { "terminada" },
        report.imported,
        report.companions,
        report.failed.len()
    ));

    let state = if report.cancelled {
        "cancelled"
    } else if report.imported == 0 && !report.failed.is_empty() {
        "failed"
    } else {
        "done"
    };
    lib.db()
        .conn()
        .execute("UPDATE batches SET state = ?1, finished_at = ?2 WHERE id = ?3", params![state, now_iso(), batch])
        .map_err(|e| Error::Interrupted { batch, cause: describe(&e.into()), recovered: false })?;
    Ok(report)
}

/// An import thread: takes units until none remain, it is cancelled or it must stop.
fn worker(ctx: &Ctx, tx: mpsc::Sender<Msg>) {
    let _guard = StopOnPanic(&ctx.stop);
    loop {
        // Pause and cancellation only between units: the one in progress finishes with the
        // verification and journal record of each of its files.
        if ctx.stop.load(Ordering::SeqCst) || !ctx.cancel.wait_if_paused() || ctx.stop.load(Ordering::SeqCst) {
            return;
        }
        let Some(unit) = ctx.units.get(ctx.next.fetch_add(1, Ordering::SeqCst)) else { return };
        let mut primary_item = None;
        for &i in unit {
            match import_entry(ctx, i, primary_item) {
                Ok(r) => {
                    if matches!(ctx.plan.entries[i].action, PlanAction::Import { .. }) {
                        primary_item = r.item;
                    }
                    let _ = tx.send(Msg::Done(r));
                }
                Err(e) => {
                    ctx.stop.store(true, Ordering::SeqCst);
                    let _ = tx.send(Msg::Fatal(e));
                    return;
                }
            }
        }
    }
}

/// Imports an entry: pending journal, disk, journal close and, when moving across
/// volumes, verified deletion of the source. `primary_item` is the item of a
/// companion's primary (`None` if the primary failed). An `Err` is serious (the database does not respond).
fn import_entry(ctx: &Ctx, i: usize, primary_item: Option<i64>) -> Result<EntryResult> {
    let e = &ctx.plan.entries[i];
    let (action, dst_rel) = ctx.actions[i].clone().expect("solo entradas con acción");
    let mut r = EntryResult {
        seq: ctx.seq_of[i],
        size: e.size,
        path: e.source.display().to_string(),
        outcome: Outcome::Failed(String::new()),
        item: None,
        bytes: 0,
        source: None,
    };

    // Companion whose primary did not get in: it is not brought on its own.
    if matches!(e.action, PlanAction::Companion { .. }) && primary_item.is_none() {
        r.outcome = Outcome::Failed("no se importó porque su archivo principal falló".into());
        return Ok(r);
    }

    // a. Journal: pending operation + pending row, in one transaction.
    let op_kind = if action == Action::Move { "move" } else { "copy" };
    let pending = (|| -> Result<(i64, Option<i64>, Option<i64>)> {
        let mut conn = ctx.lib.db().conn();
        let tx = conn.transaction()?;
        let (item_id, companion_id) = match &e.action {
            PlanAction::Import { category, date, .. } => {
                let a = &ctx.analyzed[e.source_index];
                let family = e.family.and_then(|f| ctx.family_of.get(&f.id).map(|id| (*id, f)));
                insert_item_row(&tx, a, &dst_rel, *category, date.as_ref(), e, ctx.batch, ctx.added_at)?;
                if let Some((fid, f)) = family {
                    tx.execute(
                        "UPDATE items SET family_id = ?1, version_kind = ?2, is_master = ?3 WHERE id = ?4",
                        params![fid, version_str(f.kind), f.master as i64, tx.last_insert_rowid()],
                    )?;
                }
                (Some(tx.last_insert_rowid()), None)
            }
            PlanAction::Companion { kind, .. } => {
                let item = primary_item.expect("comprobado arriba");
                tx.execute(
                    "INSERT INTO companions (item_id, rel_path, kind, hash, size, pending)
                     VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                    params![item, dst_rel, companion_str(*kind), e.hash.0.to_vec(), e.size as i64],
                )?;
                (Some(item), Some(tx.last_insert_rowid()))
            }
            PlanAction::Exclude { .. } => unreachable!("lo excluido no tiene acción"),
        };
        tx.execute(
            "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id, companion_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9)",
            params![
                ctx.batch,
                r.seq as i64,
                op_kind,
                r.path,
                dst_rel,
                e.size as i64,
                e.hash.0.to_vec(),
                item_id,
                companion_id
            ],
        )?;
        let op = tx.last_insert_rowid();
        tx.commit()?;
        Ok((op, item_id, companion_id))
    })();
    let (op_id, item_id, companion_id) = match pending {
        Ok(v) => v,
        Err(err) => {
            r.outcome = Outcome::Failed(describe(&err));
            return Ok(r);
        }
    };

    // b. Disk.
    let disk = match action {
        Action::Copy | Action::CrossMove => verified_copy(ctx, i, action, &dst_rel, e.hash),
        Action::Move => verified_move(ctx, i, &dst_rel, e.hash),
    };

    // c. Close in the journal. When moving across volumes, in the same transaction the
    //    deletion of the source is left pending: it is recorded before touching it, and that
    //    transaction waits for the disk. When copying or renaming, the close of an operation that
    //    went well does not wait for the disk (ADR-0023): if a cut undoes it, the operation stays
    //    pending and recovery considers it done on finding it complete on disk.
    let close = |tx: &rusqlite::Transaction<'_>| -> Result<Option<i64>> {
        let mut remove_op = None;
        match &disk {
            Ok(()) => {
                tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [op_id])?;
                if let Some(c) = companion_id {
                    tx.execute("UPDATE companions SET pending = 0 WHERE id = ?1", [c])?;
                } else if let Some(it) = item_id {
                    tx.execute("UPDATE items SET pending = 0 WHERE id = ?1", [it])?;
                }
                if action == Action::CrossMove {
                    tx.execute(
                        "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id, companion_id)
                         VALUES (?1, ?2, 'remove_source', ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
                        params![
                            ctx.batch,
                            r.seq as i64,
                            r.path,
                            dst_rel,
                            e.size as i64,
                            e.hash.0.to_vec(),
                            item_id,
                            companion_id
                        ],
                    )?;
                    remove_op = Some(tx.last_insert_rowid());
                }
            }
            Err(err) => {
                tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![describe(err), op_id])?;
                if let Some(c) = companion_id {
                    tx.execute("DELETE FROM companions WHERE id = ?1", [c])?;
                } else if let Some(it) = item_id {
                    tx.execute("DELETE FROM items WHERE id = ?1", [it])?;
                }
            }
        }
        Ok(remove_op)
    };
    let remove_op = if disk.is_ok() && action != Action::CrossMove {
        ctx.lib.db().relaxed_tx(close)?
    } else {
        let mut conn = ctx.lib.db().conn();
        let tx = conn.transaction()?;
        let remove_op = close(&tx)?;
        tx.commit()?;
        remove_op
    };
    match &disk {
        Ok(()) => {
            if companion_id.is_some() {
                r.outcome = Outcome::Companion;
            } else {
                r.outcome = Outcome::Imported;
                r.item = item_id;
            }
            if action != Action::Move {
                r.bytes = e.size;
            }
            ctx.cancel.info(&format!(
                "{} y verificado: {} -> {dst_rel}",
                if action == Action::Move { "Movido" } else { "Copiado" },
                r.path
            ));
        }
        Err(err) => {
            r.outcome = Outcome::Failed(describe(err));
            ctx.cancel.error(&format!("No se pudo importar {}: {}", r.path, describe(err)));
        }
    }

    // d. Move across volumes: with the copy already verified and recorded, the safeguard
    //    deletes the source only if the copy, reread from the physical disk, has the journal's
    //    hash and is byte-identical to the source. The reread uses the turn of the
    //    library's disk.
    if let Some(rs) = remove_op {
        let removed = {
            let _slot = ctx.disks.slots[ctx.disks.library].enter();
            remove_source_after_copy(ctx.lib, ctx.fs, ctx.batch, &e.source, &dst_rel, e.hash)
        };
        match removed {
            Ok(()) => {
                // Without waiting for the disk (ADR-0023): if a cut undoes it, recovery
                // finds the source deleted and the copy complete, and considers it done.
                ctx.lib.db().relaxed_tx(|tx| {
                    tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [rs])?;
                    Ok(())
                })?;
                r.source = Some(Ok(()));
                ctx.cancel.info(&format!("Original quitado de su disco tras comparar byte a byte: {}", r.path));
            }
            Err(err) => {
                ctx.lib.db().conn().execute(
                    "UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2",
                    params![describe(&err), rs],
                )?;
                r.source = Some(Err(describe(&err)));
                ctx.cancel.warn(&format!("El original queda en su lugar: {}: {}", r.path, describe(&err)));
            }
        }
    }
    Ok(r)
}

/// Assigns each family of the plan a stable library `family_id`. If any member
/// is already in the library (`library_item`), the family joins that item's (and if that
/// item had no family, one is created with it as master).
fn assign_families(tx: &rusqlite::Transaction<'_>, plan: &Plan) -> Result<HashMap<u32, i64>> {
    let mut out: HashMap<u32, i64> = HashMap::new();
    for e in &plan.entries {
        // The library anchor item arrives through the excluded clone or through the family itself
        // (a new version added to a family that is already in the library).
        let Some(f) = e.family else { continue };
        let item = match &e.action {
            PlanAction::Exclude { library_item: Some(item), .. } => *item,
            _ => match f.library_item {
                Some(item) => item,
                None => continue,
            },
        };
        if out.contains_key(&f.id) {
            continue;
        }
        let existing: Option<Option<i64>> = tx
            .query_row("SELECT family_id FROM items WHERE id = ?1", [item], |r| r.get(0))
            .optional()?;
        let Some(existing) = existing else { continue };
        let fid = match existing {
            Some(fid) => fid,
            None => {
                let fid: i64 = tx.query_row("SELECT COALESCE(MAX(family_id), 0) + 1 FROM items", [], |r| r.get(0))?;
                tx.execute("UPDATE items SET family_id = ?1, is_master = 1 WHERE id = ?2", params![fid, item])?;
                fid
            }
        };
        out.insert(f.id, fid);
    }
    let mut next: i64 = tx.query_row("SELECT COALESCE(MAX(family_id), 0) + 1 FROM items", [], |r| r.get(0))?;
    let mut ids: Vec<u32> = plan.entries.iter().filter_map(|e| e.family.map(|f| f.id)).collect();
    ids.sort_unstable();
    ids.dedup();
    for id in ids {
        out.entry(id).or_insert_with(|| {
            next += 1;
            next - 1
        });
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn insert_item_row(
    tx: &rusqlite::Transaction<'_>,
    a: &Analyzed,
    rel: &str,
    category: crate::model::Category,
    date: Option<&crate::model::ResolvedDate>,
    e: &crate::model::PlanEntry,
    batch: i64,
    added_at: &str,
) -> Result<()> {
    let m = a.meta.as_ref();
    let kind = a.media_kind().unwrap_or(MediaKind::Image);
    let ex = m.map(|m| m.exposure).unwrap_or_default();
    let exif = exif_capture_of(a);
    tx.execute(
        "INSERT INTO items (rel_path, hash, size, kind, format, category, capture, date_source,
            make, model, serial, lens, software, iso, exposure, f_number, focal_mm, width, height,
            orientation, duration_ms, lat, lon, dhash, original_path, original_name, batch_id,
            added_at, exif_capture, exif_subsec, thumb_w, thumb_h, pending)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
                 ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, 1)",
        params![
            rel,
            e.hash.0.to_vec(),
            e.size as i64,
            kind_str(kind),
            format_name(a),
            category_str(category),
            date.map(|d| fmt_capture(&d.dt)),
            date.map(|d| date_source_str(d.source)),
            m.and_then(|m| m.make.clone()),
            m.and_then(|m| m.model.clone()),
            m.and_then(|m| m.serial.clone()),
            m.and_then(|m| m.lens.clone()),
            m.and_then(|m| m.software.clone()),
            ex.iso,
            ex.exposure_time.and_then(format_exposure),
            ex.f_number.map(|v| v as f64),
            ex.focal_mm.map(|v| v as f64),
            m.and_then(|m| m.width),
            m.and_then(|m| m.height),
            m.and_then(|m| m.orientation),
            m.and_then(|m| m.duration_ms).map(|v| v as i64),
            m.and_then(|m| m.gps).map(|g| g.lat),
            m.and_then(|m| m.gps).map(|g| g.lon),
            a.dhash.map(|h| h as i64),
            e.source.display().to_string(),
            file_name_of(&e.source),
            batch,
            added_at,
            exif.map(|(dt, _)| fmt_capture(&dt)),
            exif.and_then(|(_, s)| s),
            a.thumb_dims.map(|d| d.0),
            a.thumb_dims.map(|d| d.1),
        ],
    )?;
    Ok(())
}

/// EXIF capture (original or digitized) with its subsecond, the same one the plan's family
/// rules use.
fn exif_capture_of(a: &Analyzed) -> Option<(crate::model::DateTime, Option<u16>)> {
    use acervo_meta::TimeOrigin;
    let m = a.meta.as_ref()?;
    m.capture
        .filter(|t| t.origin == TimeOrigin::ExifOriginal)
        .or(m.digitized.filter(|t| t.origin == TimeOrigin::ExifDigitized))
        .map(|t| (t.dt, t.subsec_ms))
}

fn describe(e: &Error) -> String {
    match e {
        Error::Io(io) if io.kind() == std::io::ErrorKind::AlreadyExists => {
            "el destino ya existe; no se reemplaza".into()
        }
        Error::Io(io) => format!("error de archivo: {io}"),
        Error::Db(rusqlite::Error::SqliteFailure(f, _)) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
            "ese nombre ya está ocupado en la biblioteca".into()
        }
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- undo

/// Source path of an operation: absolute (import) or relative (adjustment rename).
/// Checks the paths of a journal operation before undoing or recovering it: the relative ones must
/// stay inside the library, and an absolute source must lie inside a source of its import batch
/// (for a release, the import it came from). The journal is data read back from disk, not a
/// trusted input.
fn check_op_paths(lib: &Library, op: &Op) -> Result<()> {
    let outside = |p: &str| Error::Invalid(format!("la ruta del diario no es válida ni está en el lote: {p}"));
    match op.kind.as_str() {
        "rename" => {
            checked_rel(&op.src).map_err(|_| outside(&op.src))?;
            checked_rel(&op.dst).map_err(|_| outside(&op.dst))?;
        }
        "generate" | "copy" | "move" | "remove_source" => {
            checked_rel(&op.dst).map_err(|_| outside(&op.dst))?;
        }
        _ => {}
    }
    if matches!(op.kind.as_str(), "copy" | "move" | "remove_source" | "stage") {
        let src = Path::new(&op.src);
        let clean = src.is_absolute() && !src.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::CurDir));
        if !clean || !source_roots(lib, op.batch)?.iter().any(|r| crate::scan::is_under(src, Path::new(r))) {
            return Err(outside(&op.src));
        }
    }
    Ok(())
}

/// Source folders of the import a batch belongs to (its own for an import, its parent's for a release).
fn source_roots(lib: &Library, batch: i64) -> Result<Vec<String>> {
    let conn = lib.db().conn();
    let (kind, parent): (String, Option<i64>) = conn.query_row(
        "SELECT kind, parent_batch FROM batches WHERE id = ?1",
        [batch],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let owner = if kind == "release" { parent.unwrap_or(-1) } else { batch };
    let sources: Option<String> = conn
        .query_row("SELECT sources FROM batches WHERE id = ?1", [owner], |r| r.get(0))
        .optional()?
        .flatten();
    Ok(sources.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
}

fn op_src(lib: &Library, op: &Op) -> PathBuf {
    if op.kind == "rename" {
        lib.abs(&op.src)
    } else {
        PathBuf::from(&op.src)
    }
}

/// Destination path of an operation: absolute for those that free space, relative to the
/// library for the rest.
fn op_dst(lib: &Library, op: &Op) -> PathBuf {
    if op.kind == "stage" || op.kind == "delete" {
        PathBuf::from(&op.dst)
    } else {
        lib.abs(&op.dst)
    }
}

/// Finishes in the database the reversion of an operation whose effect on disk was already reverted.
fn finish_undo(lib: &Library, op: &Op) -> Result<()> {
    let mut conn = lib.db().conn();
    let tx = conn.transaction()?;
    tx.execute("UPDATE ops SET state = 'undone' WHERE id = ?1", [op.id])?;
    match op.kind.as_str() {
        "copy" | "move" => {
            if let Some(c) = op.companion_id {
                tx.execute("DELETE FROM companions WHERE id = ?1", [c])?;
            } else if let Some(it) = op.item_id {
                tx.execute("DELETE FROM items WHERE id = ?1", [it])?;
            }
        }
        "generate" => {
            if let Some(it) = op.item_id {
                tx.execute("DELETE FROM items WHERE id = ?1", [it])?;
            }
            crate::derived::unlink_family(&tx, op.data.as_deref())?;
        }
        "rename" => {
            if let Some(c) = op.companion_id {
                tx.execute("UPDATE companions SET rel_path = ?1 WHERE id = ?2", params![op.src, c])?;
            } else if let Some(it) = op.item_id {
                tx.execute("UPDATE items SET rel_path = ?1 WHERE id = ?2", params![op.src, it])?;
                if let Some(before) = op.data.as_deref().and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok()) {
                    let b = &before["before"];
                    tx.execute(
                        "UPDATE items SET capture = ?1, date_source = ?2, category = ?3 WHERE id = ?4",
                        params![b["capture"].as_str(), b["date_source"].as_str(), b["category"].as_str(), it],
                    )?;
                }
            }
        }
        _ => {}
    }
    tx.commit()?;
    Ok(())
}

fn set_op_state(lib: &Library, op: i64, state: &str, error: Option<&str>) -> Result<()> {
    lib.db().conn().execute(
        "UPDATE ops SET state = ?1, error = COALESCE(?2, error) WHERE id = ?3",
        params![state, error, op],
    )?;
    Ok(())
}

/// Reverts on disk a done operation. Returns whether it was deleted (copy) or restored.
fn revert_on_disk(lib: &Library, fs: &dyn FsOps, op: &Op) -> Result<bool> {
    match op.kind.as_str() {
        "copy" => {
            remove_own_file(lib, fs, op.batch, &op.dst, OwnFile::VerifiedCopy(op.hash))?;
            Ok(true)
        }
        "generate" => {
            remove_own_file(lib, fs, op.batch, &op.dst, OwnFile::Generated(op.hash))?;
            Ok(true)
        }
        "remove_source" => {
            restore_source(lib, fs, op)?;
            Ok(false)
        }
        _ => {
            let from = op_dst(lib, op);
            let to = op_src(lib, op);
            if let Some(parent) = to.parent() {
                fs.create_dir_all(parent)?;
            }
            fs.rename_no_replace(&from, &to)?;
            Ok(false)
        }
    }
}

/// Returns to its disk a source that was deleted when moving across volumes: verified copy
/// from the library to `<source>.acervo-parcial` and rename without replacing. The library's
/// copy is removed afterwards by the reversion of its `copy` operation.
fn restore_source(lib: &Library, fs: &dyn FsOps, op: &Op) -> Result<()> {
    let from = lib.abs(&op.dst);
    let to = PathBuf::from(&op.src);
    if fs.exists(&to) {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "ya hay un archivo en la ruta original",
        )));
    }
    if let Some(parent) = to.parent() {
        fs.create_dir_all(parent)?;
    }
    let mut partial = to.clone().into_os_string();
    partial.push(PARTIAL_SUFFIX);
    let partial = PathBuf::from(partial);
    fs.copy_no_replace(&from, &partial)?;
    let result = (|| -> Result<()> {
        fs.flush_file(&partial)?;
        if fs.hash_file_uncached(&partial)? != op.hash {
            return Err(Error::Invalid("la copia de vuelta no coincide con el original".into()));
        }
        fs.rename_no_replace(&partial, &to)?;
        if let Some(parent) = to.parent() {
            fs.flush_dir(parent)?;
        }
        Ok(())
    })();
    if result.is_err() && fs.exists(&partial) {
        let _ = remove_source_partial(lib, fs, op.batch, &to);
    }
    result
}

/// Undoes a batch (import or date adjustment) walking the journal backwards.
pub fn undo_batch(lib: &Library, batch: i64, fs: &dyn FsOps, progress: &dyn Fn(Progress)) -> Result<UndoReport> {
    let _job = lib.begin_job("deshacer")?;
    let state: Option<String> = lib
        .db()
        .conn()
        .query_row("SELECT state FROM batches WHERE id = ?1", [batch], |r| r.get(0))
        .optional()?;
    match state.as_deref() {
        None => return Err(Error::Invalid(format!("no existe el lote {batch}"))),
        Some("undone") => return Err(Error::Invalid(format!("el lote {batch} ya se deshizo"))),
        Some("running") => return Err(Error::Invalid(format!("el lote {batch} todavía está en curso"))),
        _ => {}
    }
    // A later batch that touched the same items (an adjustment, a clone preparation)
    // must be undone first.
    if let Some(l) = later_batch(lib, batch)? {
        return Err(Error::Invalid(format!(
            "el lote {l} cambió archivos de este lote; deshaz primero el lote {l}"
        )));
    }

    let ops = load_ops(lib, "batch_id = ?1 AND state = 'done' ORDER BY seq DESC, id DESC", [batch])?;
    let total = ops.len() as u64;
    let bytes_total: u64 = ops.iter().map(|o| o.size).sum();
    let mut bytes_done = 0u64;
    let mut report = UndoReport::default();
    let mut dirs: Vec<String> = Vec::new();
    let mut staging_dirs: Vec<PathBuf> = Vec::new();
    // Sequences whose source (deleted when moving across volumes) could not be returned: their
    // copy in the library is the only one left and is not touched.
    let mut unrestored: HashSet<i64> = HashSet::new();
    for (n, op) in ops.iter().enumerate() {
        progress(Progress { stage: "undo", done: n as u64, total, detail: Some(op.dst.clone()), bytes_done, bytes_total });
        bytes_done += op.size;
        // It is checked again before each operation: if in the meantime another batch started to
        // use these files, it stops without touching anything else (review, finding 7).
        if let Some(l) = later_batch(lib, batch)? {
            report.problems.push(Problem {
                path: op_dst(lib, op).display().to_string(),
                error: format!("el lote {l} empezó a usar archivos de este lote; se detuvo el deshacer"),
            });
            break;
        }
        if op.kind == "copy" && unrestored.contains(&op.seq) {
            report.problems.push(Problem {
                path: op_dst(lib, op).display().to_string(),
                error: "el original no se pudo devolver a su disco; la copia se conserva en la biblioteca".into(),
            });
            continue;
        }
        if op.kind == "delete" {
            // A permanent deletion is not undone; its preparation reports it.
            continue;
        }
        if op.kind == "stage" && !fs.exists(&op_dst(lib, op)) && crate::release::was_deleted(lib, op.batch, &op.dst)? {
            report.problems.push(Problem {
                path: op.src.clone(),
                error: "se eliminó definitivamente; no se puede restaurar".into(),
            });
            continue;
        }
        if let Err(err) = check_op_paths(lib, op) {
            report.problems.push(Problem { path: op.dst.clone(), error: describe(&err) });
            continue;
        }
        set_op_state(lib, op.id, "undoing", None)?;
        match revert_on_disk(lib, fs, op) {
            Ok(removed) => {
                finish_undo(lib, op)?;
                if removed {
                    report.removed += 1;
                } else {
                    report.restored += 1;
                }
                if op.kind == "stage" {
                    if let Some(parent) = Path::new(&op.dst).parent() {
                        staging_dirs.push(parent.to_path_buf());
                    }
                } else {
                    dirs.push(rel_parent(&op.dst).to_string());
                }
            }
            Err(err) => {
                set_op_state(lib, op.id, "done", None)?;
                if op.kind == "remove_source" {
                    unrestored.insert(op.seq);
                }
                report.problems.push(Problem { path: op_dst(lib, op).display().to_string(), error: describe(&err) });
            }
        }
    }
    progress(Progress { stage: "undo", done: total, total, detail: None, bytes_done: bytes_total, bytes_total });
    dirs.sort();
    dirs.dedup();
    for d in dirs.iter().rev() {
        prune_empty_dirs(lib, d);
    }
    crate::release::prune_staging(lib, batch, &staging_dirs);
    if report.problems.is_empty() {
        lib.db().conn().execute(
            "UPDATE batches SET state = 'undone', finished_at = ?1 WHERE id = ?2",
            params![now_iso(), batch],
        )?;
    }
    Ok(report)
}

/// `true` if the root of the volume of `p` (a drive letter or a network resource) exists.
/// A relative path is considered present.
fn volume_present(p: &Path) -> bool {
    match p.ancestors().last() {
        Some(root) if p.is_absolute() => root.exists(),
        _ => true,
    }
}

/// First batch after `batch` with operations done on the same items.
fn later_batch(lib: &Library, batch: i64) -> Result<Option<i64>> {
    // A batch that generated a version from an item of this batch also counts
    // (ADR-0022): the enhanced version is undone before the import of its original.
    Ok(lib.db().conn().query_row(
        "SELECT MIN(b) FROM (
           SELECT o2.batch_id AS b FROM ops o1 JOIN ops o2 ON o2.item_id = o1.item_id
            WHERE o1.batch_id = ?1 AND o1.state = 'done' AND o2.batch_id > ?1 AND o2.state = 'done'
           UNION ALL
           SELECT g.batch_id FROM ops g
            WHERE g.kind = 'generate' AND g.state = 'done' AND g.batch_id > ?1
              AND EXISTS (SELECT 1 FROM ops o1 WHERE o1.item_id = json_extract(g.data, '$.source_item')
                            AND o1.batch_id = ?1 AND o1.state = 'done'))",
        [batch],
        |r| r.get(0),
    )?)
}

// ---------------------------------------------------------------- recovery

/// Reconciles the operations left half-done (power cut, forced close).
pub fn recover(lib: &Library, fs: &dyn FsOps) -> Result<RecoveryReport> {
    let mut report = RecoveryReport::default();
    for op in load_ops(lib, "state IN ('pending', 'undoing') ORDER BY batch_id DESC, seq DESC, id DESC", [])? {
        // With the source or destination disk disconnected it cannot be known what happened: the
        // operation stays pending until the next opening (review, finding 8).
        if let Some(missing) = [op_src(lib, &op), op_dst(lib, &op)].iter().find(|p| !volume_present(p)) {
            report.postponed += 1;
            report.problems.push(Problem {
                path: missing.display().to_string(),
                error: "disco no conectado; se revisará al volver a abrir la biblioteca con el disco conectado".into(),
            });
            continue;
        }
        if let Err(err) = check_op_paths(lib, &op) {
            set_op_state(lib, op.id, "failed", Some(&describe(&err)))?;
            report.problems.push(Problem { path: op.dst.clone(), error: describe(&err) });
            continue;
        }
        let r = if op.state == "pending" { recover_pending(lib, fs, &op, &mut report) } else { recover_undoing(lib, fs, &op, &mut report) };
        if let Err(err) = r {
            report.problems.push(Problem { path: op.dst.clone(), error: describe(&err) });
        }
    }
    // Batches left "in progress": they ended with the close.
    lib.db().conn().execute(
        "UPDATE batches SET finished_at = COALESCE(finished_at, ?1),
            state = CASE WHEN EXISTS (SELECT 1 FROM ops WHERE ops.batch_id = batches.id AND ops.state = 'done')
                         THEN 'done' ELSE 'failed' END
         WHERE state = 'running'",
        [now_iso()],
    )?;
    Ok(report)
}

fn mark_pending_failed(lib: &Library, op: &Op, error: &str) -> Result<()> {
    let mut conn = lib.db().conn();
    let tx = conn.transaction()?;
    tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![error, op.id])?;
    if op.kind != "rename" && op.kind != "remove_source" {
        if let Some(c) = op.companion_id {
            tx.execute("DELETE FROM companions WHERE id = ?1 AND pending = 1", [c])?;
        } else if let Some(it) = op.item_id {
            tx.execute("DELETE FROM items WHERE id = ?1 AND pending = 1", [it])?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn mark_pending_done(lib: &Library, op: &Op) -> Result<()> {
    let mut conn = lib.db().conn();
    let tx = conn.transaction()?;
    tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [op.id])?;
    if let Some(c) = op.companion_id {
        tx.execute("UPDATE companions SET pending = 0 WHERE id = ?1", [c])?;
    } else if let Some(it) = op.item_id {
        tx.execute("UPDATE items SET pending = 0 WHERE id = ?1", [it])?;
    }
    tx.commit()?;
    Ok(())
}

fn recover_pending(lib: &Library, fs: &dyn FsOps, op: &Op, report: &mut RecoveryReport) -> Result<()> {
    let dst = op_dst(lib, op);
    let src = op_src(lib, op);
    match op.kind.as_str() {
        "generate" => {
            // Completes only if the hash is already in the journal (it is recorded before renaming) and
            // the destination has it; otherwise the partial and the pending item are discarded.
            let complete = !crate::derived::unhashed(&op.hash)
                && fs.exists(&dst)
                && fs.hash_file(&dst).map(|h| h == op.hash).unwrap_or(false);
            if fs.exists(&partial_path(lib, &op.dst)) {
                remove_own_file(lib, fs, op.batch, &op.dst, OwnFile::Partial)?;
            }
            if complete {
                mark_pending_done(lib, op)?;
                report.completed += 1;
            } else {
                mark_pending_failed(lib, op, "interrumpida antes de terminar la versión generada")?;
                let mut conn = lib.db().conn();
                let tx = conn.transaction()?;
                crate::derived::unlink_family(&tx, op.data.as_deref())?;
                tx.commit()?;
                report.failed += 1;
            }
        }
        "copy" => {
            let complete = fs.exists(&dst) && fs.hash_file(&dst).map(|h| h == op.hash).unwrap_or(false);
            if fs.exists(&partial_path(lib, &op.dst)) {
                remove_own_file(lib, fs, op.batch, &op.dst, OwnFile::Partial)?;
            }
            if complete {
                mark_pending_done(lib, op)?;
                report.completed += 1;
            } else {
                mark_pending_failed(lib, op, "interrumpida antes de terminar la copia")?;
                report.failed += 1;
            }
        }
        "remove_source" => {
            // If the source still exists, it stays in place (nothing is lost). If it no longer
            // exists, the deletion did happen: it is only accepted if the copy in the
            // library is on disk with the journal's hash; otherwise it is a serious alert and
            // nothing is touched (review, finding 2).
            if fs.exists(&src) {
                mark_pending_failed(lib, op, "interrumpida; el origen quedó en su lugar")?;
                report.failed += 1;
            } else if fs.exists(&dst) && fs.hash_file_uncached(&dst).map(|h| h == op.hash).unwrap_or(false) {
                mark_pending_done(lib, op)?;
                report.completed += 1;
            } else {
                let msg = format!(
                    "ALERTA: el origen {} ya no existe y su copia en la biblioteca ({}) falta o no coincide; no se tocó nada",
                    op.src,
                    dst.display()
                );
                lib.db().conn().execute(
                    "UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2",
                    params![msg, op.id],
                )?;
                report.alerts.push(Problem { path: op.src.clone(), error: msg });
            }
        }
        "move" => {
            if fs.exists(&dst) && !fs.exists(&src) {
                let intact = fs.hash_file(&dst).map(|h| h == op.hash).unwrap_or(false);
                if intact {
                    mark_pending_done(lib, op)?;
                    report.completed += 1;
                } else {
                    // Content different from the analyzed one: it is returned to its original place.
                    fs.rename_no_replace(&dst, &src)?;
                    mark_pending_failed(lib, op, "el archivo cambió desde el análisis; se devolvió a su lugar")?;
                    report.reverted += 1;
                }
            } else {
                mark_pending_failed(lib, op, "interrumpida antes de mover")?;
                report.failed += 1;
            }
        }
        "stage" => {
            if fs.exists(&dst) && !fs.exists(&src) {
                mark_pending_done(lib, op)?;
                report.completed += 1;
            } else {
                mark_pending_failed(lib, op, "preparación interrumpida antes de trasladar")?;
                report.failed += 1;
            }
        }
        "delete" => {
            if fs.exists(&dst) {
                mark_pending_failed(lib, op, "eliminación interrumpida; el archivo sigue en la preparación")?;
                report.failed += 1;
            } else {
                mark_pending_done(lib, op)?;
                report.completed += 1;
            }
        }
        "rename" => {
            // The renames of an adjustment are all committed together with the database; if they were left
            // pending, the adjustment of that item did not finish: it is reverted.
            if fs.exists(&dst) && !fs.exists(&src) {
                fs.rename_no_replace(&dst, &src)?;
                report.reverted += 1;
            } else {
                report.failed += 1;
            }
            mark_pending_failed(lib, op, "ajuste interrumpido; se revirtió")?;
        }
        _ => {}
    }
    Ok(())
}

fn recover_undoing(lib: &Library, fs: &dyn FsOps, op: &Op, report: &mut RecoveryReport) -> Result<()> {
    let dst = op_dst(lib, op);
    let reverted = match op.kind.as_str() {
        "copy" => !fs.exists(&dst),
        "generate" => !fs.exists(&dst),
        "remove_source" => {
            // Returned only if the source is complete; its own partial is discarded.
            let src = op_src(lib, op);
            let mut partial = src.clone().into_os_string();
            partial.push(PARTIAL_SUFFIX);
            if fs.exists(Path::new(&partial)) {
                remove_source_partial(lib, fs, op.batch, &src)?;
            }
            fs.exists(&src) && fs.hash_file(&src).map(|h| h == op.hash).unwrap_or(false)
        }
        _ => !fs.exists(&dst) && fs.exists(&op_src(lib, op)),
    };
    if reverted {
        finish_undo(lib, op)?;
        report.completed += 1;
    } else {
        set_op_state(lib, op.id, "done", None)?;
        report.failed += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------- history

pub fn batches_list(lib: &Library) -> Result<Vec<BatchInfo>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(
        "SELECT b.id, b.kind, b.mode, b.started_at, b.finished_at, b.state, b.sources,
                (SELECT COUNT(DISTINCT o.item_id) FROM ops o
                  WHERE o.batch_id = b.id AND o.state IN ('done', 'undone') AND o.item_id IS NOT NULL
                    AND o.companion_id IS NULL)
         FROM batches b ORDER BY b.id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        let sources: String = r.get(6)?;
        Ok(BatchInfo {
            id: r.get(0)?,
            kind: r.get(1)?,
            mode: r.get::<_, Option<String>>(2)?.and_then(|m| crate::db::mode_from_str(&m)),
            started_at: r.get(3)?,
            finished_at: r.get(4)?,
            state: r.get(5)?,
            sources: serde_json::from_str(&sources).unwrap_or_default(),
            items: r.get::<_, i64>(7)? as u64,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Files excluded from a batch: (path, reason, kept).
pub fn excluded_of_batch(lib: &Library, batch: i64) -> Result<Vec<(String, String, Option<String>)>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare("SELECT path, reason, keeper FROM excluded WHERE batch_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map([batch], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_is_human_readable() {
        assert_eq!(format_exposure((1, 250)).as_deref(), Some("1/250"));
        assert_eq!(format_exposure((10, 2500)).as_deref(), Some("1/250"));
        assert_eq!(format_exposure((3, 10)).as_deref(), Some("3/10"));
        assert_eq!(format_exposure((2, 1)).as_deref(), Some("2 s"));
        assert_eq!(format_exposure((5, 2)).as_deref(), Some("2.5 s"));
        assert_eq!(format_exposure((0, 1)), None);
        assert_eq!(format_exposure((1, 0)), None);
    }
}
