//! Delete clones (ADR-0014, ADR-0015): the ONLY place, together with moving across volumes,
//! where Acervo deletes user files.
//!
//! Two steps:
//! 1. [`release_stage`] (undoable with `execute::undo_batch`): each candidate of a finished
//!    import batch is verified **at that moment** (duplicates and originals already
//!    copied: byte-by-byte comparison with their copy in the library; twins, exports,
//!    rescaled and look-alikes: the master is still in the library with its hash and the clone
//!    did not change) and is moved with a rename on its same volume to
//!    `<volume root>\Acervo - clones por eliminar\<batch>\<class>\<path>`.
//! 2. [`release_delete`]: only if the user confirms the exact count, each staged
//!    file is verified again and only then deleted, one by one, without
//!    recursion. The safeguard only allows deleting inside the staging folder of
//!    that batch and only files the journal records as staged by that batch.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::db::{blob_hash, now_iso, Error, Result};
use crate::execute::Problem;
use crate::library::Library;
use crate::model::{Cancel, Hash32, Progress};
use crate::platform::{FileIdentity, FileStamp, FsOps};

/// Name of the staging folder at the root of each volume.
pub const STAGING_DIR: &str = "Acervo - clones por eliminar";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseClass {
    /// Originals left in place when importing in copy mode: their identical content
    /// is in the library.
    InLibrary,
    /// Byte-identical copies of a master (includes "already in the library").
    Duplicates,
    /// Twin JPGs of a kept RAW.
    RawTwins,
    /// RAW discarded because its JPG was kept ("Solo el JPG" setting, ADR-0016).
    RawDiscarded,
    /// Exports or edits derived from the master.
    Exports,
    /// Rescaled or recompressed versions of the master.
    Resized,
    /// Look-alikes dismissed by the user.
    NearDiscarded,
}

pub const ALL_CLASSES: [ReleaseClass; 7] = [
    ReleaseClass::InLibrary,
    ReleaseClass::Duplicates,
    ReleaseClass::RawTwins,
    ReleaseClass::RawDiscarded,
    ReleaseClass::Exports,
    ReleaseClass::Resized,
    ReleaseClass::NearDiscarded,
];

impl ReleaseClass {
    pub fn as_str(self) -> &'static str {
        match self {
            ReleaseClass::InLibrary => "in_library",
            ReleaseClass::Duplicates => "duplicates",
            ReleaseClass::RawTwins => "raw_twins",
            ReleaseClass::RawDiscarded => "raw_discarded",
            ReleaseClass::Exports => "exports",
            ReleaseClass::Resized => "resized",
            ReleaseClass::NearDiscarded => "near_discarded",
        }
    }

    fn from_str(s: &str) -> Option<Self> {
        ALL_CLASSES.into_iter().find(|c| c.as_str() == s)
    }

    /// Folder inside the staging area.
    fn dir(self) -> &'static str {
        match self {
            ReleaseClass::InLibrary => "originales ya copiados",
            ReleaseClass::Duplicates => "duplicados",
            ReleaseClass::RawTwins => "gemelos JPG",
            ReleaseClass::RawDiscarded => "RAW descartados",
            ReleaseClass::Exports => "exportaciones",
            ReleaseClass::Resized => "reescaladas",
            ReleaseClass::NearDiscarded => "parecidas descartadas",
        }
    }

    /// `true` if the identical content is in the library (verified byte by byte); otherwise,
    /// it is verified that the master is still in the library with its hash.
    fn identical_in_library(self) -> bool {
        matches!(self, ReleaseClass::InLibrary | ReleaseClass::Duplicates)
    }

    /// Plan exclusion reason corresponding to the class (does not apply to `InLibrary`).
    fn reasons(self) -> &'static [&'static str] {
        match self {
            ReleaseClass::InLibrary => &[],
            ReleaseClass::Duplicates => &["duplicate", "already_in_library"],
            ReleaseClass::RawTwins => &["raw_twin"],
            ReleaseClass::RawDiscarded => &["raw_discarded"],
            ReleaseClass::Exports => &["export"],
            ReleaseClass::Resized => &["resized"],
            ReleaseClass::NearDiscarded => &["near_duplicate_discarded"],
        }
    }
}

/// Original that could be freed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidate {
    pub original: String,
    pub size: u64,
    pub class: ReleaseClass,
    /// Hash of the original according to the batch.
    #[serde(serialize_with = "ser_hash")]
    pub hash: Hash32,
    /// Library item that is kept.
    pub keeper_item_id: i64,
    #[serde(serialize_with = "ser_hash")]
    pub keeper_hash: Hash32,
    /// Library file it is verified against (relative, `/`).
    #[serde(skip)]
    pub keeper_rel: String,
}

fn ser_hash<S: serde::Serializer>(h: &Hash32, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&h.to_hex())
}

/// Clones of the same master, to review them together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseGroup {
    pub keeper_item_id: i64,
    #[serde(serialize_with = "ser_hash")]
    pub keeper_hash: Hash32,
    /// Path of the master in the library (relative, `/`).
    pub keeper_rel: String,
    pub clones: Vec<ReleaseCandidate>,
}

