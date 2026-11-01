//! Eliminar clones (ADR-0014, ADR-0015): el ÚNICO lugar, junto con mover entre volúmenes,
//! donde Acervo elimina archivos del usuario.
//!
//! Dos pasos:
//! 1. [`release_stage`] (deshacible con `execute::undo_batch`): cada candidato de un lote de
//!    importación terminado se verifica **en ese momento** (duplicados y originales ya
//!    copiados: comparación byte a byte con su copia en la biblioteca; gemelos, exportaciones,
//!    reescaladas y parecidas: el maestro sigue en la biblioteca con su hash y el clon no
//!    cambió) y se traslada con un renombre en su mismo volumen a
//!    `<raíz del volumen>\Acervo - clones por eliminar\<lote>\<clase>\<ruta>`.
//! 2. [`release_delete`]: solo si el usuario confirma la cantidad exacta, cada archivo
//!    preparado se vuelve a verificar y recién entonces se elimina, uno a uno, sin
//!    recursión. La salvaguarda solo permite eliminar dentro de la carpeta de preparación de
//!    ese lote y solo archivos que el diario registra como preparados por ese lote.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::db::{blob_hash, now_iso, Error, Result};
use crate::execute::Problem;
use crate::library::Library;
use crate::model::{Cancel, Hash32, Progress};
use crate::platform::FsOps;

/// Nombre de la carpeta de preparación en la raíz de cada volumen.
pub const STAGING_DIR: &str = "Acervo - clones por eliminar";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseClass {
    /// Originales que quedaron en su lugar al importar en modo copiar: su contenido idéntico
    /// está en la biblioteca.
    InLibrary,
    /// Copias idénticas byte a byte de un maestro (incluye "ya en la biblioteca").
    Duplicates,
    /// JPG gemelos de un RAW conservado.
    RawTwins,
    /// RAW descartados porque se conservó su JPG (ajuste "Solo el JPG", ADR-0016).
    RawDiscarded,
    /// Exportaciones o ediciones derivadas del maestro.
    Exports,
    /// Versiones reescaladas o recomprimidas del maestro.
    Resized,
    /// Parecidas descartadas por el usuario.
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

    /// Carpeta dentro de la preparación.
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

    /// `true` si el contenido idéntico está en la biblioteca (se verifica byte a byte); si no,
    /// se verifica que el maestro siga en la biblioteca con su hash.
    fn identical_in_library(self) -> bool {
        matches!(self, ReleaseClass::InLibrary | ReleaseClass::Duplicates)
    }

    /// Motivo de exclusión del plan que corresponde a la clase (no aplica a `InLibrary`).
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

/// Original que se podría liberar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseCandidate {
    pub original: String,
    pub size: u64,
    pub class: ReleaseClass,
    /// Hash del original según el lote.
    #[serde(serialize_with = "ser_hash")]
    pub hash: Hash32,
    /// Ítem de la biblioteca que se conserva.
    pub keeper_item_id: i64,
    #[serde(serialize_with = "ser_hash")]
    pub keeper_hash: Hash32,
    /// Archivo de la biblioteca contra el que se verifica (relativo, `/`).
    #[serde(skip)]
    pub keeper_rel: String,
}

fn ser_hash<S: serde::Serializer>(h: &Hash32, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&h.to_hex())
}

/// Clones de un mismo maestro, para revisarlos juntos.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseGroup {
    pub keeper_item_id: i64,
    #[serde(serialize_with = "ser_hash")]
    pub keeper_hash: Hash32,
    /// Ruta del maestro en la biblioteca (relativa, `/`).
    pub keeper_rel: String,
    pub clones: Vec<ReleaseCandidate>,
}

/// Agrupa los candidatos por el maestro que se conserva. Los grupos van en el orden de la
/// biblioteca (por ruta, que empieza por la fecha) y los clones de cada grupo, por ruta.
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
    /// Clase de los candidatos sumados: la interfaz suma solo las clases elegidas.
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

/// Raíz de volumen por la letra o el recurso UNC de la ruta (`D:\x\y` → `D:\`). En
/// producción se puede inyectar `GetVolumePathNameW` (puntos de montaje).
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

/// Ruta debajo de la raíz del volumen (sin la letra): `D:\Fotos\x.jpg` con raíz `D:\` →
/// `Fotos\x.jpg`. `None` si `p` no está dentro de `root` o tiene `..`.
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

