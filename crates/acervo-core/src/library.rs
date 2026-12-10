//! Library on disk: root, `.acervo/` folder with the database and the quarantine (ADR-0003,
//! ADR-0007).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use rusqlite::params;

use crate::db::{self, blob_hash, rel_stem, Db, Error, Result};
use crate::model::{Hash32, LibraryFile, LibraryIndex};
use crate::platform::FsOps;

/// Internal folder of the library.
pub const META_DIR: &str = ".acervo";
const DB_FILE: &str = "acervo.db";
/// Lock file: while a `Library` lives, it keeps it exclusively locked so that
/// no other instance (another window, another process or a hasty reopening) runs
/// recovery over a live job (ADR-0024).
pub const LOCK_FILE: &str = "lock";
/// Suffix of in-progress copies (ADR-0007).
pub const PARTIAL_SUFFIX: &str = ".acervo-parcial";

pub struct Library {
    root: PathBuf,
    db: Db,
    /// Exclusive lock of `.acervo/lock`; released when the library is dropped.
    _lock: std::fs::File,
    /// Job in progress that modifies files (import, undo, prepare or delete clones,
    /// adjust dates). Only one at a time (independent review, finding 7).
    job: std::sync::Mutex<Option<&'static str>>,
}

/// While it lives, no other job that modifies files can start in the library.
pub struct JobGuard<'a> {
    slot: &'a std::sync::Mutex<Option<&'static str>>,
}

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        let mut g = self.slot.lock().unwrap_or_else(|p| p.into_inner());
        *g = None;
    }
}

impl Library {
    /// Creates a library at `root`, which must not exist or must be empty.
    pub fn create(root: &Path) -> Result<Self> {
        if root.exists() {
            if !root.is_dir() {
                return Err(Error::Invalid(format!("{} no es una carpeta", root.display())));
            }
            if std::fs::read_dir(root)?.next().is_some() {
                return Err(Error::Invalid(format!(
                    "la carpeta {} no está vacía; elige una carpeta vacía o abre una biblioteca existente",
                    root.display()
                )));
            }
        }
        std::fs::create_dir_all(root.join(META_DIR))?;
        let root = std::path::absolute(root)?;
        let lock = lock_library(&root)?;
        let db = Db::open(&root.join(META_DIR).join(DB_FILE))?;
        Ok(Self { root, db, _lock: lock, job: std::sync::Mutex::new(None) })
    }

