// Backend interface as the UI sees it. The real implementation (`tauri.ts`) calls
// `invoke(<command>, args)` with the command names below; `mock.ts` is an
// in-memory implementation for developing in the browser and for tests.
//
// CONTRACT with src-tauri: the name of each Tauri command is the one given in the comment and
// the arguments are passed as an object with the given keys (camelCase).

import type {
  AdjustPreview,
  AdjustReport,
  AppState,
  BatchInfo,
  Cluster,
  DateAdjustment,
  FaceRef,
  Facets,
  FacesStatus,
  ImportMode,
  CloneFamily,
  ImportReport,
  ItemDetail,
  ItemPatch,
  ProxyStatus,
  VideoPlayback,
  LibraryInfo,
  MediaQuery,
  MonthBucket,
  NearGroupView,
  Person,
  PlanRow,
  PlanSection,
  PlanView,
  ReleaseGroup,
  RetentionPolicy,
  ReleaseClass,
  ReleaseOverview,
  ReleasePending,
  ReleaseReport,
  QueryResult,
  Settings,
  UndoReport,
  VerifyReport,
  EnhanceCaps,
  EnhanceOptions,
  EnhancePreview,
  EnhanceReport,
} from "./types";

export interface Backend {
  // app_state {}
  appState(): Promise<AppState>;
  // library_open { path }
  libraryOpen(path: string): Promise<LibraryInfo>;
  // library_create { path }  (the folder must be empty or not exist)
  libraryCreate(path: string): Promise<LibraryInfo>;
  // library_close {}
  libraryClose(): Promise<void>;
  // pick_folder { title }  -> path or null (native dialog)
  pickFolder(title: string): Promise<string | null>;
  // pick_folders { title } -> paths (multiple selection)
  pickFolders(title: string): Promise<string[]>;

  // settings_get {} / settings_set { settings }
  settingsGet(): Promise<Settings>;
  settingsSet(settings: Settings): Promise<void>;

  // media_query { query }
  mediaQuery(query: MediaQuery): Promise<QueryResult>;
  // media_timeline { query }  (ignores offset/limit)
  mediaTimeline(query: MediaQuery): Promise<MonthBucket[]>;
  // media_facets {}
  mediaFacets(): Promise<Facets>;
  // item_detail { id }
  itemDetail(id: number): Promise<ItemDetail>;
  // items_update { ids, patch }
  itemsUpdate(ids: number[], patch: ItemPatch): Promise<void>;
  // items_adjust_date { ids, adjustment }
  itemsAdjustDate(ids: number[], adjustment: DateAdjustment): Promise<AdjustReport>;
  // items_adjust_preview { ids, adjustment }  (current and new date, touching nothing)
  itemsAdjustPreview(ids: number[], adjustment: DateAdjustment): Promise<AdjustPreview[]>;
  // item_reveal { id }  (opens Explorer with the file selected)
  itemReveal(id: number): Promise<void>;
  // item_open_external { id }  (opens with the system's default app)
  itemOpenExternal(id: number): Promise<void>;
  // video_playback { id }  (how to play it; probes the file the first time. ADR-0021)
  videoPlayback(id: number): Promise<VideoPlayback>;
  // video_prepare { id }  (starts the compatible copy if needed; idempotent)
  videoPrepare(id: number): Promise<ProxyStatus>;
  // video_status { id } / video_cancel { id }
  videoStatus(id: number): Promise<ProxyStatus>;
  videoCancel(id: number): Promise<void>;
  // video_enhance_caps {}  (what this machine can do to enhance videos; ADR-0022)
  videoEnhanceCaps(): Promise<EnhanceCaps>;
  // video_enhance_preview { ids, options }  (what will be done to each video; probes each file)
  videoEnhancePreview(ids: number[], options: EnhanceOptions): Promise<EnhancePreview>;
  // video_enhance { ids, options }  -> emits `job-progress` with job "enhance". Generates the enhanced
  // version of each video, one at a time, as a version of its original (undoable from the History).
  videoEnhance(ids: number[], options: EnhanceOptions): Promise<EnhanceReport>;
  // tags_list {}
  tagsList(): Promise<{ id: number; name: string; count: number }[]>;
  // tag_rename { id, name } / tag_delete { id }
  tagRename(id: number, name: string): Promise<void>;
  tagDelete(id: number): Promise<void>;

  // import_analyze { sources, mode }  -> emits `job-progress` with job "analyze"
  importAnalyze(sources: string[], mode: ImportMode): Promise<PlanView>;
  // import_cancel {}  (cancels the analysis, execution or Delete clones in progress)
  importCancel(): Promise<void>;
  // job_pause {} / job_resume {}  (pauses or resumes the long job in progress between files;
  // progress is emitted again with `paused`. ADR-0017)
  jobPause(): Promise<void>;
  jobResume(): Promise<void>;
  // logs_open_folder {}  (opens the activity logs folder in Explorer)
  logsOpenFolder(): Promise<void>;
  // import_plan_view {}
  importPlanView(): Promise<PlanView>;
  // import_plan_rows { section, offset, limit }
  importPlanRows(section: PlanSection, offset: number, limit: number): Promise<{ total: number; rows: PlanRow[] }>;
  // import_near_groups {}
  importNearGroups(): Promise<NearGroupView[]>;
  // import_set_near_decision { groupId, discard }  (indexes to discard within the group)
  importSetNearDecision(groupId: number, discard: number[]): Promise<PlanView>;
  // import_clone_families { offset, limit, reason }  (families with at least one clone, ADR-0015;
  // with `reason`, only those with a clone of that class, so total and pages match)
  importCloneFamilies(
    offset: number,
    limit: number,
    reason: import("../lib/clones.ts").CloneReason | null,
  ): Promise<{ total: number; families: CloneFamily[] }>;
  // import_set_retention { policy }  (retention policy of this import)
  importSetRetention(policy: RetentionPolicy): Promise<PlanView>;
  // import_set_member_kept { index, kept }  (manual decision per version; null = go back to the
  // policy). The backend never leaves a family without kept versions.
  importSetMemberKept(index: number, kept: boolean | null): Promise<PlanView>;
  // import_set_master { familyId, index }  (manually chooses the family's master)
  importSetMaster(familyId: number, index: number): Promise<PlanView>;
  // import_set_excluded_dirs { dirs }
  importSetExcludedDirs(dirs: string[]): Promise<PlanView>;
  // import_execute {}  -> emits `job-progress` with job "execute"
  importExecute(): Promise<ImportReport>;
  // import_discard {}  (forgets the in-memory plan)
  importDiscard(): Promise<void>;

