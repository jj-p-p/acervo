// Máquina de estados del asistente de importación. Pura: la vista despacha acciones y
// llama al backend según el paso.

import type {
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
  /** El usuario confirmó que entiende el modo mover. */
  moveConfirmed: boolean;
}

export const INITIAL_IMPORT: ImportState = {
  step: "select",
  sources: [],
  // Mover es el modo por defecto (ADR-0015): el maestro se traslada a la biblioteca.
  mode: "move",
  plan: null,
  progress: null,
  report: null,
  error: null,
  moveConfirmed: false,
};

export type ImportAction =
  | { type: "addSources"; paths: string[] }
  | { type: "removeSource"; path: string }
  | { type: "setMode"; mode: ImportMode }
  | { type: "start" }
  | { type: "progress"; progress: JobProgress }
  | { type: "analyzed"; plan: PlanView }
  | { type: "planUpdated"; plan: PlanView }
  | { type: "failed"; error: string }
  | { type: "cancelled" }
  | { type: "confirmMove"; value: boolean }
  | { type: "execute" }
  | { type: "executed"; report: ImportReport }
  | { type: "reset" };

/** Margen de espacio libre exigido además de lo que se escribe (ADR-0007). */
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
      return { ...s, step: "analyzing", progress: null, error: null, plan: null };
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
      // Un error en el análisis vuelve a la selección; en la ejecución queda en revisión.
      const back: Step = s.step === "analyzing" ? "select" : s.step === "executing" ? "review" : s.step;
      return { ...s, step: back, error: a.error, progress: null };
    }
    case "cancelled":
      if (s.step === "analyzing") return { ...s, step: "select", progress: null };
      return s;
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

/** Hay espacio para escribir lo planeado con el margen. */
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

/** Clones detectados (no entran a la biblioteca ni se tocan al importar, ADR-0015). */
export function cloneCount(sum: PlanSummary): number {
  return sum.duplicates + sum.rawTwins + sum.exports + sum.resized;
}

export interface SectionInfo {
  section: PlanSection;
  label: string;
  count: number;
}

/** Secciones de la revisión con su cantidad. `errors` viene de la vista del plan. */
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
};

export function stageLabel(stage: JobStage, mode: ImportMode | null = null): string {
  if (stage === "execute" && mode === "move") return "Moviendo y verificando";
  return STAGES[stage] ?? stage;
}

/** Fracción 0-1 del avance, o null si el total aún no se conoce. */
export function progressRatio(p: JobProgress | null): number | null {
  if (!p || p.total <= 0) return null;
  return Math.min(1, Math.max(0, p.done / p.total));
}
