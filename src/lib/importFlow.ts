// State machine of the import wizard. Pure: the view dispatches actions and
// calls the backend according to the step.

import type {
  NearGroupView,
  ImportMode,
  ImportReport,
  JobProgress,
  JobStage,
  PlanSection,
  PlanSummary,
  PlanView,
} from "../api/types.ts";

export type Step = "select" | "analyzing" | "review" | "executing" | "report";

export interface ImportState {
  step: Step;
  sources: string[];
  mode: ImportMode;
  plan: PlanView | null;
  progress: JobProgress | null;
  report: ImportReport | null;
  error: string | null;
  /** The user confirmed they understand move mode. */
  moveConfirmed: boolean;
  /** A job that started before the screen reloaded was resumed (ADR-0024). */
  resumed: boolean;
  /** Informational notice (not an error). */
  info: string | null;
}

export const INITIAL_IMPORT: ImportState = {
  step: "select",
  sources: [],
  // Move is the default mode (ADR-0015): the master is moved into the library.
  mode: "move",
  plan: null,
  progress: null,
  report: null,
  error: null,
  moveConfirmed: false,
  resumed: false,
  info: null,
};

export type ImportAction =
  | { type: "addSources"; paths: string[] }
  | { type: "removeSource"; path: string }
  | { type: "setMode"; mode: ImportMode }
  | { type: "start" }
  /** Resumes an unfinished analysis: replaces source and mode and starts analyzing. */
  | { type: "resume"; sources: string[]; mode: ImportMode }
  | { type: "progress"; progress: JobProgress }
  | { type: "analyzed"; plan: PlanView }
  | { type: "planUpdated"; plan: PlanView }
  | { type: "failed"; error: string }
  | { type: "cancelled" }
  | { type: "confirmMove"; value: boolean }
  | { type: "execute" }
  | { type: "executed"; report: ImportReport }
  | { type: "reset" }
  // Rehydration after reloading the screen: the backend still has a job or a plan.
  | { type: "resumeJob"; progress: JobProgress }
  | { type: "restorePlan"; plan: PlanView }
  | { type: "resumedEnded" }
  // The backend no longer has the plan (the import was interrupted midway).
  | { type: "sessionLost" };

/** Margin of free space required in addition to what is written (ADR-0007). */
export const SPACE_MARGIN = 1024 ** 3;

const norm = (p: string) => p.replace(/[\\/]+$/, "").toLowerCase();

export function importReducer(s: ImportState, a: ImportAction): ImportState {
  switch (a.type) {
    case "addSources": {
      if (s.step !== "select") return s;
      const seen = new Set(s.sources.map(norm));
      const added: string[] = [];
      for (const p of a.paths) {
        const k = norm(p);
        if (!k || seen.has(k)) continue;
        seen.add(k);
        added.push(p);
      }
      return { ...s, sources: [...s.sources, ...added], error: null };
    }
    case "removeSource":
      if (s.step !== "select") return s;
      return { ...s, sources: s.sources.filter((p) => p !== a.path) };
    case "setMode":
      if (s.step !== "select" && s.step !== "review") return s;
      return { ...s, mode: a.mode, moveConfirmed: false };
    case "start":
      if (s.step !== "select" || s.sources.length === 0) return s;
      return { ...s, step: "analyzing", progress: null, error: null, info: null, plan: null };
    case "resume":
      if (s.step !== "select" || a.sources.length === 0) return s;
      return { ...s, sources: [...a.sources], mode: a.mode, moveConfirmed: false, step: "analyzing", progress: null, error: null, info: null, plan: null };
    case "progress":
      if (s.step !== "analyzing" && s.step !== "executing") return s;
      return { ...s, progress: a.progress };
    case "analyzed":
      if (s.step !== "analyzing") return s;
      return { ...s, step: "review", plan: a.plan, progress: null };
    case "planUpdated":
      if (s.step !== "review") return s;
      return { ...s, plan: a.plan };
    case "failed": {
      // An error in the analysis goes back to the selection; in execution it stays in review.
      const back: Step = s.step === "analyzing" ? "select" : s.step === "executing" ? "review" : s.step;
      return { ...s, step: back, error: a.error, progress: null };
    }
    case "cancelled":
      if (s.step === "analyzing") return { ...s, step: "select", progress: null, resumed: false };
      return s;
    case "resumeJob": {
      if (a.progress.job !== "analyze" && a.progress.job !== "execute") return s;
      if (s.step !== "select" && !s.resumed) return s;
      const step: Step = a.progress.job === "analyze" ? "analyzing" : "executing";
      return { ...s, step, progress: a.progress, resumed: true, error: null, info: null };
    }
    case "restorePlan":
      if (s.step !== "select" && !(s.resumed && s.step === "analyzing")) return s;
      return { ...s, step: "review", plan: a.plan, mode: a.plan.mode, sources: a.plan.sources, progress: null, resumed: false, moveConfirmed: false };
    case "resumedEnded": {
      if (!s.resumed) return s;
      const info =
        s.step === "executing"
          ? "La importación terminó mientras la pantalla se recargaba. Revisa el resultado en Historial."
          : "El análisis terminó sin un plan (se canceló o falló). Puedes volver a analizar: lo ya leído no se repite.";
      return { ...s, step: "select", progress: null, resumed: false, info };
    }
    case "sessionLost":
      if (s.step !== "review") return s;
      return { ...s, step: "select", plan: null, progress: null, moveConfirmed: false };
    case "confirmMove":
      return { ...s, moveConfirmed: a.value };
    case "execute":
      if (!canExecute(s)) return s;
      return { ...s, step: "executing", progress: null, error: null };
    case "executed":
      if (s.step !== "executing") return s;
      return { ...s, step: "report", report: a.report, progress: null };
    case "reset":
      return INITIAL_IMPORT;
  }
}

