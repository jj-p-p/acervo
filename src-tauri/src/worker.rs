//! Trabajo en segundo plano sobre la biblioteca abierta: lugares (GPS), miniaturas faltantes
//! y caras (detección, agrupamiento y sugerencias, ADR-0010; videos y asignación automática,
//! ADR-0020). Avanza por lotes chicos, se puede pausar y se detiene solo al cambiar de
//! biblioteca.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acervo_core::db::faces::{FaceRow, NewFace};
use acervo_core::db::{WorkItem, WORK_DONE, WORK_FAILED, WORK_IN_PROGRESS, WORK_PENDING};
use acervo_core::faces::{
    self, FaceCluster, FaceParams, AUTO_ASSIGN_MARGIN, AUTO_ASSIGN_THRESHOLD, CLUSTER_THRESHOLD, DETECTOR_VERSION,
    SUGGEST_THRESHOLD,
};
use acervo_core::geo::GeoIndex;
use acervo_core::library::Library;
use acervo_core::model::MediaKind;
use acervo_core::pipeline::{thumb_path, THUMB_PX};
use acervo_core::platform::{FaceEngine, Platform};
use acervo_core::video_faces::{self, FrameFace, VIDEO_DEDUP_THRESHOLD};

use crate::serve::save_face_crop;
use crate::state::{AppState, JobProgress};

/// Estados de `items.faces_state` y `items.thumb_state` (definidos en el núcleo).
pub const STATE_PENDING: i64 = WORK_PENDING;
pub const STATE_DONE: i64 = WORK_DONE;
pub const STATE_FAILED: i64 = WORK_FAILED;
/// En proceso: se confirma antes de decodificar; si la app se cae ahí (un códec que rompe
/// la memoria), al reabrir queda como fallido y no se reintenta en bucle (ADR-0024).
pub const STATE_IN_PROGRESS: i64 = WORK_IN_PROGRESS;

/// Lado mayor al decodificar una foto para buscar caras. Con 2048 y mosaicos de 1024 la
/// segunda pasada ve las caras al doble de resolución que la versión 1 (ADR-0020).
pub const FACES_DECODE_PX: u32 = 2048;
/// Lado mayor de los fotogramas de video (la mayoría son de 1080 p o menos).
pub const VIDEO_FRAME_PX: u32 = 1280;
/// Cuánto antes del instante pedido se acepta un fotograma al muestrear un video.
pub const VIDEO_TOLERANCE_MS: u64 = 1_000;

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

/// Centroides de las personas a partir de sus caras confirmadas por el usuario (las
/// asignadas solas no cuentan, para que un error no arrastre a otras), por id de persona.
fn person_centroids(rows: &[FaceRow]) -> Vec<(i64, Vec<f32>)> {
    let mut people: HashMap<i64, Vec<&[f32]>> = HashMap::new();
    for r in rows {
        if let (Some(p), false) = (r.person_id, r.auto_assigned) {
            people.entry(p).or_default().push(&r.embedding);
        }
    }
    let mut centroids: Vec<(i64, Vec<f32>)> =
        people.into_iter().filter_map(|(p, embs)| faces::centroid(&embs).map(|c| (p, c))).collect();
    centroids.sort_by_key(|(p, _)| *p);
    centroids
}

