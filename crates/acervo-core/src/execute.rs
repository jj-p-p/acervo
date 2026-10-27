//! Ejecución segura del plan, deshacer y recuperación (ADR-0007).
//!
//! Garantías:
//! - Ningún destino existente se reemplaza (`copy_no_replace`, `rename_no_replace`).
//! - Toda copia se verifica releyendo el destino y comparando el BLAKE3 antes de darla por
//!   buena; el destino final solo aparece por renombre desde `.acervo-parcial`.
//! - **Ningún original del usuario se elimina, nunca.** Mover es solo un renombre dentro del
//!   mismo volumen; si el origen está en otro volumen, en modo mover el archivo se copia y el
//!   original queda donde estaba. Lo excluido en otro volumen tampoco va a cuarentena.
//! - Lo único que se elimina pasa por [`remove_own_file`]: parciales propios y, al deshacer,
//!   copias propias cuyo hash sigue coincidiendo.
//! - Cada operación queda en el diario (`ops`) como `pending` antes de tocar el disco y como
//!   `done` después, junto con el ítem en la misma transacción.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::Ordering;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::db::{
    blob_hash, category_str, companion_str, date_source_str, fmt_capture, kind_str, mode_str,
    now_iso, reason_str, Error, Result,
};
use crate::library::{checked_rel, prune_empty_dirs, remove_own_file, Library, OwnFile, PARTIAL_SUFFIX};
use crate::model::{
    Analyzed, Cancel, ExclusionReason, Format, Hash32, ImportMode, MediaKind, Plan, PlanAction,
    Progress,
};
use crate::platform::FsOps;

/// Margen de espacio libre que se exige además de lo que se va a escribir.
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
    pub quarantined: u64,
    pub bytes: u64,
    pub failed: Vec<Problem>,
    pub cancelled: bool,
    /// Modo mover: archivos de otro volumen que se copiaron y cuyo original quedó en su
    /// lugar (Acervo nunca elimina originales).
    pub kept_in_place: u64,
    /// Modo mover: excluidos de otro volumen que no se llevaron a cuarentena.
    pub excluded_left_in_place: u64,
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
    /// Operaciones a medias que estaban completas en el disco y se dieron por hechas.
    pub completed: u64,
    /// Operaciones que no llegaron a hacerse.
    pub failed: u64,
    /// Operaciones que se revirtieron para dejar todo consistente.
    pub reverted: u64,
    pub problems: Vec<Problem>,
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

/// Fila del diario.
#[derive(Clone, Debug)]
struct Op {
    id: i64,
    batch: i64,
    kind: String,
    src: String,
    dst: String,
    hash: Hash32,
    state: String,
    item_id: Option<i64>,
    companion_id: Option<i64>,
    data: Option<String>,
}

