// Contract between the interface and the Rust backend (src-tauri). Each type has its mirror with
// `#[serde(rename_all = "camelCase")]` in `src-tauri/src/dto.rs`. Changing it requires
// coordinating both sides.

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
  /** RAW discarded because its JPG was kept ("Solo el JPG" setting). */
  | "raw_discarded"
  /** Companion of something left out: it stays in place and is never proposed for deletion. */
  | "companion_of_excluded"
  | "excluded_folder";
export type CompanionKind = "sony_xml" | "thm" | "aae" | "xmp" | "srt" | "live_video";

export interface LibraryInfo {
  path: string;
  name: string;
  itemCount: number;
  /** Report of the recovery on open, only if there is something to warn about (ADR-0024). */
  recovery?: RecoveryReport | null;
}

/** What recovery did when opening the library (half-done operations). */
export interface RecoveryReport {
  completed: number;
  failed: number;
  reverted: number;
  postponed: number;
  problems: Problem[];
  /** Serious problems: an original that is no longer there and whose copy is missing or does not match. */
  alerts: Problem[];
}

export interface AppState {
  library: LibraryInfo | null;
  recentLibraries: string[];
  version: string;
  /** There is a long job in progress (ADR-0024). */
  busy?: boolean;
  /** Last progress of the job in progress, to resume it after reloading the screen. */
  busyJob?: JobProgress | null;
  /** There is an import plan under review in the backend. */
  hasSession?: boolean;
}

export type VersionKind = "raw" | "camera_jpeg" | "export" | "resized";
/** Kind of a version in the library: those of the policy plus those the app generates (ADR-0022). */
export type LibraryVersionKind = VersionKind | "enhanced";
export type KeepRule = "never" | "as_extra" | "always";

/** Version retention policy (ADR-0016). */
export interface RetentionPolicy {
  /** The four kinds without repetition, from most to least preferred. */
  priority: VersionKind[];
  raw: KeepRule;
  cameraJpeg: KeepRule;
  export: KeepRule;
  resized: KeepRule;
  /** null = no limit. */
  maxExtras: number | null;
}

export interface Settings {
  /** Default policy for new imports. */
  retention: RetentionPolicy;
  theme: "system" | "light" | "dark";
  /** "auto" uses the GPU if there is one. */
  faceDevice: "auto" | "cpu";
  /** Face detection in the background enabled. */
  facesEnabled: boolean;
  importThreads: number;
  /** Prepare in the background the compatible copies of videos (ADR-0021). */
  videoProxiesBackground: boolean;
}

// ---------------------------------------------------------------- library

export interface MediaQuery {
  /** "YYYY-MM-DD", inclusive. */
  dateFrom?: string;
  dateTo?: string;
  kinds?: MediaKind[];
  categories?: Category[];
  /** "Make Model" as returned by `facets`. */
  cameras?: string[];
  /** All must be present. */
  tagIds?: number[];
  personIds?: number[];
  country?: string;
  city?: string;
  minRating?: number;
  favorite?: boolean;
  hasGps?: boolean;
  /** Searches in name, original path, description, tags, people and place. */
  text?: string;
  sort?: "date_desc" | "date_asc" | "added_desc";
  /** Show a single card per version family (the master's). */
  groupVersions?: boolean;
  offset: number;
  limit: number;
}

export interface ItemSummary {
  id: number;
  kind: MediaKind;
  /** Hex hash of the content, for `acervo://thumb/<hash>`. */
  hash: string;
  /** "YYYY-MM-DD hh:mm:ss" or null if it has no date. */
  capture: string | null;
  width: number | null;
  height: number | null;
  orientation: number | null;
  rating: number;
  favorite: boolean;
  durationMs: number | null;
  name: string;
  /** Version family (ADR-0016) and how many versions it has in the library. */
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
  /** Value for the filter: numeric id (tags, people) or text (camera, country). */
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
  /** Normalized 0-1 relative to the oriented image. */
  x: number;
  y: number;
  w: number;
  h: number;
  personId: number | null;
  personName: string | null;
  suggested: boolean;
  /** Instant of the frame (ms) if the face is from a video; the box is relative to that frame. */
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
  /** The format is usually played with <video> (indicative; the viewer uses `videoPlayback`). */
  playable: boolean;
  /** Versions of the same shot in the library (including this one). */
  versions: { id: number; kind: LibraryVersionKind | null; name: string; master: boolean }[];
}

/** State of a video's compatible copy (ADR-0021). */
export interface ProxyStatus {
  state: "none" | "running" | "ready" | "failed";
  /** Fraction done (0..1); negative if unknown. */
  progress: number;
  error: string | null;
}