/// Groups the candidates by the master that is kept. Groups follow the library
/// order (by path, which starts with the date) and the clones of each group, by path.
pub fn group_by_keeper(candidates: Vec<ReleaseCandidate>) -> Vec<ReleaseGroup> {
    let mut by_keeper: BTreeMap<(String, i64), Vec<ReleaseCandidate>> = BTreeMap::new();
    for c in candidates {
        by_keeper.entry((c.keeper_rel.clone(), c.keeper_item_id)).or_default().push(c);
    }
    by_keeper
        .into_iter()
        .map(|((keeper_rel, keeper_item_id), mut clones)| {
            clones.sort_by(|a, b| a.original.cmp(&b.original));
            ReleaseGroup { keeper_item_id, keeper_hash: clones[0].keeper_hash, keeper_rel, clones }
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseClassSummary {
    pub class: ReleaseClass,
    pub count: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeBytes {
    /// Class of the added candidates: the interface adds only the chosen classes.
    pub class: ReleaseClass,
    pub volume: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseOverview {
    pub import_batch_id: i64,
    pub classes: Vec<ReleaseClassSummary>,
    pub per_volume: Vec<VolumeBytes>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseReport {
    pub release_batch_id: i64,
    pub staged: u64,
    pub deleted: u64,
    pub bytes: u64,
    pub skipped: Vec<Problem>,
    pub cancelled: bool,
}

/// Volume root by the drive letter or UNC resource of the path (`D:\x\y` → `D:\`). In
/// production `GetVolumePathNameW` (mount points) can be injected.
pub fn path_volume_root(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(_) => out.push(c.as_os_str()),
            Component::RootDir => {
                out.push(c.as_os_str());
                return Some(out);
            }
            _ => return None,
        }
    }
    None
}

/// Path below the volume root (without the letter): `D:\Fotos\x.jpg` with root `D:\` →
/// `Fotos\x.jpg`. `None` if `p` is not inside `root` or has `..`.
fn under_root(p: &Path, root: &Path) -> Option<PathBuf> {
    let rest = p.strip_prefix(root).ok()?;
    if rest.as_os_str().is_empty() || rest.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(rest.to_path_buf())
}

fn import_batch_done(lib: &Library, batch: i64) -> Result<()> {
    let row: Option<(String, String)> = lib
        .db()
        .conn()
        .query_row("SELECT kind, state FROM batches WHERE id = ?1", [batch], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    match row {
        Some((k, s)) if k == "import" && s == "done" => Ok(()),
        Some((k, _)) if k != "import" => Err(Error::Invalid(format!("el lote {batch} no es una importación"))),
        Some(_) => Err(Error::Invalid(format!("el lote {batch} no terminó; solo se libera desde lotes terminados"))),
        None => Err(Error::Invalid(format!("no existe el lote {batch}"))),
    }
}

/// `true` if the path's extension is that of a media file (image, RAW or video).
fn is_media_path(p: &str) -> bool {
    let ext = Path::new(p).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(crate::scan::classify(&ext), crate::model::FileClass::Media(_))
}

/// Candidates of the requested classes of a finished import batch. Excludes what is already
/// in an active staging or was deleted.
pub fn release_candidates(lib: &Library, import_batch: i64, classes: &[ReleaseClass]) -> Result<Vec<ReleaseCandidate>> {
    import_batch_done(lib, import_batch)?;
    let conn = lib.db().conn();
    let mut out = Vec::new();

    if classes.contains(&ReleaseClass::InLibrary) {
        // Imported by copy whose original is still in place (not moved across volumes).
        let mut stmt = conn.prepare(
            "SELECT o.src, o.size, o.hash, o.item_id,
                    COALESCE(c.rel_path, i.rel_path), COALESCE(c.hash, i.hash)
             FROM ops o
             JOIN items i ON i.id = o.item_id AND i.pending = 0
             LEFT JOIN companions c ON c.id = o.companion_id AND c.pending = 0
             WHERE o.batch_id = ?1 AND o.kind = 'copy' AND o.state = 'done'
               AND o.companion_id IS NULL AND c.id IS NULL
               AND NOT EXISTS (SELECT 1 FROM ops r WHERE r.batch_id = o.batch_id AND r.kind = 'remove_source'
                               AND r.state = 'done' AND r.src = o.src)
             ORDER BY o.seq",
        )?;
        let rows = stmt.query_map([import_batch], |r| {
            Ok(ReleaseCandidate {
                original: r.get(0)?,
                size: r.get::<_, i64>(1)? as u64,
                class: ReleaseClass::InLibrary,
                hash: blob_hash(r.get(2)?),
                keeper_item_id: r.get(3)?,
                keeper_rel: r.get(4)?,
                keeper_hash: blob_hash(r.get(5)?),
            })
        })?;
        out.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
    }

    if classes.contains(&ReleaseClass::Duplicates) {
        // Any item with the same hash has the same content (verified byte by byte
        // when staging and when deleting).
        let mut stmt = conn.prepare(
            "SELECT e.path, e.hash,
                    (SELECT i.id FROM items i WHERE i.hash = e.hash AND i.pending = 0 ORDER BY i.id LIMIT 1),
                    (SELECT i.rel_path FROM items i WHERE i.hash = e.hash AND i.pending = 0 ORDER BY i.id LIMIT 1),
                    (SELECT i.size FROM items i WHERE i.hash = e.hash AND i.pending = 0 ORDER BY i.id LIMIT 1)
             FROM excluded e
             WHERE e.batch_id = ?1 AND e.reason IN ('duplicate', 'already_in_library')
             ORDER BY e.id",
        )?;
        let rows = stmt.query_map([import_batch], |r| {
            Ok((
                r.get::<_, String>(0)?,
                blob_hash(r.get(1)?),
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<i64>>(4)?,
            ))
        })?;
        for row in rows {
            let (path, hash, id, rel, size) = row?;
            if let (Some(id), Some(rel), Some(size)) = (id, rel, size) {
                out.push(ReleaseCandidate {
                    original: path,
                    size: size as u64,
                    class: ReleaseClass::Duplicates,
                    hash,
                    keeper_item_id: id,
                    keeper_rel: rel,
                    keeper_hash: hash,
                });
            }
        }
    }

    for class in [
        ReleaseClass::RawTwins,
        ReleaseClass::RawDiscarded,
        ReleaseClass::Exports,
        ReleaseClass::Resized,
        ReleaseClass::NearDiscarded,
    ] {
        if !classes.contains(&class) {
            continue;
        }
        // The master is the item this same batch brought from the kept file's path. The
        // clone's size is read from disk (the clone has no operation in the journal).
        for reason in class.reasons() {
            let mut stmt = conn.prepare(
                "SELECT e.path, e.hash, i.id, i.rel_path, i.hash
                 FROM excluded e
                 JOIN items i ON i.batch_id = e.batch_id AND i.original_path = e.keeper AND i.pending = 0
                 WHERE e.batch_id = ?1 AND e.reason = ?2
                 ORDER BY e.id",
            )?;
            let rows = stmt.query_map(params![import_batch, reason], |r| {
                Ok(ReleaseCandidate {
                    original: r.get(0)?,
                    hash: blob_hash(r.get(1)?),
                    keeper_item_id: r.get(2)?,
                    keeper_rel: r.get(3)?,
                    keeper_hash: blob_hash(r.get(4)?),
                    size: 0,
                    class,
                })
            })?;
            for c in rows {
                out.push(c?);
            }
        }
    }

    // Out go those already staged (and not undone) or deleted in another release.
    let mut busy = conn.prepare(
        "SELECT 1 FROM ops o JOIN batches b ON b.id = o.batch_id
         WHERE b.kind = 'release' AND o.kind = 'stage' AND o.state = 'done' AND o.src = ?1 LIMIT 1",
    )?;
    let mut filtered = Vec::with_capacity(out.len());
    for c in out {
        // Media only: a companion (.xmp, .aae, XML, .thm, .srt) is never proposed for
        // deletion, even if some record brought it (review, finding 3).
        if !is_media_path(&c.original) {
            continue;
        }
        if busy.query_row([&c.original], |_| Ok(())).optional()?.is_none() {
            filtered.push(c);
        }
    }
    // The size of clones without an operation in the journal is read from disk, now with the database
    // unlocked: on mechanical disks that is thousands of metadata reads.
    drop(busy);
    drop(conn);
    for c in &mut filtered {
        if !c.class.identical_in_library() {
            c.size = std::fs::metadata(&c.original).map(|m| m.len()).unwrap_or(0);
        }
    }
    Ok(filtered)
}

/// Summary per class and per volume, for the user to choose.
pub fn release_overview(lib: &Library, import_batch: i64) -> Result<ReleaseOverview> {
    let all = release_candidates(lib, import_batch, &ALL_CLASSES)?;
    let mut classes: BTreeMap<ReleaseClass, (u64, u64)> = BTreeMap::new();
    let mut volumes: BTreeMap<(ReleaseClass, String), u64> = BTreeMap::new();
    for c in &all {
        let e = classes.entry(c.class).or_default();
        e.0 += 1;
        e.1 += c.size;
        let v = path_volume_root(Path::new(&c.original)).map(|p| p.display().to_string()).unwrap_or_default();
        *volumes.entry((c.class, v)).or_default() += c.size;
    }
    Ok(ReleaseOverview {
        import_batch_id: import_batch,
        classes: classes.into_iter().map(|(class, (count, bytes))| ReleaseClassSummary { class, count, bytes }).collect(),
        per_volume: volumes
            .into_iter()
            .map(|((class, volume), bytes)| VolumeBytes { class, volume, bytes })
            .collect(),
    })
}

/// Verification each class requires, at the moment of calling it.
fn verify(lib: &Library, fs: &dyn FsOps, original: &Path, class: ReleaseClass, keeper_rel: &str, keeper_hash: Hash32, hash: Hash32) -> std::result::Result<(), String> {
    let keeper = lib.abs(keeper_rel);
    if !fs.exists(&keeper) {
        return Err("lo conservado ya no está en la biblioteca".into());
    }
    match class.identical_in_library() {
        true => match fs.files_equal(original, &keeper) {
            Ok(true) => Ok(()),
            Ok(false) => Err("no es idéntico byte a byte a su copia en la biblioteca".into()),
            Err(e) => Err(format!("no se pudo comparar: {e}")),
        },
        false => {
            match fs.hash_file(&keeper) {
                Ok(h) if h == keeper_hash => {}
                Ok(_) => return Err("lo conservado en la biblioteca cambió".into()),
                Err(e) => return Err(format!("no se pudo leer lo conservado: {e}")),
            }
            match fs.hash_file(original) {
                Ok(h) if h == hash => Ok(()),
                Ok(_) => Err("el original cambió desde la importación".into()),
                Err(e) => Err(format!("no se pudo leer el original: {e}")),
            }
        }
    }
}

/// Refuses a clone that is the library's own file under another name: a path inside the library,
/// or the same file (identity) as the kept master, reached through a mapped drive, SUBST, a short
/// name or a hard link. Staging it would take the only copy out of the library. An identity that
/// cannot be read is refused too (when in doubt, the file stays where it is).
fn refuse_library_file(lib: &Library, fs: &dyn FsOps, original: &Path, keeper_rel: &str) -> std::result::Result<(), String> {
    if let (Ok(root), Ok(canonical)) = (std::fs::canonicalize(lib.root()), std::fs::canonicalize(original)) {
        if canonical.starts_with(&root) {
            return Err("el original está dentro de la biblioteca; no se prepara".into());
        }
    }
    let original_id = fs.file_identity(original).map_err(|e| format!("no se pudo comprobar la identidad del original: {e}"))?;
    // A missing master is reported by `verify`, with its own message.
    if let Ok(keeper_id) = fs.file_identity(&lib.abs(keeper_rel)) {
        if keeper_id == original_id {
            return Err("el original es el mismo archivo que el conservado en la biblioteca; no se prepara".into());
        }
    }
    Ok(())
}

/// Step 1: stage. `volume_root` gives the volume root of a path (injectable for
/// tests; in production, `path_volume_root` or `GetVolumePathNameW`).
pub fn release_stage(
    lib: &Library,
    import_batch: i64,
    candidates: &[ReleaseCandidate],
    volume_root: &dyn Fn(&Path) -> Option<PathBuf>,
    fs: &dyn FsOps,
    progress: &dyn Fn(Progress),
    cancel: &Cancel,
) -> Result<ReleaseReport> {
    let _job = lib.begin_job("preparar clones")?;
    import_batch_done(lib, import_batch)?;
    let batch = {
        let conn = lib.db().conn();
        conn.execute(
            "INSERT INTO batches (kind, parent_batch, sources, state, started_at) VALUES ('release', ?1, ?2, 'running', ?3)",
            params![import_batch, serde_json::to_string(&[format!("lote {import_batch}")]).unwrap_or_default(), now_iso()],
        )?;
        conn.last_insert_rowid()
    };
    let mut report = ReleaseReport { release_batch_id: batch, ..Default::default() };
    let total = candidates.len() as u64;
    let bytes_total: u64 = candidates.iter().map(|c| c.size).sum();
    let mut bytes_done = 0u64;
    cancel.info(&format!("Preparar clones: {total} candidatos"));
    for (seq, c) in candidates.iter().enumerate() {
        // Pause and cancellation between files.
        if !cancel.wait_if_paused() {
            report.cancelled = true;
            break;
        }
        progress(Progress { stage: "stage", done: seq as u64, total, detail: Some(c.original.clone()), bytes_done, bytes_total });
        bytes_done += c.size;
        let original = PathBuf::from(&c.original);
        let skip = |report: &mut ReleaseReport, why: String| report.skipped.push(Problem { path: c.original.clone(), error: why });

        let Some(root) = volume_root(&original) else {
            skip(&mut report, "no se pudo determinar el disco del original".into());
            continue;
        };
        let Some(rest) = under_root(&original, &root) else {
            skip(&mut report, "ruta del original inválida".into());
            continue;
        };
        let staging = root.join(STAGING_DIR).join(batch.to_string());
        let dst = staging.join(c.class.dir()).join(rest);
        match std::fs::metadata(&original) {
            Ok(m) if m.is_file() && m.len() == c.size => {}
            Ok(_) => {
                skip(&mut report, "el original cambió de tamaño desde la importación".into());
                continue;
            }
            Err(e) => {
                skip(&mut report, format!("el original no está: {e}"));
                continue;
            }
        }
        if let Err(why) = refuse_library_file(lib, fs, &original, &c.keeper_rel) {
            skip(&mut report, why);
            continue;
        }
        if let Err(why) = verify(lib, fs, &original, c.class, &c.keeper_rel, c.keeper_hash, c.hash) {
            skip(&mut report, why);
            continue;
        }
        let data = stage_data(c, &staging, None);
        let op = {
            let conn = lib.db().conn();
            conn.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id, data)
                 VALUES (?1, ?2, 'stage', ?3, ?4, ?5, ?6, 'pending', ?7, ?8)",
                params![batch, seq as i64, c.original, dst.display().to_string(), c.size as i64, c.hash.0.to_vec(), c.keeper_item_id, data],
            )?;
            conn.last_insert_rowid()
        };
        let moved = (|| -> std::io::Result<()> {
            if !fs.same_volume(&original, &root)? {
                return Err(std::io::Error::other("la preparación debe quedar en el mismo disco del original"));
            }
            if let Some(parent) = dst.parent() {
                fs.create_dir_all(parent)?;
            }
            fs.rename_no_replace(&original, &dst)
        })();
        let conn = lib.db().conn();
        match moved {
            Ok(()) => match stage_state(lib, fs, &dst, &c.keeper_rel) {
                Ok(state) => {
                    conn.execute(
                        "UPDATE ops SET state = 'done', data = ?1 WHERE id = ?2",
                        params![stage_data(c, &staging, Some(state)), op],
                    )?;
                    report.staged += 1;
                    report.bytes += c.size;
                    cancel.info(&format!("Preparado para eliminar: {}", c.original));
                }
                Err(why) => {
                    // Without the recorded state the file could not be checked before deleting it:
                    // it goes back to its place and the operation is not journaled as staged.
                    let back = fs.rename_no_replace(&dst, &original);
                    let error = match back {
                        Ok(()) => format!("no se pudo registrar su estado ({why}); se dejó en su lugar"),
                        Err(e) => format!("no se pudo registrar su estado ({why}) ni devolverlo ({e}); quedó en {}", dst.display()),
                    };
                    conn.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![error, op])?;
                    report.skipped.push(Problem { path: c.original.clone(), error });
                }
            },
            Err(e) => {
                conn.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![e.to_string(), op])?;
                report.skipped.push(Problem { path: c.original.clone(), error: format!("no se pudo trasladar: {e}") });
            }
        }
    }
    progress(Progress { stage: "stage", done: total, total, detail: None, bytes_done: bytes_total, bytes_total });
    for p in &report.skipped {
        cancel.warn(&format!("Se deja en su lugar {}: {}", p.path, p.error));
    }
    cancel.info(&format!(
        "Preparación {}: {} preparados, {} dejados en su lugar",
        if report.cancelled { "cancelada" } else { "terminada" },
        report.staged,
        report.skipped.len()
    ));
    let state = if report.cancelled { "cancelled" } else if report.staged == 0 && !report.skipped.is_empty() { "failed" } else { "done" };
    lib.db().conn().execute(
        "UPDATE batches SET state = ?1, finished_at = ?2 WHERE id = ?3",
        params![state, now_iso(), batch],
    )?;
    Ok(report)
}

/// Staged file not yet deleted.
struct Staged {
    seq: i64,
    original: String,
    path: String,
    size: u64,
    hash: Hash32,
    item: i64,
    class: ReleaseClass,
    keeper_rel: String,
    /// Size of the master according to the library (`None` if the item no longer exists).
    keeper_size: Option<u64>,
    /// State of the clone and of the master right after the move (`None` for journals written
    /// before the state was recorded: only size and date are checked then).
    recorded: Option<(RecordedState, RecordedState)>,
}

fn staged_files(lib: &Library, batch: i64) -> Result<Vec<Staged>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(
        "SELECT o.seq, o.src, o.dst, o.size, o.hash, o.item_id, o.data,
                (SELECT i.size FROM items i WHERE i.id = o.item_id) FROM ops o
         WHERE o.batch_id = ?1 AND o.kind = 'stage' AND o.state = 'done'
           AND NOT EXISTS (SELECT 1 FROM ops d WHERE d.batch_id = o.batch_id AND d.kind = 'delete'
                           AND d.state = 'done' AND d.src = o.dst)
         ORDER BY o.seq",
    )?;
    let rows = stmt.query_map([batch], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
            blob_hash(r.get(4)?),
            r.get::<_, Option<i64>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, Option<i64>>(7)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (seq, original, path, size, hash, item, data, keeper_size) = row?;
        let v: serde_json::Value = data.as_deref().and_then(|d| serde_json::from_str(d).ok()).unwrap_or_default();
        let (Some(class), Some(keeper_rel), Some(_keeper_hash)) = (
            v["class"].as_str().and_then(ReleaseClass::from_str),
            v["keeper_rel"].as_str(),
            v["keeper_hash"].as_str().and_then(Hash32::from_hex),
        ) else {
            return Err(Error::Invalid(format!("diario de preparación incompleto para {path}")));
        };
        let recorded = match v.get("stamps") {
            Some(s) => {
                let read = |k: &str| {
                    serde_json::from_value::<RecordedState>(s[k].clone())
                        .map_err(|_| Error::Invalid(format!("estado registrado ilegible en {path}")))
                };
                Some((read("clone")?, read("keeper")?))
            }
            None => None,
        };
        out.push(Staged {
            seq,
            original,
            path,
            size: size as u64,
            hash,
            item: item.unwrap_or(0),
            class,
            keeper_rel: keeper_rel.to_string(),
            keeper_size: keeper_size.map(|s| s as u64),
            recorded,
        });
    }
    Ok(out)
}

