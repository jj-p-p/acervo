// Contrato entre la interfaz y el backend Rust (src-tauri). Cada tipo tiene su espejo con
// `#[serde(rename_all = "camelCase")]` en `src-tauri/src/dto.rs`. Cambiarlo exige
// coordinar ambos lados.

export type MediaKind = "image" | "raw" | "video";
export type Category = "dated" | "screenshot" | "undated";
export type ImportMode = "copy" | "move";
export type DateSource =
  | "exif"
  | "exif_digitized"
  | "video"
  | "sony_xml"
  | "file_name"
  | "file_name_and_mtime"
  | "file_name_date_only"
  | "manual";
export type ExclusionReason =
  | "duplicate"
  | "already_in_library"
  | "raw_twin"
  | "near_duplicate_discarded"
  | "export"
  | "resized"
  /** RAW descartado porque se conservó su JPG (ajuste "Solo el JPG"). */
  | "raw_discarded"
  /** Compañero de algo que quedó fuera: queda en su lugar y nunca se propone para eliminar. */
  | "companion_of_excluded"
  | "excluded_folder";
export type CompanionKind = "sony_xml" | "thm" | "aae" | "xmp" | "srt" | "live_video";

export interface LibraryInfo {
  path: string;
  name: string;
  itemCount: number;
  /** Informe de la recuperación al abrir, solo si hay algo que avisar (ADR-0024). */
  recovery?: RecoveryReport | null;
}

/** Lo que la recuperación hizo al abrir la biblioteca (operaciones a medias). */
export interface RecoveryReport {
  completed: number;
  failed: number;
  reverted: number;
  postponed: number;
  problems: Problem[];
  /** Problemas graves: un original que ya no está y cuya copia falta o no coincide. */
  alerts: Problem[];
}

export interface AppState {
  library: LibraryInfo | null;
  recentLibraries: string[];
  version: string;
  /** Hay un trabajo largo en curso (ADR-0024). */
  busy?: boolean;
  /** Último avance del trabajo en curso, para retomarlo tras recargar la pantalla. */
  busyJob?: JobProgress | null;
  /** Hay un plan de importación en revisión en el backend. */
  hasSession?: boolean;
}

export type VersionKind = "raw" | "camera_jpeg" | "export" | "resized";
/** Tipo de una versión en la biblioteca: los de la política más las que genera la app (ADR-0022). */
export type LibraryVersionKind = VersionKind | "enhanced";
export type KeepRule = "never" | "as_extra" | "always";

/** Política de conservación de versiones (ADR-0016). */
export interface RetentionPolicy {
  /** Los cuatro tipos sin repetir, de más a menos preferido. */
  priority: VersionKind[];
  raw: KeepRule;
  cameraJpeg: KeepRule;
  export: KeepRule;
  resized: KeepRule;
  /** null = sin límite. */
  maxExtras: number | null;
}

export interface Settings {
  /** Política por defecto para nuevas importaciones. */
  retention: RetentionPolicy;
  theme: "system" | "light" | "dark";
  /** "auto" usa la GPU si existe. */
  faceDevice: "auto" | "cpu";
  /** Detección de caras en segundo plano activada. */
  facesEnabled: boolean;
  importThreads: number;
  /** Preparar en segundo plano las copias compatibles de los videos (ADR-0021). */
  videoProxiesBackground: boolean;
}

// ---------------------------------------------------------------- biblioteca

export interface MediaQuery {
  /** "AAAA-MM-DD", inclusivo. */
  dateFrom?: string;
  dateTo?: string;
  kinds?: MediaKind[];
  categories?: Category[];
  /** "Marca Modelo" tal como lo devuelve `facets`. */
  cameras?: string[];
  /** Todos deben estar presentes. */
  tagIds?: number[];
  personIds?: number[];
  country?: string;
  city?: string;
  minRating?: number;
  favorite?: boolean;
  hasGps?: boolean;
  /** Busca en nombre, ruta original, descripción, etiquetas, personas y lugar. */
  text?: string;
  sort?: "date_desc" | "date_asc" | "added_desc";
  /** Mostrar una sola tarjeta por familia de versiones (la del maestro). */
  groupVersions?: boolean;
  offset: number;
  limit: number;
}

export interface ItemSummary {
  id: number;
  kind: MediaKind;
  /** Hash hex del contenido, para `acervo://thumb/<hash>`. */
  hash: string;
  /** "AAAA-MM-DD hh:mm:ss" o null si no tiene fecha. */
  capture: string | null;
  width: number | null;
  height: number | null;
  orientation: number | null;
  rating: number;
  favorite: boolean;
  durationMs: number | null;
  name: string;
  /** Familia de versiones (ADR-0016) y cuántas versiones tiene en la biblioteca. */
  familyId: number | null;
  versionCount: number;
  versionKind: LibraryVersionKind | null;
}