/** How to play a video in the viewer (ADR-0021). */
export interface VideoPlayback {
  /** direct: the original; proxy: the compatible copy is needed; unsupported: neither one nor the other. */
  mode: "direct" | "proxy" | "unsupported";
  /** Why it needs a copy or why it cannot be played (to display). */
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
  | { kind: "set"; date: string /* "YYYY-MM-DD hh:mm:ss" */ }
  /** The date of the file's original name (with time if it carries one; otherwise, at 00:00:00). */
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

// ---------------------------------------------------------------- import

export interface PlanSummary {
  scanned: number;
  toImport: number;
  toImportBytes: number;
  companions: number;
  duplicates: number;
  alreadyInLibrary: number;
  rawTwins: number;
  rawDiscarded: number;
  /** Companions of something left out: they stay in place and are never deleted. */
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
  /** Media found directly or below this folder. */
  count: number;
  excluded: boolean;
}

export interface PlanView {
  mode: ImportMode;
  retention: RetentionPolicy;
  sources: string[];
  summary: PlanSummary;
  folders: SourceFolder[];
  /** Bytes to write and free on the library volume. */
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
  /** Relative destination if it enters, or null. */
  dest: string | null;
  capture: string | null;
  dateSource: DateSource | null;
  reason: ExclusionReason | null;
  /** Path of the file that does enter (duplicates, twins). */
  keeper: string | null;
  /** Date suggestion (modification) for those without a date. */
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

/** Family of a photo: all its versions, the master first (ADR-0015/0016). */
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
  /** It is the master of the family. */
  master: boolean;
  /** It is kept (master or extra version) according to the policy and the manual decisions. */
  kept: boolean;
  /** The state comes from a manual decision and not from the policy. */
  manual: boolean;
  /** If not kept: clone class. */
  reason: ExclusionReason | null;
}

export interface ImportReport {
  batchId: number;
  imported: number;
  companions: number;
  bytes: number;
  failed: Problem[];
  cancelled: boolean;
  /** Move-between-disks mode: sources removed after verifying their copy byte by byte. */
  sourcesRemoved: number;
  /** Move-between-disks mode: imported files whose source was left in place, with the reason. */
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

// ---------------------------------------------------------------- people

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
  /** Instant of the frame (ms) if the face is from a video. */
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

// ---------------------------------------------------------------- events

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

/** `job-progress` event. */
export interface JobProgress {
  job: "analyze" | "execute" | "undo" | "faces" | "thumbs" | "adjust" | "release" | "verify" | "enhance";
  stage: JobStage;
  done: number;
  total: number;
  detail: string | null;
  /** Bytes processed and total of the stage; 0 if the stage does not measure bytes. */
  bytesDone: number;
  bytesTotal: number;
  /** The job is paused (ADR-0017). Absent is equivalent to false. */
  paused?: boolean;
}

/** Activity log line (ADR-0017). */
export interface LogLine {
  /** Unix milliseconds. */
  t: number;
  level: "info" | "warn" | "error";
  text: string;
}

/** `job-log` event: a batch of lines of a job. */
export interface LogBatch {
  job: JobProgress["job"];
  lines: LogLine[];
}

// ---------------------------------------------------------------- free space (ADR-0014)

/** in_library: originals already copied (copy mode). The rest are clone classes (ADR-0015). */
export type ReleaseClass =
  | "in_library"
  | "duplicates"
  | "raw_twins"
  /** RAW discarded because their JPG was kept. */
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
  /** Import batch the candidates come from. */
  importBatchId: number;
  classes: ReleaseClassSummary[];
  /** Bytes per class and disk ("D:\\"); the interface adds only the chosen classes. */
  perVolume: { class: ReleaseClass; volume: string; bytes: number }[];
}

export interface ReleaseCandidate {
  original: string;
  size: number;
  class: ReleaseClass;
  /** Hash of the original, for its thumbnail. */
  hash: string;
  /** What is kept in the library (to review twins and look-alikes side by side). */
  keeperItemId: number;
  keeperHash: string;
}

/** Clones of the same master, to review them together. */
export interface ReleaseGroup {
  keeperItemId: number;
  keeperHash: string;
  /** Path of the master in the library (relative, with `/`). */
  keeperRel: string;
  clones: ReleaseCandidate[];
}

/** Release batch with staged files awaiting confirmation or already deleted. */
export interface ReleasePending {
  releaseBatchId: number;
  importBatchId: number;
  staged: number;
  stagedBytes: number;
  deleted: number;
  deletedBytes: number;
}

export interface ReleaseReport {
  /** Release batch (to undo the staging or delete). */
  releaseBatchId: number;
  staged: number;
  deleted: number;
  bytes: number;
  skipped: Problem[];
  cancelled: boolean;
}

// ---------------------------------------------------------------- verify library (ADR-0019)

/** missing: it is not at its path; mismatch: its content is not the imported one; unreadable: it could not be read. */
export type VerifyIssue = "missing" | "mismatch" | "unreadable";

export interface VerifyProblem {
  /** Path relative to the library (separator `/`). */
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

// ------------------------------------------------------------------ improve videos (ADR-0022)

export type EnhanceSize = "double" | "hd1080" | "uhd2160";
export type EnhanceCodec = "h264" | "hevc";
export type EnhanceDenoise = "off" | "low" | "high";

/** What the user asks for when enhancing videos. */
export interface EnhanceOptions {
  size: EnhanceSize;
  codec: EnhanceCodec;
  deinterlace: boolean;
  denoise: EnhanceDenoise;
  /** Use RTX (NVIDIA) or Intel super resolution if the machine has it. */
  superResolution: boolean;
}

/** How the image is enlarged. `model` is the reserved place for an ONNX model. */
export type Upscaler =
  | { kind: "rtx_vsr" }
  | { kind: "intel_vsr" }
  | { kind: "standard" }
  | { kind: "model"; name: string; factor: number }
  | { kind: "none" };

/** What this machine can do. */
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
