//! Acervo's Tauri shell: commands, `acervo://` protocol and background work. The
//! logic lives in `acervo-core`; here it is only joined to the interface and to Windows.

#![warn(clippy::undocumented_unsafe_blocks)]
pub mod activity;
pub mod commands;
pub mod config;
pub mod crashlog;
pub mod enhance;
pub mod power;
pub mod protocol;
pub mod serve;
pub mod session;
pub mod state;
pub mod taskbar;
pub mod video;
pub mod worker;

use std::sync::Arc;

use tauri::Manager;

use crate::state::AppState;

pub fn run() {
    crashlog::install();
    let state = Arc::new(AppState::new());
    let for_protocol = state.clone();
    let pools = serve::Pools::new();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(state.clone())
        .register_asynchronous_uri_scheme_protocol("acervo", move |_ctx, request, responder| {
            pools.dispatch(for_protocol.clone(), request, move |r| responder.respond(r));
        })
        .setup(move |app| {
            if let Ok(dir) = app.path().resource_dir() {
                let res = dir.join("resources");
                let _ = state.resources.set(if res.is_dir() { res } else { dir });
            }
            let _ = state.app.set(app.handle().clone());
            let handle = app.handle().clone();
            let _ = state.progress_sink.set(Box::new(move |p| {
                let _ = tauri::Emitter::emit(&handle, "job-progress", p);
            }));
            let st = state.clone();
            std::thread::Builder::new().name("acervo-trabajador".into()).spawn(move || worker::run(st))?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_state,
            commands::library_open,
            commands::library_create,
            commands::library_close,
            commands::pick_folder,
            commands::pick_folders,
            commands::settings_get,
            commands::settings_set,
            commands::media_query,
            commands::media_timeline,
            commands::media_facets,
            commands::item_detail,
            commands::items_update,
            commands::items_adjust_date,
            commands::items_adjust_preview,
            commands::item_reveal,
            commands::item_open_external,
            commands::tags_list,
            commands::tag_rename,
            commands::tag_delete,
            commands::import_analyze,
            commands::import_cancel,
            commands::job_pause,
            commands::job_resume,
            commands::logs_open_folder,
            commands::import_plan_view,
            commands::import_plan_rows,
            commands::import_near_groups,
            commands::import_set_near_decision,
            commands::import_clone_families,
            commands::import_set_retention,
            commands::import_set_member_kept,
            commands::import_set_master,
            commands::import_set_excluded_dirs,
            commands::import_execute,
            commands::import_discard,
            commands::batches_list,
            commands::batch_undo,
            commands::release_overview,
            commands::release_groups,
            commands::release_pending,
            commands::release_stage,
            commands::release_delete,
            commands::library_verify,
            commands::people_list,
            commands::person_create,
            commands::face_clusters,
            commands::cluster_assign,
            commands::cluster_dismiss,
            commands::person_rename,
            commands::person_merge,
            commands::person_delete,
            commands::person_faces,
            commands::person_suggestions,
            commands::faces_assign,
            commands::faces_reject,
            commands::faces_status,
            commands::faces_set_paused,
            video::video_playback,
            video::video_prepare,
            video::video_status,
            video::video_cancel,
            enhance::video_enhance_caps,
            enhance::video_enhance_preview,
            enhance::video_enhance,
        ])
        .build(tauri::generate_context!())
        .unwrap_or_else(|e| {
            crashlog::line(&format!("no se pudo iniciar: {e}"));
            panic!("no se pudo iniciar Acervo: {e}")
        })
        .run(|_, event| {
            if let tauri::RunEvent::Exit = event {
                crashlog::line("cierre normal");
            }
        });
}