export interface QueryResult {
  total: number;
  items: ItemSummary[];
}

export interface MonthBucket {
  year: number;
  month: number;
  count: number;
}

export interface Facet {
  /** Valor para el filtro: id numérico (etiquetas, personas) o texto (cámara, país). */
  value: string;
  label: string;
  count: number;
}

export interface Facets {
  cameras: Facet[];
  tags: Facet[];
  people: Facet[];
  countries: Facet[];
  cities: Facet[];
  years: Facet[];
}

export interface FaceBox {
  id: number;
  /** Normalizados 0-1 respecto de la imagen orientada. */
  x: number;
  y: number;
  w: number;
  h: number;
  personId: number | null;
  personName: string | null;
  suggested: boolean;
  /** Instante del fotograma (ms) si la cara es de un video; la caja es relativa a ese fotograma. */
  frameMs: number | null;
}

export interface Companion {
  relPath: string;
  kind: CompanionKind;
}

export interface ItemDetail extends ItemSummary {
  relPath: string;
  absPath: string;
  format: string;
  size: number;
  category: Category;
  dateSource: DateSource | null;
  make: string | null;
  model: string | null;
  lens: string | null;
  iso: number | null;
  exposure: string | null;
  fNumber: number | null;
  focalMm: number | null;
  lat: number | null;
  lon: number | null;
  city: string | null;
  country: string | null;
  description: string;
  tags: { id: number; name: string }[];
  faces: FaceBox[];
  companions: Companion[];
  originalPath: string;
  importedAt: string;
  /** El formato suele reproducirse con <video> (orientativo; el visor usa `videoPlayback`). */
  playable: boolean;
  /** Versiones de la misma toma en la biblioteca (incluida esta). */
  versions: { id: number; kind: LibraryVersionKind | null; name: string; master: boolean }[];
}

/** Estado de la copia compatible de un video (ADR-0021). */
export interface ProxyStatus {
  state: "none" | "running" | "ready" | "failed";
  /** Fracción hecha (0..1); negativa si no se conoce. */
  progress: number;
  error: string | null;
}

/** Cómo reproducir un video en el visor (ADR-0021). */
export interface VideoPlayback {
  /** direct: el original; proxy: hace falta la copia compatible; unsupported: ni lo uno ni lo otro. */
  mode: "direct" | "proxy" | "unsupported";
  /** Por qué necesita copia o por qué no se puede (para mostrar). */
  reason: string | null;
  proxy: ProxyStatus;
}

export interface ItemPatch {
  rating?: number;
  favorite?: boolean;
  description?: string;
  addTags?: string[];
  removeTagIds?: number[];
}

export type DateAdjustment =
  | { kind: "shift"; seconds: number }
  | { kind: "set"; date: string /* "AAAA-MM-DD hh:mm:ss" */ }
  /** La fecha del nombre original del archivo (con hora si la trae; si no, a las 00:00:00). */
  | { kind: "from_name" };

export interface AdjustPreview {
  id: number;
  relPath: string;
  current: string | null;
  newCapture: string | null;
  error: string | null;
}

export interface AdjustReport {
  batchId: number;
  renamed: number;
  problems: Problem[];
}

export interface Problem {
  path: string;
  error: string;
}

// ---------------------------------------------------------------- importación

export interface PlanSummary {
  scanned: number;
  toImport: number;
  toImportBytes: number;
  companions: number;
  duplicates: number;
  alreadyInLibrary: number;
  rawTwins: number;
  rawDiscarded: number;
  /** Compañeros de algo que quedó fuera: quedan en su lugar y nunca se eliminan. */
  companionsExcluded: number;
  exports: number;
  resized: number;
  cloneBytes: number;
  nearGroups: number;
  nearDiscarded: number;
  undated: number;
  screenshots: number;
  excludedFolder: number;
  otherFiles: number;
  images: number;
  raws: number;
  videos: number;
}

export interface SourceFolder {
  path: string;
  /** Medios encontrados directamente o debajo de esta carpeta. */
  count: number;
  excluded: boolean;
}

export interface PlanView {
  mode: ImportMode;
  retention: RetentionPolicy;
  sources: string[];
  summary: PlanSummary;
  folders: SourceFolder[];
  /** Bytes a escribir y libres en el volumen de la biblioteca. */
  bytesNeeded: number;
  bytesFree: number;
  errors: number;
}

export type PlanSection =
  | "import"
  | "duplicates"
  | "raw_twins"
  | "exports"
  | "resized"
  | "undated"
  | "screenshots"
  | "companions"
  | "excluded"
  | "errors";

