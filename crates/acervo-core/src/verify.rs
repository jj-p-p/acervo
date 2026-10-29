//! Verificar biblioteca (ADR-0019): relee del disco cada archivo de la biblioteca (ítems y
//! compañeros) y compara su BLAKE3 con el de la base. Solo lee: nunca modifica, mueve ni
//! elimina nada, ni en el disco ni en la base.
//!
//! Lee de a un archivo, en el orden de las rutas (lectura secuencial, lo mejor para un disco
//! mecánico) y sin la caché del sistema, para que el resultado refleje lo que hay en el disco.
//! La pausa y la cancelación se respetan entre archivos (ADR-0017).

use rusqlite::params;
use serde::Serialize;

use crate::db::{blob_hash, Result};
use crate::library::Library;
use crate::model::{Cancel, Hash32, Progress};
use crate::platform::FsOps;

/// Qué le pasa a un archivo de la biblioteca.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyIssue {
    /// No está en su ruta.
    Missing,
    /// Está, pero su contenido no es el que se importó.
    Mismatch,
    /// Está, pero no se pudo leer.
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyProblem {
    /// Ruta relativa a la biblioteca (separador `/`).
    pub rel_path: String,
    pub issue: VerifyIssue,
    /// Es un compañero (XML, XMP de cámara...) y no un medio.
    pub companion: bool,
    /// Detalle del error de lectura, si lo hubo.
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    /// Archivos que había que verificar.
    pub total: u64,
    /// Archivos revisados (todos salvo que se cancele).
    pub checked: u64,
    /// Revisados que coinciden con la base.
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
    // Lo pendiente (una importación a medias) todavía no es de la biblioteca.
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

/// Verifica la biblioteca. Mientras corre, ningún trabajo que modifique archivos puede
/// empezar (los resultados no se mezclan con una importación o un ajuste de fechas).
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
