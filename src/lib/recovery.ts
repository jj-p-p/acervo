// Text of the recovery notice when opening a library (ADR-0024). Pure: it is tested on its own.

import type { Problem, RecoveryReport } from "../api/types.ts";
import { plural } from "./format.ts";

/** How many cases are listed at most; the rest stays in the diagnostic log. */
export const MAX_LISTED = 8;

export interface RecoverySummary {
  /** There are serious alerts (an original that is no longer there and whose copy is missing or does not match). */
  serious: boolean;
  title: string;
  intro: string;
  alerts: Problem[];
  problems: Problem[];
  /** Cases that do not make it into the list. */
  more: number;
}

/** The report has something the user must see. */
export function needsAttention(r: RecoveryReport): boolean {
  return r.alerts.length > 0 || r.problems.length > 0;
}

export function recoverySummary(r: RecoveryReport): RecoverySummary {
  const serious = r.alerts.length > 0;
  const alerts = r.alerts.slice(0, MAX_LISTED);
  const problems = r.problems.slice(0, Math.max(0, MAX_LISTED - alerts.length));
  const more = r.alerts.length + r.problems.length - alerts.length - problems.length;
  const intro = serious
    ? `Al abrir la biblioteca se revisaron operaciones que quedaron a medias. ${plural(r.alerts.length, "archivo necesita", "archivos necesitan")} tu atención: su original ya no está y la copia en la biblioteca falta o no coincide. Acervo no tocó nada; revisa tus respaldos antes de seguir.`
    : `Al abrir la biblioteca se revisaron operaciones que quedaron a medias. ${plural(r.problems.length, "caso no se pudo", "casos no se pudieron")} resolver ahora; quedan pendientes y se vuelven a revisar la próxima vez que abras la biblioteca. Tus archivos no se tocaron.`;
  return {
    serious,
    title: serious ? "Atención: revisa estos archivos" : "Quedaron operaciones pendientes",
    intro,
    alerts,
    problems,
    more,
  };
}