export interface PlanRow {
  index: number;
  source: string;
  size: number;
  hash: string;
  kind: MediaKind | null;
  /** Destino relativo si entra, o null. */
  dest: string | null;
  capture: string | null;
  dateSource: DateSource | null;
  reason: ExclusionReason | null;
  /** Ruta del archivo que sí entra (duplicados, gemelos). */
  keeper: string | null;
  /** Sugerencia de fecha (modificación) para los sin fecha. */
  suggestion: string | null;
  error: string | null;
}

export interface NearMember {
  index: number;
  source: string;
  hash: string;
  size: number;
  width: number | null;
  height: number | null;
  capture: string | null;
  camera: string | null;
  discarded: boolean;
}

export interface NearGroupView {
  id: number;
  members: NearMember[];
}

/** Familia de una foto: todas sus versiones, el maestro primero (ADR-0015/0016). */
export interface CloneFamily {
  id: number;
  members: FamilyMember[];
}

export interface FamilyMember {
  index: number;
  source: string;
  hash: string;
  size: number;
  width: number | null;
  height: number | null;
  capture: string | null;
  camera: string | null;
  software: string | null;
  kind: VersionKind;
  /** Es el maestro de la familia. */
  master: boolean;
  /** Se conserva (maestro o versión extra) según la política y las decisiones manuales. */
  kept: boolean;
  /** El estado viene de una decisión manual y no de la política. */
  manual: boolean;
  /** Si no se conserva: clase de clon. */
  reason: ExclusionReason | null;
}

export interface ImportReport {
  batchId: number;
  imported: number;
  companions: number;
  bytes: number;
  failed: Problem[];
  cancelled: boolean;
  /** Modo mover entre discos: orígenes quitados tras verificar su copia byte a byte. */
  sourcesRemoved: number;
  /** Modo mover entre discos: importados cuyo origen quedó en su lugar, con el motivo. */
  sourcesKept: Problem[];
}

export interface BatchInfo {
  id: number;
  kind: "import" | "adjust" | "release" | "enhance";
  mode: ImportMode | null;
  startedAt: string;
  finishedAt: string | null;
  state: "running" | "done" | "failed" | "cancelled" | "undone";
  items: number;
  sources: string[];
}

export interface UndoReport {
  restored: number;
  removed: number;
  problems: Problem[];
}

// ---------------------------------------------------------------- personas

export interface Person {
  id: number;
  name: string;
  faceCount: number;
  coverFaceId: number | null;
}

export interface FaceRef {
  id: number;
  itemId: number;
  score: number;
  /** Instante del fotograma (ms) si la cara es de un video. */
  frameMs: number | null;
}

export interface Cluster {
  id: number;
  size: number;
  faces: FaceRef[];
}

export interface FacesStatus {
  pending: number;
  done: number;
  faces: number;
  running: boolean;
  paused: boolean;
  device: string;
  error: string | null;
}

// ---------------------------------------------------------------- eventos

export type JobStage =
  | "scan"
  | "analyze"
  | "dedupe"
  | "near"
  | "plan"
  | "execute"
  | "undo"
  | "faces"
  | "thumbs"
  | "adjust"
  | "recover"
  | "stage"
  | "delete"
  | "verify"
  | "enhance";

/** Evento `job-progress`. */
export interface JobProgress {
  job: "analyze" | "execute" | "undo" | "faces" | "thumbs" | "adjust" | "release" | "verify" | "enhance";
  stage: JobStage;
  done: number;
  total: number;
  detail: string | null;
  /** Bytes procesados y total de la etapa; 0 si la etapa no mide bytes. */
  bytesDone: number;
  bytesTotal: number;
  /** El trabajo está en pausa (ADR-0017). Ausente equivale a false. */
  paused?: boolean;
}

/** Línea del registro de actividad (ADR-0017). */
export interface LogLine {
  /** Milisegundos Unix. */
  t: number;
  level: "info" | "warn" | "error";
  text: string;
}

/** Evento `job-log`: un lote de líneas de un trabajo. */
export interface LogBatch {
  job: JobProgress["job"];
  lines: LogLine[];
}

// ---------------------------------------------------------------- liberar espacio (ADR-0014)

/** in_library: originales ya copiados (modo copiar). El resto son clases de clon (ADR-0015). */
export type ReleaseClass =
  | "in_library"
  | "duplicates"
  | "raw_twins"
  /** RAW descartados porque se conservó su JPG. */
  | "raw_discarded"
  | "exports"
  | "resized"
  | "near_discarded";

export interface ReleaseClassSummary {
  class: ReleaseClass;
  count: number;
  bytes: number;
}

