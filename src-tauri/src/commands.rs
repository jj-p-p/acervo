//! Tauri commands: one function per contract command (`src/api/backend.ts`), with the same
//! names and arguments. They are thin: they validate, call the core and serialize.
//!
//! Every command that touches the library database or the import session is `async` and
//! runs in [`blocking`]: a synchronous command runs on the window thread, and if the database
//! is busy with a long job the window stops responding and Windows closes it. The
//! test `sync_commands_never_touch_the_library` watches for this (ADR-0024).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acervo_core::adjust::{adjust_dates, AdjustPreview, AdjustReport, DateAdjustment};
use acervo_core::analysis_cache::AnalysisCache;
use acervo_core::db::faces::{Cluster, FaceRef, Person, PersonTarget};
use acervo_core::execute::{self, BatchInfo, ImportReport, RecoveryReport, UndoReport};
use acervo_core::library::{Library, META_DIR};
use acervo_core::model::{ExclusionReason, ImportMode, RetentionPolicy};
use acervo_core::pipeline::{self, AnalyzeContext};
use acervo_core::platform::{FaceEngine, Platform};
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
use crate::session::{ImportSession, PlanView, SessionOwner};
use crate::state::{AppState, JobProgress};
use crate::worker;

type St<'a> = State<'a, Arc<AppState>>;
type R<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

/// Runs `f` in a worker thread (does not block the interface).
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("el trabajo terminó de forma inesperada: {e}"))?
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryInfo {
    path: String,
    name: String,
    item_count: u64,
    /// Report of the recovery on open, only if there was something the user should know
    /// (serious alerts or problems). `None` in `app_state`.
    recovery: Option<RecoveryReport>,
}

fn info(lib: &Library) -> LibraryInfo {
    LibraryInfo { path: lib.root().display().to_string(), name: lib.name(), item_count: lib.db().item_count().unwrap_or(0), recovery: None }
}

/// Notes in `registro.log` what recovery found and returns the report if the
/// user must see it (ADR-0024).
fn report_recovery(root: &Path, r: RecoveryReport) -> Option<RecoveryReport> {
    if r.completed + r.failed + r.reverted + r.postponed > 0 {
        crate::crashlog::line(&format!(
            "recuperación de {}: {} completadas, {} fallidas, {} revertidas, {} pospuestas",
            root.display(),
            r.completed,
            r.failed,
            r.reverted,
            r.postponed
        ));
    }
    for a in &r.alerts {
        crate::crashlog::line(&format!("recuperación, ALERTA: {}: {}", a.path, a.error));
    }
    for p in &r.problems {
        crate::crashlog::line(&format!("recuperación, problema: {}: {}", p.path, p.error));
    }
    (!r.alerts.is_empty() || !r.problems.is_empty()).then_some(r)
}

/// How long to wait for a previous instance of the same library to finish closing
/// (the worker or the protocol may hold it a moment longer).
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Validates a folder coming from the interface: absolute, without `..`.
pub fn checked_dir(p: &str) -> R<PathBuf> {
    let path = PathBuf::from(p.trim());
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("la ruta debe ser absoluta y sin '..': {p}"));
    }
    Ok(path)
}

// ------------------------------------------------------------------ application and library

#[tauri::command]
pub async fn app_state(state: St<'_>) -> R<Value> {
    let st = state.inner().clone();
    blocking(move || {
        let lib = st.library();
        Ok(json!({
            "library": lib.as_deref().map(info),
            "recentLibraries": st.config().recent_libraries.clone(),
            "version": env!("CARGO_PKG_VERSION"),
            // So that the interface resumes what it was doing after reloading (ADR-0024).
            "busyJob": st.current_job(),
            "busy": st.is_busy(),
            "hasSession": st.session().is_some(),
        }))
    })
    .await
}

