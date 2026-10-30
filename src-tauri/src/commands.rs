//! Comandos Tauri: una función por comando del contrato (`src/api/backend.ts`), con los mismos
//! nombres y argumentos. Son delgados: validan, llaman al núcleo y serializan.
//!
//! Todo comando que toque la base de la biblioteca es `async` y corre en [`blocking`]: un
//! comando síncrono corre en el hilo de la ventana, y si la base está ocupada por un trabajo
//! largo la ventana deja de responder y Windows la cierra.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acervo_core::adjust::{adjust_dates, AdjustPreview, AdjustReport, DateAdjustment};
use acervo_core::analysis_cache::AnalysisCache;
use acervo_core::db::faces::{Cluster, FaceRef, Person, PersonTarget};
use acervo_core::execute::{self, BatchInfo, ImportReport, UndoReport};
use acervo_core::library::{Library, META_DIR};
use acervo_core::model::{ExclusionReason, ImportMode, RetentionPolicy};
use acervo_core::pipeline::{self, AnalyzeContext};
use acervo_core::platform::{FaceEngine, FsOps, Platform};
use acervo_core::query::{self, Facets, ItemDetail, ItemPatch, MediaQuery, MonthBucket, QueryResult, TagCount};
use acervo_core::release::{self, ReleaseCandidate, ReleaseClass, ReleaseGroup, ReleaseOverview, ReleasePending, ReleaseReport};
use acervo_core::scan::{self, ScanOptions};
use acervo_core::verify::{self, VerifyReport};
use acervo_core::xmp;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::State;
use tauri_plugin_dialog::DialogExt;

use crate::config::Settings;
use crate::session::{ImportSession, PlanView};
use crate::state::{AppState, JobProgress};
use crate::worker;

type St<'a> = State<'a, Arc<AppState>>;
type R<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Corre `f` en un hilo de trabajo (no bloquea la interfaz).
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("el trabajo terminó de forma inesperada: {e}"))?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInfo {
    path: String,
    name: String,
    item_count: u64,
}

fn info(lib: &Library) -> LibraryInfo {
    LibraryInfo {
        path: lib.root().display().to_string(),
        name: lib.name(),
        item_count: lib.db().item_count().unwrap_or(0),
    }
}

/// Valida una carpeta que viene de la interfaz: absoluta, sin `..`.
pub fn checked_dir(p: &str) -> R<PathBuf> {
    let path = PathBuf::from(p.trim());
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("la ruta debe ser absoluta y sin '..': {p}"));
    }
    Ok(path)
}

// ------------------------------------------------------------------ aplicación y biblioteca

#[tauri::command]
pub async fn app_state(state: St<'_>) -> R<Value> {
    let st = state.inner().clone();
    blocking(move || {
        let lib = st.library();
        Ok(json!({
            "library": lib.as_deref().map(info),
            "recentLibraries": st.config().recent_libraries.clone(),
            "version": env!("CARGO_PKG_VERSION"),
        }))
    })
    .await
}

fn open_library(state: &AppState, root: &Path) -> R<LibraryInfo> {
    let (lib, recovery) = Library::open(root, &state.fs).map_err(err)?;
    let _ = acervo_win::set_hidden(&lib.root().join(META_DIR));
    if !recovery.problems.is_empty() {
        eprintln!("recuperación con problemas: {:?}", recovery.problems);
    }
    let i = info(&lib);
    *state.session() = None;
    state.set_library(Some(Arc::new(lib)));
    {
        let mut cfg = state.config();
        cfg.touch_recent(&i.path);
    }
    state.save_config()?;
    Ok(i)
}

#[tauri::command]
pub async fn library_open(state: St<'_>, path: String) -> R<LibraryInfo> {
    let st = state.inner().clone();
    blocking(move || {
        let root = checked_dir(&path)?;
        open_library(&st, &root)
    })
    .await
}

#[tauri::command]
pub async fn library_create(state: St<'_>, path: String) -> R<LibraryInfo> {
    let st = state.inner().clone();
    blocking(move || {
        let root = checked_dir(&path)?;
        drop(Library::create(&root).map_err(err)?);
        open_library(&st, &root)
    })
    .await
}

#[tauri::command]
pub fn library_close(state: St<'_>) {
    state.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    *state.session() = None;
    state.set_library(None);
}