/// `true` si la extensión de la ruta es de un medio (imagen, RAW o video).
fn is_media_path(p: &str) -> bool {
    let ext = Path::new(p).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    matches!(crate::scan::classify(&ext), crate::model::FileClass::Media(_))
}

/// Candidatos de las clases pedidas de un lote de importación terminado. Excluye lo que ya
/// está en una preparación activa o se eliminó.
pub fn release_candidates(lib: &Library, import_batch: i64, classes: &[ReleaseClass]) -> Result<Vec<ReleaseCandidate>> {
    import_batch_done(lib, import_batch)?;
    let conn = lib.db().conn();
    let mut out = Vec::new();

    if classes.contains(&ReleaseClass::InLibrary) {
        // Importados por copia cuyo original sigue en su lugar (no se movió entre volúmenes).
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
        // Cualquier ítem con el mismo hash tiene el mismo contenido (se verifica byte a byte
        // al preparar y al eliminar).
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
        // El maestro es el ítem que este mismo lote trajo desde la ruta del conservado. El
        // tamaño del clon se lee del disco (el clon no tiene operación en el diario).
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

    // Fuera lo que ya está preparado (y no deshecho) o eliminado en otra liberación.
    let mut busy = conn.prepare(
        "SELECT 1 FROM ops o JOIN batches b ON b.id = o.batch_id
         WHERE b.kind = 'release' AND o.kind = 'stage' AND o.state = 'done' AND o.src = ?1 LIMIT 1",
    )?;
    let mut filtered = Vec::with_capacity(out.len());
    for c in out {
        // Solo medios: un compañero (.xmp, .aae, XML, .thm, .srt) nunca se propone para
        // eliminar, aunque algún registro lo trajera (revisión, hallazgo 3).
        if !is_media_path(&c.original) {
            continue;
        }
        if busy.query_row([&c.original], |_| Ok(())).optional()?.is_none() {
            filtered.push(c);
        }
    }
    // El tamaño de los clones sin operación en el diario se lee del disco, ya sin la base
    // bloqueada: en discos mecánicos son miles de lecturas de metadatos.
    drop(busy);
    drop(conn);
    for c in &mut filtered {
        if !c.class.identical_in_library() {
            c.size = std::fs::metadata(&c.original).map(|m| m.len()).unwrap_or(0);
        }
    }
    Ok(filtered)
}

/// Resumen por clase y por volumen, para que el usuario elija.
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

/// Verificación que exige cada clase, en el momento de llamarla.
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

/// Paso 1: preparar. `volume_root` da la raíz del volumen de una ruta (inyectable para
/// pruebas; en producción, `path_volume_root` o `GetVolumePathNameW`).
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
        // Pausa y cancelación entre archivos.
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
        if let Err(why) = verify(lib, fs, &original, c.class, &c.keeper_rel, c.keeper_hash, c.hash) {
            skip(&mut report, why);
            continue;
        }
        let data = serde_json::json!({
            "class": c.class.as_str(),
            "keeper_rel": c.keeper_rel,
            "keeper_hash": c.keeper_hash.to_hex(),
            "staging": staging.display().to_string(),
        })
        .to_string();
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
            Ok(()) => {
                conn.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [op])?;
                report.staged += 1;
                report.bytes += c.size;
                cancel.info(&format!("Preparado para eliminar: {}", c.original));
            }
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

/// Archivo preparado y todavía no eliminado.
struct Staged {
    seq: i64,
    original: String,
    path: String,
    size: u64,
    hash: Hash32,
    item: i64,
    class: ReleaseClass,
    keeper_rel: String,
    /// Tamaño del maestro según la biblioteca (`None` si el ítem ya no existe).
    keeper_size: Option<u64>,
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
        });
    }
    Ok(out)
}

/// Estado de un lote de liberación: lo que sigue preparado esperando la eliminación
/// definitiva y lo que ya se eliminó. Permite terminar otro día una preparación.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleasePending {
    pub release_batch_id: i64,
    /// Lote de importación del que salieron los clones.
    pub import_batch_id: i64,
    /// Archivos preparados (trasladados) que todavía no se eliminaron ni se devolvieron.
    pub staged: u64,
    pub staged_bytes: u64,
    /// Archivos ya eliminados definitivamente.
    pub deleted: u64,
    pub deleted_bytes: u64,
}