/// Opens the library. The caller has reserved the job ([`AppState::begin_job`]): neither
/// recovery nor the library switch run with a live job (ADR-0024).
fn open_library_no_config(state: &AppState, root: &Path) -> R<LibraryInfo> {
    // The current library is dropped before opening: if it is the same one, its lock is released
    // as soon as the worker and the protocol finish what they have in hand.
    *state.session() = None;
    state.set_library(None);
    state.forget_free_space();
    let started = std::time::Instant::now();
    let (lib, recovery) = loop {
        match Library::open(root, &state.fs) {
            Err(acervo_core::db::Error::Locked(_)) if started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            r => break r.map_err(err)?,
        }
    };
    let _ = acervo_win::set_hidden(&lib.root().join(META_DIR));
    let mut i = info(&lib);
    i.recovery = report_recovery(lib.root(), recovery);
    *state.session() = None;
    state.set_library(Some(Arc::new(lib)));
    Ok(i)
}

/// [`open_library_no_config`] and notes it first in the recent ones.
fn open_library(state: &AppState, root: &Path) -> R<LibraryInfo> {
    let i = open_library_no_config(state, root)?;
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
        let _job = st.begin_job().map_err(|_| BUSY_LIBRARY.to_string())?;
        open_library(&st, &root)
    })
    .await
}

const BUSY_LIBRARY: &str = "hay un trabajo en curso; espera a que termine o cancélalo antes de cambiar de biblioteca";

#[tauri::command]
pub async fn library_create(state: St<'_>, path: String) -> R<LibraryInfo> {
    let st = state.inner().clone();
    blocking(move || {
        let root = checked_dir(&path)?;
        let _job = st.begin_job().map_err(|_| BUSY_LIBRARY.to_string())?;
        drop(Library::create(&root).map_err(err)?);
        open_library(&st, &root)
    })
    .await
}

/// Closes the library. It refuses with a job in progress: it must be awaited or cancelled.
#[tauri::command]
pub async fn library_close(state: St<'_>) -> R<()> {
    let st = state.inner().clone();
    blocking(move || close_library(&st)).await
}

fn close_library(state: &AppState) -> R<()> {
    let _job = state.begin_job().map_err(|_| BUSY_LIBRARY.to_string())?;
    *state.session() = None;
    state.set_library(None);
    state.forget_free_space();
    Ok(())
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

/// Protected synchronous command: a panic becomes an error instead of closing the app.
fn guarded<T>(f: impl FnOnce() -> R<T>) -> R<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err("fallo interno; quedó anotado en el registro de diagnóstico".into()))
}

#[tauri::command]
pub fn settings_get(state: St<'_>) -> R<Settings> {
    guarded(|| Ok(state.settings()))
}

#[tauri::command]
pub async fn settings_set(state: St<'_>, settings: Settings) -> R<()> {
    let st = state.inner().clone();
    blocking(move || {
        let s = settings.sanitized()?;
        st.config().settings = s;
        st.save_config()
    })
    .await
}

// ------------------------------------------------------------------ library: queries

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

// ------------------------------------------------------------------ import

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn bytes_free(state: &AppState, lib: &Library) -> u64 {
    state.free_space_cached(lib.root())
}

fn with_session<T>(state: &AppState, f: impl FnOnce(&mut ImportSession) -> R<T>) -> R<T> {
    let mut g = state.session();
    let s = g.as_mut().ok_or_else(|| "no hay una importación en revisión".to_string())?;
    f(s)
}

/// Summary of the plan. Free space is queried outside the session lock.
fn plan_view(state: &AppState) -> R<PlanView> {
    let lib = state.require_library()?;
    let free = bytes_free(state, &lib);
    with_session(state, |s| Ok(s.view(free)))
}

/// Runs `f` on the session in a worker thread (replanning can take seconds with
/// hundreds of thousands of files).
async fn session_cmd<T: Send + 'static>(state: &Arc<AppState>, f: impl FnOnce(&AppState) -> R<T> + Send + 'static) -> R<T> {
    let st = state.clone();
    blocking(move || f(&st)).await
}

