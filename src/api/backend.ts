// Interfaz del backend tal como la ve la UI. La implementación real (`tauri.ts`) llama a
// `invoke(<comando>, args)` con los nombres de comando de abajo; `mock.ts` es una
// implementación en memoria para desarrollar en el navegador y para pruebas.
//
// CONTRATO con src-tauri: el nombre de cada comando Tauri es el indicado en el comentario y
// los argumentos se pasan como objeto con las claves indicadas (camelCase).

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
  // library_create { path }  (la carpeta debe estar vacía o no existir)
  libraryCreate(path: string): Promise<LibraryInfo>;
  // library_close {}
  libraryClose(): Promise<void>;
  // pick_folder { title }  -> ruta o null (diálogo nativo)
  pickFolder(title: string): Promise<string | null>;
  // pick_folders { title } -> rutas (selección múltiple)
  pickFolders(title: string): Promise<string[]>;

  // settings_get {} / settings_set { settings }
  settingsGet(): Promise<Settings>;
  settingsSet(settings: Settings): Promise<void>;

  // media_query { query }
  mediaQuery(query: MediaQuery): Promise<QueryResult>;
  // media_timeline { query }  (ignora offset/limit)
  mediaTimeline(query: MediaQuery): Promise<MonthBucket[]>;
  // media_facets {}
  mediaFacets(): Promise<Facets>;
  // item_detail { id }
  itemDetail(id: number): Promise<ItemDetail>;
  // items_update { ids, patch }
  itemsUpdate(ids: number[], patch: ItemPatch): Promise<void>;
  // items_adjust_date { ids, adjustment }
  itemsAdjustDate(ids: number[], adjustment: DateAdjustment): Promise<AdjustReport>;
  // items_adjust_preview { ids, adjustment }  (fecha actual y nueva, sin tocar nada)
  itemsAdjustPreview(ids: number[], adjustment: DateAdjustment): Promise<AdjustPreview[]>;
  // item_reveal { id }  (abre el Explorador con el archivo seleccionado)
  itemReveal(id: number): Promise<void>;
  // item_open_external { id }  (abre con la app predeterminada del sistema)
  itemOpenExternal(id: number): Promise<void>;
  // video_playback { id }  (cómo reproducirlo; sondea el archivo la primera vez. ADR-0021)
  videoPlayback(id: number): Promise<VideoPlayback>;
  // video_prepare { id }  (empieza la copia compatible si hace falta; idempotente)
  videoPrepare(id: number): Promise<ProxyStatus>;
  // video_status { id } / video_cancel { id }
  videoStatus(id: number): Promise<ProxyStatus>;
  videoCancel(id: number): Promise<void>;
  // video_enhance_caps {}  (qué puede hacer este equipo para mejorar videos; ADR-0022)
  videoEnhanceCaps(): Promise<EnhanceCaps>;
  // video_enhance_preview { ids, options }  (qué se hará con cada video; sondea cada archivo)
  videoEnhancePreview(ids: number[], options: EnhanceOptions): Promise<EnhancePreview>;
  // video_enhance { ids, options }  -> emite `job-progress` con job "enhance". Genera la versión
  // mejorada de cada video, de a uno, como versión de su original (deshacible desde el Historial).
  videoEnhance(ids: number[], options: EnhanceOptions): Promise<EnhanceReport>;
  // tags_list {}
  tagsList(): Promise<{ id: number; name: string; count: number }[]>;
  // tag_rename { id, name } / tag_delete { id }
  tagRename(id: number, name: string): Promise<void>;
  tagDelete(id: number): Promise<void>;

  // import_analyze { sources, mode }  -> emite `job-progress` con job "analyze"
  importAnalyze(sources: string[], mode: ImportMode): Promise<PlanView>;
  // import_cancel {}  (cancela el análisis, la ejecución o Eliminar clones en curso)
  importCancel(): Promise<void>;
  // job_pause {} / job_resume {}  (pausa o reanuda el trabajo largo en curso entre archivos;
  // el avance vuelve a emitirse con `paused`. ADR-0017)
  jobPause(): Promise<void>;
  jobResume(): Promise<void>;
  // logs_open_folder {}  (abre en el Explorador la carpeta de registros de actividad)
  logsOpenFolder(): Promise<void>;
  // import_plan_view {}
  importPlanView(): Promise<PlanView>;
  // import_plan_rows { section, offset, limit }
  importPlanRows(section: PlanSection, offset: number, limit: number): Promise<{ total: number; rows: PlanRow[] }>;
  // import_near_groups {}
  importNearGroups(): Promise<NearGroupView[]>;
  // import_set_near_decision { groupId, discard }  (índices a descartar dentro del grupo)
  importSetNearDecision(groupId: number, discard: number[]): Promise<PlanView>;
  // import_clone_families { offset, limit, reason }  (familias con al menos un clon, ADR-0015;
  // con `reason`, solo las que tienen un clon de esa clase, para que total y páginas coincidan)
  importCloneFamilies(
    offset: number,
    limit: number,
    reason: import("../lib/clones.ts").CloneReason | null,
  ): Promise<{ total: number; families: CloneFamily[] }>;
  // import_set_retention { policy }  (política de conservación de esta importación)
  importSetRetention(policy: RetentionPolicy): Promise<PlanView>;
  // import_set_member_kept { index, kept }  (decisión manual por versión; null = volver a la
  // política). El backend nunca deja una familia sin versiones conservadas.
  importSetMemberKept(index: number, kept: boolean | null): Promise<PlanView>;
  // import_set_master { familyId, index }  (elige a mano el maestro de la familia)
  importSetMaster(familyId: number, index: number): Promise<PlanView>;
  // import_set_excluded_dirs { dirs }
  importSetExcludedDirs(dirs: string[]): Promise<PlanView>;
  // import_execute {}  -> emite `job-progress` con job "execute"
  importExecute(): Promise<ImportReport>;
  // import_discard {}  (olvida el plan en memoria)
  importDiscard(): Promise<void>;

  // batches_list {}
  batchesList(): Promise<BatchInfo[]>;
  // batch_undo { id }  -> emite `job-progress` con job "undo"
  batchUndo(id: number): Promise<UndoReport>;

  // release_overview { importBatchId }  (ADR-0014)
  releaseOverview(importBatchId: number): Promise<ReleaseOverview>;
  // release_groups { importBatchId, class, offset, limit }: clones agrupados por el maestro que
  // se conserva; `offset`, `limit` y `total` cuentan grupos, `clones` es el total de clones.
  releaseGroups(
    importBatchId: number,
    cls: ReleaseClass,
    offset: number,
    limit: number,
  ): Promise<{ total: number; clones: number; groups: ReleaseGroup[] }>;
  // release_pending {}  (lotes de liberación con archivos preparados sin eliminar o ya
  // eliminados, del más nuevo al más viejo; solo lee el diario)
  releasePending(): Promise<ReleasePending[]>;
  // release_stage { importBatchId, classes }  -> emite `job-progress` con job "release".
  // Compara byte a byte y traslada a "<disco>\Acervo - clones por eliminar\<lote>". Deshacible
  // con batch_undo(releaseBatchId).
  releaseStage(importBatchId: number, classes: ReleaseClass[]): Promise<ReleaseReport>;
  // release_delete { releaseBatchId, confirmCount }  -> emite `job-progress` con job "release".
  // Vuelve a comparar byte a byte y elimina definitivamente. confirmCount = cantidad que el
  // usuario escribió; si no coincide con lo preparado, no elimina nada.
  releaseDelete(releaseBatchId: number, confirmCount: number): Promise<ReleaseReport>;

  // library_verify {}  -> emite `job-progress` con job "verify" (ADR-0019). Relee cada archivo de
  // la biblioteca sin la caché del sistema y lo compara con la base. Solo lee: no cambia nada.
  // Se pausa con job_pause y se cancela con import_cancel.
  libraryVerify(): Promise<VerifyReport>;

  // people_list {}
  peopleList(): Promise<Person[]>;
  // person_create { name }  -> id (error si ya existe una persona con ese nombre)
  personCreate(name: string): Promise<number>;
  // face_clusters { offset, limit }  (grupos de caras sin persona, de mayor a menor)
  faceClusters(offset: number, limit: number): Promise<{ total: number; clusters: Cluster[] }>;
  // cluster_assign { clusterId, personId, newName }  (uno de los dos) -> id de la persona
  clusterAssign(clusterId: number, personId: number | null, newName: string | null): Promise<number>;
  // cluster_dismiss { clusterId }  (no son caras de interés: se ocultan)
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
  // faces_reject { faceIds, personId }  (no es esta persona: deja de sugerirse)
  facesReject(faceIds: number[], personId: number): Promise<void>;
  // faces_status {} / faces_set_paused { paused }
  facesStatus(): Promise<FacesStatus>;
  facesSetPaused(paused: boolean): Promise<void>;

  // Suscripción al evento `job-progress`. Devuelve la función para desuscribirse.
  onProgress(cb: (p: import("./types").JobProgress) => void): Promise<() => void>;
  // Suscripción al evento `job-log` (registro de actividad por lotes).
  onLog(cb: (b: import("./types").LogBatch) => void): Promise<() => void>;
}

/** URL de miniatura por hash de contenido (sirve también para el plan de importación). */
export const thumbUrl = (hash: string) => `http://acervo.localhost/thumb/${hash}`;
/** Vista previa grande (JPEG 2048 px) de un ítem de la biblioteca. */
export const previewUrl = (id: number) => `http://acervo.localhost/preview/${id}`;
// Resolución completa, para el zoom del visor.
export const fullUrl = (id: number) => `http://acervo.localhost/full/${id}`;
/** Archivo de video original con soporte de Range. */
export const videoUrl = (id: number) => `http://acervo.localhost/video/${id}`;
/** Copia compatible (H.264 + AAC en MP4) de un video, con soporte de Range (ADR-0021). */
export const proxyUrl = (id: number) => `http://acervo.localhost/proxy/${id}`;
/** Recorte de una cara (JPEG 160 px). */
export const faceUrl = (id: number) => `http://acervo.localhost/face/${id}`;