/// State of a release batch: what remains staged awaiting final
/// deletion and what was already deleted. It lets a staging be finished another day.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePending {
    pub release_batch_id: i64,
    /// Import batch the clones came from.
    pub import_batch_id: i64,
    /// Staged (moved) files not yet deleted or returned.
    pub staged: u64,
    pub staged_bytes: u64,
    /// Files already permanently deleted.
    pub deleted: u64,
    pub deleted_bytes: u64,
}

/// Release batches with something staged or deleted, from newest to oldest. It only reads
/// the journal: it touches no file. Undone batches or those still in progress do not appear.
pub fn release_pending(lib: &Library) -> Result<Vec<ReleasePending>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(
        "SELECT b.id, b.parent_batch,
                COALESCE(SUM(CASE WHEN o.kind = 'stage' AND NOT EXISTS (
                    SELECT 1 FROM ops d WHERE d.batch_id = o.batch_id AND d.kind = 'delete'
                      AND d.state = 'done' AND d.src = o.dst) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN o.kind = 'stage' AND NOT EXISTS (
                    SELECT 1 FROM ops d WHERE d.batch_id = o.batch_id AND d.kind = 'delete'
                      AND d.state = 'done' AND d.src = o.dst) THEN o.size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN o.kind = 'delete' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN o.kind = 'delete' THEN o.size ELSE 0 END), 0)
         FROM batches b JOIN ops o ON o.batch_id = b.id AND o.state = 'done'
         WHERE b.kind = 'release' AND b.state NOT IN ('undone', 'running')
         GROUP BY b.id ORDER BY b.id DESC",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ReleasePending {
            release_batch_id: r.get(0)?,
            import_batch_id: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
            staged: r.get::<_, i64>(2)? as u64,
            staged_bytes: r.get::<_, i64>(3)? as u64,
            deleted: r.get::<_, i64>(4)? as u64,
            deleted_bytes: r.get::<_, i64>(5)? as u64,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        let p = row?;
        if p.staged > 0 || p.deleted > 0 {
            out.push(p);
        }
    }
    Ok(out)
}