#[tauri::command]
pub async fn pick_folder(app: tauri::AppHandle, title: String) -> R<Option<String>> {
    blocking(move || {
        let p = app.dialog().file().set_title(title).blocking_pick_folder();
        Ok(p.and_then(|f| f.into_path().ok()).map(|p| p.display().to_string()))
    })
    .await
}

#[tauri::command]
pub async fn pick_folders(app: tauri::AppHandle, title: String) -> R<Vec<String>> {
    blocking(move || {
        let p = app.dialog().file().set_title(title).blocking_pick_folders();
        Ok(p.unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).map(|p| p.display().to_string()).collect())
    })
    .await
}

#[tauri::command]
pub fn settings_get(state: St<'_>) -> Settings {
    state.settings()
}

#[tauri::command]
pub fn settings_set(state: St<'_>, settings: Settings) -> R<()> {
    let s = settings.sanitized()?;
    state.config().settings = s;
    state.save_config()
}

// ------------------------------------------------------------------ biblioteca: consultas

#[tauri::command]
pub async fn media_query(state: St<'_>, query: MediaQuery) -> R<QueryResult> {
    let lib = state.require_library()?;
    blocking(move || query::query_items(&lib, &query).map_err(err)).await
}

#[tauri::command]
pub async fn media_timeline(state: St<'_>, query: MediaQuery) -> R<Vec<MonthBucket>> {
    let lib = state.require_library()?;
    blocking(move || query::timeline(&lib, &query).map_err(err)).await
}

#[tauri::command]
pub async fn media_facets(state: St<'_>) -> R<Facets> {
    let lib = state.require_library()?;
    blocking(move || query::facets(&lib).map_err(err)).await
}

#[tauri::command]
pub async fn item_detail(state: St<'_>, id: i64) -> R<ItemDetail> {
    let lib = state.require_library()?;
    blocking(move || query::item_detail(&lib, id).map_err(err)).await
}

fn problems_to_result(p: Vec<execute::Problem>) -> R<()> {
    if p.is_empty() {
        Ok(())
    } else {
        Err(p.iter().map(|x| format!("{}: {}", x.path, x.error)).collect::<Vec<_>>().join("\n"))
    }
}

#[tauri::command]
pub async fn items_update(state: St<'_>, ids: Vec<i64>, patch: ItemPatch) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || problems_to_result(query::update_items(&lib, &ids, &patch).map_err(err)?)).await
}

#[tauri::command]
pub async fn items_adjust_date(state: St<'_>, ids: Vec<i64>, adjustment: DateAdjustment) -> R<AdjustReport> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        adjust_dates(&lib, &ids, &adjustment, &st.fs).map_err(err)
    })
    .await
}

#[tauri::command]
pub async fn items_adjust_preview(state: St<'_>, ids: Vec<i64>, adjustment: DateAdjustment) -> R<Vec<AdjustPreview>> {
    let lib = state.require_library()?;
    blocking(move || acervo_core::adjust::preview(&lib, &ids, &adjustment).map_err(err)).await
}

fn item_path(lib: &Library, id: i64) -> R<PathBuf> {
    let (rel, _) = query::item_kind(lib, id).map_err(err)?.ok_or_else(|| format!("no existe el ítem {id}"))?;
    Ok(lib.abs(&rel))
}

#[tauri::command]
pub async fn item_reveal(state: St<'_>, id: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || tauri_plugin_opener::reveal_item_in_dir(item_path(&lib, id)?).map_err(err)).await
}

#[tauri::command]
pub async fn item_open_external(state: St<'_>, id: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || tauri_plugin_opener::open_path(item_path(&lib, id)?, None::<&str>).map_err(err)).await
}

#[tauri::command]
pub async fn tags_list(state: St<'_>) -> R<Vec<TagCount>> {
    let lib = state.require_library()?;
    blocking(move || query::tags_list(&lib).map_err(err)).await
}

#[tauri::command]
pub async fn tag_rename(state: St<'_>, id: i64, name: String) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || problems_to_result(query::tag_rename(&lib, id, &name).map_err(err)?)).await
}

#[tauri::command]
pub async fn tag_delete(state: St<'_>, id: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || problems_to_result(query::tag_delete(&lib, id).map_err(err)?)).await
}

// ------------------------------------------------------------------ importación

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn bytes_free(state: &AppState, lib: &Library) -> u64 {
    state.fs.free_space(lib.root()).unwrap_or(0)
}

