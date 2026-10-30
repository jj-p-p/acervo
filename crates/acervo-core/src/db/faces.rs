//! Personas y caras en la base (ADR-0010). La matemática (detección, vectores,
//! agrupamiento) vive en `crate::faces`; aquí solo se guarda y se consulta.
//!
//! Las funciones que cambian a quién pertenece una cara devuelven los ítems afectados,
//! para que quien llama reescriba sus `.xmp` (personas en `Iptc4xmpExt:PersonInImage`).

use rusqlite::{params, params_from_iter, OptionalExtension, Transaction};
use serde::Serialize;

use super::{blob_hash, kind_from_str, now_iso, Db, Error, Result};
use crate::faces::FoundFace;
use crate::model::{Hash32, MediaKind};

/// Cara nueva detectada en un ítem. Coordenadas normalizadas 0-1 sobre la imagen orientada.
#[derive(Clone, Debug, PartialEq)]
pub struct NewFace {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub score: f32,
    /// 5 puntos (x, y) normalizados.
    pub landmarks: [f32; 10],
    /// Vector de 128 valores normalizado.
    pub embedding: Vec<f32>,
    /// Instante del fotograma (ms) si la cara salió de un video (ADR-0020).
    pub frame_ms: Option<u64>,
}

impl NewFace {
    /// Cara para guardar a partir de una detección. Caja y puntos ya vienen normalizados.
    pub fn from_found(f: &FoundFace, frame_ms: Option<u64>) -> Self {
        let mut landmarks = [0f32; 10];
        for (k, p) in f.landmarks.iter().enumerate() {
            landmarks[2 * k] = p[0];
            landmarks[2 * k + 1] = p[1];
        }
        Self {
            x: f.bbox[0],
            y: f.bbox[1],
            w: f.bbox[2],
            h: f.bbox[3],
            score: f.detection.score,
            landmarks,
            embedding: f.embedding.clone(),
            frame_ms,
        }
    }
}

/// Cara para el agrupamiento.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceRow {
    pub id: i64,
    pub item_id: i64,
    pub embedding: Vec<f32>,
    pub person_id: Option<i64>,
    pub cluster_id: Option<i64>,
    pub dismissed: bool,
    /// Asignada por el trabajador, no confirmada por el usuario.
    pub auto_assigned: bool,
}

/// Datos para recortar una cara (protocolo `acervo://face/<id>`).
#[derive(Clone, Debug, PartialEq)]
pub struct FaceInfo {
    pub id: i64,
    pub item_id: i64,
    pub rel_path: String,
    pub hash: Hash32,
    pub kind: MediaKind,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Instante del fotograma si la cara es de un video.
    pub frame_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Person {
    pub id: i64,
    pub name: String,
    pub face_count: u64,
    pub cover_face_id: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FaceRef {
    pub id: i64,
    pub item_id: i64,
    pub score: f64,
    /// Instante del fotograma si la cara es de un video (la interfaz lo marca).
    pub frame_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Cluster {
    pub id: i64,
    pub size: u64,
    pub faces: Vec<FaceRef>,
}

/// A quién se asigna un grupo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PersonTarget {
    Existing(i64),
    /// Persona nueva con ese nombre; si ya existe una con el mismo nombre se usa esa.
    New(String),
}

/// Resultado de [`Db::replace_faces`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replaced {
    /// Ids de las caras nuevas, en el orden dado.
    pub ids: Vec<i64>,
    /// Ids de las caras anteriores que se borraron (para limpiar recortes en caché).
    pub removed: Vec<i64>,
}

/// Clave de `settings` con la versión del detector con que se analizó la biblioteca.
pub const DETECTOR_SETTING: &str = "faces_detector_version";

/// Cara ya guardada, para emparejarla con las de una nueva búsqueda.
#[derive(Clone, Debug, PartialEq)]
pub struct OldFace {
    pub id: i64,
    pub bbox: [f32; 4],
    pub embedding: Vec<f32>,
    pub video: bool,
    pub person_id: Option<i64>,
    pub dismissed: bool,
    pub auto_assigned: bool,
}

/// Solape mínimo (IoU de cajas normalizadas) para considerar la misma cara de una foto.
pub const REMATCH_IOU: f32 = 0.4;
/// Similitud mínima para considerar la misma cara de un video (otro fotograma, otra caja).
pub const REMATCH_COSINE: f32 = 0.5;

fn box_iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let x1 = a[0].max(b[0]);
    let y1 = a[1].max(b[1]);
    let x2 = (a[0] + a[2]).min(b[0] + b[2]);
    let y2 = (a[1] + a[3]).min(b[1] + b[3]);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = a[2] * a[3] + b[2] * b[3] - inter;
    if union > 0.0 {
        inter / union
    } else {
        0.0
    }
}

/// Empareja caras anteriores con nuevas, uno a uno y de mejor a peor: en fotos por solape de
/// cajas (IoU ≥ [`REMATCH_IOU`]); en videos, donde la cara puede salir de otro fotograma,
/// por similitud de vectores (≥ [`REMATCH_COSINE`]). Devuelve `(índice anterior, índice nuevo)`.
pub fn match_old_faces(old: &[OldFace], new: &[NewFace]) -> Vec<(usize, usize)> {
    let mut cands: Vec<(f32, usize, usize)> = Vec::new();
    for (i, o) in old.iter().enumerate() {
        for (j, n) in new.iter().enumerate() {
            if o.video != n.frame_ms.is_some() {
                continue;
            }
            let score = if o.video {
                let s = crate::faces::cosine(&o.embedding, &n.embedding);
                if s < REMATCH_COSINE {
                    continue;
                }
                s
            } else {
                let s = box_iou(&o.bbox, &[n.x, n.y, n.w, n.h]);
                if s < REMATCH_IOU {
                    continue;
                }
                s
            };
            cands.push((score, i, j));
        }
    }
    cands.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let (mut used_old, mut used_new) = (vec![false; old.len()], vec![false; new.len()]);
    let mut out = Vec::new();
    for (_, i, j) in cands {
        if !used_old[i] && !used_new[j] {
            used_old[i] = true;
            used_new[j] = true;
            out.push((i, j));
        }
    }
    out.sort();
    out
}