fn load_ops(lib: &Library, sql_where: &str, p: impl rusqlite::Params) -> Result<Vec<Op>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT id, batch_id, kind, src, dst, hash, state, item_id, companion_id, data FROM ops WHERE {sql_where}"
    ))?;
    let rows = stmt.query_map(p, |r| {
        Ok(Op {
            id: r.get(0)?,
            batch: r.get(1)?,
            kind: r.get(2)?,
            src: r.get(3)?,
            dst: r.get(4)?,
            hash: blob_hash(r.get(5)?),
            state: r.get(6)?,
            item_id: r.get(7)?,
            companion_id: r.get(8)?,
            data: r.get(9)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Qué se hace con cada entrada del plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Copy,
    Move,
    Quarantine,
}

fn action_str(a: Action) -> &'static str {
    match a {
        Action::Copy => "copy",
        Action::Move => "move",
        Action::Quarantine => "quarantine",
    }
}

/// Ruta de cuarentena que reproduce la original: `C:\Fotos\x.jpg` → `C/Fotos/x.jpg`,
/// `\\srv\share\x.jpg` → `UNC/srv/share/x.jpg`. `None` si la ruta no es absoluta y limpia.
pub fn mirror_rel(src: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut absolute = false;
    for c in src.components() {
        match c {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => parts.push((d as char).to_ascii_uppercase().to_string()),
                Prefix::UNC(s, h) | Prefix::VerbatimUNC(s, h) => {
                    parts.push("UNC".into());
                    parts.push(s.to_string_lossy().into_owned());
                    parts.push(h.to_string_lossy().into_owned());
                }
                _ => return None,
            },
            Component::RootDir => absolute = true,
            Component::Normal(n) => parts.push(n.to_string_lossy().into_owned()),
            Component::CurDir | Component::ParentDir => return None,
        }
    }
    if !absolute || parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Nombre del formato que se guarda en la base: el del contenedor para imágenes y la
/// extensión para RAW y video (más útil para el usuario: "arw", "mts").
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
    // Ante la duda, "no": entonces se copia y el original no se toca.
    fs.same_volume(a, b).unwrap_or(false)
}

/// Copia verificada `src → <dst>.acervo-parcial → <dst>`. Si algo falla, limpia el parcial
/// propio (por la salvaguarda) y devuelve el error.
fn verified_copy(lib: &Library, fs: &dyn FsOps, batch: i64, src: &Path, dst_rel: &str, hash: Hash32) -> Result<()> {
    let dst = lib.abs(dst_rel);
    let tmp = partial_path(lib, dst_rel);
    if let Some(parent) = dst.parent() {
        fs.create_dir_all(parent)?;
    }
    if fs.exists(&dst) {
        return Err(Error::Io(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "el destino ya existe")));
    }
    fs.copy_no_replace(src, &tmp)?;
    let result = (|| -> Result<()> {
        let got = fs.hash_file(&tmp)?;
        if got != hash {
            return Err(Error::Invalid(
                "la copia no coincide con el original (el archivo cambió desde el análisis o la copia falló)".into(),
            ));
        }
        fs.rename_no_replace(&tmp, &dst)?;
        Ok(())
    })();
    if result.is_err() && fs.exists(&tmp) {
        let _ = remove_own_file(lib, fs, batch, dst_rel, OwnFile::Partial);
    }
    result
}

/// Renombre de un original del mismo volumen hacia la biblioteca, con verificación. Si el
/// contenido no es el analizado, se devuelve a su lugar.
fn verified_move(lib: &Library, fs: &dyn FsOps, src: &Path, dst_rel: &str, hash: Hash32) -> Result<()> {
    let dst = lib.abs(dst_rel);
    if let Some(parent) = dst.parent() {
        fs.create_dir_all(parent)?;
    }
    fs.rename_no_replace(src, &dst)?;
    let ok = fs.hash_file(&dst).map(|h| h == hash).unwrap_or(false);
    if !ok {
        return match fs.rename_no_replace(&dst, src) {
            Ok(()) => Err(Error::Invalid("el archivo cambió desde el análisis; se dejó en su lugar".into())),
            Err(e) => Err(Error::Invalid(format!(
                "el archivo cambió desde el análisis y no se pudo devolver a su lugar ({e}); quedó en {}",
                dst.display()
            ))),
        };
    }
    Ok(())
}

