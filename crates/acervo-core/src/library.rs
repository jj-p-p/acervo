//! Biblioteca en disco: raíz, carpeta `.acervo/` con la base y la cuarentena (ADR-0003,
//! ADR-0007).

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use rusqlite::params;

use crate::db::{self, blob_hash, rel_stem, Db, Error, Result};
use crate::model::{Hash32, LibraryFile, LibraryIndex};
use crate::platform::FsOps;

/// Carpeta interna de la biblioteca.
pub const META_DIR: &str = ".acervo";
const DB_FILE: &str = "acervo.db";
/// Archivo de bloqueo: mientras una `Library` vive, lo mantiene bloqueado en exclusiva para
/// que ninguna otra instancia (otra ventana, otro proceso o una reapertura apurada) corra la
/// recuperación sobre un trabajo vivo (ADR-0024).
pub const LOCK_FILE: &str = "lock";
/// Sufijo de las copias en curso (ADR-0007).
pub const PARTIAL_SUFFIX: &str = ".acervo-parcial";

pub struct Library {
    root: PathBuf,
    db: Db,
    /// Bloqueo exclusivo de `.acervo/lock`; se libera al soltar la biblioteca.
    _lock: std::fs::File,
    /// Trabajo que modifica archivos en curso (importar, deshacer, preparar o eliminar clones,
    /// ajustar fechas). Solo uno a la vez (revisión independiente, hallazgo 7).
    job: std::sync::Mutex<Option<&'static str>>,
}

