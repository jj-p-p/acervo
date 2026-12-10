//! Versions the app generates from a library item (ADR-0022): today, the
//! enhanced version of a video. The new file joins the original's family (ADR-0016)
//! with kind `enhanced` and the name `<raíz del maestro> (mejorada).mp4`, with the same
//! guarantees as an import (ADR-0007):
//!
//! 1. [`reserve`]: the journal records the `generate` operation as `pending` before touching
//!    the disk; the file is written as `<destination>.acervo-parcial`.
//! 2. [`commit`]: the partial is brought to the physical disk, its BLAKE3 is computed, the
//!    item (pending) and the family are recorded, it is renamed without replacing the destination and the
//!    journal is closed with the item visible in the same transaction.
//! 3. [`abandon`]: if anything fails, the own partial is deleted (through the safeguard) and the
//!    operation is left `failed`.
//!
//! Undoing the batch (`execute::undo_batch`) deletes the generated file only if its content
//! is still the one in the journal and the original it came from is still in place; the original
//! is never touched. A cut in the middle is resolved by `execute::recover`.

use std::collections::HashSet;
use std::path::PathBuf;

use rusqlite::{params, OptionalExtension};

use crate::db::{now_iso, rel_stem, Error, Result};
use crate::library::{checked_rel, remove_own_file, Library, OwnFile, PARTIAL_SUFFIX};
use crate::model::Hash32;
use crate::platform::FsOps;

