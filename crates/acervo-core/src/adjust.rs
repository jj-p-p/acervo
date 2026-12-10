//! Date adjustment of library items (ADR-0006): add or subtract an offset (misconfigured camera
//! clock), set a date (items without a date) or take the date from the original
//! file name (WhatsApp copies and others left without a date). Renames the
//! file, its companions and its `.xmp` files per ADR-0003, with a journal (`adjust` batch, undoable
//! with `execute::undo_batch`), and records a manual date in the `.xmp`. The original is never
//! modified.
//!
//! All renames of an item stay `pending` until the database is updated in the
//! same transaction that marks them `done`; if anything is interrupted, recovery
//! reverts them.

use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{category_from_str, category_str, fmt_capture, now_iso, parse_capture, rel_stem, version_from_str, Error, Result};
use crate::execute::Problem;
use crate::library::{checked_rel, Library};
use crate::model::{Category, DateTime, VersionKind};
use crate::platform::FsOps;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DateAdjustment {
    Shift {
        seconds: i64,
    },
    /// "YYYY-MM-DD hh:mm:ss"
    Set {
        date: String,
    },
    /// The date carried by the original file name (`dates::from_filename`): with time if
    /// it has one, otherwise the day at 00:00:00. In a family the master's name rules.
    FromName,
}