export interface ReleaseOverview {
  /** Lote de importación del que salen los candidatos. */
  importBatchId: number;
  classes: ReleaseClassSummary[];
  /** Bytes por clase y disco ("D:\\"); la interfaz suma solo las clases elegidas. */
  perVolume: { class: ReleaseClass; volume: string; bytes: number }[];
}

export interface ReleaseCandidate {
  original: string;
  size: number;
  class: ReleaseClass;
  /** Hash del original, para su miniatura. */
  hash: string;
  /** Lo que se conserva en la biblioteca (para revisar lado a lado gemelos y parecidas). */
  keeperItemId: number;
  keeperHash: string;
}

/** Clones de un mismo maestro, para revisarlos juntos. */
export interface ReleaseGroup {
  keeperItemId: number;
  keeperHash: string;
  /** Ruta del maestro en la biblioteca (relativa, con `/`). */
  keeperRel: string;
  clones: ReleaseCandidate[];
}

/** Lote de liberación con archivos preparados esperando confirmación o ya eliminados. */
export interface ReleasePending {
  releaseBatchId: number;
  importBatchId: number;
  staged: number;
  stagedBytes: number;
  deleted: number;
  deletedBytes: number;
}

export interface ReleaseReport {
  /** Lote de liberación (para deshacer la preparación o eliminar). */
  releaseBatchId: number;
  staged: number;
  deleted: number;
  bytes: number;
  skipped: Problem[];
  cancelled: boolean;
}

// ---------------------------------------------------------------- verificar biblioteca (ADR-0019)

/** missing: no está en su ruta; mismatch: su contenido no es el importado; unreadable: no se pudo leer. */
export type VerifyIssue = "missing" | "mismatch" | "unreadable";

export interface VerifyProblem {
  /** Ruta relativa a la biblioteca (separador `/`). */
  relPath: string;
  issue: VerifyIssue;
  companion: boolean;
  detail: string | null;
}

export interface VerifyReport {
  total: number;
  checked: number;
  ok: number;
  bytes: number;
  problems: VerifyProblem[];
  cancelled: boolean;
}

// ------------------------------------------------------------------ mejorar videos (ADR-0022)

export type EnhanceSize = "double" | "hd1080" | "uhd2160";
export type EnhanceCodec = "h264" | "hevc";
export type EnhanceDenoise = "off" | "low" | "high";

/** Lo que pide el usuario al mejorar videos. */
export interface EnhanceOptions {
  size: EnhanceSize;
  codec: EnhanceCodec;
  deinterlace: boolean;
  denoise: EnhanceDenoise;
  /** Usar la superresolución RTX (NVIDIA) o Intel si el equipo la tiene. */
  superResolution: boolean;
}

/** Cómo se agranda la imagen. `model` es el lugar reservado para un modelo ONNX. */
export type Upscaler =
  | { kind: "rtx_vsr" }
  | { kind: "intel_vsr" }
  | { kind: "standard" }
  | { kind: "model"; name: string; factor: number }
  | { kind: "none" };

/** Lo que puede hacer este equipo. */
export interface EnhanceCaps {
  gpu: string;
  vendor: "nvidia" | "intel" | "amd" | "other" | null;
  videoProcessor: boolean;
  rtxVsr: boolean;
  intelVsr: boolean;
  deinterlaceAdaptive: boolean;
  deinterlace: boolean;
  denoise: boolean;
  hevcEncoder: boolean;
  models: string[];
}

export type Interlace = "progressive" | "top_first" | "bottom_first" | "mixed" | "unknown";

export interface EnhanceSource {
  width: number;
  height: number;
  parNum: number;
  parDen: number;
  rotation: number;
  fpsNum: number;
  fpsDen: number;
  interlace: Interlace;
  duration100ns: number;
  hasAudio: boolean;
}

export interface EnhancePlan {
  sourceWidth: number;
  sourceHeight: number;
  width: number;
  height: number;
  upscaler: Upscaler;
  deinterlace: boolean;
  denoise: EnhanceDenoise;
  codec: EnhanceCodec;
  bitrate: number;
  estimatedBytes: number;
  notes: string[];
}

export interface EnhancePreviewItem {
  id: number;
  name: string;
  sourceBytes: number;
  source: EnhanceSource | null;
  plan: EnhancePlan | null;
  error: string | null;
}

export interface EnhancePreview {
  caps: EnhanceCaps;
  items: EnhancePreviewItem[];
  estimatedBytes: number;
}

export interface EnhancedVideo {
  sourceId: number;
  itemId: number;
  relPath: string;
  width: number;
  height: number;
  upscaler: string;
  superResolutionEngaged: boolean;
}

export interface EnhanceReport {
  batchId: number | null;
  enhanced: EnhancedVideo[];
  problems: { path: string; error: string }[];
  cancelled: boolean;
}
