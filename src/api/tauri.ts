// Implementación real del backend: comandos Tauri con los nombres del contrato
// (`backend.ts`). Los argumentos viajan en camelCase y Tauri los pasa a Rust.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Backend } from "./backend.ts";
import type { JobProgress, LogBatch } from "./types.ts";

export function createTauriBackend(): Backend {
  return {
    appState: () => invoke("app_state"),
    libraryOpen: (path) => invoke("library_open", { path }),
    libraryCreate: (path) => invoke("library_create", { path }),
    libraryClose: () => invoke("library_close"),
    // Los diálogos nativos se abren desde Rust: la interfaz no necesita permisos de plugins.
    pickFolder: (title) => invoke("pick_folder", { title }),
    pickFolders: (title) => invoke("pick_folders", { title }),
    settingsGet: () => invoke("settings_get"),
    settingsSet: (settings) => invoke("settings_set", { settings }),

    mediaQuery: (query) => invoke("media_query", { query }),
    mediaTimeline: (query) => invoke("media_timeline", { query }),
    mediaFacets: () => invoke("media_facets"),
    itemDetail: (id) => invoke("item_detail", { id }),
    itemsUpdate: (ids, patch) => invoke("items_update", { ids, patch }),
    itemsAdjustDate: (ids, adjustment) => invoke("items_adjust_date", { ids, adjustment }),
    itemsAdjustPreview: (ids, adjustment) => invoke("items_adjust_preview", { ids, adjustment }),
    itemReveal: (id) => invoke("item_reveal", { id }),
    itemOpenExternal: (id) => invoke("item_open_external", { id }),
    videoPlayback: (id) => invoke("video_playback", { id }),
    videoPrepare: (id) => invoke("video_prepare", { id }),
    videoStatus: (id) => invoke("video_status", { id }),
    videoCancel: (id) => invoke("video_cancel", { id }),
    videoEnhanceCaps: () => invoke("video_enhance_caps"),
    videoEnhancePreview: (ids, options) => invoke("video_enhance_preview", { ids, options }),
    videoEnhance: (ids, options) => invoke("video_enhance", { ids, options }),
    tagsList: () => invoke("tags_list"),
    tagRename: (id, name) => invoke("tag_rename", { id, name }),
    tagDelete: (id) => invoke("tag_delete", { id }),

    importAnalyze: (sources, mode) => invoke("import_analyze", { sources, mode }),
    importCancel: () => invoke("import_cancel"),
    jobPause: () => invoke("job_pause"),
    jobResume: () => invoke("job_resume"),
    logsOpenFolder: () => invoke("logs_open_folder"),
    importPlanView: () => invoke("import_plan_view"),
    importPlanRows: (section, offset, limit) => invoke("import_plan_rows", { section, offset, limit }),
    importNearGroups: () => invoke("import_near_groups"),
    importSetNearDecision: (groupId, discard) => invoke("import_set_near_decision", { groupId, discard }),
    importCloneFamilies: (offset, limit, reason) => invoke("import_clone_families", { offset, limit, reason }),
    importSetRetention: (policy) => invoke("import_set_retention", { policy }),
    importSetMemberKept: (index, kept) => invoke("import_set_member_kept", { index, kept }),
    importSetMaster: (familyId, index) => invoke("import_set_master", { familyId, index }),
    importSetExcludedDirs: (dirs) => invoke("import_set_excluded_dirs", { dirs }),
    importExecute: () => invoke("import_execute"),
    importDiscard: () => invoke("import_discard"),

    batchesList: () => invoke("batches_list"),
    batchUndo: (id) => invoke("batch_undo", { id }),

    releaseOverview: (importBatchId) => invoke("release_overview", { importBatchId }),
    // El contrato nombra el argumento `class` (palabra reservada en TS, por eso `cls` aquí).
    releaseGroups: (importBatchId, cls, offset, limit) =>
      invoke("release_groups", { importBatchId, class: cls, offset, limit }),
    releasePending: () => invoke("release_pending"),
    releaseStage: (importBatchId, classes) => invoke("release_stage", { importBatchId, classes }),
    releaseDelete: (releaseBatchId, confirmCount) => invoke("release_delete", { releaseBatchId, confirmCount }),
    libraryVerify: () => invoke("library_verify"),

    peopleList: () => invoke("people_list"),
    personCreate: (name) => invoke("person_create", { name }),
    faceClusters: (offset, limit) => invoke("face_clusters", { offset, limit }),
    clusterAssign: (clusterId, personId, newName) => invoke("cluster_assign", { clusterId, personId, newName }),
    clusterDismiss: (clusterId) => invoke("cluster_dismiss", { clusterId }),
    personRename: (id, name) => invoke("person_rename", { id, name }),
    personMerge: (from, into) => invoke("person_merge", { from, into }),
    personDelete: (id) => invoke("person_delete", { id }),
    personFaces: (id, offset, limit) => invoke("person_faces", { id, offset, limit }),
    personSuggestions: (id, limit) => invoke("person_suggestions", { id, limit }),
    facesAssign: (faceIds, personId) => invoke("faces_assign", { faceIds, personId }),
    facesReject: (faceIds, personId) => invoke("faces_reject", { faceIds, personId }),
    facesStatus: () => invoke("faces_status"),
    facesSetPaused: (paused) => invoke("faces_set_paused", { paused }),

    onProgress: async (cb) => {
      const un = await listen<JobProgress>("job-progress", (e) => cb(e.payload));
      return un;
    },
    onLog: async (cb) => {
      const un = await listen<LogBatch>("job-log", (e) => cb(e.payload));
      return un;
    },
  };
}