fn with_session<T>(state: &AppState, f: impl FnOnce(&mut ImportSession) -> R<T>) -> R<T> {
    let mut g = state.session();
    let s = g.as_mut().ok_or_else(|| "no hay una importación en revisión".to_string())?;
    f(s)
}

fn plan_view(state: &AppState) -> R<PlanView> {
    let lib = state.require_library()?;
    let free = bytes_free(state, &lib);
    with_session(state, |s| Ok(s.view(free)))
}

#[tauri::command]
pub async fn import_analyze(state: St<'_>, sources: Vec<String>, mode: ImportMode) -> R<PlanView> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        if sources.is_empty() {
            return Err("elige al menos una carpeta de origen".into());
        }
        let mut roots = Vec::new();
        for s in &sources {
            let p = checked_dir(s)?;
            if !p.is_dir() {
                return Err(format!("no existe la carpeta {s}"));
            }
            if scan::is_under(&p, lib.root()) {
                return Err("la biblioteca no puede ser una carpeta de origen".into());
            }
            roots.push(p);
        }
        *st.session() = None;
        let _log = st.start_log("analyze");
        st.cancel.info(&format!(
            "Inicio del análisis en modo {} de {}: {}",
            if mode == ImportMode::Copy { "copiar" } else { "mover" },
            if roots.len() == 1 { "una carpeta".to_string() } else { format!("{} carpetas", roots.len()) },
            roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join("; ")
        ));
        let emit = |p| st.emit_progress(JobProgress::from_core("analyze", p));
        let index = lib.index().map_err(err)?;
        let scanned = scan::scan(
            &roots,
            &ScanOptions { exclude_dirs: Vec::new(), library_root: Some(lib.root().to_path_buf()) },
            &emit,
            &st.cancel,
        );
        for (p, e) in &scanned.errors {
            st.cancel.warn(&format!("No se pudo recorrer {}: {e}", p.display()));
        }
        st.cancel.info(&format!("Escaneo: {} archivos encontrados", scanned.files.len()));
        let thumbs = st.thumbs_dir();
        // Caché del análisis (ADR-0017): si no se puede abrir, se analiza sin ella.
        let cache = match AnalysisCache::open(&st.analysis_cache_path()) {
            Ok(c) => Some(c),
            Err(e) => {
                st.cancel.warn(&format!("Sin caché de análisis (se lee todo): {e}"));
                None
            }
        };
        // Hilos de CPU automáticos (núcleos lógicos menos dos) y lectores por disco físico:
        // el análisis se adapta al equipo (pipeline.rs).
        let ctx = AnalyzeContext {
            platform: &st.platform,
            fs: &st.fs,
            library: &index,
            library_root: lib.root(),
            thumbs_dir: &thumbs,
            threads: 0,
            max_in_flight: 0,
            cache: cache.as_ref(),
        };
        let emit_sync = |p| st.emit_progress(JobProgress::from_core("analyze", p));
        let mut analysis = pipeline::analyze(scanned.files, &ctx, &emit_sync, &st.cancel);
        drop(cache);
        if analysis.cancelled || st.cancel.load(std::sync::atomic::Ordering::SeqCst) {
            st.cancel.warn("Análisis cancelado. Lo ya analizado queda guardado: si vuelves a analizar las mismas carpetas, continúa desde ahí");
            return Err("análisis cancelado".into());
        }
        analysis.errors.extend(scanned.errors);
        let platform = st.platform;
        let session = ImportSession::new(
            roots,
            mode,
            analysis,
            index,
            st.settings().retention,
            Box::new(move |u| platform.utc_to_local(u)),
            now_unix(),
        );
        let view = session.view(bytes_free(&st, &lib));
        st.cancel.info("Análisis terminado: el plan está listo para revisar");
        *st.session() = Some(session);
        Ok(view)
    })
    .await
}