impl DateAdjustment {
    /// The adjustment is computed once for the master and applied equally to its whole family.
    fn master_drives_family(&self) -> bool {
        matches!(self, DateAdjustment::FromName)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustReport {
    pub batch_id: i64,
    pub renamed: u64,
    pub problems: Vec<Problem>,
}

/// Name stem for a date (ADR-0003): `YYYY-MM-DD hh.mm.ss`.
pub fn base_stem(dt: &DateTime) -> String {
    format!("{:04}-{:02}-{:02} {:02}.{:02}.{:02}", dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second)
}

/// Folder for a date and category.
pub fn dated_dir(dt: &DateTime, category: Category) -> String {
    let ym = format!("{:04}/{:02}", dt.year, dt.month);
    match category {
        Category::Screenshot => format!("Capturas/{ym}"),
        _ => ym,
    }
}

/// First free stem `dir/base`, `dir/base_2`, `dir/base_3`... (case-insensitive).
pub fn allocate_stem(dir: &str, base: &str, taken: &HashSet<String>) -> String {
    let first = format!("{dir}/{base}");
    if !taken.contains(&first.to_lowercase()) {
        return first;
    }
    (2u32..).map(|n| format!("{dir}/{base}_{n}")).find(|s| !taken.contains(&s.to_lowercase())).expect("siempre hay un sufijo libre")
}

struct ItemState {
    id: i64,
    rel: String,
    capture: Option<String>,
    date_source: Option<String>,
    original_name: String,
    category: Category,
    companions: Vec<(i64, String)>,
    family_id: Option<i64>,
    is_master: bool,
    version_kind: Option<VersionKind>,
}

/// File to rename for an item.
struct FileMove {
    from: String,
    to: String,
    item: Option<i64>,
    companion: Option<i64>,
}

struct Pending {
    item: ItemState,
    new_dt: DateTime,
    new_source: &'static str,
    new_category: Category,
    files: Vec<FileMove>,
}

/// Label of an extra version in its name (ADR-0016).
pub fn version_label(kind: Option<VersionKind>) -> &'static str {
    match kind {
        Some(VersionKind::Raw) => "raw",
        Some(VersionKind::CameraJpeg) => "jpg",
        Some(VersionKind::Export) => "export",
        Some(VersionKind::Resized) => "reducida",
        Some(VersionKind::Enhanced) => crate::enhance::ENHANCED_LABEL,
        None => "version",
    }
}

/// Number of a version in its current name: `stem (label)` is 1, `stem (label n)` is n. A name
/// without a version label sorts after the numbered ones.
fn version_number(rel: &str) -> u32 {
    let stem = rel_stem(rel);
    let Some(inner) = stem.strip_suffix(')').and_then(|s| s.rfind(" (").map(|i| &s[i + 2..])) else {
        return u32::MAX;
    };
    match inner.rsplit_once(' ') {
        Some((_, n)) => n.parse().unwrap_or(1),
        None => 1,
    }
}

fn family_members(lib: &Library, fid: i64) -> Result<Vec<i64>> {
    let conn = lib.db().conn();
    let mut stmt = conn.prepare("SELECT id FROM items WHERE family_id = ?1 AND pending = 0 ORDER BY id")?;
    let rows = stmt.query_map([fid], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

/// Master of a family, if it is in the library.
fn family_master(lib: &Library, fid: i64) -> Result<Option<ItemState>> {
    for id in family_members(lib, fid)? {
        if let Some(it) = load_item(lib, id)? {
            if it.is_master {
                return Ok(Some(it));
            }
        }
    }
    Ok(None)
}

/// Renames of an item to `stem`: the file, its companions and its own `.xmp` files.
fn files_for(lib: &Library, fs: &dyn FsOps, it: &ItemState, stem: &str) -> Vec<FileMove> {
    let old_stem = rel_stem(&it.rel).to_string();
    let suffix_of = |rel: &str| -> Option<String> {
        rel.get(..old_stem.len()).filter(|p| p.eq_ignore_ascii_case(&old_stem)).map(|_| rel[old_stem.len()..].to_string())
    };
    let mut files = Vec::new();
    let main_suffix = suffix_of(&it.rel).unwrap_or_default();
    files.push(FileMove { from: it.rel.clone(), to: format!("{stem}{main_suffix}"), item: Some(it.id), companion: None });
    for (cid, crel) in &it.companions {
        // A companion always shares its item's stem; otherwise (odd data) it is skipped.
        if let Some(suffix) = suffix_of(crel) {
            files.push(FileMove { from: crel.clone(), to: format!("{stem}{suffix}"), item: None, companion: Some(*cid) });
        }
    }
    // Own `.xmp` files that are not registered companions.
    for suffix in [".xmp", ".acervo.xmp"] {
        let from = format!("{old_stem}{suffix}");
        let registered = files.iter().any(|f| f.from.eq_ignore_ascii_case(&from));
        if !registered && fs.exists(&lib.abs(&from)) {
            files.push(FileMove { from, to: format!("{stem}{suffix}"), item: None, companion: None });
        }
    }
    if files[0].from == files[0].to {
        // Same path: only the date source changes.
        files.clear();
    }
    files
}

fn load_item(lib: &Library, id: i64) -> Result<Option<ItemState>> {
    let conn = lib.db().conn();
    let row = conn
        .query_row(
            "SELECT rel_path, capture, date_source, category, family_id, is_master, version_kind, original_name
             FROM items WHERE id = ?1 AND pending = 0",
            [id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Option<String>>(6)?,
                    r.get::<_, String>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((rel, capture, date_source, category, family_id, is_master, version_kind, original_name)) = row else {
        return Ok(None);
    };
    let mut stmt = conn.prepare("SELECT id, rel_path FROM companions WHERE item_id = ?1 AND pending = 0 ORDER BY id")?;
    let companions = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(ItemState {
        id,
        rel,
        capture,
        date_source,
        original_name,
        category: category_from_str(&category).unwrap_or(Category::Undated),
        companions,
        family_id,
        is_master: is_master != 0,
        version_kind: version_kind.as_deref().and_then(version_from_str),
    }))
}

/// Source recorded after an offset or a fixed date.
const MANUAL: &str = "manual";

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// New date and the source it is recorded with.
type NewDate = (DateTime, &'static str);

/// New date of an item and the source it is recorded with.
fn new_date(item: &ItemState, adj: &DateAdjustment, now: i64) -> std::result::Result<NewDate, String> {
    let (dt, source) = match adj {
        DateAdjustment::Shift { seconds } => {
            let current = item.capture.as_deref().and_then(parse_capture).ok_or("no tiene fecha; usa una fecha fija")?;
            (DateTime::from_unix(current.to_unix().checked_add(*seconds).ok_or("desfase fuera de rango")?), MANUAL)
        }
        DateAdjustment::Set { date } => (parse_capture(date).ok_or("fecha inválida (se espera AAAA-MM-DD hh:mm:ss)")?, MANUAL),
        DateAdjustment::FromName => {
            let (dt, source) = crate::dates::from_filename(&item.original_name)
                .and_then(|n| n.resolved())
                .ok_or("el nombre original no trae una fecha válida")?;
            if !crate::dates::plausible(&dt, now) {
                return Err("la fecha del nombre original no es plausible (anterior a 1970 o futura)".into());
            }
            (dt, crate::db::date_source_str(source))
        }
    };
    if !(1900..=9999).contains(&dt.year) {
        return Err("la fecha resultante está fuera de rango".into());
    }
    Ok((dt, source))
}

/// Adjusts the date of the given items. An item with a version family (ADR-0016) drags
/// its whole family along: the versions are renamed together with the master's stem and their label.
pub fn adjust_dates(lib: &Library, ids: &[i64], adj: &DateAdjustment, fs: &dyn FsOps) -> Result<AdjustReport> {
    let _job = lib.begin_job("ajustar fechas")?;
    if let DateAdjustment::Set { date } = adj {
        if parse_capture(date).is_none() {
            return Err(Error::Invalid(format!("fecha inválida: {date} (se espera AAAA-MM-DD hh:mm:ss)")));
        }
    }
    let mut report = AdjustReport::default();
    let mut items = Vec::new();
    let mut seen = HashSet::new();
    let mut queue: Vec<i64> = ids.to_vec();
    while let Some(id) = queue.pop() {
        if !seen.insert(id) {
            continue;
        }
        match load_item(lib, id)? {
            Some(it) => {
                if let Some(fid) = it.family_id {
                    queue.extend(family_members(lib, fid)?);
                }
                items.push(it);
            }
            None => report.problems.push(Problem { path: format!("ítem {id}"), error: "no existe".into() }),
        }
    }
    items.sort_by_key(|it| it.id);

    // Occupied stems, freeing those of the items about to move: an offset can
    // take an item to the name another item of the same adjustment holds today.
    let mut taken = lib.index()?.taken_stems;
    for it in &items {
        taken.remove(&rel_stem(&it.rel).to_lowercase());
    }

    // Units: a whole family or a single item. The master goes first.
    let mut units: Vec<Vec<ItemState>> = Vec::new();
    let mut by_family: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
    for it in items {
        match it.family_id {
            Some(fid) => match by_family.get(&fid) {
                Some(&u) => units[u].push(it),
                None => {
                    by_family.insert(fid, units.len());
                    units.push(vec![it]);
                }
            },
            None => units.push(vec![it]),
        }
    }
    // Versions keep their current numbering: the import numbers them by quality, while ids
    // follow the order in which the copies finished.
    for u in &mut units {
        u.sort_by_key(|it| (!it.is_master, version_number(&it.rel), it.id));
    }

    // New dates; if a member does not accept the adjustment, the whole family stays as is. With
    // the date from the name, the master's applies to the whole family (extra versions usually
    // have a different name: `DSC1-Edit.jpg`).
    let now = now_unix();
    let mut planned: Vec<(Vec<(ItemState, NewDate)>, DateTime)> = Vec::new();
    'units: for u in units {
        let mut members = Vec::with_capacity(u.len());
        for (k, it) in u.iter().enumerate() {
            let r = if k > 0 && adj.master_drives_family() { Ok(members[0]) } else { new_date(it, adj, now) };
            match r {
                Ok(d) => members.push(d),
                Err(e) => {
                    for it in &u {
                        report.problems.push(Problem { path: it.rel.clone(), error: e.to_string() });
                    }
                    continue 'units;
                }
            }
        }
        let master_dt = members[0].0;
        planned.push((u.into_iter().zip(members).collect(), master_dt));
    }
    // Deterministic order: by the master's new date and then current path. With the date from the
    // name, those of the same day get `_2`, `_3`... in the order of their original name
    // (`-WA0015`, `-WA0016`...), not in the order of their current path.
    let by_name = matches!(adj, DateAdjustment::FromName);
    planned.sort_by(|a, b| {
        let (ma, mb) = (&a.0[0].0, &b.0[0].0);
        let names = if by_name { ma.original_name.to_lowercase().cmp(&mb.original_name.to_lowercase()) } else { std::cmp::Ordering::Equal };
        a.1.cmp(&b.1).then(names).then_with(|| ma.rel.cmp(&mb.rel))
    });

    let mut pending: Vec<Pending> = Vec::new();
    for (members, master_dt) in planned {
        let master = &members[0].0;
        let new_category = if master.category == Category::Screenshot { Category::Screenshot } else { Category::Dated };
        let dir = dated_dir(&master_dt, new_category);
        let stem = allocate_stem(&dir, &base_stem(&master_dt), &taken);
        taken.insert(stem.to_lowercase());
        let mut label_counts: std::collections::HashMap<&'static str, u32> = std::collections::HashMap::new();
        for (k, (it, (dt, new_source))) in members.into_iter().enumerate() {
            let member_stem = if k == 0 {
                stem.clone()
            } else {
                let label = version_label(it.version_kind);
                loop {
                    let n = label_counts.entry(label).or_insert(0);
                    *n += 1;
                    let candidate = if *n == 1 { format!("{stem} ({label})") } else { format!("{stem} ({label} {n})") };
                    if !taken.contains(&candidate.to_lowercase()) {
                        break candidate;
                    }
                }
            };
            taken.insert(member_stem.to_lowercase());
            let files = files_for(lib, fs, &it, &member_stem);
            pending.push(Pending { item: it, new_dt: dt, new_source, new_category, files });
        }
    }

    let batch = {
        let conn = lib.db().conn();
        conn.execute("INSERT INTO batches (kind, state, started_at) VALUES ('adjust', 'running', ?1)", [now_iso()])?;
        conn.last_insert_rowid()
    };
    report.batch_id = batch;

    // Runs in rounds: an item moves when all its destinations are free.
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
    lib.db().conn().execute("UPDATE batches SET state = ?1, finished_at = ?2 WHERE id = ?3", params![state, now_iso(), batch])?;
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
        "date_source": p.new_source,
        "category": category_str(p.new_category),
    });
    let data = serde_json::json!({ "before": before, "after": after }).to_string();
    for f in &p.files {
        checked_rel(&f.to)?;
    }

    // Journal: all pending renames.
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

    // Disk, rolling back what was done if something fails.
    let mut done: Vec<usize> = Vec::new();
    let mut failure = None;
    for (k, f) in p.files.iter().enumerate() {
        let to = lib.abs(&f.to);
        let r = to.parent().map(|d| fs.create_dir_all(d)).unwrap_or(Ok(())).and_then(|()| fs.rename_no_replace(&lib.abs(&f.from), &to));
        match r {
            Ok(()) => done.push(k),
            Err(e) => {
                failure = Some(Error::Io(e));
                break;
            }
        }
    }
    if let Some(err) = failure {
        // What could not be returned to its previous name stays with the new name: the database
        // now points there and its operation is marked done (undoable), so the file
        // never ends up unregistered (independent review, finding 11).
        let mut stuck: Vec<usize> = Vec::new();
        for &k in done.iter().rev() {
            let f = &p.files[k];
            if fs.rename_no_replace(&lib.abs(&f.to), &lib.abs(&f.from)).is_err() {
                stuck.push(k);
            }
        }
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        for (k, id) in op_ids.iter().enumerate() {
            if stuck.contains(&k) {
                let f = &p.files[k];
                if let Some(c) = f.companion {
                    tx.execute("UPDATE companions SET rel_path = ?1 WHERE id = ?2", params![f.to, c])?;
                } else if let Some(i) = f.item {
                    tx.execute("UPDATE items SET rel_path = ?1 WHERE id = ?2", params![f.to, i])?;
                }
                tx.execute(
                    "UPDATE ops SET state = 'done', error = ?1 WHERE id = ?2",
                    params![format!("no se pudo revertir tras: {err}; quedó con el nombre nuevo"), id],
                )?;
            } else {
                tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![err.to_string(), id])?;
            }
        }
        tx.commit()?;
        return Err(err);
    }

    // Database: item, companions and journal in one transaction.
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
            "UPDATE items SET capture = ?1, date_source = ?2, category = ?3 WHERE id = ?4",
            params![fmt_capture(&p.new_dt), p.new_source, category_str(p.new_category), p.item.id],
        )?;
        if p.files.is_empty() {
            // No rename: it still goes in the journal so the date can be undone.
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
    for f in &p.files {
        if let Some((dir, _)) = f.from.rsplit_once('/') {
            crate::library::prune_empty_dirs(lib, dir);
        }
    }
    if let Err(e) = crate::xmp::write_sidecar(lib, p.item.id) {
        // The date is already in the database; the `.xmp` is retried on the next edit.
        return Err(Error::Invalid(format!("fecha cambiada, pero no se pudo escribir el .xmp: {e}")));
    }
    Ok(())
}

/// Preview of an adjustment for an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdjustPreview {
    pub id: i64,
    pub rel_path: String,
    pub current: Option<String>,
    pub new_capture: Option<String>,
    pub error: Option<String>,
}