  // batches_list {}
  batchesList(): Promise<BatchInfo[]>;
  // batch_undo { id }  -> emits `job-progress` with job "undo"
  batchUndo(id: number): Promise<UndoReport>;

  // release_overview { importBatchId }  (ADR-0014)
  releaseOverview(importBatchId: number): Promise<ReleaseOverview>;
  // release_groups { importBatchId, class, offset, limit }: clones grouped by the master that
  // is kept; `offset`, `limit` and `total` count groups, `clones` is the total of clones.
  releaseGroups(
    importBatchId: number,
    cls: ReleaseClass,
    offset: number,
    limit: number,
  ): Promise<{ total: number; clones: number; groups: ReleaseGroup[] }>;
  // release_pending {}  (release batches with staged files not deleted or already
  // deleted, from newest to oldest; it only reads the journal)
  releasePending(): Promise<ReleasePending[]>;
  // release_stage { importBatchId, classes }  -> emits `job-progress` with job "release".
  // Compares byte by byte and moves to "<disk>\Acervo - clones por eliminar\<batch>". Undoable
  // with batch_undo(releaseBatchId).
  releaseStage(importBatchId: number, classes: ReleaseClass[]): Promise<ReleaseReport>;
  // release_delete { releaseBatchId, confirmCount }  -> emits `job-progress` with job "release".
  // Compares byte by byte again and permanently deletes. confirmCount = the count the
  // user typed; if it does not match what was staged, nothing is deleted.
  releaseDelete(releaseBatchId: number, confirmCount: number): Promise<ReleaseReport>;

  // library_verify {}  -> emits `job-progress` with job "verify" (ADR-0019). Rereads each file of
  // the library without the system cache and compares it with the database. Read-only: it changes nothing.
  // It is paused with job_pause and cancelled with import_cancel.
  libraryVerify(): Promise<VerifyReport>;

  // people_list {}
  peopleList(): Promise<Person[]>;
  // person_create { name }  -> id (error if a person with that name already exists)
  personCreate(name: string): Promise<number>;
  // face_clusters { offset, limit }  (groups of faces without a person, from largest to smallest)
  faceClusters(offset: number, limit: number): Promise<{ total: number; clusters: Cluster[] }>;
  // cluster_assign { clusterId, personId, newName }  (one of the two) -> the person's id
  clusterAssign(clusterId: number, personId: number | null, newName: string | null): Promise<number>;
  // cluster_dismiss { clusterId }  (they are not faces of interest: they are hidden)
  clusterDismiss(clusterId: number): Promise<void>;
  // person_rename { id, name } / person_merge { from, into } / person_delete { id }
  personRename(id: number, name: string): Promise<void>;
  personMerge(from: number, into: number): Promise<void>;
  personDelete(id: number): Promise<void>;
  // person_faces { id, offset, limit }
  personFaces(id: number, offset: number, limit: number): Promise<{ total: number; faces: FaceRef[] }>;
  // person_suggestions { id, limit }
  personSuggestions(id: number, limit: number): Promise<FaceRef[]>;
  // faces_assign { faceIds, personId }  (personId null = quitar persona)
  facesAssign(faceIds: number[], personId: number | null): Promise<void>;
  // faces_reject { faceIds, personId }  (this is not that person: it stops being suggested)
  facesReject(faceIds: number[], personId: number): Promise<void>;
  // faces_status {} / faces_set_paused { paused }
  facesStatus(): Promise<FacesStatus>;
  facesSetPaused(paused: boolean): Promise<void>;

  // Subscription to the `job-progress` event. Returns the function to unsubscribe.
  onProgress(cb: (p: import("./types").JobProgress) => void): Promise<() => void>;
  // Subscription to the `job-log` event (batched activity log).
  onLog(cb: (b: import("./types").LogBatch) => void): Promise<() => void>;
}

/** Thumbnail URL by content hash (also serves the import plan). */
export const thumbUrl = (hash: string) => `http://acervo.localhost/thumb/${hash}`;
/** Large preview (2048 px JPEG) of a library item. */
export const previewUrl = (id: number) => `http://acervo.localhost/preview/${id}`;
// Full resolution, for the viewer's zoom.
export const fullUrl = (id: number) => `http://acervo.localhost/full/${id}`;
/** Original video file with Range support. */
export const videoUrl = (id: number) => `http://acervo.localhost/video/${id}`;
/** Compatible copy (H.264 + AAC in MP4) of a video, with Range support (ADR-0021). */
export const proxyUrl = (id: number) => `http://acervo.localhost/proxy/${id}`;
/** Crop of a face (160 px JPEG). */
export const faceUrl = (id: number) => `http://acervo.localhost/face/${id}`;
