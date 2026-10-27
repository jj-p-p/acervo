//! Ajuste de fecha de ítems de la biblioteca (ADR-0006): sumar o restar un desfase (reloj de
//! la cámara mal configurado) o fijar una fecha (ítems sin fecha). Renombra el archivo, sus
//! compañeros y sus `.xmp` según ADR-0003, con diario (lote `adjust`, deshacible con
//! `execute::undo_batch`), y registra la fecha en el `.xmp`. El original nunca se modifica.
//!
//! Todos los renombres de un ítem quedan `pending` hasta que la base se actualiza en la
//! misma transacción que los marca `done`; si algo se interrumpe, la recuperación los
//! revierte.

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{category_from_str, category_str, fmt_capture, now_iso, parse_capture, rel_stem, Error, Result};
use crate::execute::Problem;
use crate::library::{checked_rel, Library};
use crate::model::{Category, DateTime};
use crate::platform::FsOps;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DateAdjustment {
    Shift { seconds: i64 },
    /// "AAAA-MM-DD hh:mm:ss"
    Set { date: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustReport {
    pub batch_id: i64,
    pub renamed: u64,
    pub problems: Vec<Problem>,
}

/// Raíz de nombre para una fecha (ADR-0003): `AAAA-MM-DD hh.mm.ss`.
pub fn base_stem(dt: &DateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}.{:02}.{:02}",
        dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
    )
}

/// Carpeta para una fecha y categoría.
pub fn dated_dir(dt: &DateTime, category: Category) -> String {
    let ym = format!("{:04}/{:02}", dt.year, dt.month);
    match category {
        Category::Screenshot => format!("Capturas/{ym}"),
        _ => ym,
    }
}

/// Primera raíz libre `dir/base`, `dir/base_2`, `dir/base_3`… (sin distinguir mayúsculas).
pub fn allocate_stem(dir: &str, base: &str, taken: &HashSet<String>) -> String {
    let first = format!("{dir}/{base}");
    if !taken.contains(&first.to_lowercase()) {
        return first;
    }
    (2u32..)
        .map(|n| format!("{dir}/{base}_{n}"))
        .find(|s| !taken.contains(&s.to_lowercase()))
        .expect("siempre hay un sufijo libre")
}

struct ItemState {
    id: i64,
    rel: String,
    capture: Option<String>,
    date_source: Option<String>,
    category: Category,
    companions: Vec<(i64, String)>,
}

/// Archivo a renombrar de un ítem.
struct FileMove {
    from: String,
    to: String,
    item: Option<i64>,
    companion: Option<i64>,
}

struct Pending {
    item: ItemState,
    new_dt: DateTime,
    new_category: Category,
    files: Vec<FileMove>,
}

fn load_item(lib: &Library, id: i64) -> Result<Option<ItemState>> {
    let conn = lib.db().conn();
    let row = conn
        .query_row(
            "SELECT rel_path, capture, date_source, category FROM items WHERE id = ?1 AND pending = 0",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((rel, capture, date_source, category)) = row else { return Ok(None) };
    let mut stmt = conn.prepare("SELECT id, rel_path FROM companions WHERE item_id = ?1 AND pending = 0 ORDER BY id")?;
    let companions = stmt
        .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(ItemState {
        id,
        rel,
        capture,
        date_source,
        category: category_from_str(&category).unwrap_or(Category::Undated),
        companions,
    }))
}

fn new_date(item: &ItemState, adj: &DateAdjustment) -> std::result::Result<DateTime, String> {
    let dt = match adj {
        DateAdjustment::Shift { seconds } => {
            let current = item
                .capture
                .as_deref()
                .and_then(parse_capture)
                .ok_or("no tiene fecha; usa una fecha fija")?;
            DateTime::from_unix(current.to_unix().checked_add(*seconds).ok_or("desfase fuera de rango")?)
        }
        DateAdjustment::Set { date } => parse_capture(date).ok_or("fecha inválida (se espera AAAA-MM-DD hh:mm:ss)")?,
    };
    if !(1900..=9999).contains(&dt.year) {
        return Err("la fecha resultante está fuera de rango".into());
    }
    Ok(dt)
}

