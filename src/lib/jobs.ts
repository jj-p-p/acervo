// Textos y reglas de los trabajos largos que se muestran fuera de su pantalla: indicador en la
// barra lateral, confirmación al cancelar, etapa "N de M" y archivo en curso. Lógica pura.

import type { JobProgress } from "../api/types.ts";
import { JOB_STAGES } from "./eta.ts";

export type JobKind = JobProgress["job"];

/** Sección de la barra lateral donde vive cada trabajo (los de fondo no se indican). */
export type NavView = "library" | "import" | "people" | "history" | "settings";

export function navForJob(job: JobKind): NavView | null {
  switch (job) {
    case "analyze":
    case "execute":
      return "import";
    case "release":
    case "undo":
      return "history";
    case "verify":
      return "settings";
    case "adjust":
    case "enhance":
      return "library";
    default:
      return null;
  }
}

/** Verbo del trabajo para el indicador y el título de la ventana. */
export function jobVerb(p: Pick<JobProgress, "job" | "stage">): string {
  switch (p.job) {
    case "analyze":
      return "Analizando";
    case "execute":
      return "Importando";
    case "undo":
      return "Deshaciendo";
    case "release":
      return p.stage === "delete" ? "Eliminando clones" : "Preparando clones";
    case "verify":
      return "Verificando la biblioteca";
    case "adjust":
      return "Ajustando fechas";
    case "faces":
      return "Buscando caras";
    case "thumbs":
      return "Generando miniaturas";
    case "enhance":
      return "Mejorando videos";
  }
}

/**
 * Texto del indicador: "Importando: 42 % · quedan unas 3 h". `remainingText` es el de la
 * estimación ("Quedan unas 3 h", "Calculando…", "En pausa").
 */
export function jobTooltip(p: Pick<JobProgress, "job" | "stage">, percent: number | null, remainingText: string | null): string {
  const parts = [`${jobVerb(p)}: ${percent === null ? "…" : `${percent} %`}`];
  if (remainingText) parts.push(remainingText.charAt(0).toLowerCase() + remainingText.slice(1));
  return parts.join(" · ");
}

/** Etapa actual dentro del trabajo ("Etapa 2 de 5"), o null si el trabajo tiene una sola. */
export function stageStep(p: Pick<JobProgress, "job" | "stage">): { index: number; count: number } | null {
  const stages = JOB_STAGES[p.job] ?? [];
  if (stages.length < 2) return null;
  const i = stages.findIndex((s) => s.stage === p.stage);
  if (i < 0) return null;
  return { index: i + 1, count: stages.length };
}

/** Nombre del archivo en curso (solo el nombre, sin carpeta), o null si no hay. */
export function currentFile(detail: string | null): string | null {
  if (!detail) return null;
  const t = detail.trim();
  if (!t) return null;
  const parts = t.split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : null;
}

/** Desde cuánto trabajo se pide confirmar antes de cancelar. */
export const CONFIRM_CANCEL_AFTER_MS = 60_000;

export function needsCancelConfirm(elapsedMs: number | null): boolean {
  return elapsedMs !== null && elapsedMs >= CONFIRM_CANCEL_AFTER_MS;
}

/** Título y explicación del diálogo "¿Cancelar…?" según el trabajo. */
export function cancelCopy(p: Pick<JobProgress, "job" | "stage">): { title: string; text: string } {
  switch (p.job) {
    case "analyze":
      return {
        title: "¿Cancelar el análisis?",
        text: "Lo ya analizado queda guardado y se retoma si vuelves a analizar las mismas carpetas.",
      };
    case "execute":
      return {
        title: "¿Cancelar la importación?",
        text: "Lo ya importado queda verificado en la biblioteca. El archivo en curso termina antes de detenerse.",
      };
    case "release":
      return p.stage === "delete"
        ? {
            title: "¿Cancelar la eliminación?",
            text: "Lo ya eliminado no se recupera; lo que falta sigue preparado y puedes terminarlo después desde Historial.",
          }
        : {
            title: "¿Cancelar la preparación?",
            text: "Lo ya preparado queda preparado: puedes terminarlo o deshacerlo después desde Historial.",
          };
    case "verify":
      return {
        title: "¿Cancelar la verificación?",
        text: "La verificación solo lee: no se cambió nada. Puedes volver a verificar cuando quieras.",
      };
    case "enhance":
      return {
        title: "¿Cancelar la mejora de videos?",
        text: "Los videos ya mejorados quedan en la biblioteca. El video en curso se detiene sin dejar archivos a medias.",
      };
    default:
      return { title: "¿Cancelar el trabajo?", text: "Lo ya hecho queda hecho." };
  }
}