#[tauri::command]
pub async fn import_analyze(state: St<'_>, sources: Vec<String>, mode: ImportMode) -> R<PlanView> {
    let st = state.inner().clone();
    let (lib, generation) = st.library_with_generation().ok_or_else(|| "no hay una biblioteca abierta".to_string())?;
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
            // Resolved too: a junction, mapped drive or short name can reach the library by another path.
            if scan::is_under(&p, lib.root()) || scan::is_under_resolved(&p, lib.root()) {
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
        let scanned =
            scan::scan(&roots, &ScanOptions { exclude_dirs: Vec::new(), library_root: Some(lib.root().to_path_buf()) }, &emit, &st.cancel);
        for (p, e) in &scanned.errors {
            st.cancel.warn(&format!("No se pudo recorrer {}: {e}", p.display()));
        }
        st.cancel.info(&format!("Escaneo: {} archivos encontrados", scanned.files.len()));
        let thumbs = st.thumbs_dir();
        // Analysis cache (ADR-0017): if it cannot be opened, the analysis runs without it.
        let cache = match AnalysisCache::open(&st.analysis_cache_path()) {
            Ok(c) => Some(c),
            Err(e) => {
                st.cancel.warn(&format!("Sin caché de análisis (se lee todo): {e}"));
                None
            }
        };
        // Automatic CPU threads (logical cores minus two) and readers per physical disk:
        // the analysis adapts to the machine (pipeline.rs).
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
            st.cancel
                .warn("Análisis cancelado. Lo ya analizado queda guardado: si vuelves a analizar las mismas carpetas, continúa desde ahí");
            return Err("análisis cancelado".into());
        }
        analysis.errors.extend(scanned.errors);
        let platform = st.platform;
        let mut session = ImportSession::new(
            roots,
            mode,
            analysis,
            index,
            st.settings().retention,
            Box::new(move |u| platform.utc_to_local(u)),
            now_unix(),
        );
        session.owner = Some(SessionOwner { root: lib.root().to_path_buf(), generation });
        let view = session.view(bytes_free(&st, &lib));
        // The session is only stored if the library is still the same opening.
        let mut g = st.session();
        let current = st.library_with_generation().map(|(l, g)| (l.root().to_path_buf(), g));
        if current != Some((lib.root().to_path_buf(), generation)) {
            return Err("la biblioteca cambió durante el análisis; vuelve a analizar".into());
        }
        st.cancel.info("Análisis terminado: el plan está listo para revisar");
        *g = Some(session);
        Ok(view)
    })
    .await
}

#[tauri::command]
pub fn import_cancel(state: St<'_>) {
    state.cancel.info("Cancelación solicitada: el archivo en curso termina antes de detenerse");
    state.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Pauses the long job in progress (analysis, import or Delete clones) between files.
#[tauri::command]
pub fn job_pause(state: St<'_>) {
    state.set_paused(true);
}

#[tauri::command]
pub fn job_resume(state: St<'_>) {
    state.set_paused(false);
}

/// Opens the activity logs folder in Explorer (from Rust: the interface does not
/// need plugin permissions).
#[tauri::command]
pub fn logs_open_folder() -> R<()> {
    guarded(|| {
        let dir = crate::config::logs_dir();
        std::fs::create_dir_all(&dir).map_err(err)?;
        tauri_plugin_opener::open_path(dir, None::<&str>).map_err(err)
    })
}

#[tauri::command]
pub async fn import_plan_view(state: St<'_>) -> R<PlanView> {
    session_cmd(state.inner(), plan_view).await
}

#[tauri::command]
pub async fn import_plan_rows(state: St<'_>, section: String, offset: u64, limit: u64) -> R<Value> {
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| {
            let p = s.rows(&section, offset, limit)?;
            Ok(json!({ "total": p.total, "rows": p.rows }))
        })
    })
    .await
}

#[tauri::command]
pub async fn import_near_groups(state: St<'_>) -> R<Value> {
    session_cmd(state.inner(), |st| with_session(st, |s| Ok(json!(s.near_groups())))).await
}

#[tauri::command]
pub async fn import_set_near_decision(state: St<'_>, group_id: u32, discard: Vec<usize>) -> R<PlanView> {
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| s.set_near_decision(group_id, &discard))?;
        plan_view(st)
    })
    .await
}