/// Caras de muestra que se devuelven por grupo.
const CLUSTER_SAMPLE: i64 = 12;

pub fn embedding_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

pub fn blob_to_embedding(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn clean_name(name: &str) -> Result<String> {
    let n = name.trim();
    if n.is_empty() {
        return Err(Error::Invalid("el nombre no puede estar vacío".into()));
    }
    if n.chars().count() > 120 {
        return Err(Error::Invalid("el nombre es demasiado largo (máximo 120 caracteres)".into()));
    }
    Ok(n.to_string())
}

fn items_of_faces(tx: &Transaction<'_>, face_ids: &[i64]) -> Result<Vec<i64>> {
    if face_ids.is_empty() {
        return Ok(Vec::new());
    }
    let marks = vec!["?"; face_ids.len()].join(",");
    let mut stmt = tx.prepare(&format!(
        "SELECT DISTINCT item_id FROM faces WHERE id IN ({marks}) ORDER BY item_id"
    ))?;
    let rows = stmt.query_map(params_from_iter(face_ids), |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

fn person_exists(tx: &Transaction<'_>, id: i64) -> Result<()> {
    let found: Option<i64> =
        tx.query_row("SELECT id FROM people WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    found.map(|_| ()).ok_or_else(|| Error::Invalid(format!("no existe la persona {id}")))
}

fn find_or_create_person(tx: &Transaction<'_>, name: &str) -> Result<i64> {
    let name = clean_name(name)?;
    if let Some(id) = tx
        .query_row("SELECT id FROM people WHERE name = ?1", [&name], |r| r.get(0))
        .optional()?
    {
        return Ok(id);
    }
    tx.execute("INSERT INTO people (name, created_at) VALUES (?1, ?2)", params![name, now_iso()])?;
    Ok(tx.last_insert_rowid())
}

impl Db {
    /// Reemplaza las caras de un ítem y lo marca como procesado (`faces_state = 1`).
    /// Devuelve los ids de las caras nuevas, en el orden dado. Ver [`Db::replace_faces`].
    pub fn insert_faces(&self, item_id: i64, faces: &[NewFace]) -> Result<Vec<i64>> {
        Ok(self.replace_faces(item_id, faces)?.ids)
    }

    /// Reemplaza las caras de un ítem conservando lo que decidió el usuario (ADR-0020): cada
    /// cara anterior se empareja con la nueva que mejor le corresponde (ver
    /// [`match_old_faces`]) y la nueva hereda su persona, si estaba descartada y sus rechazos.
    /// Una cara con nombre que ya no se encuentra se conserva tal cual: volver a buscar caras
    /// nunca borra un nombre. Marca el ítem como procesado.
    pub fn replace_faces(&self, item_id: i64, faces: &[NewFace]) -> Result<Replaced> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute("UPDATE items SET faces_state = 1 WHERE id = ?1", [item_id])?;
        if n == 0 {
            return Err(Error::Invalid(format!("no existe el ítem {item_id}")));
        }
        let old: Vec<OldFace> = {
            let mut stmt = tx.prepare(
                "SELECT id, x, y, w, h, embedding, frame_ms, person_id, dismissed, auto_assigned
                 FROM faces WHERE item_id = ?1 ORDER BY id",
            )?;
            let rows = stmt.query_map([item_id], |r| {
                Ok(OldFace {
                    id: r.get(0)?,
                    bbox: [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?],
                    embedding: blob_to_embedding(&r.get::<_, Vec<u8>>(5)?),
                    video: r.get::<_, Option<i64>>(6)?.is_some(),
                    person_id: r.get(7)?,
                    dismissed: r.get::<_, i64>(8)? != 0,
                    auto_assigned: r.get::<_, i64>(9)? != 0,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let pairs = match_old_faces(&old, faces);
        let mut inherited: Vec<Option<&OldFace>> = vec![None; faces.len()];
        let mut matched = vec![false; old.len()];
        for &(o, nf) in &pairs {
            inherited[nf] = Some(&old[o]);
            matched[o] = true;
        }
        // Rechazos de las caras emparejadas, antes de borrarlas (se borran en cascada).
        let mut rejections: Vec<Vec<i64>> = vec![Vec::new(); faces.len()];
        {
            let mut stmt = tx.prepare("SELECT person_id FROM face_rejections WHERE face_id = ?1")?;
            for (nf, o) in inherited.iter().enumerate() {
                if let Some(o) = o {
                    rejections[nf] =
                        stmt.query_map([o.id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
                }
            }
        }
        let mut removed = Vec::new();
        for (o, m) in old.iter().zip(&matched) {
            if *m || o.person_id.is_none() {
                tx.execute("DELETE FROM faces WHERE id = ?1", [o.id])?;
                removed.push(o.id);
            }
        }
        let mut ids = Vec::with_capacity(faces.len());
        for (nf, f) in faces.iter().enumerate() {
            let lm: Vec<u8> = f.landmarks.iter().flat_map(|v| v.to_le_bytes()).collect();
            let from = inherited[nf];
            tx.execute(
                "INSERT INTO faces (item_id, x, y, w, h, score, landmarks, embedding, frame_ms,
                                    person_id, dismissed, auto_assigned)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    item_id,
                    f.x,
                    f.y,
                    f.w,
                    f.h,
                    f.score,
                    lm,
                    embedding_to_blob(&f.embedding),
                    f.frame_ms.map(|v| v.min(i64::MAX as u64) as i64),
                    from.and_then(|o| o.person_id),
                    from.is_some_and(|o| o.dismissed) as i64,
                    from.is_some_and(|o| o.auto_assigned) as i64,
                ],
            )?;
            let id = tx.last_insert_rowid();
            for p in &rejections[nf] {
                tx.execute(
                    "INSERT OR IGNORE INTO face_rejections (face_id, person_id) VALUES (?1, ?2)",
                    params![id, p],
                )?;
            }
            ids.push(id);
        }
        tx.commit()?;
        Ok(Replaced { ids, removed })
    }

    /// Si la biblioteca se analizó con un detector anterior a `version`, vuelve a encolar
    /// todos los ítems ya procesados y guarda la versión nueva. Una biblioteca sin la marca
    /// se analizó con la versión 1. Devuelve cuántos ítems volvieron a la cola.
    pub fn requeue_faces_for_detector(&self, version: i64) -> Result<u64> {
        let current: i64 = self.setting(DETECTOR_SETTING)?.and_then(|v| v.parse().ok()).unwrap_or(1);
        if current >= version {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let n = tx.execute("UPDATE items SET faces_state = 0 WHERE faces_state != 0", [])?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![DETECTOR_SETTING, version.to_string()],
        )?;
        tx.commit()?;
        Ok(n as u64)
    }

    /// Asigna automáticamente caras libres a personas (ADR-0020). Solo toca caras sin
    /// persona, no descartadas y sin rechazo para esa persona; quedan marcadas como
    /// automáticas. Devuelve los ítems afectados.
    pub fn faces_auto_assign(&self, pairs: &[(i64, i64)]) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let mut done = Vec::new();
        {
            let mut stmt = tx.prepare(
                "UPDATE faces SET person_id = ?1, suggested_person_id = NULL, auto_assigned = 1
                 WHERE id = ?2 AND person_id IS NULL AND dismissed = 0
                   AND NOT EXISTS (SELECT 1 FROM face_rejections WHERE face_id = ?2 AND person_id = ?1)",
            )?;
            for (face, person) in pairs {
                if stmt.execute(params![person, face])? > 0 {
                    done.push(*face);
                }
            }
        }
        let items = items_of_faces(&tx, &done)?;
        tx.commit()?;
        Ok(items)
    }

    /// Todas las caras con su vector, para agrupar y sugerir.
    pub fn faces_for_clustering(&self) -> Result<Vec<FaceRow>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, item_id, embedding, person_id, cluster_id, dismissed, auto_assigned FROM faces ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(FaceRow {
                id: r.get(0)?,
                item_id: r.get(1)?,
                embedding: blob_to_embedding(&r.get::<_, Vec<u8>>(2)?),
                person_id: r.get(3)?,
                cluster_id: r.get(4)?,
                dismissed: r.get::<_, i64>(5)? != 0,
                auto_assigned: r.get::<_, i64>(6)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Fija el grupo de cada cara indicada.
    pub fn set_clusters(&self, assignments: &[(i64, Option<i64>)]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare("UPDATE faces SET cluster_id = ?1 WHERE id = ?2")?;
            for (face, cluster) in assignments {
                stmt.execute(params![cluster, face])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Fija la persona sugerida de cada cara. Nunca sugiere una persona que el usuario
    /// rechazó para esa cara ni toca caras que ya tienen persona.
    pub fn set_suggestions(&self, suggestions: &[(i64, Option<i64>)]) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE faces SET suggested_person_id = ?1
                 WHERE id = ?2 AND person_id IS NULL
                   AND (?1 IS NULL OR NOT EXISTS (
                        SELECT 1 FROM face_rejections WHERE face_id = ?2 AND person_id = ?1))",
            )?;
            for (face, person) in suggestions {
                stmt.execute(params![person, face])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Grupos de caras sin persona, sin sugerencia y no descartadas, de mayor a menor. Las
    /// caras con sugerencia se resuelven desde la persona sugerida (ADR-0020): no se vuelve
    /// a preguntar "¿quién es?" por alguien que ya tiene nombre.
    pub fn face_clusters(&self, offset: u32, limit: u32) -> Result<(u64, Vec<Cluster>)> {
        let conn = self.conn();
        let total: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT cluster_id) FROM faces
             WHERE person_id IS NULL AND suggested_person_id IS NULL AND dismissed = 0
               AND cluster_id IS NOT NULL",
            [],
            |r| r.get(0),
        )?;
        let mut stmt = conn.prepare(
            "SELECT cluster_id, COUNT(*) AS n FROM faces
             WHERE person_id IS NULL AND suggested_person_id IS NULL AND dismissed = 0
               AND cluster_id IS NOT NULL
             GROUP BY cluster_id ORDER BY n DESC, cluster_id LIMIT ?1 OFFSET ?2",
        )?;
        let groups = stmt
            .query_map(params![limit, offset], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut sample = conn.prepare(
            "SELECT id, item_id, score, frame_ms FROM faces
             WHERE cluster_id = ?1 AND person_id IS NULL AND suggested_person_id IS NULL AND dismissed = 0
             ORDER BY score DESC, id LIMIT ?2",
        )?;
        let mut out = Vec::with_capacity(groups.len());
        for (id, n) in groups {
            let faces = sample
                .query_map(params![id, CLUSTER_SAMPLE], face_ref)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out.push(Cluster { id, size: n as u64, faces });
        }
        Ok((total as u64, out))
    }

    /// Asigna todas las caras libres de un grupo a una persona. Devuelve la persona y los
    /// ítems afectados.
    pub fn cluster_assign(&self, cluster_id: i64, target: &PersonTarget) -> Result<(i64, Vec<i64>)> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let person = match target {
            PersonTarget::Existing(id) => {
                person_exists(&tx, *id)?;
                *id
            }
            PersonTarget::New(name) => find_or_create_person(&tx, name)?,
        };
        let faces: Vec<i64> = {
            let mut stmt = tx.prepare(
                "SELECT id FROM faces
                 WHERE cluster_id = ?1 AND person_id IS NULL AND suggested_person_id IS NULL AND dismissed = 0",
            )?;
            let rows = stmt.query_map([cluster_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if faces.is_empty() {
            return Err(Error::Invalid(format!("el grupo {cluster_id} no tiene caras libres")));
        }
        tx.execute(
            "UPDATE faces SET person_id = ?1, suggested_person_id = NULL, auto_assigned = 0
             WHERE cluster_id = ?2 AND person_id IS NULL AND suggested_person_id IS NULL AND dismissed = 0",
            params![person, cluster_id],
        )?;
        let items = items_of_faces(&tx, &faces)?;
        tx.commit()?;
        Ok((person, items))
    }

    /// Oculta las caras libres de un grupo (no son caras de interés).
    pub fn cluster_dismiss(&self, cluster_id: i64) -> Result<()> {
        self.conn().execute(
            "UPDATE faces SET dismissed = 1, suggested_person_id = NULL
             WHERE cluster_id = ?1 AND person_id IS NULL AND suggested_person_id IS NULL",
            [cluster_id],
        )?;
        Ok(())
    }

    /// Personas con su cantidad de caras y la cara de mejor puntaje como portada.
    pub fn people_list(&self) -> Result<Vec<Person>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT p.id, p.name,
                    (SELECT COUNT(*) FROM faces f WHERE f.person_id = p.id) AS n,
                    (SELECT f.id FROM faces f WHERE f.person_id = p.id ORDER BY f.score DESC, f.id LIMIT 1)
             FROM people p ORDER BY n DESC, p.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Person {
                id: r.get(0)?,
                name: r.get(1)?,
                face_count: r.get::<_, i64>(2)? as u64,
                cover_face_id: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn person_create(&self, name: &str) -> Result<i64> {
        let name = clean_name(name)?;
        let conn = self.conn();
        conn.execute("INSERT INTO people (name, created_at) VALUES (?1, ?2)", params![name, now_iso()])
            .map_err(|e| unique_to_invalid(e, &name))?;
        Ok(conn.last_insert_rowid())
    }

    /// Renombra. Devuelve los ítems afectados (su `.xmp` lleva el nombre).
    pub fn person_rename(&self, id: i64, name: &str) -> Result<Vec<i64>> {
        let name = clean_name(name)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        person_exists(&tx, id)?;
        tx.execute("UPDATE people SET name = ?1 WHERE id = ?2", params![name, id])
            .map_err(|e| unique_to_invalid(e, &name))?;
        let items = person_items(&tx, id)?;
        tx.commit()?;
        Ok(items)
    }

    /// Pasa todas las caras y rechazos de `from` a `into` y elimina `from`.
    pub fn person_merge(&self, from: i64, into: i64) -> Result<Vec<i64>> {
        if from == into {
            return Err(Error::Invalid("no se puede fusionar una persona consigo misma".into()));
        }
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        person_exists(&tx, from)?;
        person_exists(&tx, into)?;
        let items = person_items(&tx, from)?;
        tx.execute("UPDATE faces SET person_id = ?1 WHERE person_id = ?2", params![into, from])?;
        tx.execute(
            "UPDATE faces SET suggested_person_id = ?1 WHERE suggested_person_id = ?2",
            params![into, from],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO face_rejections (face_id, person_id)
             SELECT face_id, ?1 FROM face_rejections WHERE person_id = ?2",
            params![into, from],
        )?;
        tx.execute("DELETE FROM people WHERE id = ?1", [from])?;
        tx.commit()?;
        Ok(items)
    }

    /// Elimina la persona; sus caras quedan sin persona.
    pub fn person_delete(&self, id: i64) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        person_exists(&tx, id)?;
        let items = person_items(&tx, id)?;
        tx.execute("DELETE FROM people WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(items)
    }

    pub fn person_faces(&self, id: i64, offset: u32, limit: u32) -> Result<(u64, Vec<FaceRef>)> {
        let conn = self.conn();
        let total: i64 =
            conn.query_row("SELECT COUNT(*) FROM faces WHERE person_id = ?1", [id], |r| r.get(0))?;
        let mut stmt = conn.prepare(
            "SELECT id, item_id, score, frame_ms FROM faces WHERE person_id = ?1
             ORDER BY score DESC, id LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(params![id, limit, offset], face_ref)?;
        Ok((total as u64, rows.collect::<rusqlite::Result<Vec<_>>>()?))
    }

    pub fn person_suggestions(&self, id: i64, limit: u32) -> Result<Vec<FaceRef>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT f.id, f.item_id, f.score, f.frame_ms FROM faces f
             WHERE f.suggested_person_id = ?1 AND f.person_id IS NULL AND f.dismissed = 0
               AND NOT EXISTS (SELECT 1 FROM face_rejections r WHERE r.face_id = f.id AND r.person_id = ?1)
             ORDER BY f.score DESC, f.id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![id, limit], face_ref)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Asigna caras a una persona (o se las quita con `None`).
    pub fn faces_assign(&self, face_ids: &[i64], person: Option<i64>) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if let Some(p) = person {
            person_exists(&tx, p)?;
        }
        {
            let mut stmt = tx.prepare(
                "UPDATE faces SET person_id = ?1, suggested_person_id = NULL, dismissed = 0, auto_assigned = 0
                 WHERE id = ?2",
            )?;
            for f in face_ids {
                stmt.execute(params![person, f])?;
            }
            if let Some(p) = person {
                // Asignar a mano anula un rechazo previo de esa misma persona.
                let mut un = tx.prepare("DELETE FROM face_rejections WHERE face_id = ?1 AND person_id = ?2")?;
                for f in face_ids {
                    un.execute(params![f, p])?;
                }
            }
        }
        let items = items_of_faces(&tx, face_ids)?;
        tx.commit()?;
        Ok(items)
    }

    /// "No es esta persona": registra el rechazo, quita la sugerencia y, si la cara estaba
    /// asignada a esa persona, la deja libre.
    pub fn faces_reject(&self, face_ids: &[i64], person: i64) -> Result<Vec<i64>> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        person_exists(&tx, person)?;
        {
            let mut ins =
                tx.prepare("INSERT OR IGNORE INTO face_rejections (face_id, person_id) VALUES (?1, ?2)")?;
            let mut free = tx.prepare(
                "UPDATE faces SET
                    auto_assigned = CASE WHEN person_id = ?2 THEN 0 ELSE auto_assigned END,
                    person_id = CASE WHEN person_id = ?2 THEN NULL ELSE person_id END,
                    suggested_person_id = CASE WHEN suggested_person_id = ?2 THEN NULL ELSE suggested_person_id END
                 WHERE id = ?1",
            )?;
            for f in face_ids {
                ins.execute(params![f, person])?;
                free.execute(params![f, person])?;
            }
        }
        let items = items_of_faces(&tx, face_ids)?;
        tx.commit()?;
        Ok(items)
    }

    /// Todos los rechazos `(cara, persona)`, de una vez (reagrupar consulta uno por cara y
    /// persona: con una consulta por par tardaba minutos en bibliotecas grandes).
    pub fn face_rejections(&self) -> Result<std::collections::HashSet<(i64, i64)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT face_id, person_id FROM face_rejections")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// `true` si el usuario dijo que esa cara no es esa persona.
    pub fn is_rejected(&self, face_id: i64, person_id: i64) -> Result<bool> {
        let found: Option<i64> = self
            .conn()
            .query_row(
                "SELECT 1 FROM face_rejections WHERE face_id = ?1 AND person_id = ?2",
                params![face_id, person_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    pub fn face_info(&self, face_id: i64) -> Result<Option<FaceInfo>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT f.id, f.item_id, i.rel_path, i.hash, i.kind, f.x, f.y, f.w, f.h, f.frame_ms
                 FROM faces f JOIN items i ON i.id = f.item_id WHERE f.id = ?1",
                [face_id],
                |r| {
                    Ok(FaceInfo {
                        id: r.get(0)?,
                        item_id: r.get(1)?,
                        rel_path: r.get(2)?,
                        hash: blob_hash(r.get(3)?),
                        kind: kind_from_str(&r.get::<_, String>(4)?).unwrap_or(MediaKind::Image),
                        x: r.get(5)?,
                        y: r.get(6)?,
                        w: r.get(7)?,
                        h: r.get(8)?,
                        frame_ms: r.get::<_, Option<i64>>(9)?.map(|v| v.max(0) as u64),
                    })
                },
            )
            .optional()?)
    }

    /// Nombres de las personas que aparecen en un ítem, ordenados.
    pub fn people_of_item(&self, item_id: i64) -> Result<Vec<String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT p.name FROM faces f JOIN people p ON p.id = f.person_id
             WHERE f.item_id = ?1 ORDER BY p.name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([item_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<String>>>()?)
    }
}

fn person_items(tx: &Transaction<'_>, person: i64) -> Result<Vec<i64>> {
    let mut stmt =
        tx.prepare("SELECT DISTINCT item_id FROM faces WHERE person_id = ?1 ORDER BY item_id")?;
    let rows = stmt.query_map([person], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<i64>>>()?)
}

fn face_ref(r: &rusqlite::Row<'_>) -> rusqlite::Result<FaceRef> {
    Ok(FaceRef {
        id: r.get(0)?,
        item_id: r.get(1)?,
        score: r.get(2)?,
        frame_ms: r.get::<_, Option<i64>>(3)?.map(|v| v.max(0) as u64),
    })
}

fn unique_to_invalid(e: rusqlite::Error, name: &str) -> Error {
    match e {
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::ConstraintViolation => {
            Error::Invalid(format!("ya existe una persona llamada \"{name}\""))
        }
        other => Error::Db(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with_items(n: usize) -> (Db, Vec<i64>) {
        let db = Db::open_in_memory().unwrap();
        let mut ids = Vec::new();
        {
            let conn = db.conn();
            for i in 0..n {
                conn.execute(
                    "INSERT INTO items (rel_path, hash, size, kind, format, category, original_path,
                                        original_name, added_at)
                     VALUES (?1, ?2, 1, 'image', 'jpeg', 'dated', 'x', 'x', 'now')",
                    params![format!("a/{i}.jpg"), vec![i as u8; 32]],
                )
                .unwrap();
                ids.push(conn.last_insert_rowid());
            }
        }
        (db, ids)
    }

    fn face(score: f32, e0: f32) -> NewFace {
        let mut embedding = vec![0.0; 128];
        embedding[0] = e0;
        NewFace { x: 0.1, y: 0.2, w: 0.3, h: 0.4, score, landmarks: [0.5; 10], embedding, frame_ms: None }
    }

    #[test]
    fn insert_faces_replaces_previous_and_marks_item_done() {
        let (db, items) = db_with_items(1);
        db.insert_faces(items[0], &[face(0.9, 1.0), face(0.8, 0.5)]).unwrap();
        let ids = db.insert_faces(items[0], &[face(0.95, 0.25)]).unwrap();
        let rows = db.faces_for_clustering().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, ids[0]);
        assert_eq!(rows[0].embedding.len(), 128);
        assert_eq!(rows[0].embedding[0], 0.25);
        assert_eq!(db.items_by_faces_state(1, 10).unwrap().len(), 1);
        assert!(matches!(db.insert_faces(9999, &[face(0.9, 1.0)]), Err(Error::Invalid(_))));
    }

    #[test]
    fn video_faces_keep_their_frame_time_everywhere() {
        let (db, items) = db_with_items(1);
        let mut v = face(0.9, 1.0);
        v.frame_ms = Some(12_345);
        let ids = db.insert_faces(items[0], &[v, face(0.8, 0.5)]).unwrap();
        assert_eq!(db.face_info(ids[0]).unwrap().unwrap().frame_ms, Some(12_345));
        assert_eq!(db.face_info(ids[1]).unwrap().unwrap().frame_ms, None);
        let p = db.person_create("Ana").unwrap();
        db.faces_assign(&ids, Some(p)).unwrap();
        let (_, refs) = db.person_faces(p, 0, 10).unwrap();
        let by_id: std::collections::HashMap<i64, Option<u64>> = refs.iter().map(|r| (r.id, r.frame_ms)).collect();
        assert_eq!(by_id[&ids[0]], Some(12_345));
        assert_eq!(by_id[&ids[1]], None);
    }

    #[test]
    fn new_face_from_a_detection_keeps_normalized_points() {
        use crate::faces::Detection;
        let lm = [[0.1, 0.2], [0.3, 0.4], [0.5, 0.6], [0.7, 0.8], [0.9, 0.95]];
        let found = FoundFace {
            detection: Detection { x: 100.0, y: 50.0, w: 40.0, h: 40.0, landmarks: [[100.0; 2]; 5], score: 0.93 },
            bbox: [0.25, 0.125, 0.1, 0.2],
            landmarks: lm,
            embedding: vec![0.5; 128],
        };
        let n = NewFace::from_found(&found, Some(7));
        assert_eq!((n.x, n.y, n.w, n.h, n.score), (0.25, 0.125, 0.1, 0.2, 0.93));
        assert_eq!(n.landmarks, [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9, 0.95], "sin volver a dividir");
        assert_eq!(n.frame_ms, Some(7));
        assert_eq!(n.embedding, found.embedding);
    }

    fn at(x: f32, e: usize) -> NewFace {
        let mut embedding = vec![0.0; 128];
        embedding[e] = 1.0;
        NewFace { x, y: 0.2, w: 0.1, h: 0.1, score: 0.9, landmarks: [0.5; 10], embedding, frame_ms: None }
    }

    fn person_of(db: &Db, face: i64) -> Option<i64> {
        db.conn().query_row("SELECT person_id FROM faces WHERE id = ?1", [face], |r| r.get(0)).unwrap()
    }

    #[test]
    fn detecting_again_keeps_names_rejections_and_dismissals() {
        let (db, items) = db_with_items(1);
        let item = items[0];
        let old = db.insert_faces(item, &[at(0.10, 0), at(0.40, 1), at(0.70, 2), at(0.85, 3)]).unwrap();
        let ana = db.person_create("Ana").unwrap();
        let luis = db.person_create("Luis").unwrap();
        db.faces_assign(&[old[0]], Some(ana)).unwrap();
        db.faces_reject(&[old[1]], luis).unwrap();
        db.faces_assign(&[old[2]], Some(luis)).unwrap();
        db.conn().execute("UPDATE faces SET dismissed = 1 WHERE id = ?1", [old[3]]).unwrap();

        // La nueva búsqueda encuentra las caras 0, 1 y 3 un poco corridas, no encuentra la 2
        // (que tiene nombre) y encuentra una cara nueva.
        let r = db.replace_faces(item, &[at(0.11, 0), at(0.41, 1), at(0.86, 3), at(0.55, 4)]).unwrap();
        assert_eq!(person_of(&db, r.ids[0]), Some(ana), "hereda el nombre");
        assert!(db.is_rejected(r.ids[1], luis).unwrap(), "hereda el rechazo");
        let dismissed: i64 = db.conn().query_row("SELECT dismissed FROM faces WHERE id = ?1", [r.ids[2]], |r| r.get(0)).unwrap();
        assert_eq!(dismissed, 1, "hereda el descarte");
        assert_eq!(person_of(&db, r.ids[3]), None, "la cara nueva queda libre");
        assert_eq!(person_of(&db, old[2]), Some(luis), "una cara con nombre que no se volvió a encontrar se conserva");
        let mut removed = r.removed.clone();
        removed.sort();
        assert_eq!(removed, vec![old[0], old[1], old[3]]);
        let total: i64 = db.conn().query_row("SELECT COUNT(*) FROM faces WHERE item_id = ?1", [item], |r| r.get(0)).unwrap();
        assert_eq!(total, 5);
    }

    #[test]
    fn video_faces_are_matched_by_likeness_not_by_box() {
        let (db, items) = db_with_items(1);
        let mut a = at(0.1, 0);
        a.frame_ms = Some(1_000);
        let old = db.insert_faces(items[0], &[a]).unwrap();
        let ana = db.person_create("Ana").unwrap();
        db.faces_assign(&old, Some(ana)).unwrap();
        // Otro fotograma, otra posición, misma persona.
        let mut b = at(0.8, 0);
        b.frame_ms = Some(9_000);
        let r = db.replace_faces(items[0], &[b]).unwrap();
        assert_eq!(person_of(&db, r.ids[0]), Some(ana));
        assert_eq!(r.removed, old);
    }

    #[test]
    fn rematching_is_one_to_one_and_needs_enough_overlap() {
        let old = |x: f32| OldFace {
            id: 1,
            bbox: [x, 0.2, 0.1, 0.1],
            embedding: vec![1.0; 4],
            video: false,
            person_id: None,
            dismissed: false,
            auto_assigned: false,
        };
        // Dos caras nuevas sobre la misma anterior: gana la que más se solapa.
        assert_eq!(match_old_faces(&[old(0.10)], &[at(0.13, 0), at(0.105, 0)]), vec![(0, 1)]);
        // Corrida más de la mitad del ancho: no es la misma.
        assert!(match_old_faces(&[old(0.10)], &[at(0.16, 0)]).is_empty());
        // Una cara de foto nunca hereda de una de video.
        let mut v = old(0.10);
        v.video = true;
        assert!(match_old_faces(&[v], &[at(0.10, 0)]).is_empty());
    }

    #[test]
    fn a_newer_detector_requeues_everything_once() {
        let (db, items) = db_with_items(3);
        db.insert_faces(items[0], &[at(0.1, 0)]).unwrap();
        db.set_faces_state(items[1], 2).unwrap();
        assert_eq!(db.requeue_faces_for_detector(2).unwrap(), 2, "sin marca: se analizó con la versión 1");
        assert_eq!(db.items_by_faces_state(0, 10).unwrap().len(), 3);
        assert_eq!(db.setting(DETECTOR_SETTING).unwrap().as_deref(), Some("2"));
        db.insert_faces(items[0], &[at(0.1, 0)]).unwrap();
        assert_eq!(db.requeue_faces_for_detector(2).unwrap(), 0, "misma versión: no se repite");
        assert_eq!(db.requeue_faces_for_detector(1).unwrap(), 0, "una versión vieja no retrocede");
        assert_eq!(db.items_by_faces_state(1, 10).unwrap().len(), 1);
    }

    #[test]
    fn faces_with_a_suggestion_are_not_asked_about_again() {
        let (db, items) = db_with_items(2);
        let f = db.insert_faces(items[0], &[at(0.1, 0), at(0.5, 0)]).unwrap();
        let g = db.insert_faces(items[1], &[at(0.1, 1)]).unwrap();
        db.set_clusters(&[(f[0], Some(1)), (f[1], Some(1)), (g[0], Some(2))]).unwrap();
        let ana = db.person_create("Ana").unwrap();
        db.set_suggestions(&[(f[0], Some(ana)), (f[1], Some(ana))]).unwrap();
        let (total, clusters) = db.face_clusters(0, 10).unwrap();
        assert_eq!(total, 1);
        assert_eq!(clusters.iter().map(|c| c.id).collect::<Vec<_>>(), vec![2], "el grupo de Ana se resuelve desde Ana");
        let sugg: Vec<i64> = db.person_suggestions(ana, 10).unwrap().iter().map(|r| r.id).collect();
        assert_eq!(sugg.len(), 2);
        // Nombrar o descartar un grupo no arrastra caras que se sugieren para otra persona.
        assert!(db.cluster_assign(1, &PersonTarget::New("Otra".into())).is_err());
    }

    #[test]
    fn auto_assignment_respects_rejections_dismissals_and_existing_names() {
        let (db, items) = db_with_items(1);
        let f = db.insert_faces(items[0], &[at(0.1, 0), at(0.3, 0), at(0.5, 0), at(0.7, 0)]).unwrap();
        let ana = db.person_create("Ana").unwrap();
        let luis = db.person_create("Luis").unwrap();
        db.faces_reject(&[f[1]], ana).unwrap();
        db.conn().execute("UPDATE faces SET dismissed = 1 WHERE id = ?1", [f[2]]).unwrap();
        db.faces_assign(&[f[3]], Some(luis)).unwrap();
        let items_hit = db.faces_auto_assign(&[(f[0], ana), (f[1], ana), (f[2], ana), (f[3], ana)]).unwrap();
        assert_eq!(items_hit, vec![items[0]]);
        assert_eq!(person_of(&db, f[0]), Some(ana));
        assert_eq!(person_of(&db, f[1]), None, "rechazada para Ana");
        assert_eq!(person_of(&db, f[2]), None, "descartada");
        assert_eq!(person_of(&db, f[3]), Some(luis), "ya tenía nombre");
        let rows = db.faces_for_clustering().unwrap();
        assert!(rows.iter().find(|r| r.id == f[0]).unwrap().auto_assigned);
        assert!(!rows.iter().find(|r| r.id == f[3]).unwrap().auto_assigned);
        // Confirmarla a mano la deja como confirmada.
        db.faces_assign(&[f[0]], Some(ana)).unwrap();
        assert!(!db.faces_for_clustering().unwrap().iter().find(|r| r.id == f[0]).unwrap().auto_assigned);
    }

    #[test]
    fn embedding_blob_round_trip_is_exact() {
        let v: Vec<f32> = (0..128).map(|i| (i as f32 - 64.0) / 7.0).collect();
        assert_eq!(blob_to_embedding(&embedding_to_blob(&v)), v);
    }

    #[test]
    fn clusters_listed_by_size_and_assigned_to_new_person() {
        let (db, items) = db_with_items(3);
        let a = db.insert_faces(items[0], &[face(0.9, 1.0), face(0.7, 1.0)]).unwrap();
        let b = db.insert_faces(items[1], &[face(0.8, 1.0)]).unwrap();
        let c = db.insert_faces(items[2], &[face(0.6, -1.0)]).unwrap();
        db.set_clusters(&[(a[0], Some(1)), (a[1], Some(1)), (b[0], Some(1)), (c[0], Some(2))]).unwrap();
        let (total, clusters) = db.face_clusters(0, 10).unwrap();
        assert_eq!(total, 2);
        assert_eq!(clusters[0].id, 1);
        assert_eq!(clusters[0].size, 3);
        assert_eq!(clusters[0].faces[0].score as f32, 0.9, "muestras por puntaje");
        let (person, affected) = db.cluster_assign(1, &PersonTarget::New("  Ana ".into())).unwrap();
        assert_eq!(affected, vec![items[0], items[1]]);
        let people = db.people_list().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].name, "Ana");
        assert_eq!(people[0].face_count, 3);
        assert_eq!(people[0].cover_face_id, Some(a[0]));
        // El grupo asignado ya no aparece como libre.
        let (total, _) = db.face_clusters(0, 10).unwrap();
        assert_eq!(total, 1);
        // Asignar un grupo a un nombre existente reutiliza la persona.
        let (again, _) = db.cluster_assign(2, &PersonTarget::New("ana".into())).unwrap();
        assert_eq!(again, person);
        assert_eq!(db.people_of_item(items[2]).unwrap(), vec!["Ana".to_string()]);
    }

    #[test]
    fn dismissed_clusters_disappear_and_empty_assign_fails() {
        let (db, items) = db_with_items(1);
        let a = db.insert_faces(items[0], &[face(0.9, 1.0)]).unwrap();
        db.set_clusters(&[(a[0], Some(7))]).unwrap();
        db.cluster_dismiss(7).unwrap();
        assert_eq!(db.face_clusters(0, 10).unwrap().0, 0);
        assert!(db.cluster_assign(7, &PersonTarget::New("X".into())).is_err());
        assert!(db.cluster_assign(7, &PersonTarget::Existing(42)).is_err());
    }

    #[test]
    fn rename_merge_delete_people() {
        let (db, items) = db_with_items(2);
        let a = db.insert_faces(items[0], &[face(0.9, 1.0)]).unwrap();
        let b = db.insert_faces(items[1], &[face(0.9, 1.0)]).unwrap();
        let p1 = db.person_create("Ana").unwrap();
        let p2 = db.person_create("Beto").unwrap();
        assert!(matches!(db.person_create("ana"), Err(Error::Invalid(_))));
        assert!(matches!(db.person_create("   "), Err(Error::Invalid(_))));
        db.faces_assign(&a, Some(p1)).unwrap();
        db.faces_assign(&b, Some(p2)).unwrap();
        db.faces_reject(&a, p2).unwrap();
        assert!(matches!(db.person_rename(p1, "Beto"), Err(Error::Invalid(_))));
        assert_eq!(db.person_rename(p1, "Ana María").unwrap(), vec![items[0]]);
        let affected = db.person_merge(p2, p1).unwrap();
        assert_eq!(affected, vec![items[1]]);
        assert!(db.is_rejected(a[0], p1).unwrap(), "el rechazo se hereda");
        let people = db.people_list().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].face_count, 2);
        assert!(db.person_merge(p1, p1).is_err());
        assert_eq!(db.person_delete(p1).unwrap(), vec![items[0], items[1]]);
        assert!(db.faces_for_clustering().unwrap().iter().all(|f| f.person_id.is_none()));
    }

    #[test]
    fn suggestions_respect_rejections_and_assignments() {
        let (db, items) = db_with_items(1);
        let f = db.insert_faces(items[0], &[face(0.9, 1.0), face(0.8, 1.0), face(0.7, 1.0)]).unwrap();
        let p = db.person_create("Ana").unwrap();
        db.faces_reject(&[f[1]], p).unwrap();
        db.faces_assign(&[f[2]], Some(p)).unwrap();
        db.set_suggestions(&[(f[0], Some(p)), (f[1], Some(p)), (f[2], Some(p))]).unwrap();
        let s = db.person_suggestions(p, 10).unwrap();
        assert_eq!(s.iter().map(|r| r.id).collect::<Vec<_>>(), vec![f[0]]);
        // La sugerencia rechazada ni siquiera se guarda (el visor la mostraría).
        let stored: Option<i64> =
            db.conn().query_row("SELECT suggested_person_id FROM faces WHERE id = ?1", [f[1]], |r| r.get(0)).unwrap();
        assert_eq!(stored, None);
        // Rechazar una sugerencia la quita.
        db.faces_reject(&[f[0]], p).unwrap();
        assert!(db.person_suggestions(p, 10).unwrap().is_empty());
        assert_eq!(db.face_rejections().unwrap(), [(f[1], p), (f[0], p)].into_iter().collect());
        // Asignar a mano anula el rechazo.
        db.faces_assign(&[f[1]], Some(p)).unwrap();
        assert!(!db.is_rejected(f[1], p).unwrap());
        assert_eq!(db.face_rejections().unwrap(), [(f[0], p)].into_iter().collect());
        let (total, faces) = db.person_faces(p, 0, 10).unwrap();
        assert_eq!(total, 2);
        assert_eq!(faces[0].id, f[1], "por puntaje descendente");
        // Rechazar una cara asignada la libera.
        db.faces_reject(&[f[2]], p).unwrap();
        assert_eq!(db.person_faces(p, 0, 10).unwrap().0, 1);
    }

    #[test]
    fn face_info_joins_item_data() {
        let (db, items) = db_with_items(1);
        let f = db.insert_faces(items[0], &[face(0.9, 1.0)]).unwrap();
        let info = db.face_info(f[0]).unwrap().unwrap();
        assert_eq!(info.item_id, items[0]);
        assert_eq!(info.rel_path, "a/0.jpg");
        assert_eq!(info.kind, MediaKind::Image);
        assert_eq!(info.w, 0.3);
        assert!(db.face_info(999).unwrap().is_none());
    }
}