/// Current and new date of each item, touching nothing.
pub fn preview(lib: &Library, ids: &[i64], adj: &DateAdjustment) -> Result<Vec<AdjustPreview>> {
    let now = now_unix();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in ids {
        if !seen.insert(*id) {
            continue;
        }
        if let Some(it) = load_item(lib, *id)? {
            // With the date from the name, an extra version takes its master's, just as when
            // applying the adjustment.
            let source = match (adj.master_drives_family(), it.family_id, it.is_master) {
                (true, Some(fid), false) => family_master(lib, fid)?,
                _ => None,
            };
            let r = new_date(source.as_ref().unwrap_or(&it), adj, now).map(|(dt, _)| fmt_capture(&dt));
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
    fn version_number_reads_the_label_suffix() {
        assert_eq!(version_number("2020/05/2020-05-01 10.00.00 (export).jpg"), 1);
        assert_eq!(version_number("2020/05/2020-05-01 10.00.00 (export 2).jpg"), 2);
        assert_eq!(version_number("2020/05/2020-05-01 10.00.00 (export 10).jpg"), 10);
        assert_eq!(version_number("2020/05/2020-05-01 10.00.00 (mejorada).jpg"), 1);
        assert_eq!(version_number("2020/05/2020-05-01 10.00.00 (mejorada 3).jpg"), 3);
        assert_eq!(version_number("2020/05/2020-05-01 10.00.00.jpg"), u32::MAX);
        assert_eq!(version_number("Sin fecha/DSC1-Edit.jpg"), u32::MAX);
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
    fn adjustment_deserializes_from_the_ui_shape_including_from_name() {
        let s: DateAdjustment = serde_json::from_str(r#"{"kind":"from_name"}"#).unwrap();
        assert_eq!(s, DateAdjustment::FromName);
        let s: DateAdjustment = serde_json::from_str(r#"{"kind":"shift","seconds":-3600}"#).unwrap();
        assert_eq!(s, DateAdjustment::Shift { seconds: -3600 });
        let s: DateAdjustment = serde_json::from_str(r#"{"kind":"set","date":"2019-03-12 18:42:07"}"#).unwrap();
        assert_eq!(s, DateAdjustment::Set { date: "2019-03-12 18:42:07".into() });
    }
}