/// Similitud de una cara con cada persona no rechazada para ella, de mayor a menor (a
/// igualdad, por id de persona).
fn ranked(r: &FaceRow, centroids: &[(i64, Vec<f32>)], rejected: &dyn Fn(i64, i64) -> bool) -> Vec<(i64, f32)> {
    let Some(e) = faces::normalize(&r.embedding) else { return Vec::new() };
    let mut out: Vec<(i64, f32)> = centroids
        .iter()
        .filter(|(p, c)| c.len() == e.len() && !rejected(r.id, *p))
        .map(|(p, c)| (*p, faces::cosine(c, &e)))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Persona sugerida para cada cara libre: la de centroide más parecido si supera el umbral
/// (ADR-0010). `rejected(cara, persona)` excluye las combinaciones que el usuario rechazó.
pub fn suggestions(rows: &[FaceRow], rejected: &dyn Fn(i64, i64) -> bool) -> Vec<(i64, Option<i64>)> {
    let centroids = person_centroids(rows);
    rows.iter()
        .filter(|r| r.person_id.is_none() && !r.dismissed)
        .map(|r| {
            let rank = ranked(r, &centroids, rejected);
            (r.id, rank.first().filter(|(_, s)| *s >= SUGGEST_THRESHOLD).map(|(p, _)| *p))
        })
        .collect()
}

/// Caras libres que se asignan solas (ADR-0020): la persona más parecida supera
/// [`AUTO_ASSIGN_THRESHOLD`] contra el centroide de sus caras confirmadas y le saca al menos
/// [`AUTO_ASSIGN_MARGIN`] a la segunda. Nunca una persona rechazada para esa cara.
pub fn auto_assignments(rows: &[FaceRow], rejected: &dyn Fn(i64, i64) -> bool) -> Vec<(i64, i64)> {
    let centroids = person_centroids(rows);
    rows.iter()
        .filter(|r| r.person_id.is_none() && !r.dismissed)
        .filter_map(|r| {
            let rank = ranked(r, &centroids, rejected);
            let (p, best) = *rank.first()?;
            let second = rank.get(1).map(|x| x.1).unwrap_or(f32::NEG_INFINITY);
            (best >= AUTO_ASSIGN_THRESHOLD && best - second >= AUTO_ASSIGN_MARGIN).then_some((r.id, p))
        })
        .collect()
}

/// Un solo reagrupamiento a la vez: el trabajador y los comandos de personas lo piden, y dos
/// a la vez se pisarían los grupos.
static RECLUSTER: Mutex<()> = Mutex::new(());

/// Asigna solas las caras inequívocas, reagrupa y recalcula sugerencias con lo que hay en la
/// base. Reescribe los `.xmp` de los ítems que ganaron una persona.
pub fn recluster(lib: &Library) -> acervo_core::db::Result<()> {
    let _one = RECLUSTER.lock().unwrap_or_else(|e| e.into_inner());
    let db = lib.db();
    let rejections = db.face_rejections()?;
    let rej = |f: i64, p: i64| rejections.contains(&(f, p));
    let rows = db.faces_for_clustering()?;
    let auto = auto_assignments(&rows, &rej);
    let rows = if auto.is_empty() {
        rows
    } else {
        let items = db.faces_auto_assign(&auto)?;
        for p in acervo_core::xmp::write_sidecars(lib, &items) {
            crate::crashlog::line(&format!("caras: no se pudo escribir el .xmp de {}: {}", p.path, p.error));
        }
        db.faces_for_clustering()?
    };
    let assigned = assign_clusters(&rows);
    db.set_clusters(&assigned)?;
    let sugg = suggestions(&rows, &rej);
    db.set_suggestions(&sugg)?;
    Ok(())
}

/// Borra los recortes en caché de esas caras (ids que dejan de existir o que se reusan).
fn forget_crops(faces_dir: &Path, ids: &[i64]) {
    for id in ids {
        let _ = std::fs::remove_file(faces_dir.join(format!("{id}.jpg")));
    }
}

/// Busca caras en un ítem (foto o video) y las guarda. Devuelve cuántas encontró.
pub fn faces_for_item(
    lib: &Library,
    platform: &dyn Platform,
    engine: &dyn FaceEngine,
    item: &WorkItem,
    faces_dir: &Path,
) -> Result<usize, String> {
    if item.kind == MediaKind::Video {
        return faces_for_video(lib, platform, engine, item, faces_dir);
    }
    let path = lib.abs(&item.rel_path);
    let previews = if item.kind == MediaKind::Raw {
        acervo_meta::read_meta(&path).map(|m| m.previews).unwrap_or_default()
    } else {
        Vec::new()
    };
    let img = platform.decode(&path, item.kind, &previews, FACES_DECODE_PX).map_err(|e| e.to_string())?;
    let found = faces::detect_faces_tiled(&img, engine, &FaceParams::default()).map_err(|e| e.to_string())?;
    let new: Vec<NewFace> = found.iter().map(|f| NewFace::from_found(f, None)).collect();
    let r = lib.db().replace_faces(item.id, &new).map_err(|e| e.to_string())?;
    forget_crops(faces_dir, &r.removed);
    forget_crops(faces_dir, &r.ids);
    Ok(new.len())
}

/// Caras de un video (ADR-0020): fotogramas repartidos, detección en cada uno y una cara
/// por persona. Los recortes salen del fotograma y se guardan ya en la caché.
fn faces_for_video(
    lib: &Library,
    platform: &dyn Platform,
    engine: &dyn FaceEngine,
    item: &WorkItem,
    faces_dir: &Path,
) -> Result<usize, String> {
    let path = lib.abs(&item.rel_path);
    let frames = platform
        .video_frames(&path, VIDEO_FRAME_PX, VIDEO_TOLERANCE_MS, &video_faces::frame_times)
        .map_err(|e| e.to_string())?;
    let params = FaceParams::default();
    let mut found = Vec::new();
    for fr in &frames {
        for face in faces::detect_faces_tiled(&fr.image, engine, &params).map_err(|e| e.to_string())? {
            found.push(FrameFace { frame_ms: fr.ms, face });
        }
    }
    let people = video_faces::dedup(found, VIDEO_DEDUP_THRESHOLD);
    let new: Vec<NewFace> = people
        .iter()
        .map(|p| NewFace { embedding: p.embedding.clone(), ..NewFace::from_found(&p.best.face, Some(p.best.frame_ms)) })
        .collect();
    let r = lib.db().replace_faces(item.id, &new).map_err(|e| e.to_string())?;
    forget_crops(faces_dir, &r.removed);
    forget_crops(faces_dir, &r.ids);
    for (id, (p, n)) in r.ids.iter().zip(people.iter().zip(&new)) {
        if let Some(fr) = frames.iter().find(|f| f.ms == p.best.frame_ms) {
            let _ = save_face_crop(platform, &fr.image, [n.x, n.y, n.w, n.h], &faces_dir.join(format!("{id}.jpg")));
        }
    }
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
            // Si no se puede anotar "en proceso", no se decodifica: un fallo del códec
            // repetiría la caída en cada arranque.
            if let Err(e) = lib.db().set_thumb_state(it.id, STATE_IN_PROGRESS) {
                crate::crashlog::line(&format!("miniaturas: la base no responde: {e}"));
                return 0;
            }
            let path = lib.abs(&it.rel_path);
            let previews = acervo_meta::read_meta(&path).map(|m| m.previews).unwrap_or_default();
            match platform.thumbnail(&path, it.kind, &previews, &out, THUMB_PX) {
                Ok(_) => STATE_DONE,
                Err(e) => {
                    crate::crashlog::line(&format!("miniatura fallida de {}: {e}", it.rel_path));
                    STATE_FAILED
                }
            }
        };
        if let Err(e) = lib.db().set_thumb_state(it.id, state) {
            crate::crashlog::line(&format!("miniaturas: no se pudo anotar el estado de {}: {e}", it.rel_path));
        }
    }
    items.len()
}

