//! Background work on the open library: places (GPS), missing thumbnails
//! and faces (detection, clustering and suggestions, ADR-0010; videos and automatic assignment,
//! ADR-0020). It advances in small batches, can be paused and stops on its own when the
//! library changes.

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

/// States of `items.faces_state` and `items.thumb_state` (defined in the core).
pub const STATE_PENDING: i64 = WORK_PENDING;
pub const STATE_DONE: i64 = WORK_DONE;
pub const STATE_FAILED: i64 = WORK_FAILED;
/// In process: it is committed before decoding; if the app crashes there (a codec that corrupts
/// memory), on reopening it is left as failed and is not retried in a loop (ADR-0024).
pub const STATE_IN_PROGRESS: i64 = WORK_IN_PROGRESS;

/// Long side when decoding a photo to search for faces. With 2048 and tiles of 1024 the
/// second pass sees faces at twice the resolution of version 1 (ADR-0020).
pub const FACES_DECODE_PX: u32 = 2048;
/// Long side of video frames (most are 1080 p or less).
pub const VIDEO_FRAME_PX: u32 = 1280;
/// How much earlier than the requested instant a frame is accepted when sampling a video.
pub const VIDEO_TOLERANCE_MS: u64 = 1_000;

/// Group for each new face (without person, without group, not dismissed), continuing the
/// existing groups. Returns the `(face, group)` assignments.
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

/// Centroids of the people from their faces confirmed by the user (those
/// assigned automatically do not count, so a mistake does not drag in others), by person id.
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

/// Similarity of a face to each person not rejected for it, from highest to lowest (ties
/// by person id).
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

/// Suggested person for each free face: the one with the most similar centroid if it exceeds the threshold
/// (ADR-0010). `rejected(face, person)` excludes the combinations the user rejected.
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

/// Free faces assigned automatically (ADR-0020): the most similar person exceeds
/// [`AUTO_ASSIGN_THRESHOLD`] against the centroid of their confirmed faces and beats the second
/// by at least [`AUTO_ASSIGN_MARGIN`]. Never a person rejected for that face.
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

/// Only one regrouping at a time: the worker and the people commands request it, and two
/// at once would overwrite each other's groups.
static RECLUSTER: Mutex<()> = Mutex::new(());

/// Automatically assigns unambiguous faces, regroups and recomputes suggestions with what is in the
/// database. Rewrites the `.xmp` files of the items that gained a person.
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

/// Deletes the cached crops of those faces (ids that cease to exist or are reused).
fn forget_crops(faces_dir: &Path, ids: &[i64]) {
    for id in ids {
        let _ = std::fs::remove_file(faces_dir.join(format!("{id}.jpg")));
    }
}

/// Searches for faces in an item (photo or video) and stores them. Returns how many it found.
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

/// Faces of a video (ADR-0020): spread-out frames, detection in each one and one face
/// per person. The crops come from the frame and are stored directly in the cache.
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
            // If "in process" cannot be noted, it is not decoded: a codec failure
            // would repeat the crash on every startup.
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

/// Wait after a worker panic: grows up to [`MAX_BACKOFF`] if repeated.
const FIRST_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// Worker loop. It runs during the whole life of the app. A panic in a step does not kill it
/// (ADR-0024): it is noted, what was in process is left failed and it waits before
/// continuing, more each time if repeated.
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

/// After a panic in a step: the item in process is left failed (it is not retried in a loop) and
/// the faces indicator is turned off.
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

/// Turns off the faces indicator on leaving the batch, also on a panic.
struct FacesRunning<'a>(&'a AppState);

impl Drop for FacesRunning<'_> {
    fn drop(&mut self) {
        self.0.faces_running.store(false, Ordering::Relaxed);
    }
}

/// Items per faces batch. The queue delivers photos first and then videos. With
/// several threads a batch of photos lasts seconds; regrouping between batches costs ~0.1 s.
const FACES_BATCH: u32 = 32;

/// Threads that search for faces in photos at once (ADR-0025). Decoding a RAW takes ~0.55 s of
/// CPU and detecting ~0.06 s of GPU: with a single thread the GPU spends almost all its time
/// waiting. The engine serves one evaluation at a time; the threads only overlap the
/// decoding.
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
/// Videos per batch: each costs a dozen photos, so the batch is shortened so that
/// clustering and progress update often (ADR-0020).
const VIDEO_BATCH: usize = 2;

/// Trims a batch from the queue to at most [`VIDEO_BATCH`] videos (photos go first).
pub fn limit_videos(items: &mut Vec<WorkItem>) {
    if let Some(first) = items.iter().position(|i| i.kind == MediaKind::Video) {
        items.truncate(first + VIDEO_BATCH);
    }
}

/// Whether the background work (places, thumbnails, faces) can advance: not while
/// a job runs over the files (ADR-0023).
pub fn background_allowed(job_running: bool) -> bool {
    !job_running
}

/// One work step. `true` if it did something (to continue without waiting).
fn step(state: &AppState) -> bool {
    let Some((lib, generation)) = state.library_with_generation() else { return false };
    // While a job runs (analysis, import, undo, freeing space), nothing in the
    // background: reading photos and videos from the library or writing to its database would move the
    // head of the library's disk and slow the job down (ADR-0023). It resumes on its own.
    if !background_allowed(state.is_busy()) {
        crate::video::background_pass(state);
        return false;
    }
    let mut did = false;
    if let Some(geo) = state.geo() {
        did |= place_pass(&lib, geo) > 0;
    }
    did |= thumb_pass(&lib, &state.platform, &state.thumbs_dir()) > 0;
    // Compatible copies of videos, only if the user enabled it (ADR-0021). It starts a
    // conversion in its own thread and does not count as work done: the loop continues at its own pace.
    crate::video::background_pass(state);

    let settings = state.settings();
    if !settings.faces_enabled || state.faces_paused.load(Ordering::Relaxed) {
        return did;
    }
    let Some(engine) = state.face_engine(settings.face_device == "auto") else { return did };
    // A newer detector looks at the whole library again, keeping the names.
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
    // Photos in parallel; videos one at a time (each one already spreads its work over frames).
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
        // Group 5 has only one face with a person: it does not attract a similar new face.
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

    /// Unit vector at `deg` degrees in the plane of the first two axes.
    fn at_angle(deg: f32) -> [f32; 3] {
        let r = deg.to_radians();
        [r.cos(), r.sin(), 0.0]
    }

    #[test]
    fn a_face_clearly_like_a_named_person_is_assigned_without_asking() {
        // Ana: two confirmed faces. Face 3 at 20° from her centroid (cosine 0.94): it is assigned.
        // Face 4 at 70° (cosine 0.34): neither assignment nor suggestion.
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
        // Two similar people (10° apart): the face lands almost in the middle, without enough
        // margin over the second.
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
        // Ana's only face is automatic: there is no confirmed centroid, nothing is assigned or
        // suggested because of her.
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
        // A single thread and no items also work.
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
        // Pause: after 10 items `go` refuses and nobody takes another.
        let done = AtomicUsize::new(0);
        run_parallel(&items, 4, &|| done.load(Ordering::SeqCst) < 10, &|_| {
            done.fetch_add(1, Ordering::SeqCst);
            true
        });
        let n = done.load(Ordering::SeqCst);
        assert!((10..=13).contains(&n), "se detuvo al pausar, a lo sumo un ítem en vuelo por hilo: {n}");
        // The database fails on item 5: the other threads finish the one they had and stop.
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