#[tauri::command]
pub fn import_cancel(state: St<'_>) {
    state.cancel.info("Cancelación solicitada: el archivo en curso termina antes de detenerse");
    state.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Pausa el trabajo largo en curso (análisis, importación o Eliminar clones) entre archivos.
#[tauri::command]
pub fn job_pause(state: St<'_>) {
    state.set_paused(true);
}

#[tauri::command]
pub fn job_resume(state: St<'_>) {
    state.set_paused(false);
}

/// Abre la carpeta de registros de actividad en el Explorador (desde Rust: la interfaz no
/// necesita permisos de plugins).
#[tauri::command]
pub fn logs_open_folder() -> R<()> {
    let dir = crate::config::logs_dir();
    std::fs::create_dir_all(&dir).map_err(err)?;
    tauri_plugin_opener::open_path(dir, None::<&str>).map_err(err)
}

#[tauri::command]
pub fn import_plan_view(state: St<'_>) -> R<PlanView> {
    plan_view(&state)
}

#[tauri::command]
pub fn import_plan_rows(state: St<'_>, section: String, offset: u64, limit: u64) -> R<Value> {
    with_session(&state, |s| {
        let p = s.rows(&section, offset, limit)?;
        Ok(json!({ "total": p.total, "rows": p.rows }))
    })
}

#[tauri::command]
pub fn import_near_groups(state: St<'_>) -> R<Value> {
    with_session(&state, |s| Ok(json!(s.near_groups())))
}

#[tauri::command]
pub fn import_set_near_decision(state: St<'_>, group_id: u32, discard: Vec<usize>) -> R<PlanView> {
    with_session(&state, |s| s.set_near_decision(group_id, &discard))?;
    plan_view(&state)
}

#[tauri::command]
pub fn import_clone_families(state: St<'_>, offset: u64, limit: u64, reason: Option<ExclusionReason>) -> R<Value> {
    with_session(&state, |s| {
        let p = s.families(offset, limit, reason);
        Ok(json!({ "total": p.total, "families": p.rows }))
    })
}

#[tauri::command]
pub fn import_set_retention(state: St<'_>, policy: RetentionPolicy) -> R<PlanView> {
    with_session(&state, |s| s.set_retention(policy))?;
    plan_view(&state)
}

#[tauri::command]
pub fn import_set_member_kept(state: St<'_>, index: i64, kept: Option<bool>) -> R<PlanView> {
    with_session(&state, |s| s.set_member_kept(index, kept))?;
    plan_view(&state)
}

#[tauri::command]
pub fn import_set_master(state: St<'_>, family_id: u32, index: i64) -> R<PlanView> {
    with_session(&state, |s| s.set_master(family_id, index))?;
    plan_view(&state)
}

#[tauri::command]
pub fn import_set_excluded_dirs(state: St<'_>, dirs: Vec<String>) -> R<PlanView> {
    let dirs = dirs.iter().map(|d| checked_dir(d)).collect::<R<Vec<_>>>()?;
    with_session(&state, |s| {
        s.set_excluded_dirs(dirs);
        Ok(())
    })?;
    plan_view(&state)
}

#[tauri::command]
pub async fn import_execute(state: St<'_>) -> R<ImportReport> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        let session = st.session().take().ok_or_else(|| "no hay una importación en revisión".to_string())?;
        let _log = st.start_log("execute");
        let emit = |p| st.emit_progress(JobProgress::from_core("execute", p));
        match execute::execute(
            &lib,
            &session.plan,
            &session.analysis.analyzed,
            session.mode,
            &session.sources,
            &st.fs,
            &emit,
            &st.cancel,
        ) {
            Ok(r) => Ok(r),
            Err(e) => {
                // Nada se ejecutó o quedó registrado en el diario: el plan sigue disponible.
                st.cancel.error(&format!("La importación no pudo empezar: {e}"));
                *st.session() = Some(session);
                Err(err(e))
            }
        }
    })
    .await
}

#[tauri::command]
pub fn import_discard(state: St<'_>) {
    *state.session() = None;
}

#[tauri::command]
pub async fn batches_list(state: St<'_>) -> R<Vec<BatchInfo>> {
    let lib = state.require_library()?;
    blocking(move || execute::batches_list(&lib).map_err(err)).await
}

#[tauri::command]
pub async fn batch_undo(state: St<'_>, id: i64) -> R<UndoReport> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        let emit = |p| st.emit_progress(JobProgress::from_core("undo", p));
        execute::undo_batch(&lib, id, &st.fs, &emit).map_err(err)
    })
    .await
}

// ------------------------------------------------------------------ eliminar clones (ADR-0014/0015)

#[tauri::command]
pub async fn release_overview(state: St<'_>, import_batch_id: i64) -> R<ReleaseOverview> {
    let lib = state.require_library()?;
    blocking(move || release::release_overview(&lib, import_batch_id).map_err(err)).await
}