    /// Opens an existing library and reconciles the operations left half-done
    /// (ADR-0007). Also returns the recovery report.
    pub fn open(root: &Path, fs: &dyn FsOps) -> Result<(Self, crate::execute::RecoveryReport)> {
        let db_path = root.join(META_DIR).join(DB_FILE);
        if !db_path.is_file() {
            return Err(Error::Invalid(format!("{} no es una biblioteca de Acervo", root.display())));
        }
        let root = std::path::absolute(root)?;
        // The lock comes before everything: recovery never runs while another instance
        // works on the same library.
        let lock = lock_library(&root)?;
        let lib = Self { db: Db::open(&db_path)?, root, _lock: lock, job: std::sync::Mutex::new(None) };
        let report = crate::execute::recover(&lib, fs)?;
        // Thumbnails or faces that were in progress when the app was abruptly closed (a codec
        // that crashes, for example) are left as failed: they are not retried in a loop.
        lib.db.fail_interrupted_work()?;
        Ok((lib, report))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Reserves the library for a job that modifies files. Fails with a clear error
    /// if another is already in progress; the reservation is released when the guard is dropped.
    pub fn begin_job(&self, name: &'static str) -> Result<JobGuard<'_>> {
        let mut g = self.job.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(current) = *g {
            return Err(Error::Invalid(format!(
                "hay otro trabajo en curso en la biblioteca ({current}); espera a que termine antes de {name}"
            )));
        }
        *g = Some(name);
        Ok(JobGuard { slot: &self.job })
    }

    pub fn name(&self) -> String {
        self.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Absolute path of a path relative to the library (separator `/`).
    pub fn abs(&self, rel: &str) -> PathBuf {
        let mut p = self.root.clone();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    }

    /// Library files and occupied stems (of items, companions and `.xmp` files), for the
    /// plan. Includes pending items: their name is already reserved.
    pub fn index(&self) -> Result<LibraryIndex> {
        let conn = self.db.conn();
        let mut files = Vec::new();
        let mut taken = HashSet::new();
        {
            let mut stmt = conn.prepare(
                "SELECT id, rel_path, size, hash, pending, original_name, kind, format, category, capture,
                        date_source, exif_capture, exif_subsec, make, model, serial, software, width, height,
                        dhash, thumb_w, thumb_h, family_id, version_kind, is_master
                 FROM items",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let rel: String = r.get(1)?;
                taken.insert(rel_stem(&rel).to_lowercase());
                if r.get::<_, i64>(4)? != 0 {
                    continue;
                }
                let kind = r.get::<_, String>(6).ok().and_then(|s| db::kind_from_str(&s));
                let format: String = r.get(7)?;
                let thumb = match (r.get::<_, Option<i64>>(20)?, r.get::<_, Option<i64>>(21)?) {
                    (Some(w), Some(h)) if w > 0 && h > 0 => Some((w as u32, h as u32)),
                    _ => None,
                };
                files.push(LibraryFile {
                    item_id: r.get(0)?,
                    size: r.get::<_, i64>(2)? as u64,
                    hash: blob_hash(r.get(3)?),
                    original_name: r.get(5)?,
                    kind,
                    format: kind.map(|k| format_from_name(&format, k)),
                    category: r.get::<_, String>(8).ok().and_then(|s| db::category_from_str(&s)),
                    capture: r.get::<_, Option<String>>(9)?.and_then(|s| db::parse_capture(&s)),
                    date_source: r.get::<_, Option<String>>(10)?.and_then(|s| db::date_source_from_str(&s)),
                    exif_capture: r
                        .get::<_, Option<String>>(11)?
                        .and_then(|s| db::parse_capture(&s))
                        .map(|dt| (dt, r.get::<_, Option<i64>>(12).ok().flatten().map(|v| v as u16))),
                    make: r.get(13)?,
                    model: r.get(14)?,
                    serial: r.get(15)?,
                    software: r.get(16)?,
                    width: r.get::<_, Option<i64>>(17)?.map(|v| v as u32),
                    height: r.get::<_, Option<i64>>(18)?.map(|v| v as u32),
                    dhash: r.get::<_, Option<i64>>(19)?.map(|v| v as u64),
                    thumb_dims: thumb,
                    family_id: r.get(22)?,
                    version_kind: r.get::<_, Option<String>>(23)?.and_then(|s| db::version_from_str(&s)),
                    is_master: r.get::<_, i64>(24)? != 0,
                    rel_path: rel,
                });
            }
        }
        {
            let mut stmt = conn.prepare("SELECT rel_path FROM companions")?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let rel: String = r.get(0)?;
                taken.insert(rel_stem(&rel).to_lowercase());
            }
        }
        Ok(LibraryIndex { files, taken_stems: taken })
    }
}

/// Locks `.acervo/lock` exclusively without waiting. If another instance holds it, fails with
/// [`Error::Locked`].
fn lock_library(root: &Path) -> Result<std::fs::File> {
    let path = root.join(META_DIR).join(LOCK_FILE);
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::Locked(root.display().to_string())),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// `acervo-meta` format from the name stored in the database (`execute::format_name`):
/// the container's for images and the extension for RAW and video.
fn format_from_name(name: &str, kind: crate::model::MediaKind) -> crate::model::Format {
    use crate::model::{Format, MediaKind};
    use acervo_meta::RawKind;
    match kind {
        MediaKind::Raw => Format::Raw(match name {
            "cr3" => RawKind::Cr3,
            "raf" => RawKind::Raf,
            "crw" | "x3f" | "mrw" => RawKind::Other,
            _ => RawKind::TiffBased,
        }),
        MediaKind::Video => match name {
            "mts" | "m2ts" => Format::Mts,
            "avi" => Format::Avi,
            "mkv" | "webm" => Format::Mkv,
            "wmv" => Format::Wmv,
            "mpg" | "mpeg" => Format::Mpeg,
            _ => Format::Mp4,
        },
        MediaKind::Image => match name {
            "jpeg" => Format::Jpeg,
            "png" => Format::Png,
            "gif" => Format::Gif,
            "bmp" => Format::Bmp,
            "tiff" => Format::Tiff,
            "webp" => Format::Webp,
            "heif" => Format::Heif,
            "avif" => Format::Avif,
            "jxl" => Format::Jxl,
            _ => Format::Unknown,
        },
    }
}

/// Validates a relative path of the library: no `..`, no root or drive, no odd
/// empty parts. Returns the parts.
pub fn checked_rel(rel: &str) -> Result<Vec<&str>> {
    if rel.is_empty() || rel.contains('\\') || rel.contains(':') {
        return Err(Error::Invalid(format!("ruta relativa inválida: {rel}")));
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
        return Err(Error::Invalid(format!("ruta relativa inválida: {rel}")));
    }
    Ok(parts)
}

/// Which own file is to be deleted (ADR-0007: the only thing Acervo deletes).
#[derive(Clone, Copy, Debug)]
pub enum OwnFile {
    /// `<dst>.acervo-parcial` of a copy in the batch.
    Partial,
    /// The final copy `<dst>` of the batch, only if its content is still the one in the journal.
    VerifiedCopy(Hash32),
    /// A file the app generated (`generate` operation, ADR-0022), only if its content
    /// is still the one in the journal and the original it came from is still in place.
    Generated(Hash32),
}

/// The ONLY way Acervo deletes a file. It refuses unless:
/// 1. `rel` is a clean relative path (no `..`, no drive) inside the library, and
///    the canonicalized path stays inside the canonicalized root (links included);
/// 2. the journal has a `copy` operation (or `generate`, for a generated file) of batch
///    `batch` with destination `rel`;
/// 3. for a final copy, its current hash matches the journal's, and the ORIGINAL of that
///    copy (the journal's `src`) exists and is byte-identical to it. This way undo never
///    deletes the only copy of a photo whose original is no longer there, changed or could not be
///    returned to its disk (independent review, finding 1). For a generated file, its
///    hash matches the journal's and the original it came from exists: what is generated can be
///    generated again, the original cannot.
pub fn remove_own_file(lib: &Library, fs: &dyn FsOps, batch: i64, rel: &str, what: OwnFile) -> Result<()> {
    checked_rel(rel)?;
    if rel.to_lowercase().starts_with(&format!("{META_DIR}/")) {
        return Err(Error::Invalid(format!("no se elimina nada dentro de {META_DIR}: {rel}")));
    }
    let sources: Vec<String> = {
        let conn = lib.db().conn();
        // A partial can be of a copy or of a generated file; the rest, of their kind.
        let kinds = match what {
            OwnFile::Partial => ("copy", "generate"),
            OwnFile::VerifiedCopy(_) => ("copy", "copy"),
            OwnFile::Generated(_) => ("generate", "generate"),
        };
        let mut stmt = conn
            .prepare("SELECT src FROM ops WHERE batch_id = ?1 AND kind IN (?3, ?4) AND dst = ?2 COLLATE NOCASE")?;
        let rows = stmt.query_map(params![batch, rel, kinds.0, kinds.1], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let journaled = sources.len();
    if journaled == 0 {
        return Err(Error::Invalid(format!(
            "salvaguarda: {rel} no figura en el diario como copia del lote {batch}; no se elimina"
        )));
    }
    let mut abs = lib.abs(rel);
    if matches!(what, OwnFile::Partial) {
        let mut name = abs.file_name().unwrap_or_default().to_os_string();
        name.push(PARTIAL_SUFFIX);
        abs.set_file_name(name);
    }
    let root = std::fs::canonicalize(lib.root())?;
    let target = std::fs::canonicalize(&abs)?;
    if !target.starts_with(&root) || target.components().any(|c| c == Component::ParentDir) {
        return Err(Error::Invalid(format!(
            "salvaguarda: {} está fuera de la biblioteca; no se elimina",
            abs.display()
        )));
    }
    if let OwnFile::Generated(expected) = what {
        if fs.hash_file(&abs)? != expected {
            return Err(Error::Invalid(format!("{} cambió desde que se generó; no se elimina", abs.display())));
        }
        if !sources.iter().any(|src| fs.exists(Path::new(src))) {
            return Err(Error::Invalid(format!(
                "el original de {} ya no está en su lugar; la versión generada se conserva",
                abs.display()
            )));
        }
    }
    if let OwnFile::VerifiedCopy(expected) = what {
        let actual = fs.hash_file(&abs)?;
        if actual != expected {
            return Err(Error::Invalid(format!(
                "{} cambió desde que se copió; no se elimina",
                abs.display()
            )));
        }
        // The original is verified on the physical disk (a source just returned to its disk
        // must really be written before removing the last copy).
        let original_intact = sources.iter().any(|src| {
            let src = Path::new(src);
            fs.exists(src)
                && src.parent().map_or(Ok(()), |d| fs.flush_dir(d)).is_ok()
                && fs.hash_file_uncached(src).map(|h| h == expected).unwrap_or(false)
                && fs.files_equal(src, &abs).unwrap_or(false)
        });
        if !original_intact {
            return Err(Error::Invalid(format!(
                "el original de {} ya no está intacto en su lugar; la copia se conserva en la biblioteca",
                abs.display()
            )));
        }
    }
    fs.remove_file(&abs)?;
    Ok(())
}

/// Safeguard of "move across volumes" (ADR-0015): deletes the source `src` ONLY if
/// 1. the batch journal has a pending `remove_source` operation for `src` and a
///    done `copy` operation to `dst_rel`;
/// 2. `src` is not inside the library;
/// 3. the library copy exists, its hash is the journal's and it is byte-identical to
///    `src` at this moment.
pub fn remove_source_after_copy(
    lib: &Library,
    fs: &dyn FsOps,
    batch: i64,
    src: &Path,
    dst_rel: &str,
    hash: Hash32,
) -> Result<()> {
    checked_rel(dst_rel)?;
    let src_text = src.display().to_string();
    let (pending, copied): (i64, i64) = lib.db().conn().query_row(
        "SELECT
            (SELECT COUNT(*) FROM ops WHERE batch_id = ?1 AND kind = 'remove_source' AND state = 'pending'
                AND src = ?2 AND dst = ?3),
            (SELECT COUNT(*) FROM ops WHERE batch_id = ?1 AND kind = 'copy' AND state = 'done'
                AND src = ?2 AND dst = ?3)",
        params![batch, src_text, dst_rel],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if pending == 0 || copied == 0 {
        return Err(Error::Invalid(format!(
            "salvaguarda: {src_text} no tiene en el diario una copia verificada hacia {dst_rel}; no se elimina"
        )));
    }
    let root = std::fs::canonicalize(lib.root())?;
    if std::fs::canonicalize(src)?.starts_with(&root) {
        return Err(Error::Invalid(format!("salvaguarda: {src_text} está dentro de la biblioteca; no se elimina")));
    }
    let copy = lib.abs(dst_rel);
    // Durability (review, finding 2): the data and the final name of the copy must be
    // on the physical disk, and the verification is done reading from disk, not from cache, before
    // removing the source. If any of this fails, the source is kept.
    fs.flush_file(&copy)
        .and_then(|()| copy.parent().map_or(Ok(()), |d| fs.flush_dir(d)))
        .map_err(|e| Error::Invalid(format!("no se pudo asegurar la copia en el disco ({e}); el origen se conserva")))?;
    // A single pass (ADR-0018): the copy is reread from the physical disk and at the same time compared
    // byte by byte with the source.
    let check = fs.check_copy(&copy, src)?;
    if check.hash != hash {
        return Err(Error::Invalid("la copia en la biblioteca no coincide con el diario; el origen se conserva".into()));
    }
    if !check.equal {
        return Err(Error::Invalid("el origen no es idéntico byte a byte a la copia; se conserva".into()));
    }
    fs.remove_file(src)?;
    Ok(())
}

/// Deletes `<src>.acervo-parcial`, the own partial left by returning a source to its disk
/// on undo, only if the batch journal has a `remove_source` of `src`.
pub fn remove_source_partial(lib: &Library, fs: &dyn FsOps, batch: i64, src: &Path) -> Result<()> {
    let src_text = src.display().to_string();
    let n: i64 = lib.db().conn().query_row(
        "SELECT COUNT(*) FROM ops WHERE batch_id = ?1 AND kind = 'remove_source' AND src = ?2",
        params![batch, src_text],
        |r| r.get(0),
    )?;
    if n == 0 {
        return Err(Error::Invalid(format!("salvaguarda: {src_text} no figura como origen del lote {batch}")));
    }
    let mut partial = src.as_os_str().to_os_string();
    partial.push(PARTIAL_SUFFIX);
    fs.remove_file(Path::new(&partial))?;
    Ok(())
}

/// Deletes empty folders from `rel_dir` upward, without leaving the library or
/// touching `.acervo`. Empty folders only: content is never deleted.
pub fn prune_empty_dirs(lib: &Library, rel_dir: &str) {
    let mut parts: Vec<&str> = rel_dir.split('/').filter(|s| !s.is_empty()).collect();
    while !parts.is_empty() {
        if parts[0].eq_ignore_ascii_case(META_DIR) && parts.len() <= 2 {
            break;
        }
        let dir = lib.abs(&parts.join("/"));
        if std::fs::remove_dir(&dir).is_err() {
            break;
        }
        parts.pop();
    }
}

/// Stem of an item in lowercase, for the occupied stems.
pub fn stem_key(rel: &str) -> String {
    db::rel_stem(rel).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::StdFs;

    fn insert_copy_op(lib: &Library, batch: i64, dst: &str) {
        insert_copy_op_from(lib, batch, dst, "C:/x");
    }

    fn insert_copy_op_from(lib: &Library, batch: i64, dst: &str, src: &str) {
        let conn = lib.db().conn();
        conn.execute(
            "INSERT OR IGNORE INTO batches (id, kind, state, started_at) VALUES (?1, 'import', 'done', 'x')",
            [batch],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state)
             VALUES (?1, 0, 'copy', ?4, ?2, 1, ?3, 'done')",
            params![batch, dst, vec![0u8; 32], src],
        )
        .unwrap();
    }

    #[test]
    fn a_library_can_only_be_open_once_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bib");
        let first = Library::create(&root).unwrap();
        // While the first instance lives, neither opening nor creating another passes (recovery
        // does not run over a live job).
        assert!(matches!(Library::open(&root, &StdFs), Err(Error::Locked(_))));
        drop(first);
        let (second, _) = Library::open(&root, &StdFs).unwrap();
        assert!(matches!(Library::open(&root, &StdFs), Err(Error::Locked(_))));
        drop(second);
        assert!(Library::open(&root, &StdFs).is_ok(), "al soltarla, el bloqueo se libera");
    }

    #[test]
    fn work_left_in_progress_by_a_crash_is_failed_on_open() {
        use crate::db::{WORK_DONE, WORK_FAILED, WORK_IN_PROGRESS, WORK_PENDING};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bib");
        let lib = Library::create(&root).unwrap();
        let ids: Vec<i64> = (0..3)
            .map(|i| {
                let conn = lib.db().conn();
                conn.execute(
                    "INSERT INTO items (rel_path, hash, size, kind, format, category, original_path, original_name, added_at)
                     VALUES (?1, ?2, 1, 'image', 'jpeg', 'dated', 'x', 'x', 'x')",
                    params![format!("{i}.jpg"), vec![i as u8; 32]],
                )
                .unwrap();
                conn.last_insert_rowid()
            })
            .collect();
        lib.db().set_thumb_state(ids[0], WORK_IN_PROGRESS).unwrap();
        lib.db().set_faces_state(ids[1], WORK_IN_PROGRESS).unwrap();
        lib.db().set_faces_state(ids[2], WORK_DONE).unwrap();
        drop(lib);
        let (lib, _) = Library::open(&root, &StdFs).unwrap();
        let st = |id: i64| -> (i64, i64) {
            lib.db()
                .conn()
                .query_row("SELECT thumb_state, faces_state FROM items WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
        };
        assert_eq!(st(ids[0]), (WORK_FAILED, WORK_PENDING));
        assert_eq!(st(ids[1]), (WORK_PENDING, WORK_FAILED));
        assert_eq!(st(ids[2]), (WORK_PENDING, WORK_DONE), "lo terminado no se toca");
    }

    #[test]
    fn create_requires_empty_folder_and_open_requires_a_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("bib");
        let lib = Library::create(&root).unwrap();
        assert!(root.join(".acervo").join("acervo.db").is_file());
        assert_eq!(lib.name(), "bib");
        drop(lib);
        assert!(matches!(Library::create(&root), Err(Error::Invalid(_))));
        let other = dir.path().join("otra");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("foto.jpg"), b"x").unwrap();
        assert!(matches!(Library::create(&other), Err(Error::Invalid(_))));
        assert!(std::fs::read(other.join("foto.jpg")).unwrap() == b"x");
        assert!(matches!(Library::open(&other, &StdFs), Err(Error::Invalid(_))));
        let (lib, report) = Library::open(&root, &StdFs).unwrap();
        assert_eq!(report.completed + report.failed + report.reverted, 0);
        assert_eq!(lib.abs("2019/03/a.jpg"), lib.root().join("2019").join("03").join("a.jpg"));
    }

    #[test]
    fn index_lists_items_and_taken_stems() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(&dir.path().join("b")).unwrap();
        {
            let conn = lib.db().conn();
            for (rel, pending) in [("2019/03/2019-03-12 18.42.07.ARW", 0), ("2019/03/p.jpg", 1)] {
                conn.execute(
                    "INSERT INTO items (rel_path, hash, size, kind, format, category, original_path,
                                        original_name, added_at, pending)
                     VALUES (?1, ?2, 5, 'raw', 'raw', 'dated', 'x', 'x', 'now', ?3)",
                    params![rel, vec![7u8; 32], pending],
                )
                .unwrap();
            }
            let id = conn.last_insert_rowid();
            conn.execute(
                "INSERT INTO companions (item_id, rel_path, kind, hash, size) VALUES (?1, 'x/C.xml', 'sony_xml', ?2, 1)",
                params![id, vec![1u8; 32]],
            )
            .unwrap();
        }
        let idx = lib.index().unwrap();
        assert_eq!(idx.files.len(), 1, "los pendientes no cuentan como archivos");
        assert_eq!(idx.files[0].size, 5);
        assert!(idx.taken_stems.contains("2019/03/2019-03-12 18.42.07"));
        assert!(idx.taken_stems.contains("2019/03/p"), "pero sí reservan su nombre");
        assert!(idx.taken_stems.contains("x/c"));
    }