/// Starts an enhancement batch (one job, with one or more videos). `sources` are the paths of
/// the originals, for the history.
pub fn begin_batch(lib: &Library, sources: &[String]) -> Result<i64> {
    let conn = lib.db().conn();
    conn.execute(
        "INSERT INTO batches (kind, state, sources, started_at) VALUES ('enhance', 'running', ?1, ?2)",
        params![serde_json::to_string(sources).unwrap_or_else(|_| "[]".into()), now_iso()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Closes the batch: `done` if it generated something, `failed` if not.
pub fn finish_batch(lib: &Library, batch: i64) -> Result<()> {
    let conn = lib.db().conn();
    let done: i64 = conn.query_row("SELECT COUNT(*) FROM ops WHERE batch_id = ?1 AND state = 'done'", [batch], |r| r.get(0))?;
    conn.execute(
        "UPDATE batches SET state = ?1, finished_at = ?2 WHERE id = ?3",
        params![if done > 0 { "done" } else { "failed" }, now_iso(), batch],
    )?;
    Ok(())
}

/// Place reserved for a generated file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub batch: i64,
    pub op_id: i64,
    pub source_item: i64,
    /// Destination relative to the library.
    pub rel: String,
    /// Where the file must be written: `<destination>.acervo-parcial`.
    pub partial: PathBuf,
}

/// What is known about the generated file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GeneratedMeta {
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
}

fn partial_of(lib: &Library, rel: &str) -> PathBuf {
    let mut p = lib.abs(rel).into_os_string();
    p.push(PARTIAL_SUFFIX);
    PathBuf::from(p)
}

/// Stem of the master of the item's family (or the item's own if it has no family).
fn master_stem(lib: &Library, item: i64) -> Result<(String, String)> {
    let conn = lib.db().conn();
    let row: Option<(String, Option<i64>, String)> = conn
        .query_row("SELECT rel_path, family_id, kind FROM items WHERE id = ?1 AND pending = 0", [item], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let Some((rel, family, kind)) = row else {
        return Err(Error::Invalid(format!("no existe el ítem {item}")));
    };
    if kind != "video" {
        return Err(Error::Invalid("solo se pueden mejorar videos".into()));
    }
    let master: Option<String> = match family {
        Some(fid) => conn
            .query_row(
                "SELECT rel_path FROM items WHERE family_id = ?1 AND is_master = 1 AND pending = 0 ORDER BY id LIMIT 1",
                [fid],
                |r| r.get(0),
            )
            .optional()?,
        None => None,
    };
    let stem = rel_stem(master.as_deref().unwrap_or(&rel)).to_string();
    Ok((rel, stem))
}

/// Reserves the name of the generated file next to the original and records the operation in the
/// journal (`pending`). The caller writes the file to `partial` and then calls [`commit`]
/// or, if it fails, [`abandon`].
pub fn reserve(lib: &Library, fs: &dyn FsOps, batch: i64, source_item: i64) -> Result<Reservation> {
    let (source_rel, stem) = master_stem(lib, source_item)?;
    let mut taken: HashSet<String> = lib.index()?.taken_stems;
    {
        // Pending reservations of this or another batch do not have an item yet.
        let conn = lib.db().conn();
        let mut stmt = conn.prepare("SELECT dst FROM ops WHERE kind = 'generate' AND state = 'pending'")?;
        for dst in stmt.query_map([], |r| r.get::<_, String>(0))? {
            taken.insert(rel_stem(&dst?).to_lowercase());
        }
    }
    let rel = loop {
        let candidate = format!("{}.mp4", crate::enhance::enhanced_stem(&stem, &taken));
        let abs = lib.abs(&candidate);
        if fs.exists(&abs) || fs.exists(&partial_of(lib, &candidate)) {
            // A file the database does not know: it is never overwritten.
            taken.insert(rel_stem(&candidate).to_lowercase());
            continue;
        }
        break candidate;
    };
    checked_rel(&rel)?;
    let src = lib.abs(&source_rel).display().to_string();
    let data = serde_json::json!({ "source_item": source_item }).to_string();
    let op_id = {
        let conn = lib.db().conn();
        let seq: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) + 1 FROM ops WHERE batch_id = ?1", [batch], |r| r.get(0))?;
        conn.execute(
            "INSERT INTO ops (batch_id, seq, kind, src, dst, size, hash, state, data)
             VALUES (?1, ?2, 'generate', ?3, ?4, 0, ?5, 'pending', ?6)",
            params![batch, seq, src, rel, vec![0u8; 32], data],
        )?;
        conn.last_insert_rowid()
    };
    let partial = partial_of(lib, &rel);
    if let Some(parent) = partial.parent() {
        fs.create_dir_all(parent)?;
    }
    Ok(Reservation { batch, op_id, source_item, rel, partial })
}

/// Incorporates the generated file: verifies and records the partial, renames it to the destination without
/// replacing and leaves the item visible in the original's family. Returns the item id.
/// If it fails, it undoes its own work (like [`abandon`]) and returns the error.
pub fn commit(lib: &Library, fs: &dyn FsOps, res: &Reservation, meta: GeneratedMeta) -> Result<i64> {
    match commit_inner(lib, fs, res, meta) {
        Ok(id) => Ok(id),
        Err(e) => {
            let _ = abandon(lib, fs, res, &e.to_string());
            Err(e)
        }
    }
}

fn commit_inner(lib: &Library, fs: &dyn FsOps, res: &Reservation, meta: GeneratedMeta) -> Result<i64> {
    fs.flush_file(&res.partial)?;
    let size = std::fs::metadata(&res.partial)?.len();
    if size == 0 {
        return Err(Error::Invalid("el archivo generado está vacío".into()));
    }
    let hash = fs.hash_file_uncached(&res.partial)?;
    let name = res.rel.rsplit('/').next().unwrap_or(&res.rel).to_string();
    let item = {
        let mut conn = lib.db().conn();
        let tx = conn.transaction()?;
        let family: Option<Option<i64>> =
            tx.query_row("SELECT family_id FROM items WHERE id = ?1 AND pending = 0", [res.source_item], |r| r.get(0)).optional()?;
        let Some(family) = family else {
            return Err(Error::Invalid("el original ya no está en la biblioteca".into()));
        };
        let (fid, created) = match family {
            Some(fid) => (fid, None),
            None => {
                let fid: i64 = tx.query_row("SELECT COALESCE(MAX(family_id), 0) + 1 FROM items", [], |r| r.get(0))?;
                tx.execute("UPDATE items SET family_id = ?1, is_master = 1 WHERE id = ?2", params![fid, res.source_item])?;
                (fid, Some(fid))
            }
        };
        let original: String = tx.query_row("SELECT src FROM ops WHERE id = ?1", [res.op_id], |r| r.get(0))?;
        tx.execute(
            "INSERT INTO items (rel_path, hash, size, kind, format, category, capture, date_source, make, model, serial,
                lens, software, width, height, orientation, duration_ms, lat, lon, city, region, country, country_code,
                rating, favorite, description, original_path, original_name, batch_id, added_at, exif_capture,
                exif_subsec, faces_state, thumb_state, family_id, version_kind, is_master, pending)
             SELECT ?1, ?2, ?3, 'video', 'mp4', category, capture, date_source, make, model, serial,
                lens, software, ?4, ?5, NULL, ?6, lat, lon, city, region, country, country_code,
                rating, favorite, description, ?7, ?8, ?9, ?10, exif_capture,
                exif_subsec, 1, 0, ?11, 'enhanced', 0, 1
             FROM items WHERE id = ?12",
            params![
                res.rel,
                hash.0.to_vec(),
                size as i64,
                meta.width,
                meta.height,
                meta.duration_ms as i64,
                original,
                name,
                res.batch,
                now_iso(),
                fid,
                res.source_item
            ],
        )?;
        let item = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO item_tags (item_id, tag_id) SELECT ?1, tag_id FROM item_tags WHERE item_id = ?2",
            params![item, res.source_item],
        )?;
        let data = serde_json::json!({ "source_item": res.source_item, "created_family": created }).to_string();
        tx.execute(
            "UPDATE ops SET size = ?1, hash = ?2, item_id = ?3, data = ?4 WHERE id = ?5 AND state = 'pending'",
            params![size as i64, hash.0.to_vec(), item, data, res.op_id],
        )?;
        tx.commit()?;
        item
    };
    let dst = lib.abs(&res.rel);
    fs.rename_no_replace(&res.partial, &dst)?;
    if let Some(parent) = dst.parent() {
        fs.flush_dir(parent)?;
    }
    let mut conn = lib.db().conn();
    let tx = conn.transaction()?;
    tx.execute("UPDATE ops SET state = 'done' WHERE id = ?1", [res.op_id])?;
    tx.execute("UPDATE items SET pending = 0 WHERE id = ?1", [item])?;
    tx.commit()?;
    Ok(item)
}