#[tauri::command]
pub async fn import_clone_families(state: St<'_>, offset: u64, limit: u64, reason: Option<ExclusionReason>) -> R<Value> {
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| {
            let p = s.families(offset, limit, reason);
            Ok(json!({ "total": p.total, "families": p.rows }))
        })
    })
    .await
}

#[tauri::command]
pub async fn import_set_retention(state: St<'_>, policy: RetentionPolicy) -> R<PlanView> {
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| s.set_retention(policy))?;
        plan_view(st)
    })
    .await
}

#[tauri::command]
pub async fn import_set_member_kept(state: St<'_>, index: i64, kept: Option<bool>) -> R<PlanView> {
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| s.set_member_kept(index, kept))?;
        plan_view(st)
    })
    .await
}

#[tauri::command]
pub async fn import_set_master(state: St<'_>, family_id: u32, index: i64) -> R<PlanView> {
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| s.set_master(family_id, index))?;
        plan_view(st)
    })
    .await
}

#[tauri::command]
pub async fn import_set_excluded_dirs(state: St<'_>, dirs: Vec<String>) -> R<PlanView> {
    let dirs = dirs.iter().map(|d| checked_dir(d)).collect::<R<Vec<_>>>()?;
    session_cmd(state.inner(), move |st| {
        with_session(st, |s| {
            s.set_excluded_dirs(dirs);
            Ok(())
        })?;
        plan_view(st)
    })
    .await
}

#[tauri::command]
pub async fn import_execute(state: St<'_>) -> R<ImportReport> {
    let st = state.inner().clone();
    let (lib, generation) = st.library_with_generation().ok_or_else(|| "no hay una biblioteca abierta".to_string())?;
    blocking(move || {
        let _job = st.begin_job()?;
        let session = st.session().take().ok_or_else(|| "no hay una importación en revisión".to_string())?;
        // A plan is only executed in the library and the opening it was analyzed for.
        session.check_owner(lib.root(), generation)?;
        let _log = st.start_log("execute");
        let emit = |p| st.emit_progress(JobProgress::from_core("execute", p));
        let result =
            execute::execute(&lib, &session.plan, &session.analysis.analyzed, session.mode, &session.sources, &st.fs, &emit, &st.cancel);
        st.forget_free_space();
        match result {
            Ok(r) => Ok(r),
            Err(e) if !matches!(e, acervo_core::db::Error::Interrupted { .. }) => {
                // Nothing was executed or recorded in the journal: the plan is still available.
                st.cancel.error(&format!("La importación no pudo empezar: {e}"));
                *st.session() = Some(session);
                Err(err(e))
            }
            Err(e) => {
                // The batch has already started: the plan is not offered again (ADR-0024). What was done
                // stays in the history and recovery finishes what is missing.
                crate::crashlog::line(&format!("importación interrumpida: {e}"));
                st.cancel.error(&format!("{e}"));
                Err(format!("{e}. Revisa el historial; si el problema sigue, cierra y vuelve a abrir la biblioteca."))
            }
        }
    })
    .await
}

