//! Trabajo en segundo plano sobre la biblioteca abierta: lugares (GPS), miniaturas faltantes
//! y caras (detección, agrupamiento y sugerencias, ADR-0010). Avanza por lotes chicos, se
//! puede pausar y se detiene solo al cambiar de biblioteca.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use acervo_core::db::faces::{FaceRow, NewFace};
use acervo_core::db::WorkItem;
use acervo_core::faces::{self, FaceCluster, FaceParams, CLUSTER_THRESHOLD, SUGGEST_THRESHOLD};
use acervo_core::geo::GeoIndex;
use acervo_core::library::Library;
use acervo_core::model::MediaKind;
use acervo_core::pipeline::{thumb_path, THUMB_PX};
use acervo_core::platform::{FaceEngine, Platform};

use crate::state::{AppState, JobProgress};

/// Estados de `items.faces_state` y `items.thumb_state`.
pub const STATE_PENDING: i64 = 0;
pub const STATE_DONE: i64 = 1;
pub const STATE_FAILED: i64 = 2;

/// Lado mayor al decodificar para buscar caras.
pub const FACES_DECODE_PX: u32 = 1280;

/// Grupo para cada cara nueva (sin persona, sin grupo, no descartada), continuando los grupos
/// existentes. Devuelve las asignaciones `(cara, grupo)`.
pub fn assign_clusters(rows: &[FaceRow]) -> Vec<(i64, Option<i64>)> {
    let mut by_id: HashMap<i64, FaceCluster> = HashMap::new();
    let mut next_id = 1;
    for r in rows {
        if let Some(c) = r.cluster_id {
            next_id = next_id.max(c + 1);
            if r.person_id.is_none() && !r.dismissed {
                if let Some(e) = faces::normalize(&r.embedding) {
                    let cl = by_id.entry(c).or_insert_with(|| FaceCluster { id: c, sum: vec![0.0; e.len()], count: 0 });
                    if cl.sum.len() == e.len() {
                        for (s, x) in cl.sum.iter_mut().zip(&e) {
                            *s += x;
                        }
                        cl.count += 1;
                    }
                }
            }
        }
    }
    let mut clusters: Vec<FaceCluster> = by_id.into_values().collect();
    clusters.sort_by_key(|c| c.id);
    let fresh: Vec<(i64, Vec<f32>)> = rows
        .iter()
        .filter(|r| r.person_id.is_none() && r.cluster_id.is_none() && !r.dismissed)
        .map(|r| (r.id, r.embedding.clone()))
        .collect();
    faces::cluster_incremental(&mut clusters, &fresh, CLUSTER_THRESHOLD, &mut next_id)
        .into_iter()
        .map(|(f, c)| (f, Some(c)))
        .collect()
}

/// Persona sugerida para cada cara libre: la de centroide más parecido si supera el umbral
/// (ADR-0010). `rejected(cara, persona)` excluye las combinaciones que el usuario rechazó.
pub fn suggestions(rows: &[FaceRow], rejected: &dyn Fn(i64, i64) -> bool) -> Vec<(i64, Option<i64>)> {
    let mut people: HashMap<i64, Vec<&[f32]>> = HashMap::new();
    for r in rows {
        if let Some(p) = r.person_id {
            people.entry(p).or_default().push(&r.embedding);
        }
    }
    let mut centroids: Vec<(i64, Vec<f32>)> =
        people.into_iter().filter_map(|(p, embs)| faces::centroid(&embs).map(|c| (p, c))).collect();
    centroids.sort_by_key(|(p, _)| *p);
    rows.iter()
        .filter(|r| r.person_id.is_none() && !r.dismissed)
        .map(|r| {
            let best = faces::normalize(&r.embedding).and_then(|e| {
                centroids
                    .iter()
                    .filter(|(p, _)| !rejected(r.id, *p))
                    .map(|(p, c)| (*p, faces::cosine(c, &e)))
                    .filter(|(_, s)| *s >= SUGGEST_THRESHOLD)
                    .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                    .map(|(p, _)| p)
            });
            (r.id, best)
        })
        .collect()
}

