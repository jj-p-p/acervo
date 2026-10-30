//! Ejecución segura del plan, deshacer y recuperación (ADR-0007, ADR-0015).
//!
//! Garantías:
//! - Ningún destino existente se reemplaza (`copy_no_replace`, `rename_no_replace`).
//! - Toda copia se verifica comparando su BLAKE3 con el del análisis antes de darla por buena
//!   (al copiar, releyendo el destino; al mover entre volúmenes, con los bytes copiados, que
//!   después se releen del disco físico antes de quitar el origen; ADR-0023); el destino
//!   final solo aparece por renombre desde `.acervo-parcial`.
//! - Mover en el mismo volumen es un renombre, que no toca los datos: antes y después se
//!   comprueba que tamaño y fecha de modificación son los del análisis (o, si el análisis no
//!   tiene la fecha, se relee el archivo y se compara el BLAKE3); si no, el archivo queda en
//!   su lugar (ADR-0019). Mover entre volúmenes es copia
//!   verificada, comparación byte a byte contra el origen y, solo si coincide, eliminación
//!   del origen (operación `remove_source`, por la salvaguarda
//!   [`crate::library::remove_source_after_copy`]). Deshacer lo devuelve a su disco con la
//!   misma verificación.
//! - Los clones y lo excluido no se tocan durante la importación, en ningún modo.
//! - Cada operación queda en el diario (`ops`) como `pending` antes de tocar el disco y como
//!   `done` después, junto con el ítem en la misma transacción.
//!
//! Paralelismo (ADR-0018): varios hilos importan a la vez, cada uno una unidad (un principal
//! y después sus compañeros). Cada disco físico tiene turnos para las operaciones pesadas
//! (uno si es mecánico): el de origen mientras se copia, el de la biblioteca mientras se
//! relee (un renombre en el mismo volumen no toma turno: solo toca metadatos). El diario se
//! escribe en transacciones cortas, nunca con la base tomada durante una operación de disco,
//! y el `seq` de cada entrada es el de una ejecución de un solo hilo. Las garantías de arriba
//! valen igual para cada archivo.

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
    pub bytes: u64,
    pub failed: Vec<Problem>,
    pub cancelled: bool,
    /// Modo mover entre volúmenes: orígenes eliminados tras verificar su copia.
    pub sources_removed: u64,
    /// Modo mover entre volúmenes: importados cuyo origen quedó en su lugar, con el motivo.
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
    /// Operaciones a medias que estaban completas en el disco y se dieron por hechas.
    pub completed: u64,
    /// Operaciones que no llegaron a hacerse.
    pub failed: u64,
    /// Operaciones que se revirtieron para dejar todo consistente.
    pub reverted: u64,
    /// Operaciones pospuestas porque su disco no está conectado (quedan pendientes).
    pub postponed: u64,
    pub problems: Vec<Problem>,
    /// Problemas GRAVES que el usuario debe ver: por ejemplo, un origen eliminado cuya copia
    /// en la biblioteca no está o no coincide. Acervo no toca nada en esos casos.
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

/// Fila del diario.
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

/// Qué se hace con cada entrada del plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Copy,
    /// Renombre en el mismo volumen.
    Move,
    /// Copia verificada y luego eliminación del origen verificada (otro volumen).
    CrossMove,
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

/// Hilos de la importación (ADR-0018). Con discos mecánicos, uno copia mientras otro verifica
/// y los demás escriben en el diario; con SSD, todos trabajan a la vez.
pub const EXEC_WORKERS: usize = 4;
/// Operaciones de disco pesadas (copiar, releer) a la vez en un disco sin penalización por
/// búsqueda. En uno mecánico o desconocido, una sola: dos lecturas a la vez obligan al
/// cabezal a saltar y rinden menos que una.
const SSD_SLOTS: usize = 4;

/// Turnos de un disco físico: cuántas operaciones pesadas puede haber a la vez en él.
struct DiskSlots {
    free: Mutex<usize>,
    freed: Condvar,
}

/// Turno tomado; se devuelve al soltarlo (también si el hilo entra en pánico).
struct Slot<'a>(&'a DiskSlots);

impl DiskSlots {
    fn new(n: usize) -> Self {
        Self { free: Mutex::new(n.max(1)), freed: Condvar::new() }
    }