/// Lotes de liberación con algo preparado o eliminado, del más nuevo al más viejo. Solo lee
/// el diario: no toca ningún archivo. Los lotes deshechos o todavía en curso no aparecen.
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

/// `true` si `path` se preparó en `batch` y luego se eliminó definitivamente.
pub fn was_deleted(lib: &Library, batch: i64, path: &str) -> Result<bool> {
    let n: i64 = lib.db().conn().query_row(
        "SELECT COUNT(*) FROM ops WHERE batch_id = ?1 AND kind = 'delete' AND state = 'done' AND src = ?2",
        params![batch, path],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// Salvaguarda de la eliminación: `path` debe estar registrado como destino de `stage` del
/// lote, y su ruta canonicalizada debe quedar dentro de la carpeta de preparación de ese
/// lote (`...\Acervo - para liberar\<lote>`), también canonicalizada.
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

/// `AAAA-MM-DDThh:mm:ssZ` (como lo escribe [`now_iso`]) en segundos Unix.
fn started_at_unix(s: &str) -> Option<i64> {
    let (date, z) = s.split_at_checked(19)?;
    (z == "Z").then_some(())?;
    crate::db::parse_capture(date).map(|d| d.to_unix())
}

/// Segunda verificación de un archivo preparado (ADR-0026). La preparación ya comparó su
/// contenido con el del maestro; aquí basta con que ninguno de los dos haya cambiado desde
/// que empezó: mismo tamaño y sin modificaciones posteriores, la regla de ADR-0019.
fn unchanged_since_staging(lib: &Library, fs: &dyn FsOps, path: &Path, s: &Staged, since: i64) -> std::result::Result<(), String> {
    let clone = fs.file_stamp(path).map_err(|e| format!("no se pudo leer: {e}"))?;
    if clone.size != s.size {
        return Err("cambió de tamaño desde que se preparó".into());
    }
    if clone.mtime.is_none_or(|m| m > since) {
        return Err("se modificó después de prepararlo".into());
    }
    let keeper = fs
        .file_stamp(&lib.abs(&s.keeper_rel))
        .map_err(|_| "lo conservado ya no está en la biblioteca".to_string())?;
    let expected = if s.class.identical_in_library() { Some(s.size) } else { s.keeper_size };
    if expected != Some(keeper.size) {
        return Err("lo conservado en la biblioteca cambió de tamaño".into());
    }
    if keeper.mtime.is_none_or(|m| m > since) {
        return Err("lo conservado en la biblioteca se modificó después de preparar".into());
    }
    Ok(())
}

/// Archivos por grupo al eliminar: el diario se escribe una vez por grupo y no dos por
/// archivo, que en un disco mecánico costaba ~75 ms por archivo (ADR-0026).
const DELETE_CHUNK: usize = 200;

/// Paso 2: eliminar definitivamente lo preparado en `release_batch`. `confirm_count` es la
/// cantidad que escribió el usuario; si no coincide, no se elimina nada.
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
        // 1. Comprobar cada archivo del grupo (sin tocar nada todavía).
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
            // Segunda verificación, justo antes de eliminar, sin releer (ADR-0026).
            if let Err(why) = unchanged_since_staging(lib, fs, &path, s, staged_since) {
                report.skipped.push(Problem { path: s.path.clone(), error: format!("no se elimina: {why}") });
                continue;
            }
            ready.push((s, path));
        }
        // 2. Anotar el grupo como pendiente en una sola transacción (ADR-0026): si la app se
        //    corta antes del paso 4, la recuperación mira cuáles siguen en la preparación.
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
        // 3. Eliminar.
        let results: Vec<std::io::Result<()>> = ready.iter().map(|(_, path)| fs.remove_file(path)).collect();
        // 4. Confirmar el resultado del grupo en una sola transacción.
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
                cancel.info(&format!("Eliminado tras verificar: {}", s.path));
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

/// Elimina carpetas VACÍAS de la preparación de `batch`, desde cada `dir` hacia arriba hasta
/// la carpeta del lote inclusive (y `Acervo - para liberar` si quedó vacía). Nunca borra
/// contenido: `remove_dir` falla si la carpeta tiene algo.
pub fn prune_staging(_lib: &Library, batch: i64, dirs: &[PathBuf]) {
    let mut dirs = dirs.to_vec();
    dirs.sort();
    dirs.dedup();
    for d in dirs.iter().rev() {
        // Ubica la carpeta del lote dentro de la ruta.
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