/// Una página de clones de una clase, agrupados por el maestro que se conserva. `offset` y
/// `limit` cuentan grupos.
#[tauri::command]
pub async fn release_groups(
    state: St<'_>,
    import_batch_id: i64,
    class: ReleaseClass,
    offset: u64,
    limit: u64,
) -> R<Value> {
    let lib = state.require_library()?;
    blocking(move || {
        let all: Vec<ReleaseCandidate> = release::release_candidates(&lib, import_batch_id, &[class]).map_err(err)?;
        let clones = all.len();
        let groups = release::group_by_keeper(all);
        let page: Vec<&ReleaseGroup> = groups.iter().skip(offset as usize).take(limit.clamp(1, 200) as usize).collect();
        Ok(json!({ "total": groups.len(), "clones": clones, "groups": page }))
    })
    .await
}

/// Lotes de liberación con archivos preparados esperando la eliminación definitiva (o ya
/// eliminados), para terminarlos desde el Historial. Solo lee el diario.
#[tauri::command]
pub async fn release_pending(state: St<'_>) -> R<Vec<ReleasePending>> {
    let lib = state.require_library()?;
    blocking(move || release::release_pending(&lib).map_err(err)).await
}

#[tauri::command]
pub async fn release_stage(state: St<'_>, import_batch_id: i64, classes: Vec<ReleaseClass>) -> R<ReleaseReport> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        if classes.is_empty() {
            return Err("elige al menos una clase".into());
        }
        let candidates = release::release_candidates(&lib, import_batch_id, &classes).map_err(err)?;
        let _log = st.start_log("release");
        let emit = |p| st.emit_progress(JobProgress::from_core("release", p));
        release::release_stage(&lib, import_batch_id, &candidates, &acervo_win::volume_root, &st.fs, &emit, &st.cancel)
            .map_err(err)
    })
    .await
}

#[tauri::command]
pub async fn release_delete(state: St<'_>, release_batch_id: i64, confirm_count: u64) -> R<ReleaseReport> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        let _log = st.start_log("release");
        let emit = |p| st.emit_progress(JobProgress::from_core("release", p));
        release::release_delete(&lib, release_batch_id, confirm_count, &st.fs, &emit, &st.cancel).map_err(err)
    })
    .await
}

// ------------------------------------------------------------------ verificar biblioteca (ADR-0019)

/// Relee cada archivo de la biblioteca y lo compara con la base. Solo lee.
#[tauri::command]
pub async fn library_verify(state: St<'_>) -> R<VerifyReport> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let _job = st.begin_job()?;
        let _log = st.start_log("verify");
        let emit = |p| st.emit_progress(JobProgress::from_core("verify", p));
        verify::verify_library(&lib, &st.fs, &emit, &st.cancel).map_err(err)
    })
    .await
}

// ------------------------------------------------------------------ personas

/// Tras cambiar personas: actualiza los `.xmp` de los ítems y las sugerencias.
fn after_people_change(lib: &Library, items: &[i64]) -> R<()> {
    let problems = xmp::write_sidecars(lib, items);
    let _ = worker::recluster(lib);
    problems_to_result(problems)
}

#[tauri::command]
pub async fn people_list(state: St<'_>) -> R<Vec<Person>> {
    let lib = state.require_library()?;
    blocking(move || lib.db().people_list().map_err(err)).await
}

#[tauri::command]
pub async fn person_create(state: St<'_>, name: String) -> R<i64> {
    let lib = state.require_library()?;
    blocking(move || lib.db().person_create(&name).map_err(err)).await
}

#[tauri::command]
pub async fn face_clusters(state: St<'_>, offset: u32, limit: u32) -> R<Value> {
    let lib = state.require_library()?;
    blocking(move || {
        let (total, clusters): (u64, Vec<Cluster>) = lib.db().face_clusters(offset, limit.clamp(1, 200)).map_err(err)?;
        Ok(json!({ "total": total, "clusters": clusters }))
    })
    .await
}

#[tauri::command]
pub async fn cluster_assign(
    state: St<'_>,
    cluster_id: i64,
    person_id: Option<i64>,
    new_name: Option<String>,
) -> R<i64> {
    let lib = state.require_library()?;
    blocking(move || {
        let target = match (person_id, new_name) {
            (Some(id), None) => PersonTarget::Existing(id),
            (None, Some(n)) => PersonTarget::New(n),
            _ => return Err("indica una persona existente o un nombre nuevo, no ambos".into()),
        };
        let (person, items) = lib.db().cluster_assign(cluster_id, &target).map_err(err)?;
        after_people_change(&lib, &items)?;
        Ok(person)
    })
    .await
}