/// Ejecuta el plan. Ver las garantías del módulo.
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
    let root = lib.root().to_path_buf();
    let mut report = ImportReport::default();

    // 1. Validación del plan y decisión de la acción de cada entrada.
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
                    ImportMode::Move => {
                        report.kept_in_place += 1;
                        Action::Copy
                    }
                };
                Some((a, dest_rel.clone()))
            }
            PlanAction::Exclude { reason, .. } => {
                if mode == ImportMode::Move && *reason != ExclusionReason::ExcludedFolder {
                    if same_volume(fs, &e.source, &root) {
                        // El destino se completa con el id del lote más abajo.
                        let mirror = mirror_rel(&e.source)
                            .ok_or_else(|| Error::Invalid(format!("ruta de origen inválida: {}", e.source.display())))?;
                        Some((Action::Quarantine, mirror))
                    } else {
                        report.excluded_left_in_place += 1;
                        None
                    }
                } else {
                    None
                }
            }
        };
        actions.push(act);
    }

    // 2. Espacio: solo las copias escriben bytes nuevos (renombrar no ocupa espacio).
    let needed: u64 = plan
        .entries
        .iter()
        .zip(&actions)
        .filter(|(_, a)| matches!(a, Some((Action::Copy, _))))
        .map(|(e, _)| e.size)
        .sum();
    if needed > 0 {
        let free = fs.free_space(&root)?;
        if needed.saturating_add(SPACE_MARGIN) > free {
            return Err(Error::NoSpace { needed: needed + SPACE_MARGIN, free });
        }
    }

    // 3. Lote y registro de excluidos.
    let batch = {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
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
                    "INSERT INTO excluded (batch_id, path, hash, reason, keeper) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![batch, e.source.display().to_string(), e.hash.0.to_vec(), reason_str(*reason), keeper_path],
                )?;
            }
        }
        tx.commit()?;
        batch
    };
    report.batch_id = batch;

    // 4. Orden: principales, compañeros, cuarentena.
    let mut order: Vec<usize> = Vec::new();
    for pass in 0..3 {
        for (i, e) in plan.entries.iter().enumerate() {
            let want = match (&e.action, &actions[i]) {
                (PlanAction::Import { .. }, Some(_)) => 0,
                (PlanAction::Companion { .. }, Some(_)) => 1,
                (PlanAction::Exclude { .. }, Some(_)) => 2,
                _ => continue,
            };
            if want == pass {
                order.push(i);
            }
        }
    }

    let total = order.len() as u64;
    let mut item_of_entry: HashMap<usize, i64> = HashMap::new();
    let added_at = now_iso();
    for (seq, &i) in order.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            report.cancelled = true;
            break;
        }
        let e = &plan.entries[i];
        let (action, rel) = actions[i].clone().expect("solo entradas con acción");
        let dst_rel = match action {
            Action::Quarantine => format!("{}/{}", lib.quarantine_rel(batch), rel),
            _ => rel,
        };
        progress(Progress {
            stage: "execute",
            done: seq as u64,
            total,
            detail: Some(e.source.display().to_string()),
        });

        // Compañero cuyo principal no entró: no se trae solo.
        if let PlanAction::Companion { primary, .. } = &e.action {
            if !item_of_entry.contains_key(primary) {
                report.failed.push(Problem {
                    path: e.source.display().to_string(),
                    error: "no se importó porque su archivo principal falló".into(),
                });
                continue;
            }
        }

        // 4a. Diario: operación pendiente + fila pendiente, en una transacción.
        let pending = (|| -> Result<(i64, Option<i64>, Option<i64>)> {
            let mut conn = lib.db().conn();
            let tx = conn.transaction()?;
            let (item_id, companion_id) = match &e.action {
                PlanAction::Import { category, date, .. } => {
                    let a = &analyzed[e.source_index];
                    insert_item_row(&tx, a, &dst_rel, *category, date.as_ref(), e, batch, &added_at)?;
                    (Some(tx.last_insert_rowid()), None)
                }
                PlanAction::Companion { primary, kind, .. } => {
                    let item = item_of_entry[primary];
                    tx.execute(
                        "INSERT INTO companions (item_id, rel_path, kind, hash, size, pending)
                         VALUES (?1, ?2, ?3, ?4, ?5, 1)",
                        params![item, dst_rel, companion_str(*kind), e.hash.0.to_vec(), e.size as i64],
                    )?;
                    (Some(item), Some(tx.last_insert_rowid()))
                }
                PlanAction::Exclude { .. } => (None, None),
            };
            tx.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id, companion_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending', ?8, ?9)",
                params![
                    batch,
                    seq as i64,
                    action_str(action),
                    e.source.display().to_string(),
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
                report.failed.push(Problem { path: e.source.display().to_string(), error: describe(&err) });
                continue;
            }
        };

        // 4b. Disco.
        let disk = match action {
            Action::Copy => verified_copy(lib, fs, batch, &e.source, &dst_rel, e.hash),
            Action::Move => verified_move(lib, fs, &e.source, &dst_rel, e.hash),
            Action::Quarantine => (|| -> Result<()> {
                let dst = lib.abs(&dst_rel);
                if let Some(parent) = dst.parent() {
                    fs.create_dir_all(parent)?;
                }
                fs.rename_no_replace(&e.source, &dst)?;
                Ok(())
            })(),
        };

        // 4c. Cierre en el diario.
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        match &disk {
            Ok(()) => {
                tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [op_id])?;
                if let Some(c) = companion_id {
                    tx.execute("UPDATE companions SET pending = 0 WHERE id = ?1", [c])?;
                    report.companions += 1;
                } else if let Some(it) = item_id {
                    tx.execute("UPDATE items SET pending = 0 WHERE id = ?1", [it])?;
                    item_of_entry.insert(i, it);
                    report.imported += 1;
                } else {
                    report.quarantined += 1;
                }
                if action == Action::Copy {
                    report.bytes += e.size;
                }
            }
            Err(err) => {
                tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![describe(err), op_id])?;
                if let Some(c) = companion_id {
                    tx.execute("DELETE FROM companions WHERE id = ?1", [c])?;
                } else if let Some(it) = item_id {
                    tx.execute("DELETE FROM items WHERE id = ?1", [it])?;
                }
                report.failed.push(Problem { path: e.source.display().to_string(), error: describe(err) });
            }
        }
        tx.commit()?;
    }
    progress(Progress { stage: "execute", done: total, total, detail: None });

    let state = if report.cancelled {
        "cancelled"
    } else if report.imported == 0 && report.quarantined == 0 && !report.failed.is_empty() {
        "failed"
    } else {
        "done"
    };
    lib.db().conn().execute(
        "UPDATE batches SET state = ?1, finished_at = ?2 WHERE id = ?3",
        params![state, now_iso(), batch],
    )?;
    Ok(report)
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
    tx.execute(
        "INSERT INTO items (rel_path, hash, size, kind, format, category, capture, date_source,
            make, model, serial, lens, software, iso, exposure, f_number, focal_mm, width, height,
            orientation, duration_ms, lat, lon, dhash, original_path, original_name, batch_id,
            added_at, pending)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
                 ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, 1)",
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
        ],
    )?;
    Ok(())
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