/// Ajusta la fecha de los ítems indicados.
pub fn adjust_dates(lib: &Library, ids: &[i64], adj: &DateAdjustment, fs: &dyn FsOps) -> Result<AdjustReport> {
    if let DateAdjustment::Set { date } = adj {
        if parse_capture(date).is_none() {
            return Err(Error::Invalid(format!("fecha inválida: {date} (se espera AAAA-MM-DD hh:mm:ss)")));
        }
    }
    let mut report = AdjustReport::default();
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(*id) {
            continue;
        }
        match load_item(lib, *id)? {
            Some(it) => items.push(it),
            None => report.problems.push(Problem { path: format!("ítem {id}"), error: "no existe".into() }),
        }
    }

    // Raíces ocupadas, liberando las de los ítems que se van a mover: un desfase puede
    // llevar un ítem al nombre que hoy ocupa otro del mismo ajuste.
    let mut taken = lib.index()?.taken_stems;
    for it in &items {
        taken.remove(&rel_stem(&it.rel).to_lowercase());
    }
    // Orden determinista: por fecha nueva y luego ruta actual.
    let mut planned: Vec<(ItemState, DateTime)> = Vec::new();
    for it in items {
        match new_date(&it, adj) {
            Ok(dt) => planned.push((it, dt)),
            Err(e) => report.problems.push(Problem { path: it.rel.clone(), error: e.to_string() }),
        }
    }
    planned.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.rel.cmp(&b.0.rel)));

    let mut pending: Vec<Pending> = Vec::new();
    for (it, dt) in planned {
        let new_category = if it.category == Category::Screenshot { Category::Screenshot } else { Category::Dated };
        let old_stem = rel_stem(&it.rel).to_string();
        let stem = allocate_stem(&dated_dir(&dt, new_category), &base_stem(&dt), &taken);
        taken.insert(stem.to_lowercase());
        let mut files = Vec::new();
        let suffix_of = |rel: &str| -> Option<String> {
            rel.get(..old_stem.len())
                .filter(|p| p.eq_ignore_ascii_case(&old_stem))
                .map(|_| rel[old_stem.len()..].to_string())
        };
        let main_suffix = suffix_of(&it.rel).unwrap_or_default();
        files.push(FileMove { from: it.rel.clone(), to: format!("{stem}{main_suffix}"), item: Some(it.id), companion: None });
        for (cid, crel) in &it.companions {
            // Un compañero siempre comparte la raíz de su ítem; si no (dato raro), se omite.
            if let Some(suffix) = suffix_of(crel) {
                files.push(FileMove { from: crel.clone(), to: format!("{stem}{suffix}"), item: None, companion: Some(*cid) });
            }
        }
        // `.xmp` propios que no son compañeros registrados.
        for suffix in [".xmp", ".acervo.xmp"] {
            let from = format!("{old_stem}{suffix}");
            let registered = files.iter().any(|f| f.from.eq_ignore_ascii_case(&from));
            if !registered && fs.exists(&lib.abs(&from)) {
                files.push(FileMove { from, to: format!("{stem}{suffix}"), item: None, companion: None });
            }
        }
        if files[0].from == files[0].to {
            // Misma ruta: solo cambia la fuente de la fecha.
            files.clear();
        }
        pending.push(Pending { item: it, new_dt: dt, new_category, files });
    }

    let batch = {
        let conn = lib.db().conn();
        conn.execute(
            "INSERT INTO batches (kind, state, started_at) VALUES ('adjust', 'running', ?1)",
            [now_iso()],
        )?;
        conn.last_insert_rowid()
    };
    report.batch_id = batch;

    // Ejecuta en rondas: un ítem se mueve cuando todos sus destinos están libres.
    let mut seq: i64 = 0;
    let mut remaining = pending;
    loop {
        let mut progressed = false;
        let mut next = Vec::new();
        for p in remaining {
            if p.files.iter().any(|f| fs.exists(&lib.abs(&f.to)) && !p.files.iter().any(|g| g.from.eq_ignore_ascii_case(&f.to))) {
                next.push(p);
                continue;
            }
            progressed = true;
            match apply_one(lib, fs, batch, &mut seq, &p) {
                Ok(()) => report.renamed += 1,
                Err(e) => report.problems.push(Problem { path: p.item.rel.clone(), error: e.to_string() }),
            }
        }
        if next.is_empty() {
            break;
        }
        if !progressed {
            for p in next {
                report.problems.push(Problem {
                    path: p.item.rel.clone(),
                    error: "el nombre destino está ocupado por otro archivo; no se cambió".into(),
                });
            }
            break;
        }
        remaining = next;
    }

    let state = if report.renamed == 0 && !report.problems.is_empty() { "failed" } else { "done" };
    lib.db().conn().execute(
        "UPDATE batches SET state = ?1, finished_at = ?2 WHERE id = ?3",
        params![state, now_iso(), batch],
    )?;
    Ok(report)
}

