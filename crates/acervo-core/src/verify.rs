//! Verify library (ADR-0019): rereads from disk every library file (items and
//! companions) and compares its BLAKE3 with the one in the database. Read-only: it never modifies, moves or
//! deletes anything, neither on disk nor in the database.
//!
//! Reads one file at a time, in path order (sequential read, best for a
//! mechanical disk) and without the system cache, so the result reflects what is on disk.
//! Pause and cancellation are honored between files (ADR-0017).

use rusqlite::params;
use serde::Serialize;

use crate::db::{blob_hash, Result};
use crate::library::Library;
use crate::model::{Cancel, Hash32, Progress};
use crate::platform::FsOps;

/// What happens to a library file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyIssue {
    /// It is not at its path.
    Missing,
    /// It is there, but its content is not what was imported.
    Mismatch,
    /// It is there, but it could not be read.
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyProblem {
    /// Ruta relativa a la biblioteca (separador `/`).
    pub rel_path: String,
    pub issue: VerifyIssue,
    /// It is a companion (XML, camera XMP...) and not a media file.
    pub companion: bool,
    /// Read error detail, if there was one.
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    /// Files that had to be verified.
    pub total: u64,
    /// Files checked (all unless cancelled).
    pub checked: u64,
    /// Checked files that match the database.
    pub ok: u64,
    pub bytes: u64,
    pub problems: Vec<VerifyProblem>,
    pub cancelled: bool,
}

struct Entry {
    rel: String,
    hash: Hash32,
    size: u64,
    companion: bool,
}

fn entries(lib: &Library) -> Result<Vec<Entry>> {
    let conn = lib.db().conn();
    // Pending items (a half-finished import) do not belong to the library yet.
    let mut st = conn.prepare(
        "SELECT rel_path, hash, size, 0 FROM items WHERE pending = 0
         UNION ALL
         SELECT rel_path, hash, size, 1 FROM companions WHERE pending = 0
         ORDER BY 1 COLLATE NOCASE",
    )?;
    let rows = st.query_map(params![], |r| {
        Ok(Entry {
            rel: r.get(0)?,
            hash: blob_hash(r.get(1)?),
            size: r.get::<_, i64>(2)?.max(0) as u64,
            companion: r.get::<_, i64>(3)? != 0,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Verifies the library. While it runs, no job that modifies files can
/// start (results are not mixed with an import or a date adjustment).
pub fn verify_library(lib: &Library, fs: &dyn FsOps, progress: &dyn Fn(Progress), cancel: &Cancel) -> Result<VerifyReport> {
    let _job = lib.begin_job("verificar la biblioteca")?;
    let list = entries(lib)?;
    let mut report = VerifyReport { total: list.len() as u64, ..Default::default() };
    let bytes_total: u64 = list.iter().map(|e| e.size).sum();
    cancel.info(&format!(
        "Verificar biblioteca: {} archivos, {} en total; solo lectura",
        report.total,
        crate::pipeline::human_bytes(bytes_total)
    ));
    progress(Progress { stage: "verify", done: 0, total: report.total, detail: None, bytes_done: 0, bytes_total });
    for e in &list {
        if !cancel.wait_if_paused() {
            report.cancelled = true;
            break;
        }
        let path = lib.abs(&e.rel);
        let problem = if !fs.exists(&path) {
            Some((VerifyIssue::Missing, None))
        } else {
            match fs.hash_file_uncached(&path) {
                Ok(h) if h == e.hash => None,
                Ok(_) => Some((VerifyIssue::Mismatch, None)),
                Err(err) => Some((VerifyIssue::Unreadable, Some(err.to_string()))),
            }
        };
        report.checked += 1;
        report.bytes += e.size;
        match problem {
            None => report.ok += 1,
            Some((issue, detail)) => {
                let what = match issue {
                    VerifyIssue::Missing => "falta".to_string(),
                    VerifyIssue::Mismatch => "su contenido no coincide con el importado".to_string(),
                    VerifyIssue::Unreadable => format!("no se pudo leer: {}", detail.as_deref().unwrap_or("")),
                };
                cancel.error(&format!("{}: {what}", e.rel));
                report.problems.push(VerifyProblem { rel_path: e.rel.clone(), issue, companion: e.companion, detail });
            }
        }
        progress(Progress {
            stage: "verify",
            done: report.checked,
            total: report.total,
            detail: Some(e.rel.clone()),
            bytes_done: report.bytes,
            bytes_total,
        });
    }
    cancel.info(&format!(
        "Verificación {}: {} de {} revisados, {} correctos, {} con problemas",
        if report.cancelled { "cancelada" } else { "terminada" },
        report.checked,
        report.total,
        report.ok,
        report.problems.len()
    ));
    Ok(report)
}