// ---------------------------------------------------------------- deshacer

/// Ruta de origen de una operación: absoluta (importación) o relativa (renombre de ajuste).
fn op_src(lib: &Library, op: &Op) -> PathBuf {
    if op.kind == "rename" {
        lib.abs(&op.src)
    } else {
        PathBuf::from(&op.src)
    }
}

/// Ruta de destino de una operación: absoluta en las de liberar espacio, relativa a la
/// biblioteca en las demás.
fn op_dst(lib: &Library, op: &Op) -> PathBuf {
    if op.kind == "stage" || op.kind == "delete" {
        PathBuf::from(&op.dst)
    } else {
        lib.abs(&op.dst)
    }
}

/// Termina en la base la reversión de una operación cuyo efecto en disco ya se revirtió.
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

/// Revierte en disco una operación hecha. Devuelve si se eliminó (copia) o se restauró.
fn revert_on_disk(lib: &Library, fs: &dyn FsOps, op: &Op) -> Result<bool> {
    match op.kind.as_str() {
        "copy" => {
            remove_own_file(lib, fs, op.batch, &op.dst, OwnFile::VerifiedCopy(op.hash))?;
            Ok(true)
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

/// Deshace un lote (importación o ajuste de fecha) recorriendo el diario al revés.
pub fn undo_batch(lib: &Library, batch: i64, fs: &dyn FsOps, progress: &dyn Fn(Progress)) -> Result<UndoReport> {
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
    // Un lote posterior que tocó los mismos ítems debe deshacerse antes.
    let later: Option<i64> = lib
        .db()
        .conn()
        .query_row(
            "SELECT MIN(o2.batch_id) FROM ops o1 JOIN ops o2 ON o2.item_id = o1.item_id
             WHERE o1.batch_id = ?1 AND o1.state = 'done' AND o2.batch_id > ?1 AND o2.state = 'done'",
            [batch],
            |r| r.get(0),
        )?;
    if let Some(l) = later {
        return Err(Error::Invalid(format!(
            "el lote {l} cambió archivos de este lote; deshaz primero el lote {l}"
        )));
    }

    let ops = load_ops(lib, "batch_id = ?1 AND state = 'done' ORDER BY seq DESC, id DESC", [batch])?;
    let total = ops.len() as u64;
    let mut report = UndoReport::default();
    let mut dirs: Vec<String> = Vec::new();
    let mut staging_dirs: Vec<PathBuf> = Vec::new();
    for (n, op) in ops.iter().enumerate() {
        progress(Progress { stage: "undo", done: n as u64, total, detail: Some(op.dst.clone()) });
        if op.kind == "delete" {
            // Una eliminación definitiva no se deshace; su preparación lo informa.
            continue;
        }
        if op.kind == "stage" && !fs.exists(&op_dst(lib, op)) && crate::release::was_deleted(lib, op.batch, &op.dst)? {
            report.problems.push(Problem {
                path: op.src.clone(),
                error: "se eliminó definitivamente; no se puede restaurar".into(),
            });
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
                report.problems.push(Problem { path: op_dst(lib, op).display().to_string(), error: describe(&err) });
            }
        }
    }
    progress(Progress { stage: "undo", done: total, total, detail: None });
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

// ---------------------------------------------------------------- recuperación

/// Reconcilia las operaciones que quedaron a medias (corte de luz, cierre forzado).
pub fn recover(lib: &Library, fs: &dyn FsOps) -> Result<RecoveryReport> {
    let mut report = RecoveryReport::default();
    for op in load_ops(lib, "state IN ('pending', 'undoing') ORDER BY batch_id DESC, seq DESC, id DESC", [])? {
        let r = if op.state == "pending" { recover_pending(lib, fs, &op, &mut report) } else { recover_undoing(lib, fs, &op, &mut report) };
        if let Err(err) = r {
            report.problems.push(Problem { path: op.dst.clone(), error: describe(&err) });
        }
    }
    // Lotes que quedaron "en curso": terminaron con el cierre.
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
    if op.kind != "rename" {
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
        "move" | "quarantine" => {
            if fs.exists(&dst) && !fs.exists(&src) {
                let intact = op.kind == "quarantine" || fs.hash_file(&dst).map(|h| h == op.hash).unwrap_or(false);
                if intact {
                    mark_pending_done(lib, op)?;
                    report.completed += 1;
                } else {
                    // Contenido distinto del analizado: se devuelve a su lugar original.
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
            // Los renombres de un ajuste se confirman todos juntos con la base; si quedaron
            // pendientes, el ajuste de ese ítem no terminó: se revierte.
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

// ---------------------------------------------------------------- historial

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

/// Archivos excluidos de un lote: (ruta, motivo, conservado).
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
    fn mirror_rel_reproduces_the_original_path() {
        assert_eq!(mirror_rel(Path::new(r"C:\Fotos\viejo\x.jpg")).as_deref(), Some("C/Fotos/viejo/x.jpg"));
        assert_eq!(mirror_rel(Path::new(r"d:\a.jpg")).as_deref(), Some("D/a.jpg"));
        assert_eq!(mirror_rel(Path::new(r"\\?\C:\Fotos\x.jpg")).as_deref(), Some("C/Fotos/x.jpg"));
        assert_eq!(mirror_rel(Path::new(r"\\srv\share\x.jpg")).as_deref(), Some("UNC/srv/share/x.jpg"));
        assert_eq!(mirror_rel(Path::new(r"relativa\x.jpg")), None);
        assert_eq!(mirror_rel(Path::new(r"C:\a\..\x.jpg")), None);
    }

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