/// Abandons a reservation: deletes the own partial if it remains (through the safeguard), marks the
/// operation as failed and removes the pending item and the family that may have been created.
pub fn abandon(lib: &Library, fs: &dyn FsOps, res: &Reservation, error: &str) -> Result<()> {
    if fs.exists(&lib.abs(&res.rel)) {
        // The rename did happen and the database failed: the operation is left pending and
        // recovery completes it (if the content is the one in the journal) on reopening.
        return Ok(());
    }
    if fs.exists(&res.partial) {
        remove_own_file(lib, fs, res.batch, &res.rel, OwnFile::Partial)?;
    }
    let mut conn = lib.db().conn();
    let tx = conn.transaction()?;
    let row: Option<(Option<i64>, Option<String>)> = tx
        .query_row("SELECT item_id, data FROM ops WHERE id = ?1 AND state = 'pending'", [res.op_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if let Some((item, data)) = row {
        tx.execute("UPDATE ops SET state = 'failed', error = ?1 WHERE id = ?2", params![error, res.op_id])?;
        if let Some(item) = item {
            tx.execute("DELETE FROM items WHERE id = ?1 AND pending = 1", [item])?;
        }
        unlink_family(&tx, data.as_deref())?;
    }
    tx.commit()?;
    Ok(())
}

/// If the operation created the original's family and no other version remains in it, the
/// original goes back to having no family (as before generating).
pub(crate) fn unlink_family(tx: &rusqlite::Transaction<'_>, data: Option<&str>) -> Result<()> {
    let Some(v) = data.and_then(|d| serde_json::from_str::<serde_json::Value>(d).ok()) else { return Ok(()) };
    let (Some(fid), Some(source)) = (v["created_family"].as_i64(), v["source_item"].as_i64()) else { return Ok(()) };
    let others: i64 = tx.query_row("SELECT COUNT(*) FROM items WHERE family_id = ?1 AND id != ?2", params![fid, source], |r| r.get(0))?;
    if others == 0 {
        tx.execute("UPDATE items SET family_id = NULL WHERE id = ?1 AND family_id = ?2", params![source, fid])?;
    }
    Ok(())
}

/// `true` if the hash is that of an operation still without a verified file.
pub(crate) fn unhashed(h: &Hash32) -> bool {
    h.0 == [0u8; 32]
}