/// `true` if `path` was staged in `batch` and later permanently deleted.
pub fn was_deleted(lib: &Library, batch: i64, path: &str) -> Result<bool> {
    let n: i64 = lib.db().conn().query_row(
        "SELECT COUNT(*) FROM ops WHERE batch_id = ?1 AND kind = 'delete' AND state = 'done' AND src = ?2",
        params![batch, path],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Deletion safeguard: `path` must be registered as the `stage` destination of the
/// batch, and its canonicalized path must be inside that batch's staging folder
/// (`...\Acervo - clones por eliminar\<batch>`), also canonicalized.
pub fn check_deletable(lib: &Library, batch: i64, path: &str) -> Result<PathBuf> {
    let staging: Option<String> = lib
        .db()
        .conn()
        .query_row(
            "SELECT json_extract(data, '$.staging') FROM ops
             WHERE batch_id = ?1 AND kind = 'stage' AND state = 'done' AND dst = ?2",
            params![batch, path],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let Some(staging) = staging else {
        return Err(Error::Invalid(format!(
            "salvaguarda: {path} no figura en el diario como preparado por el lote {batch}; no se elimina"
        )));
    };
    let staging = PathBuf::from(staging);
    let name_ok = staging.file_name().map(|n| n == batch.to_string().as_str()).unwrap_or(false)
        && staging.parent().and_then(|p| p.file_name()).map(|n| n == STAGING_DIR).unwrap_or(false);
    let p = Path::new(path);
    if !name_ok || p.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err(Error::Invalid(format!("salvaguarda: {path} no está en una carpeta de preparación válida")));
    }
    let root = std::fs::canonicalize(&staging)?;
    let target = std::fs::canonicalize(p)?;
    if !target.starts_with(&root) || target == root || !target.is_file() {
        return Err(Error::Invalid(format!(
            "salvaguarda: {path} está fuera de la carpeta de preparación del lote {batch}; no se elimina"
        )));
    }
    Ok(PathBuf::from(path))
}

/// `YYYY-MM-DDThh:mm:ssZ` (as [`now_iso`] writes it) to Unix seconds.
fn started_at_unix(s: &str) -> Option<i64> {
    let (date, z) = s.split_at_checked(19)?;
    (z == "Z").then_some(())?;
    crate::db::parse_capture(date).map(|d| d.to_unix())
}

/// Second verification of a staged file (ADR-0026). The staging already compared its
/// content with the master's; here it is enough that neither of them has changed since
/// it started: same size and no later modifications, the rule of ADR-0019.
fn unchanged_since_staging(lib: &Library, fs: &dyn FsOps, path: &Path, s: &Staged, since: i64) -> std::result::Result<(), String> {
    let clone = fs.file_stamp(path).map_err(|e| format!("no se pudo leer: {e}"))?;
    if clone.size != s.size {
        return Err("cambió de tamaño desde que se preparó".into());
    }
    if clone.mtime.is_none_or(|m| m > since) {
        return Err("se modificó después de prepararlo".into());
    }
    if let Some((clone_then, _)) = &s.recorded {
        if !same_as_recorded(&clone, clone_then) {
            return Err("cambió desde que se preparó (su estado de archivo no coincide)".into());
        }
    }
    let keeper = fs
        .file_stamp(&lib.abs(&s.keeper_rel))
        .map_err(|_| "lo conservado ya no está en la biblioteca".to_string())?;
    if let Some((_, keeper_then)) = &s.recorded {
        if !same_as_recorded(&keeper, keeper_then) {
            return Err("lo conservado en la biblioteca cambió desde que se preparó".into());
        }
    }
    let expected = if s.class.identical_in_library() { Some(s.size) } else { s.keeper_size };
    if expected != Some(keeper.size) {
        return Err("lo conservado en la biblioteca cambió de tamaño".into());
    }
    if keeper.mtime.is_none_or(|m| m > since) {
        return Err("lo conservado en la biblioteca se modificó después de preparar".into());
    }
    Ok(())
}

/// File state recorded when a clone is staged (and of its master): identity and NTFS change time.
/// A field the platform does not report is `None` and is not compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct RecordedState {
    identity: Option<FileIdentity>,
    change_time: Option<u64>,
}

/// `true` if the file is still in the state recorded when it was staged.
fn same_as_recorded(now: &FileStamp, then: &RecordedState) -> bool {
    then.identity.is_none_or(|i| now.identity == Some(i)) && then.change_time.is_none_or(|t| now.change_time == Some(t))
}

/// State of the staged clone and of its master, as the file system reports it right after the move.
fn stage_state(lib: &Library, fs: &dyn FsOps, clone: &Path, keeper_rel: &str) -> std::result::Result<(RecordedState, RecordedState), String> {
    let state = |s: FileStamp| RecordedState { identity: s.identity, change_time: s.change_time };
    let clone_stamp = fs.file_stamp(clone).map_err(|e| format!("no se pudo leer el clon: {e}"))?;
    let keeper_stamp = fs.file_stamp(&lib.abs(keeper_rel)).map_err(|e| format!("no se pudo leer lo conservado: {e}"))?;
    Ok((state(clone_stamp), state(keeper_stamp)))
}

/// Journal data of a staged clone; `state` is added once the move is done.
fn stage_data(c: &ReleaseCandidate, staging: &Path, state: Option<(RecordedState, RecordedState)>) -> String {
    let stamps = state.map(|(clone, keeper)| serde_json::json!({ "clone": clone, "keeper": keeper }));
    serde_json::json!({
        "class": c.class.as_str(),
        "keeper_rel": c.keeper_rel,
        "keeper_hash": c.keeper_hash.to_hex(),
        "staging": staging.display().to_string(),
        "stamps": stamps,
    })
    .to_string()
}

/// Files per group when deleting: the journal is written once per group and not twice per
/// file, which on a mechanical disk cost ~75 ms per file (ADR-0026).
const DELETE_CHUNK: usize = 200;

/// Step 2: permanently delete what was staged in `release_batch`. `confirm_count` is the
/// count the user typed; if it does not match, nothing is deleted.
pub fn release_delete(
    lib: &Library,
    release_batch: i64,
    confirm_count: u64,
    fs: &dyn FsOps,
    progress: &dyn Fn(Progress),
    cancel: &Cancel,
) -> Result<ReleaseReport> {
    let _job = lib.begin_job("eliminar clones")?;
    let state: Option<(String, String, String)> = lib
        .db()
        .conn()
        .query_row("SELECT kind, state, started_at FROM batches WHERE id = ?1", [release_batch], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let staged_since = match &state {
        Some((_, _, started)) => started_at_unix(started)
            .ok_or_else(|| Error::Invalid(format!("fecha de preparación ilegible en el lote {release_batch}")))?,
        None => 0,
    };
    match state.map(|(k, s, _)| (k, s)) {
        Some((k, _)) if k != "release" => return Err(Error::Invalid(format!("el lote {release_batch} no es una liberación"))),
        Some((_, s)) if s == "undone" => return Err(Error::Invalid(format!("la preparación del lote {release_batch} se deshizo"))),
        Some((_, s)) if s == "running" => return Err(Error::Invalid(format!("el lote {release_batch} todavía está en curso"))),
        None => return Err(Error::Invalid(format!("no existe el lote {release_batch}"))),
        _ => {}
    }
    let staged = staged_files(lib, release_batch)?;
    if confirm_count != staged.len() as u64 {
        return Err(Error::Invalid(format!(
            "la confirmación no coincide: hay {} archivos preparados y se confirmaron {confirm_count}; no se eliminó nada",
            staged.len()
        )));
    }
    let mut report = ReleaseReport { release_batch_id: release_batch, ..Default::default() };
    let total = staged.len() as u64;
    let bytes_total: u64 = staged.iter().map(|s| s.size).sum();
    let mut bytes_done = 0u64;
    let mut dirs: Vec<PathBuf> = Vec::new();
    cancel.info(&format!("Eliminar definitivamente: {total} archivos preparados"));
    let mut n = 0u64;
    'chunks: for chunk in staged.chunks(DELETE_CHUNK) {
        // 1. Check each file of the group (touching nothing yet).
        let mut ready: Vec<(&Staged, PathBuf)> = Vec::with_capacity(chunk.len());
        for s in chunk {
            if !cancel.wait_if_paused() {
                report.cancelled = true;
                break;
            }
            progress(Progress { stage: "delete", done: n, total, detail: Some(s.original.clone()), bytes_done, bytes_total });
            n += 1;
            bytes_done += s.size;
            let path = match check_deletable(lib, release_batch, &s.path) {
                Ok(p) => p,
                Err(e) => {
                    report.skipped.push(Problem { path: s.path.clone(), error: e.to_string() });
                    continue;
                }
            };
            // Second verification, right before deleting, without rereading (ADR-0026).
            if let Err(why) = unchanged_since_staging(lib, fs, &path, s, staged_since) {
                report.skipped.push(Problem { path: s.path.clone(), error: format!("no se elimina: {why}") });
                continue;
            }
            ready.push((s, path));
        }
        // 2. Note the group as pending in a single transaction (ADR-0026): if the app is
        //    cut before step 4, recovery looks at which ones are still in the staging.
        let ops: Vec<i64> = {
            let mut conn = lib.db().conn();
            let tx = conn.transaction()?;
            let mut ids = Vec::with_capacity(ready.len());
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id)
                     VALUES (?1, ?2, 'delete', ?3, ?3, ?4, ?5, 'pending', ?6)",
                )?;
                for (s, _) in &ready {
                    stmt.execute(params![release_batch, s.seq, s.path, s.size as i64, s.hash.0.to_vec(), s.item])?;
                    ids.push(tx.last_insert_rowid());
                }
            }
            tx.commit()?;
            ids
        };
        // 3. Delete.
        let results: Vec<std::io::Result<()>> = ready.iter().map(|(_, path)| fs.remove_file(path)).collect();
        // 4. Commit the group's result in a single transaction.
        {
            let mut conn = lib.db().conn();
            let tx = conn.transaction()?;
            for ((op, (s, path)), r) in ops.iter().zip(&ready).zip(&results) {
                match r {
                    Ok(()) => {
                        tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [op])?;
                        report.deleted += 1;
                        report.bytes += s.size;
                        if let Some(parent) = path.parent() {
                            dirs.push(parent.to_path_buf());
                        }
                    }
                    Err(e) => {
                        tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![e.to_string(), op])?;
                        report.skipped.push(Problem { path: s.path.clone(), error: format!("no se pudo eliminar: {e}") });
                    }
                }
            }
            tx.commit()?;
        }
        for ((s, _), r) in ready.iter().zip(&results) {
            if r.is_ok() {
                cancel.info(&format!("Eliminado: tamaño, fecha y estado del archivo no cambiaron desde que se preparó: {}", s.path));
            }
        }
        if report.cancelled {
            break 'chunks;
        }
    }
    progress(Progress { stage: "delete", done: total, total, detail: None, bytes_done: bytes_total, bytes_total });
    for p in &report.skipped {
        cancel.warn(&format!("No se eliminó {}: {}", p.path, p.error));
    }
    cancel.info(&format!(
        "Eliminación {}: {} eliminados, {} conservados",
        if report.cancelled { "cancelada" } else { "terminada" },
        report.deleted,
        report.skipped.len()
    ));
    prune_staging(lib, release_batch, &dirs);
    Ok(report)
}