/// Espera tras un pánico del trabajador: crece hasta [`MAX_BACKOFF`] si se repite.
const FIRST_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// Bucle del trabajador. Corre durante toda la vida de la app. Un pánico en un paso no lo
/// mata (ADR-0024): se anota, lo que estaba en proceso queda fallido y se espera antes de
/// seguir, cada vez más si se repite.
pub fn run(state: Arc<AppState>) {
    let mut backoff = FIRST_BACKOFF;
    loop {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(&state))) {
            Ok(did) => {
                backoff = FIRST_BACKOFF;
                if !did {
                    std::thread::sleep(Duration::from_millis(1500));
                }
            }
            Err(_) => {
                recover_from_panic(&state);
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// Tras un pánico en un paso: el ítem en proceso queda fallido (no se reintenta en bucle) y
/// el indicador de caras se apaga.
fn recover_from_panic(state: &AppState) {
    state.faces_running.store(false, Ordering::Relaxed);
    let failed = state.library().map(|lib| lib.db().fail_interrupted_work());
    crate::crashlog::line(&format!(
        "el trabajo en segundo plano falló (detalle arriba); ítems en proceso marcados como fallidos: {}",
        match failed {
            Some(Ok(n)) => n.to_string(),
            Some(Err(e)) => format!("no se pudo ({e})"),
            None => "sin biblioteca".into(),
        }
    ));
}

/// Apaga el indicador de caras al salir del lote, también ante un pánico.
struct FacesRunning<'a>(&'a AppState);

impl Drop for FacesRunning<'_> {
    fn drop(&mut self) {
        self.0.faces_running.store(false, Ordering::Relaxed);
    }
}