#[tauri::command]
pub async fn import_discard(state: St<'_>) -> R<()> {
    let st = state.inner().clone();
    blocking(move || {
        *st.session() = None;
        Ok(())
    })
    .await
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

// ------------------------------------------------------------------ delete clones (ADR-0014/0015)

#[tauri::command]
pub async fn release_overview(state: St<'_>, import_batch_id: i64) -> R<ReleaseOverview> {
    let lib = state.require_library()?;
    blocking(move || release::release_overview(&lib, import_batch_id).map_err(err)).await
}

/// A page of clones of a class, grouped by the master that is kept. `offset` and
/// `limit` count groups.
#[tauri::command]
pub async fn release_groups(state: St<'_>, import_batch_id: i64, class: ReleaseClass, offset: u64, limit: u64) -> R<Value> {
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

/// Release batches with staged files awaiting final deletion (or already
/// deleted), to finish them from the History. It only reads the journal.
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
        release::release_stage(&lib, import_batch_id, &candidates, &acervo_win::volume_root, &st.fs, &emit, &st.cancel).map_err(err)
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

// ------------------------------------------------------------------ verify library (ADR-0019)

/// Rereads each library file and compares it with the database. Read-only.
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

// ------------------------------------------------------------------ people

/// After changing people: updates the items' `.xmp` files and the suggestions.
fn after_people_change(lib: &Library, items: &[i64]) -> R<()> {
    let problems = xmp::write_sidecars(lib, items);
    recluster_logged(lib);
    problems_to_result(problems)
}

/// Regroups the faces; if it fails, it notes it (the suggestions stay as they were).
fn recluster_logged(lib: &Library) {
    if let Err(e) = worker::recluster(lib) {
        crate::crashlog::line(&format!("caras: no se pudo reagrupar: {e}"));
    }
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
pub async fn cluster_assign(state: St<'_>, cluster_id: i64, person_id: Option<i64>, new_name: Option<String>) -> R<i64> {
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
        recluster_logged(&lib);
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

    /// Body (text) of function `name` in `src`: from its signature to the next top-level
    /// function.
    pub(crate) fn fn_body<'a>(src: &'a str, name: &str) -> &'a str {
        let start = src.find(&format!("fn {name}(")).unwrap_or_else(|| panic!("no está {name}"));
        let rest = &src[start..];
        let end = rest[1..]
            .find(
                "
#[",
            )
            .or_else(|| {
                rest[1..].find(
                    "
fn ",
                )
            })
            .or_else(|| {
                rest[1..].find(
                    "
pub ",
                )
            })
            .map_or(rest.len(), |e| e + 1);
        &rest[..end]
    }

    /// Opening, creating or closing a library reserve the job: with one in progress they are refused
    /// and recovery never runs over a live job (ADR-0024). `AppState` drags in the
    /// window and cannot be created in a test, so the code is inspected.
    #[test]
    fn changing_the_library_is_refused_while_a_job_runs() {
        let src = include_str!("commands.rs");
        for f in ["library_open", "library_create", "close_library"] {
            let body = fn_body(src, f);
            assert!(
                body.contains(".begin_job()"),
                "{f} debe reservar el trabajo:
{body}"
            );
        }
        let close = fn_body(src, "close_library");
        let reserve = close.find(".begin_job()").unwrap();
        assert!(reserve < close.find("set_library(None)").unwrap(), "reserva antes de soltar la biblioteca");
        let open = fn_body(src, "open_library_no_config");
        assert!(open.contains("Error::Locked"), "espera a que la instancia anterior se suelte");
    }

    /// No synchronous command (it runs on the window thread) touches the database, the library
    /// or the import session: if a long job holds them busy, the window
    /// freezes and Windows closes it (ADR-0024).
    #[test]
    fn sync_commands_never_touch_the_library() {
        const FORBIDDEN: [&str; 9] = [
            "require_library",
            ".db()",
            ".library()",
            "library_with_generation",
            "session()",
            "with_session",
            "plan_view",
            "video_item",
            "serve::item",
        ];
        let mut checked = 0;
        for (file, src) in [("commands.rs", include_str!("commands.rs")), ("video.rs", include_str!("video.rs"))] {
            let src = &src[..src.find("#[cfg(test)]").unwrap_or(src.len())];
            for (i, _) in src.match_indices("#[tauri::command]") {
                let after = src[i..].lines().nth(1).unwrap_or("");
                if after.contains("async fn") {
                    continue;
                }
                let name = after.split("fn ").nth(1).and_then(|r| r.split('(').next()).unwrap_or("?");
                let body = fn_body(&src[i..], name);
                for bad in FORBIDDEN {
                    assert!(!body.contains(bad), "{file}: el comando síncrono {name} usa {bad}");
                }
                checked += 1;
            }
        }
        assert!(checked >= 5, "la revisión encontró los comandos síncronos ({checked})");
    }
}