    #[test]
    fn checked_rel_rejects_escapes() {
        assert!(checked_rel("2019/03/a.jpg").is_ok());
        for bad in ["", "../a", "a/../../b", "a//b", "./a", "C:/x", "a\\b", "/a"] {
            assert!(checked_rel(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn remove_own_file_only_removes_journaled_copies_inside_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(&dir.path().join("b")).unwrap();
        std::fs::create_dir_all(lib.abs("2019/03")).unwrap();
        std::fs::write(lib.abs("2019/03/a.jpg"), b"contenido").unwrap();
        std::fs::write(lib.abs("2019/03/b.jpg"), b"otro").unwrap();
        let outside = dir.path().join("original.jpg");
        std::fs::write(&outside, b"contenido").unwrap();
        let h = crate::hash::hash_bytes(b"contenido");

        // No journal record: refused.
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs("2019/03/a.jpg").exists());

        let original = outside.display().to_string();
        insert_copy_op_from(&lib, 1, "2019/03/a.jpg", &original);
        insert_copy_op(&lib, 1, "../original.jpg");
        // Outside the library, even if it appears in the journal: refused.
        assert!(remove_own_file(&lib, &StdFs, 1, "../original.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(outside.exists());
        // Another batch: refused.
        assert!(remove_own_file(&lib, &StdFs, 2, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        // Different hash: refused.
        insert_copy_op(&lib, 1, "2019/03/b.jpg");
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/b.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs("2019/03/b.jpg").exists());
        // Original missing or different: refused (finding 1 of the review).
        std::fs::write(&outside, b"cambiado!").unwrap();
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        std::fs::remove_file(&outside).unwrap();
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs("2019/03/a.jpg").exists());
        std::fs::write(&outside, b"contenido").unwrap();
        // All in order: it is deleted.
        remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).unwrap();
        assert!(!lib.abs("2019/03/a.jpg").exists());
        assert!(outside.exists());
    }

    #[test]
    fn remove_own_file_partial_targets_only_the_partial() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(&dir.path().join("b")).unwrap();
        std::fs::write(lib.abs("a.jpg"), b"final").unwrap();
        std::fs::write(lib.abs("a.jpg.acervo-parcial"), b"medio").unwrap();
        insert_copy_op(&lib, 3, "a.jpg");
        remove_own_file(&lib, &StdFs, 3, "a.jpg", OwnFile::Partial).unwrap();
        assert!(!lib.abs("a.jpg.acervo-parcial").exists());
        assert!(lib.abs("a.jpg").exists());
    }

    #[cfg(windows)]
    #[test]
    fn remove_own_file_refuses_links_that_escape_the_library() {
        // A junction inside the library that points outside: the canonicalized path leaves
        // the root and the safeguard refuses.
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(&dir.path().join("b")).unwrap();
        let outside = dir.path().join("fuera");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("x.jpg"), b"usuario").unwrap();
        let link = lib.abs("enlace");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "no se pudo crear la unión de prueba");
        insert_copy_op(&lib, 1, "enlace/x.jpg");
        let h = crate::hash::hash_bytes(b"usuario");
        assert!(remove_own_file(&lib, &StdFs, 1, "enlace/x.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(outside.join("x.jpg").exists());
    }

    #[test]
    fn remove_own_file_refuses_the_meta_dir() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(&dir.path().join("b")).unwrap();
        // An existing file inside `.acervo`, in the journal and with the right hash.
        std::fs::write(lib.abs(".acervo/nota.txt"), b"interno").unwrap();
        insert_copy_op(&lib, 1, ".acervo/nota.txt");
        let h = crate::hash::hash_bytes(b"interno");
        assert!(remove_own_file(&lib, &StdFs, 1, ".acervo/nota.txt", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs(".acervo/nota.txt").exists());
    }

    #[test]
    fn prune_removes_only_empty_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::create(&dir.path().join("b")).unwrap();
        std::fs::create_dir_all(lib.abs("2019/03")).unwrap();
        std::fs::create_dir_all(lib.abs("2019/04")).unwrap();
        prune_empty_dirs(&lib, "2019/03");
        assert!(!lib.abs("2019/03").exists());
        assert!(lib.abs("2019").exists(), "2019 todavía tiene 04");
        std::fs::write(lib.abs("2019/04/f.jpg"), b"x").unwrap();
        prune_empty_dirs(&lib, "2019/04");
        assert!(lib.abs("2019/04/f.jpg").exists());
    }
}