/// Ítems por lote de caras. La cola entrega primero las fotos y después los videos. Con
/// varios hilos un lote de fotos dura segundos; reagrupar entre lotes cuesta ~0,1 s.
const FACES_BATCH: u32 = 32;

/// Hilos que buscan caras en fotos a la vez (ADR-0025). Decodificar un RAW toma ~0,55 s de
/// CPU y detectar ~0,06 s de GPU: con un solo hilo la GPU pasa casi todo el tiempo
/// esperando. El motor atiende una evaluación a la vez; los hilos solo superponen la
/// decodificación.
fn photo_threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| (n.get() / 4).clamp(2, 4))
}

/// Procesa `items` con hasta `threads` hilos, cada ítem una sola vez, mientras `go()` lo
/// permita. Si `work` devuelve `false` (la base no responde) todos se detienen.
pub fn run_parallel<T: Sync>(
    items: &[T],
    threads: usize,
    go: &(dyn Fn() -> bool + Sync),
    work: &(dyn Fn(&T) -> bool + Sync),
) {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..threads.clamp(1, items.len().max(1)) {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) && go() {
                    let Some(it) = items.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                    if !work(it) {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
            });
        }
    });
}
/// Videos por lote: cada uno cuesta una docena de fotos, así que el lote se acorta para que
/// el agrupamiento y el avance se actualicen seguido (ADR-0020).
const VIDEO_BATCH: usize = 2;

/// Recorta un lote de la cola a lo sumo a [`VIDEO_BATCH`] videos (las fotos van antes).
pub fn limit_videos(items: &mut Vec<WorkItem>) {
    if let Some(first) = items.iter().position(|i| i.kind == MediaKind::Video) {
        items.truncate(first + VIDEO_BATCH);
    }
}

/// Si el trabajo en segundo plano (lugares, miniaturas, caras) puede avanzar: no mientras
/// corre un trabajo sobre los archivos (ADR-0023).
pub fn background_allowed(job_running: bool) -> bool {
    !job_running
}