#[tauri::command]
pub async fn cluster_dismiss(state: St<'_>, cluster_id: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || lib.db().cluster_dismiss(cluster_id).map_err(err)).await
}

#[tauri::command]
pub async fn person_rename(state: St<'_>, id: i64, name: String) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || {
        let items = lib.db().person_rename(id, &name).map_err(err)?;
        after_people_change(&lib, &items)
    })
    .await
}

#[tauri::command]
pub async fn person_merge(state: St<'_>, from: i64, into: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || {
        let items = lib.db().person_merge(from, into).map_err(err)?;
        after_people_change(&lib, &items)
    })
    .await
}

#[tauri::command]
pub async fn person_delete(state: St<'_>, id: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || {
        let items = lib.db().person_delete(id).map_err(err)?;
        after_people_change(&lib, &items)
    })
    .await
}

#[tauri::command]
pub async fn person_faces(state: St<'_>, id: i64, offset: u32, limit: u32) -> R<Value> {
    let lib = state.require_library()?;
    blocking(move || {
        let (total, faces): (u64, Vec<FaceRef>) = lib.db().person_faces(id, offset, limit.clamp(1, 500)).map_err(err)?;
        Ok(json!({ "total": total, "faces": faces }))
    })
    .await
}

#[tauri::command]
pub async fn person_suggestions(state: St<'_>, id: i64, limit: u32) -> R<Vec<FaceRef>> {
    let lib = state.require_library()?;
    blocking(move || lib.db().person_suggestions(id, limit.clamp(1, 500)).map_err(err)).await
}

#[tauri::command]
pub async fn faces_assign(state: St<'_>, face_ids: Vec<i64>, person_id: Option<i64>) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || {
        let items = lib.db().faces_assign(&face_ids, person_id).map_err(err)?;
        after_people_change(&lib, &items)
    })
    .await
}

#[tauri::command]
pub async fn faces_reject(state: St<'_>, face_ids: Vec<i64>, person_id: i64) -> R<()> {
    let lib = state.require_library()?;
    blocking(move || {
        lib.db().faces_reject(&face_ids, person_id).map_err(err)?;
        let _ = worker::recluster(&lib);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn faces_status(state: St<'_>) -> R<Value> {
    let st = state.inner().clone();
    let lib = state.require_library()?;
    blocking(move || {
        let (pending, done) = lib.db().faces_progress().map_err(err)?;
        let faces: i64 = lib.db().conn().query_row("SELECT COUNT(*) FROM faces", [], |r| r.get(0)).map_err(err)?;
        let slot = st.faces.lock().unwrap_or_else(|e| e.into_inner());
        let device = slot.engine.as_ref().map(|e| e.device()).unwrap_or_else(|| "sin iniciar".into());
        Ok(json!({
            "pending": pending,
            "done": done,
            "faces": faces,
            "running": st.faces_running.load(std::sync::atomic::Ordering::Relaxed),
            "paused": st.faces_paused.load(std::sync::atomic::Ordering::Relaxed),
            "device": device,
            "error": slot.error,
        }))
    })
    .await
}

#[tauri::command]
pub fn faces_set_paused(state: St<'_>, paused: bool) {
    state.faces_paused.store(paused, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_absolute_paths_without_parent_components_are_accepted() {
        assert!(checked_dir(r"D:\Fotos").is_ok());
        assert!(checked_dir(r"  D:\Fotos  ").is_ok());
        assert!(checked_dir(r"Fotos").is_err());
        assert!(checked_dir(r"D:\Fotos\..\Windows").is_err());
        assert!(checked_dir(r"\\srv\rec\fotos").is_ok());
        assert!(checked_dir("").is_err());
    }

    #[test]
    fn problems_become_one_error_message() {
        assert!(problems_to_result(vec![]).is_ok());
        let e = problems_to_result(vec![
            execute::Problem { path: "a".into(), error: "x".into() },
            execute::Problem { path: "b".into(), error: "y".into() },
        ])
        .unwrap_err();
        assert_eq!(e, "a: x\nb: y");
    }
}