fn apply_one(lib: &Library, fs: &dyn FsOps, batch: i64, seq: &mut i64, p: &Pending) -> Result<()> {
    let before = serde_json::json!({
        "capture": p.item.capture,
        "date_source": p.item.date_source,
        "category": category_str(p.item.category),
    });
    let after = serde_json::json!({
        "capture": fmt_capture(&p.new_dt),
        "date_source": "manual",
        "category": category_str(p.new_category),
    });
    let data = serde_json::json!({ "before": before, "after": after }).to_string();
    for f in &p.files {
        checked_rel(&f.to)?;
    }

    // Diario: todos los renombres pendientes.
    let mut op_ids = Vec::new();
    {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        for f in &p.files {
            *seq += 1;
            let size = std::fs::metadata(lib.abs(&f.from)).map(|m| m.len()).unwrap_or(0);
            tx.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id, companion_id, data)
                 VALUES (?1, ?2, 'rename', ?3, ?4, ?5, ?6, 'pending', ?7, ?8, ?9)",
                params![
                    batch,
                    *seq,
                    f.from,
                    f.to,
                    size as i64,
                    vec![0u8; 32],
                    f.item,
                    f.companion,
                    if f.item.is_some() { Some(data.clone()) } else { None }
                ],
            )?;
            op_ids.push(tx.last_insert_rowid());
        }
        tx.commit()?;
    }

    // Disco, con reversión de lo hecho si algo falla.
    let mut done: Vec<&FileMove> = Vec::new();
    let mut failure = None;
    for f in &p.files {
        let to = lib.abs(&f.to);
        let r = to.parent().map(|d| fs.create_dir_all(d)).unwrap_or(Ok(())).and_then(|()| fs.rename_no_replace(&lib.abs(&f.from), &to));
        match r {
            Ok(()) => done.push(f),
            Err(e) => {
                failure = Some(Error::Io(e));
                break;
            }
        }
    }
    if let Some(err) = failure {
        for f in done.iter().rev() {
            let _ = fs.rename_no_replace(&lib.abs(&f.to), &lib.abs(&f.from));
        }
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        for id in &op_ids {
            tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![err.to_string(), id])?;
        }
        tx.commit()?;
        return Err(err);
    }

    // Base: ítem, compañeros y diario en una transacción.
    {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        for f in &p.files {
            if let Some(c) = f.companion {
                tx.execute("UPDATE companions SET rel_path = ?1 WHERE id = ?2", params![f.to, c])?;
            } else if let Some(i) = f.item {
                tx.execute("UPDATE items SET rel_path = ?1 WHERE id = ?2", params![f.to, i])?;
            }
        }
        tx.execute(
            "UPDATE items SET capture = ?1, date_source = 'manual', category = ?2 WHERE id = ?3",
            params![fmt_capture(&p.new_dt), category_str(p.new_category), p.item.id],
        )?;
        if p.files.is_empty() {
            // Sin renombre: igual queda en el diario para poder deshacer la fecha.
            *seq += 1;
            tx.execute(
                "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, item_id, data)
                 VALUES (?1, ?2, 'rename', ?3, ?3, 0, ?4, 'done', ?5, ?6)",
                params![batch, *seq, p.item.rel, vec![0u8; 32], p.item.id, data],
            )?;
        }
        for id in &op_ids {
            tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [id])?;
        }
        tx.commit()?;
    }
    if let Err(e) = crate::xmp::write_sidecar(lib, p.item.id) {
        // La fecha ya está en la base; el `.xmp` se reintenta en la próxima edición.
        return Err(Error::Invalid(format!("fecha cambiada, pero no se pudo escribir el .xmp: {e}")));
    }
    Ok(())
}

/// Vista previa de un ajuste para un ítem.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustPreview {
    pub id: i64,
    pub rel_path: String,
    pub current: Option<String>,
    pub new_capture: Option<String>,
    pub error: Option<String>,
}

/// Fecha actual y nueva de cada ítem, sin tocar nada.
pub fn preview(lib: &Library, ids: &[i64], adj: &DateAdjustment) -> Result<Vec<AdjustPreview>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(*id) {
            continue;
        }
        if let Some(it) = load_item(lib, *id)? {
            let r = new_date(&it, adj).map(|dt| fmt_capture(&dt));
            out.push(AdjustPreview {
                id: it.id,
                rel_path: it.rel.clone(),
                current: it.capture.clone(),
                new_capture: r.as_ref().ok().cloned(),
                error: r.err().map(|e| e.to_string()),
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_and_dirs_follow_adr_0003() {
        let dt = DateTime::new(2019, 3, 2, 8, 4, 7).unwrap();
        assert_eq!(base_stem(&dt), "2019-03-02 08.04.07");
        assert_eq!(dated_dir(&dt, Category::Dated), "2019/03");
        assert_eq!(dated_dir(&dt, Category::Undated), "2019/03");
        assert_eq!(dated_dir(&dt, Category::Screenshot), "Capturas/2019/03");
    }

    #[test]
    fn allocate_stem_skips_taken_case_insensitively() {
        let mut taken = HashSet::new();
        assert_eq!(allocate_stem("2019/03", "a", &taken), "2019/03/a");
        taken.insert("2019/03/a".to_string());
        taken.insert("2019/03/a_2".to_string());
        assert_eq!(allocate_stem("2019/03", "A", &taken), "2019/03/A_3");
    }

    #[test]
    fn adjustment_deserializes_from_the_ui_shape() {
        let s: DateAdjustment = serde_json::from_str(r#"{"kind":"shift","seconds":-3600}"#).unwrap();
        assert_eq!(s, DateAdjustment::Shift { seconds: -3600 });
        let s: DateAdjustment = serde_json::from_str(r#"{"kind":"set","date":"2019-03-12 18:42:07"}"#).unwrap();
        assert_eq!(s, DateAdjustment::Set { date: "2019-03-12 18:42:07".into() });
    }
}