/// Un paso de trabajo. `true` si hizo algo (para seguir sin esperar).
fn step(state: &AppState) -> bool {
    let Some((lib, generation)) = state.library_with_generation() else { return false };
    // Mientras corre un trabajo (análisis, importación, deshacer, liberar espacio), nada en
    // segundo plano: leer fotos y videos de la biblioteca o escribir en su base movería el
    // cabezal del disco de la biblioteca y frenaría el trabajo (ADR-0023). Se retoma solo.
    if !background_allowed(state.is_busy()) {
        crate::video::background_pass(state);
        return false;
    }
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
    // Un detector más nuevo vuelve a mirar toda la biblioteca, conservando los nombres.
    if let Err(e) = lib.db().requeue_faces_for_detector(DETECTOR_VERSION) {
        crate::crashlog::line(&format!("caras: no se pudo volver a encolar para el detector nuevo: {e}"));
    }
    let Ok(mut items) = lib.db().items_by_faces_state(STATE_PENDING, FACES_BATCH) else { return did };
    if items.is_empty() {
        return did;
    }
    limit_videos(&mut items);
    state.faces_running.store(true, Ordering::Relaxed);
    let _running = FacesRunning(state);
    let faces_dir = state.faces_dir();
    let go = || {
        state.generation.load(Ordering::SeqCst) == generation
            && !state.faces_paused.load(Ordering::Relaxed)
            && background_allowed(state.is_busy())
    };
    let one = |it: &WorkItem| {
        if let Err(e) = lib.db().set_faces_state(it.id, STATE_IN_PROGRESS) {
            crate::crashlog::line(&format!("caras: la base no responde: {e}"));
            return false;
        }
        let st = match faces_for_item(&lib, &state.platform, engine.as_ref(), it, &faces_dir) {
            Ok(_) => STATE_DONE,
            Err(e) => {
                crate::crashlog::line(&format!("caras: falló {}: {e}", it.rel_path));
                STATE_FAILED
            }
        };
        if let Err(e) = lib.db().set_faces_state(it.id, st) {
            crate::crashlog::line(&format!("caras: no se pudo anotar el estado de {}: {e}", it.rel_path));
        }
        true
    };
    // Fotos en paralelo; los videos, de a uno (cada uno ya reparte su trabajo en fotogramas).
    let (videos, photos): (Vec<WorkItem>, Vec<WorkItem>) = items.into_iter().partition(|i| i.kind == MediaKind::Video);
    run_parallel(&photos, photo_threads(), &go, &one);
    run_parallel(&videos, 1, &go, &one);
    if let Err(e) = recluster(&lib) {
        crate::crashlog::line(&format!("caras: no se pudo reagrupar: {e}"));
    }
    drop(_running);
    if let Ok((pending, done)) = lib.db().faces_progress() {
        state.emit_progress(JobProgress::new("faces", "faces", done, pending + done, None));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use acervo_core::model::Hash32;

    fn row(id: i64, e: &[f32], person: Option<i64>, cluster: Option<i64>, dismissed: bool) -> FaceRow {
        FaceRow { id, item_id: id, embedding: e.to_vec(), person_id: person, cluster_id: cluster, dismissed, auto_assigned: false }
    }

    #[test]
    fn background_work_waits_while_a_job_runs() {
        assert!(!background_allowed(true), "con un trabajo en curso no se lee la biblioteca");
        assert!(background_allowed(false));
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

    /// Vector unitario a `deg` grados en el plano de los dos primeros ejes.
    fn at_angle(deg: f32) -> [f32; 3] {
        let r = deg.to_radians();
        [r.cos(), r.sin(), 0.0]
    }

    #[test]
    fn a_face_clearly_like_a_named_person_is_assigned_without_asking() {
        // Ana: dos caras confirmadas. Cara 3 a 20° de su centroide (coseno 0,94): se asigna.
        // Cara 4 a 70° (coseno 0,34): ni asignación ni sugerencia.
        let rows = vec![
            row(1, &at_angle(-5.0), Some(10), None, false),
            row(2, &at_angle(5.0), Some(10), None, false),
            row(3, &at_angle(20.0), None, Some(7), false),
            row(4, &at_angle(70.0), None, None, false),
            row(5, &at_angle(0.0), None, None, true),
        ];
        let none = |_: i64, _: i64| false;
        assert_eq!(auto_assignments(&rows, &none), vec![(3, 10)], "ni la lejana ni la descartada");
        let rejected = |f: i64, p: i64| f == 3 && p == 10;
        assert!(auto_assignments(&rows, &rejected).is_empty(), "nunca a una persona rechazada para esa cara");
        assert_eq!(suggestions(&rows, &rejected).iter().find(|s| s.0 == 3), Some(&(3, None)), "ni se sugiere");
    }

    #[test]
    fn ambiguous_faces_are_only_suggested() {
        // Dos personas parecidas (a 10° entre sí): la cara queda casi en medio, sin ventaja
        // suficiente sobre la segunda.
        let rows = vec![
            row(1, &at_angle(0.0), Some(10), None, false),
            row(2, &at_angle(10.0), Some(20), None, false),
            row(3, &at_angle(4.0), None, None, false),
        ];
        let none = |_: i64, _: i64| false;
        assert!(auto_assignments(&rows, &none).is_empty());
        assert_eq!(suggestions(&rows, &none), vec![(3, Some(10))], "se sugiere la más parecida");
    }

    #[test]
    fn auto_assigned_faces_do_not_pull_the_person_centroid() {
        // La única cara de Ana es automática: no hay centroide confirmado, nada se asigna ni
        // se sugiere por ella.
        let mut auto = row(1, &at_angle(0.0), Some(10), None, false);
        auto.auto_assigned = true;
        let rows = vec![auto, row(2, &at_angle(1.0), None, None, false)];
        let none = |_: i64, _: i64| false;
        assert!(auto_assignments(&rows, &none).is_empty());
        assert_eq!(suggestions(&rows, &none), vec![(2, None)]);
    }

    #[test]
    fn parallel_pass_handles_each_item_once_and_overlaps_the_work() {
        let items: Vec<u32> = (0..40).collect();
        let seen = Mutex::new(Vec::new());
        let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        run_parallel(&items, 4, &|| true, &|&i| {
            let n = now.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(n, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            now.fetch_sub(1, Ordering::SeqCst);
            seen.lock().unwrap().push(i);
            true
        });
        let mut seen = seen.into_inner().unwrap();
        seen.sort();
        assert_eq!(seen, items, "cada ítem exactamente una vez");
        assert!(peak.load(Ordering::SeqCst) > 1, "los hilos trabajan a la vez");
        // Un solo hilo y sin ítems también funcionan.
        let count = AtomicUsize::new(0);
        run_parallel(&items, 1, &|| true, &|_| {
            count.fetch_add(1, Ordering::SeqCst);
            true
        });
        assert_eq!(count.load(Ordering::SeqCst), 40);
        run_parallel(&[] as &[u32], 4, &|| true, &|_| panic!("no hay ítems"));
    }

    #[test]
    fn parallel_pass_stops_on_pause_and_when_the_database_fails() {
        let items: Vec<u32> = (0..100).collect();
        // Pausa: tras 10 ítems `go` se niega y nadie toma otro.
        let done = AtomicUsize::new(0);
        run_parallel(&items, 4, &|| done.load(Ordering::SeqCst) < 10, &|_| {
            done.fetch_add(1, Ordering::SeqCst);
            true
        });
        let n = done.load(Ordering::SeqCst);
        assert!((10..=13).contains(&n), "se detuvo al pausar, a lo sumo un ítem en vuelo por hilo: {n}");
        // La base falla en el ítem 5: los demás hilos terminan el que tenían y paran.
        let done = AtomicUsize::new(0);
        run_parallel(&items, 4, &|| true, &|&i| {
            done.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(2));
            i != 5
        });
        assert!(done.load(Ordering::SeqCst) < 20, "no siguió tras el fallo: {}", done.load(Ordering::SeqCst));
    }

    fn work(id: i64, kind: MediaKind) -> WorkItem {
        WorkItem { id, rel_path: format!("{id}"), hash: Hash32([0; 32]), kind }
    }

    #[test]
    fn a_batch_carries_at_most_two_videos_after_the_photos() {
        let mut items = vec![
            work(1, MediaKind::Image),
            work(2, MediaKind::Raw),
            work(3, MediaKind::Video),
            work(4, MediaKind::Video),
            work(5, MediaKind::Video),
        ];
        limit_videos(&mut items);
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), vec![1, 2, 3, 4]);
        let mut photos = vec![work(1, MediaKind::Image), work(2, MediaKind::Image)];
        limit_videos(&mut photos);
        assert_eq!(photos.len(), 2);
    }
}