/// Reagrupa y recalcula sugerencias con lo que hay en la base.
pub fn recluster(lib: &Library) -> acervo_core::db::Result<()> {
    let rows = lib.db().faces_for_clustering()?;
    let assigned = assign_clusters(&rows);
    lib.db().set_clusters(&assigned)?;
    let db = lib.db();
    let rej = |f: i64, p: i64| db.is_rejected(f, p).unwrap_or(false);
    let sugg = suggestions(&rows, &rej);
    lib.db().set_suggestions(&sugg)?;
    Ok(())
}

/// Busca caras en un ítem y las guarda. Devuelve cuántas encontró.
pub fn faces_for_item(
    lib: &Library,
    platform: &dyn Platform,
    engine: &dyn FaceEngine,
    item: &WorkItem,
) -> Result<usize, String> {
    let path = lib.abs(&item.rel_path);
    let previews = if item.kind == MediaKind::Raw {
        acervo_meta::read_meta(&path).map(|m| m.previews).unwrap_or_default()
    } else {
        Vec::new()
    };
    let img = platform.decode(&path, item.kind, &previews, FACES_DECODE_PX).map_err(|e| e.to_string())?;
    let found = faces::detect_faces(&img, engine, &FaceParams::default()).map_err(|e| e.to_string())?;
    let (w, h) = (img.width.max(1) as f32, img.height.max(1) as f32);
    let new: Vec<NewFace> = found
        .iter()
        .map(|f| {
            let mut lm = [0f32; 10];
            for (k, p) in f.landmarks.iter().enumerate() {
                lm[2 * k] = p[0] / w;
                lm[2 * k + 1] = p[1] / h;
            }
            NewFace {
                x: f.bbox[0],
                y: f.bbox[1],
                w: f.bbox[2],
                h: f.bbox[3],
                score: f.detection.score,
                landmarks: lm,
                embedding: f.embedding.clone(),
            }
        })
        .collect();
    lib.db().insert_faces(item.id, &new).map_err(|e| e.to_string())?;
    Ok(new.len())
}

fn place_pass(lib: &Library, geo: &GeoIndex) -> usize {
    let Ok(items) = lib.db().items_without_place(200) else { return 0 };
    for (id, lat, lon) in &items {
        let p = geo.nearest(*lat, *lon);
        let _ = lib.db().set_place(
            *id,
            p.as_ref().and_then(|p| p.city.as_deref()),
            p.as_ref().and_then(|p| p.region.as_deref()),
            p.as_ref().map(|p| p.country.as_str()),
            p.as_ref().map(|p| p.country_code.as_str()),
        );
    }
    items.len()
}

fn thumb_pass(lib: &Library, platform: &dyn Platform, thumbs: &Path) -> usize {
    let Ok(items) = lib.db().items_by_thumb_state(STATE_PENDING, 16) else { return 0 };
    for it in &items {
        let out = thumb_path(thumbs, &it.hash);
        let state = if out.is_file() {
            STATE_DONE
        } else {
            let path = lib.abs(&it.rel_path);
            let previews = acervo_meta::read_meta(&path).map(|m| m.previews).unwrap_or_default();
            match platform.thumbnail(&path, it.kind, &previews, &out, THUMB_PX) {
                Ok(_) => STATE_DONE,
                Err(_) => STATE_FAILED,
            }
        };
        let _ = lib.db().set_thumb_state(it.id, state);
    }
    items.len()
}

/// Bucle del trabajador. Corre durante toda la vida de la app.
pub fn run(state: Arc<AppState>) {
    loop {
        let did = step(&state);
        if !did {
            std::thread::sleep(Duration::from_millis(1500));
        }
    }
}