/// Deletes EMPTY folders of the staging of `batch`, from each `dir` upward up to
/// the batch folder inclusive (and `Acervo - clones por eliminar` if it was left empty). It never deletes
/// content: `remove_dir` fails if the folder has anything.
pub fn prune_staging(_lib: &Library, batch: i64, dirs: &[PathBuf]) {
    let mut dirs = dirs.to_vec();
    dirs.sort();
    dirs.dedup();
    for d in dirs.iter().rev() {
        // Locates the batch folder within the path.
        let comps: Vec<_> = d.components().collect();
        let Some(pos) = comps.windows(2).position(|w| {
            w[0].as_os_str() == STAGING_DIR && w[1].as_os_str() == batch.to_string().as_str()
        }) else {
            continue;
        };
        let stop: PathBuf = comps[..pos].iter().collect();
        let mut cur = d.clone();
        while cur.starts_with(&stop) && cur != stop {
            if std::fs::remove_dir(&cur).is_err() {
                break;
            }
            match cur.parent() {
                Some(p) => cur = p.to_path_buf(),
                None => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_root_and_under_root() {
        assert_eq!(path_volume_root(Path::new(r"D:\Fotos\x.jpg")), Some(PathBuf::from(r"D:\")));
        assert_eq!(path_volume_root(Path::new(r"\\srv\share\x.jpg")), Some(PathBuf::from(r"\\srv\share\")));
        assert_eq!(path_volume_root(Path::new(r"relativa\x")), None);
        assert_eq!(under_root(Path::new(r"D:\Fotos\x.jpg"), Path::new(r"D:\")), Some(PathBuf::from(r"Fotos\x.jpg")));
        assert_eq!(under_root(Path::new(r"E:\Fotos\x.jpg"), Path::new(r"D:\")), None);
        assert_eq!(under_root(Path::new(r"D:\a\..\x.jpg"), Path::new(r"D:\")), None);
        assert_eq!(under_root(Path::new(r"D:\"), Path::new(r"D:\")), None);
    }

    fn cand(original: &str, keeper: i64, keeper_rel: &str) -> ReleaseCandidate {
        ReleaseCandidate {
            original: original.into(),
            size: 1,
            class: ReleaseClass::Duplicates,
            hash: Hash32([1; 32]),
            keeper_item_id: keeper,
            keeper_hash: Hash32([keeper as u8; 32]),
            keeper_rel: keeper_rel.into(),
        }
    }

    #[test]
    fn groups_clones_by_keeper_in_library_order() {
        let groups = group_by_keeper(vec![
            cand(r"E:\b\x.jpg", 2, "2020/01/2020-01-02 10.00.00.jpg"),
            cand(r"H:\a\x.jpg", 1, "2019/05/2019-05-01 08.00.00.jpg"),
            cand(r"D:\c\x.jpg", 2, "2020/01/2020-01-02 10.00.00.jpg"),
            cand(r"G:\z\y.jpg", 3, "2020/01/2020-01-02 10.00.00_2.jpg"),
        ]);
        let shape: Vec<(i64, Vec<&str>)> =
            groups.iter().map(|g| (g.keeper_item_id, g.clones.iter().map(|c| c.original.as_str()).collect())).collect();
        assert_eq!(
            shape,
            vec![(1, vec![r"H:\a\x.jpg"]), (2, vec![r"D:\c\x.jpg", r"E:\b\x.jpg"]), (3, vec![r"G:\z\y.jpg"])]
        );
        assert_eq!(groups[1].keeper_hash, Hash32([2; 32]));
        assert_eq!(groups[1].keeper_rel, "2020/01/2020-01-02 10.00.00.jpg");
        assert!(group_by_keeper(Vec::new()).is_empty());
    }

    #[test]
    fn class_strings_match_the_ui_contract() {
        for c in [ReleaseClass::InLibrary, ReleaseClass::RawTwins, ReleaseClass::NearDiscarded] {
            assert_eq!(serde_json::to_string(&c).unwrap(), format!("\"{}\"", c.as_str()));
            assert_eq!(ReleaseClass::from_str(c.as_str()), Some(c));
        }
    }
}