    /// Espera un turno. Nunca se espera un turno teniendo otro ni con la base tomada, así que
    /// no hay ciclos: quien tiene un turno siempre termina su operación y lo devuelve.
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

/// Discos físicos que toca la importación: el de cada origen y el de la biblioteca.
struct Disks {
    slots: Vec<DiskSlots>,
    /// Clave y si es mecánico (o desconocido), por disco, para el registro.
    info: Vec<(String, bool)>,
    /// Disco del origen de cada entrada del plan.
    of_entry: Vec<usize>,
    library: usize,
}

impl Disks {
    /// La identidad del disco se consulta una vez por carpeta, como en el análisis.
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
                // Desconocido cuenta como mecánico: un turno nunca rinde peor que varios.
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

/// Lo que comparten los hilos de una importación.
struct Ctx<'a> {
    lib: &'a Library,
    plan: &'a Plan,
    analyzed: &'a [Analyzed],
    actions: &'a [Option<(Action, String)>],
    family_of: &'a HashMap<u32, i64>,
    /// Posición de cada entrada en el orden secuencial (principales y luego compañeros): es
    /// el `seq` del diario, el mismo que tendría una ejecución de un solo hilo.
    seq_of: &'a [usize],
    batch: i64,
    added_at: &'a str,
    fs: &'a dyn FsOps,
    cancel: &'a Cancel,
    disks: &'a Disks,
    /// Unidades de trabajo: un principal seguido de sus compañeros (o un compañero huérfano).
    units: &'a [Vec<usize>],
    next: AtomicUsize,
    /// Un error grave (la base no responde) o un pánico: nadie empieza otra unidad.
    stop: AtomicBool,
}

/// Cómo terminó una entrada.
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
    /// Ítem creado (principal importado), para sus compañeros.
    item: Option<i64>,
    /// Bytes nuevos escritos en la biblioteca.
    bytes: u64,
    /// Mover entre volúmenes: origen eliminado (`Ok`) o conservado con el motivo.
    source: Option<std::result::Result<(), String>>,
}

enum Msg {
    Done(EntryResult),
    Fatal(Error),
}

/// Si el hilo termina en pánico, los demás no empiezan otra unidad (como un corte).
struct StopOnPanic<'a>(&'a AtomicBool);

impl Drop for StopOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