/** There is room to write what is planned with the margin. */
export function spaceOk(plan: PlanView): boolean {
  return plan.bytesNeeded === 0 || plan.bytesNeeded + SPACE_MARGIN <= plan.bytesFree;
}

export function canExecute(s: ImportState): boolean {
  if (s.step !== "review" || !s.plan) return false;
  if (s.plan.summary.toImport === 0) return false;
  if (!spaceOk(s.plan)) return false;
  if (s.mode === "move" && !s.moveConfirmed) return false;
  return true;
}

/** Detected clones (they do not enter the library nor are touched on import, ADR-0015). */
export function cloneCount(sum: PlanSummary): number {
  return sum.duplicates + sum.rawTwins + sum.exports + sum.resized;
}

export interface SectionInfo {
  section: PlanSection;
  label: string;
  count: number;
}

/** Review sections with their count. `errors` comes from the plan view. */
export function sections(plan: PlanView): SectionInfo[] {
  const s = plan.summary;
  return [
    { section: "import", label: "Se importan", count: s.toImport },
    { section: "duplicates", label: "Duplicados", count: s.duplicates + s.alreadyInLibrary },
    { section: "raw_twins", label: "Gemelos RAW + JPG", count: s.rawTwins },
    { section: "exports", label: "Exportaciones", count: s.exports },
    { section: "resized", label: "Reescaladas", count: s.resized },
    { section: "undated", label: "Sin fecha", count: s.undated },
    { section: "screenshots", label: "Capturas", count: s.screenshots },
    { section: "companions", label: "Compañeros", count: s.companions },
    { section: "excluded", label: "Excluidos", count: s.excludedFolder + s.nearDiscarded + s.rawDiscarded + s.companionsExcluded },
    { section: "errors", label: "Errores", count: plan.errors },
  ];
}

const STAGES: Record<JobStage, string> = {
  scan: "Buscando archivos",
  analyze: "Leyendo y verificando archivos",
  dedupe: "Comparando duplicados byte a byte",
  near: "Buscando fotos parecidas",
  plan: "Armando el plan",
  execute: "Copiando y verificando",
  undo: "Deshaciendo",
  faces: "Buscando caras",
  thumbs: "Generando miniaturas",
  adjust: "Ajustando fechas",
  recover: "Recuperando operaciones pendientes",
  stage: "Comparando byte a byte y preparando",
  delete: "Verificando y eliminando",
  verify: "Releyendo y comparando cada archivo",
  enhance: "Mejorando videos",
};

export function stageLabel(stage: JobStage, mode: ImportMode | null = null): string {
  if (stage === "execute" && mode === "move") return "Moviendo y verificando";
  return STAGES[stage] ?? stage;
}

/** Analysis started and not yet imported or discarded (saved to resume it). */
export interface PendingAnalysis {
  sources: string[];
  mode: ImportMode;
}

export const PENDING_ANALYSIS_KEY = "acervo.analisisPendiente";

/** Reads what was saved; anything that does not have the expected shape is ignored. */
export function parsePendingAnalysis(raw: string | null): PendingAnalysis | null {
  if (!raw) return null;
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!v || typeof v !== "object") return null;
  const o = v as { sources?: unknown; mode?: unknown };
  if (o.mode !== "copy" && o.mode !== "move") return null;
  if (!Array.isArray(o.sources)) return null;
  const sources = o.sources.filter((x): x is string => typeof x === "string" && x.trim() !== "");
  if (sources.length === 0) return null;
  return { sources, mode: o.mode };
}

/**
 * Applies locally the decision of a group of look-alikes (discarded indexes) without asking again
 * for all the groups: the other groups are returned as is (same reference).
 */
export function applyNearDecision(groups: NearGroupView[], groupId: number, discard: number[]): NearGroupView[] {
  const set = new Set(discard);
  return groups.map((g) =>
    g.id === groupId ? { ...g, members: g.members.map((m) => ({ ...m, discarded: set.has(m.index) })) } : g,
  );
}

/** Text of the fixed confirmation bar: "Se importan 48.210 (612 GB) · Clones: 9.344, no se tocan ahora". */
export function confirmSummary(sum: PlanSummary, bytesText: string, countText: (n: number) => string): string {
  const parts = [`Se importan ${countText(sum.toImport)} (${bytesText})`];
  const clones = cloneCount(sum);
  if (clones > 0) parts.push(`Clones: ${countText(clones)}, no se tocan ahora`);
  return parts.join(" · ");
}