/// Un paso de trabajo. `true` si hizo algo (para seguir sin esperar).
fn step(state: &AppState) -> bool {
    let Some((lib, generation)) = state.library_with_generation() else { return false };
    let mut did = false;
    if let Some(geo) = state.geo() {
        did |= place_pass(&lib, geo) > 0;
    }
    did |= thumb_pass(&lib, &state.platform, &state.thumbs_dir()) > 0;
    // Copias compatibles de videos, solo si el usuario lo activó (ADR-0021). Empieza una
    // conversión en su propio hilo y no cuenta como trabajo hecho: el bucle sigue a su ritmo.
    crate::video::background_pass(state);

    let settings = state.settings();
    if !settings.faces_enabled || state.faces_paused.load(Ordering::Relaxed) {
        return did;
    }
    let Some(engine) = state.face_engine(settings.face_device == "auto") else { return did };
    let Ok(items) = lib.db().items_by_faces_state(STATE_PENDING, 8) else { return did };
    if items.is_empty() {
        return did;
    }
    state.faces_running.store(true, Ordering::Relaxed);
    for it in &items {
        if state.generation.load(Ordering::SeqCst) != generation || state.faces_paused.load(Ordering::Relaxed) {
            break;
        }
        let st = if it.kind == MediaKind::Video {
            STATE_DONE
        } else {
            match faces_for_item(&lib, &state.platform, engine.as_ref(), it) {
                Ok(_) => STATE_DONE,
                Err(_) => STATE_FAILED,
            }
        };
        let _ = lib.db().set_faces_state(it.id, st);
    }
    let _ = recluster(&lib);
    state.faces_running.store(false, Ordering::Relaxed);
    if let Ok((pending, done)) = lib.db().faces_progress() {
        state.emit_progress(JobProgress::new("faces", "faces", done, pending + done, None));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, e: &[f32], person: Option<i64>, cluster: Option<i64>, dismissed: bool) -> FaceRow {
        FaceRow { id, item_id: id, embedding: e.to_vec(), person_id: person, cluster_id: cluster, dismissed }
    }

    const A: [f32; 3] = [1.0, 0.0, 0.0];
    const A2: [f32; 3] = [0.95, 0.1, 0.0];
    const B: [f32; 3] = [0.0, 1.0, 0.0];

    #[test]
    fn new_faces_join_existing_groups_or_open_new_ones() {
        let rows = vec![
            row(1, &A, None, Some(5), false),
            row(2, &A2, None, None, false),
            row(3, &B, None, None, false),
            row(4, &A, Some(9), None, false),
            row(5, &A, None, None, true),
        ];
        let got: HashMap<i64, Option<i64>> = assign_clusters(&rows).into_iter().collect();
        assert_eq!(got.len(), 2, "solo caras nuevas, libres y no descartadas: {got:?}");
        assert_eq!(got[&2], Some(5), "se suma al grupo existente parecido");
        assert_eq!(got[&3], Some(6), "abre un grupo nuevo con id siguiente al mayor");
    }

    #[test]
    fn faces_in_a_group_already_assigned_to_a_person_do_not_count_for_the_group() {
        // El grupo 5 tiene solo una cara con persona: no atrae a una cara nueva parecida.
        let rows = vec![row(1, &A, Some(1), Some(5), false), row(2, &A2, None, None, false)];
        let got = assign_clusters(&rows);
        assert_eq!(got, vec![(2, Some(6))]);
    }

    #[test]
    fn suggestions_use_person_centroids_threshold_and_rejections() {
        let rows = vec![
            row(1, &A, Some(10), None, false),
            row(2, &B, Some(20), None, false),
            row(3, &A2, None, Some(1), false),
            row(4, &[0.0, 0.0, 1.0], None, None, false),
            row(5, &A2, None, None, true),
        ];
        let none = |_: i64, _: i64| false;
        let got: HashMap<i64, Option<i64>> = suggestions(&rows, &none).into_iter().collect();
        assert_eq!(got.len(), 2, "solo caras libres no descartadas");
        assert_eq!(got[&3], Some(10));
        assert_eq!(got[&4], None, "lejos de todos: sin sugerencia");
        let rejected = |f: i64, p: i64| f == 3 && p == 10;
        let got: HashMap<i64, Option<i64>> = suggestions(&rows, &rejected).into_iter().collect();
        assert_eq!(got[&3], None, "nunca se sugiere una persona rechazada");
    }
}