/// Copia verificada `src → <dst>.acervo-parcial → <dst>`. Si algo falla, limpia el parcial
/// propio (por la salvaguarda) y devuelve el error.
///
/// Al copiar, la copia se relee y su BLAKE3 se compara con el del análisis. Al mover entre
/// volúmenes, el BLAKE3 se calcula mientras se copia, sobre los bytes leídos del origen y
/// escritos (ADR-0023): esa relectura solo leía la caché del sistema (o, en un archivo más
/// grande que la caché, el disco entero otra vez), y la verificación que de verdad lee el
/// disco físico viene después, antes de quitar el origen, comparando byte a byte con él.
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
    // Turno del disco de origen solo mientras se leen sus datos.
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
            // Un parcial que ya estaba (AlreadyExists) no es de esta copia: no se toca.
            if e.kind() != std::io::ErrorKind::AlreadyExists && fs.exists(&tmp) {
                let _ = remove_own_file(lib, fs, ctx.batch, dst_rel, OwnFile::Partial);
            }
            return Err(e.into());
        }
    };
    let result = (|| -> Result<()> {
        // Los datos al disco físico antes de verificar (revisión, hallazgo 2).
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
        // El nombre final al disco. Si falla no se pierde nada (el origen sigue en su lugar);
        // antes de eliminar un origen se vuelve a exigir, y ahí sí es obligatorio.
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

/// Tamaño y fecha que el análisis registró para el origen de la entrada `i`, si sirven para
/// comprobarlo sin leerlo: hace falta la fecha y que el análisis sea de ese mismo archivo.
fn analysed_stamp(ctx: &Ctx, i: usize) -> Option<FileStamp> {
    let e = &ctx.plan.entries[i];
    let file = &ctx.analyzed.get(e.source_index)?.file;
    let mtime = file.mtime?;
    (file.path == e.source && file.size == e.size).then_some(FileStamp { size: e.size, mtime: Some(mtime) })
}

/// Renombre de un original del mismo volumen hacia la biblioteca (ADR-0019). El renombre no
/// toca los datos, así que basta comprobar que el archivo es el analizado: si el análisis
/// registró su fecha, se comparan tamaño y fecha de modificación antes y después de renombrar
/// (sin leerlo); si no, se relee el archivo movido y se compara su BLAKE3. Si no es el
/// analizado, no se mueve o se devuelve a su lugar.
fn verified_move(ctx: &Ctx, i: usize, dst_rel: &str, hash: Hash32) -> Result<()> {
    let (lib, fs) = (ctx.lib, ctx.fs);
    let src = &ctx.plan.entries[i].source;
    let dst = lib.abs(dst_rel);
    if let Some(parent) = dst.parent() {
        fs.create_dir_all(parent)?;
    }
    let ok = match analysed_stamp(ctx, i) {
        Some(expected) => {
            // Solo metadatos: no hace falta turno de disco.
            if fs.file_stamp(src)? != expected {
                return Err(Error::Invalid(CHANGED_LEFT_IN_PLACE.into()));
            }
            fs.rename_no_replace(src, &dst)?;
            // Otra vez sobre el archivo ya movido: cierra la ventana entre la comprobación y el
            // renombre (el renombre conserva la fecha de modificación).
            fs.file_stamp(&dst).map(|s| s == expected).unwrap_or(false)
        }
        None => {
            // Sin fecha del análisis, relectura completa: la operación pesada, en el disco de
            // la biblioteca.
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

/// Ejecuta el plan con [`EXEC_WORKERS`] hilos. Ver las garantías del módulo.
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

/// [`execute`] con un número de hilos dado (1 = de a un archivo). El resultado (ítems,
/// rutas, familias, estados y `seq` del diario, informe) no depende del número de hilos;
/// solo cambian el orden de los identificadores de fila y el de las líneas del registro.
/// `progress` se llama siempre desde el hilo que llama a esta función.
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

    // 1. Validación del plan y decisión de la acción de cada entrada. Lo excluido (clones,
    //    carpetas excluidas) no tiene acción: no se toca.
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

    // 2. Espacio: solo las copias escriben bytes nuevos en el volumen de la biblioteca.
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

    // 3. Lote, familias y registro de excluidos (con su conservado y su familia, para
    //    Eliminar clones).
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

    // 4. Orden del diario: principales y luego compañeros (`seq`). Para trabajar, cada
    //    principal forma una unidad con sus compañeros, que van después de él en el mismo
    //    hilo; un compañero cuyo principal no se importa forma una unidad sola (y falla).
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

    // 5. Los hilos copian, verifican y escriben el diario; este hilo junta los resultados e
    //    informa el avance (siempre desde aquí, en orden y sin retroceder).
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
        // El lote ya empezó: lo hecho está en el diario y el plan no se puede volver a
        // ejecutar tal cual. Todos los hilos terminaron, así que se intenta cerrar ahora lo
        // que quedó a medias con la misma recuperación de la apertura; si la base tampoco
        // responde, queda "en curso" y la recuperación lo cierra al reabrir (ADR-0024).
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

    // 6. Informe en el orden del diario, idéntico al de una ejecución de un solo hilo.
    for r in &results {
        let Some(r) = r else {
            // Solo una cancelación deja unidades sin empezar.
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

/// Un hilo de la importación: toma unidades hasta que no quedan, se cancela o hay que parar.
fn worker(ctx: &Ctx, tx: mpsc::Sender<Msg>) {
    let _guard = StopOnPanic(&ctx.stop);
    loop {
        // Pausa y cancelación solo entre unidades: la que está en curso termina con la
        // verificación y el registro en el diario de cada uno de sus archivos.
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

/// Importa una entrada: diario pendiente, disco, cierre del diario y, al mover entre
/// volúmenes, eliminación verificada del origen. `primary_item` es el ítem del principal de
/// un compañero (`None` si el principal falló). Un `Err` es grave (la base no responde).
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

    // Compañero cuyo principal no entró: no se trae solo.
    if matches!(e.action, PlanAction::Companion { .. }) && primary_item.is_none() {
        r.outcome = Outcome::Failed("no se importó porque su archivo principal falló".into());
        return Ok(r);
    }

    // a. Diario: operación pendiente + fila pendiente, en una transacción.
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

    // b. Disco.
    let disk = match action {
        Action::Copy | Action::CrossMove => verified_copy(ctx, i, action, &dst_rel, e.hash),
        Action::Move => verified_move(ctx, i, &dst_rel, e.hash),
    };

    // c. Cierre en el diario. Al mover entre volúmenes, en la misma transacción queda
    //    pendiente la eliminación del origen: se registra antes de tocarlo, y esa
    //    transacción espera al disco. Al copiar o renombrar, el cierre de una operación que
    //    salió bien no espera al disco (ADR-0023): si un corte lo deshace, la operación queda
    //    pendiente y la recuperación la da por hecha al encontrarla completa en el disco.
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

    // d. Mover entre volúmenes: con la copia ya verificada y registrada, la salvaguarda
    //    elimina el origen solo si la copia, releída del disco físico, tiene el hash del
    //    diario y es idéntica byte a byte al origen. La relectura usa el turno del disco de
    //    la biblioteca.
    if let Some(rs) = remove_op {
        let removed = {
            let _slot = ctx.disks.slots[ctx.disks.library].enter();
            remove_source_after_copy(ctx.lib, ctx.fs, ctx.batch, &e.source, &dst_rel, e.hash)
        };
        match removed {
            Ok(()) => {
                // Sin esperar al disco (ADR-0023): si un corte lo deshace, la recuperación
                // encuentra el origen eliminado y la copia completa, y la da por hecha.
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

/// Asigna a cada familia del plan un `family_id` estable de la biblioteca. Si algún miembro
/// ya está en la biblioteca (`library_item`), la familia se une a la de ese ítem (y si ese
/// ítem no tenía familia, se le crea una con él como maestro).
fn assign_families(tx: &rusqlite::Transaction<'_>, plan: &Plan) -> Result<HashMap<u32, i64>> {
    let mut out: HashMap<u32, i64> = HashMap::new();
    for e in &plan.entries {
        // El ítem ancla de la biblioteca llega por el clon excluido o por la propia familia
        // (versión nueva que se suma a una familia que ya está en la biblioteca).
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

/// Captura EXIF (original o digitalizada) con su subsegundo, la misma que usan las reglas de
/// familia del plan.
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

/// Revierte en disco una operación hecha. Devuelve si se eliminó (copia) o se restauró.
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

/// Devuelve a su disco un origen que se eliminó al mover entre volúmenes: copia verificada
/// desde la biblioteca a `<origen>.acervo-parcial` y renombre sin reemplazo. La copia de la
/// biblioteca la quita después la reversión de su operación `copy`.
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

/// Deshace un lote (importación o ajuste de fecha) recorriendo el diario al revés.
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
    // Un lote posterior que tocó los mismos ítems (un ajuste, una preparación de clones)
    // debe deshacerse antes.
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
    // Secuencias cuyo origen (eliminado al mover entre volúmenes) no se pudo devolver: su
    // copia en la biblioteca es la única que queda y no se toca.
    let mut unrestored: HashSet<i64> = HashSet::new();
    for (n, op) in ops.iter().enumerate() {
        progress(Progress { stage: "undo", done: n as u64, total, detail: Some(op.dst.clone()), bytes_done, bytes_total });
        bytes_done += op.size;
        // Se vuelve a comprobar antes de cada operación: si mientras tanto otro lote empezó a
        // usar estos archivos, se detiene sin tocar nada más (revisión, hallazgo 7).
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

/// `true` si la raíz del volumen de `p` (una letra de unidad o un recurso de red) existe.
/// Una ruta relativa se considera presente.
fn volume_present(p: &Path) -> bool {
    match p.ancestors().last() {
        Some(root) if p.is_absolute() => root.exists(),
        _ => true,
    }
}

/// Primer lote posterior a `batch` con operaciones hechas sobre sus mismos ítems.
fn later_batch(lib: &Library, batch: i64) -> Result<Option<i64>> {
    // También cuenta un lote que generó una versión a partir de un ítem de este lote
    // (ADR-0022): la versión mejorada se deshace antes que la importación de su original.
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

// ---------------------------------------------------------------- recuperación

/// Reconcilia las operaciones que quedaron a medias (corte de luz, cierre forzado).
pub fn recover(lib: &Library, fs: &dyn FsOps) -> Result<RecoveryReport> {
    let mut report = RecoveryReport::default();
    for op in load_ops(lib, "state IN ('pending', 'undoing') ORDER BY batch_id DESC, seq DESC, id DESC", [])? {
        // Con el disco de origen o de destino desconectado no se puede saber qué pasó: la
        // operación queda pendiente hasta la próxima apertura (revisión, hallazgo 8).
        if let Some(missing) = [op_src(lib, &op), op_dst(lib, &op)].iter().find(|p| !volume_present(p)) {
            report.postponed += 1;
            report.problems.push(Problem {
                path: missing.display().to_string(),
                error: "disco no conectado; se revisará al volver a abrir la biblioteca con el disco conectado".into(),
            });
            continue;
        }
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
            // Completa solo si el hash ya está en el diario (se registra antes de renombrar) y
            // el destino lo tiene; si no, se descarta el parcial y el ítem pendiente.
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
            // Si el origen sigue existiendo, queda en su lugar (nada se pierde). Si ya no
            // existe, la eliminación llegó a hacerse: solo se da por buena si la copia de la
            // biblioteca está en el disco con el hash del diario; si no, es una alerta grave y
            // no se toca nada (revisión, hallazgo 2).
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
        "generate" => !fs.exists(&dst),
        "remove_source" => {
            // Devuelto solo si el origen está completo; un parcial propio se descarta.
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