/// Mientras vive, ningún otro trabajo que modifique archivos puede empezar en la biblioteca.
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
    /// Crea una biblioteca en `root`, que debe no existir o estar vacía.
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

    /// Abre una biblioteca existente y reconcilia las operaciones que quedaron a medias
    /// (ADR-0007). Devuelve también el informe de la recuperación.
    pub fn open(root: &Path, fs: &dyn FsOps) -> Result<(Self, crate::execute::RecoveryReport)> {
        let db_path = root.join(META_DIR).join(DB_FILE);
        if !db_path.is_file() {
            return Err(Error::Invalid(format!("{} no es una biblioteca de Acervo", root.display())));
        }
        let root = std::path::absolute(root)?;
        // El bloqueo va antes que todo: la recuperación nunca corre mientras otra instancia
        // trabaja en la misma biblioteca.
        let lock = lock_library(&root)?;
        let lib = Self { db: Db::open(&db_path)?, root, _lock: lock, job: std::sync::Mutex::new(None) };
        let report = crate::execute::recover(&lib, fs)?;
        // Miniaturas o caras que estaban en curso cuando la app se cerró de golpe (un códec
        // que se cae, por ejemplo) quedan como fallidas: no se reintentan en bucle.
        lib.db.fail_interrupted_work()?;
        Ok((lib, report))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Reserva la biblioteca para un trabajo que modifica archivos. Falla con un error claro
    /// si ya hay otro en curso; la reserva se libera al soltar el guardián.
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

    /// Ruta absoluta de una ruta relativa a la biblioteca (separador `/`).
    pub fn abs(&self, rel: &str) -> PathBuf {
        let mut p = self.root.clone();
        for part in rel.split('/').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    }

    /// Archivos de la biblioteca y raíces ocupadas (de ítems, compañeros y `.xmp`), para el
    /// plan. Incluye los ítems pendientes: su nombre ya está reservado.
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

/// Bloquea `.acervo/lock` en exclusiva sin esperar. Si otra instancia lo tiene, falla con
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

/// Formato de `acervo-meta` a partir del nombre guardado en la base (`execute::format_name`):
/// el del contenedor para imágenes y la extensión para RAW y video.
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

/// Valida una ruta relativa de la biblioteca: sin `..`, sin raíz ni unidad, sin partes
/// vacías raras. Devuelve las partes.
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

/// Qué archivo propio se quiere eliminar (ADR-0007: lo único que Acervo elimina).
#[derive(Clone, Copy, Debug)]
pub enum OwnFile {
    /// `<dst>.acervo-parcial` de una copia del lote.
    Partial,
    /// La copia final `<dst>` del lote, solo si su contenido sigue siendo el del diario.
    VerifiedCopy(Hash32),
    /// Un archivo que generó la app (operación `generate`, ADR-0022), solo si su contenido
    /// sigue siendo el del diario y el original del que salió sigue en su lugar.
    Generated(Hash32),
}

/// ÚNICO camino por el que Acervo elimina un archivo. Se niega salvo que:
/// 1. `rel` sea una ruta relativa limpia (sin `..`, sin unidad) dentro de la biblioteca, y
///    la ruta canonicalizada siga dentro de la raíz canonicalizada (enlaces incluidos);
/// 2. el diario tenga una operación `copy` (o `generate`, para un archivo generado) del lote
///    `batch` con destino `rel`;
/// 3. para una copia final, su hash actual coincida con el del diario, y el ORIGINAL de esa
///    copia (el `src` del diario) exista y sea idéntico byte a byte a ella. Así deshacer nunca
///    elimina la única copia de una foto cuyo original ya no está, cambió o no se pudo
///    devolver a su disco (revisión independiente, hallazgo 1). Para un archivo generado, su
///    hash coincida con el del diario y el original del que salió exista: lo generado se puede
///    volver a generar, el original no.
pub fn remove_own_file(lib: &Library, fs: &dyn FsOps, batch: i64, rel: &str, what: OwnFile) -> Result<()> {
    checked_rel(rel)?;
    if rel.to_lowercase().starts_with(&format!("{META_DIR}/")) {
        return Err(Error::Invalid(format!("no se elimina nada dentro de {META_DIR}: {rel}")));
    }
    let sources: Vec<String> = {
        let conn = lib.db().conn();
        // Un parcial puede ser de una copia o de un archivo generado; lo demás, de su tipo.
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
        // El original se verifica en el disco físico (un origen recién devuelto a su disco
        // debe estar escrito de verdad antes de quitar la última copia).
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

/// Salvaguarda de "mover entre volúmenes" (ADR-0015): elimina el origen `src` SOLO si
/// 1. el diario del lote tiene una operación `remove_source` pendiente para `src` y una
///    operación `copy` hecha hacia `dst_rel`;
/// 2. `src` no está dentro de la biblioteca;
/// 3. la copia de la biblioteca existe, su hash es el del diario y es idéntica byte a byte a
///    `src` en este momento.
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
    // Durabilidad (revisión, hallazgo 2): los datos y el nombre final de la copia deben estar
    // en el disco físico, y la verificación se hace leyendo del disco, no de la caché, antes
    // de quitar el origen. Si algo de esto falla, el origen se conserva.
    fs.flush_file(&copy)
        .and_then(|()| copy.parent().map_or(Ok(()), |d| fs.flush_dir(d)))
        .map_err(|e| Error::Invalid(format!("no se pudo asegurar la copia en el disco ({e}); el origen se conserva")))?;
    // Una sola pasada (ADR-0018): la copia se relee del disco físico y a la vez se compara
    // byte a byte con el origen.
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

/// Elimina `<src>.acervo-parcial`, el parcial propio que deja devolver un origen a su disco
/// al deshacer, solo si el diario del lote tiene un `remove_source` de `src`.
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

/// Elimina carpetas vacías desde `rel_dir` hacia arriba, sin salir de la biblioteca ni
/// tocar `.acervo`. Solo carpetas vacías: nunca se borra contenido.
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

/// Raíz de un ítem en minúsculas, para las raíces ocupadas.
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
        // Mientras la primera instancia vive, ni abrir ni crear otra pasa (la recuperación
        // no corre sobre un trabajo vivo).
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

        // Sin registro en el diario: se niega.
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs("2019/03/a.jpg").exists());

        let original = outside.display().to_string();
        insert_copy_op_from(&lib, 1, "2019/03/a.jpg", &original);
        insert_copy_op(&lib, 1, "../original.jpg");
        // Fuera de la biblioteca, aunque figure en el diario: se niega.
        assert!(remove_own_file(&lib, &StdFs, 1, "../original.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(outside.exists());
        // Otro lote: se niega.
        assert!(remove_own_file(&lib, &StdFs, 2, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        // Hash distinto: se niega.
        insert_copy_op(&lib, 1, "2019/03/b.jpg");
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/b.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs("2019/03/b.jpg").exists());
        // Original ausente o distinto: se niega (hallazgo 1 de la revisión).
        std::fs::write(&outside, b"cambiado!").unwrap();
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        std::fs::remove_file(&outside).unwrap();
        assert!(remove_own_file(&lib, &StdFs, 1, "2019/03/a.jpg", OwnFile::VerifiedCopy(h)).is_err());
        assert!(lib.abs("2019/03/a.jpg").exists());
        std::fs::write(&outside, b"contenido").unwrap();
        // Todo en regla: se elimina.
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
        // Una unión dentro de la biblioteca que apunta afuera: la ruta canonicalizada sale de
        // la raíz y la salvaguarda se niega.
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
        // Un archivo existente dentro de `.acervo`, en el diario y con el hash correcto.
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
