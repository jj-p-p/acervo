// Registro de actividad de un trabajo largo (ADR-0017): las líneas llegan por lotes desde el
// backend (`job-log`); aquí se acumulan con un tope de memoria y se filtran. Lógica pura.

import type { LogLine } from "../api/types.ts";

/** Líneas que se conservan en memoria (las más nuevas). El archivo de registro tiene todas. */
export const MAX_LINES = 2000;

/** Agrega un lote al final y deja solo las últimas `cap` líneas. No muta la entrada. */
export function appendCapped(lines: readonly LogLine[], batch: readonly LogLine[], cap = MAX_LINES): LogLine[] {
  if (cap <= 0) return [];
  if (batch.length >= cap) return batch.slice(batch.length - cap);
  const keep = Math.max(0, lines.length + batch.length - cap);
  return [...lines.slice(keep), ...batch];
}

/** Líneas a mostrar: todas, o solo avisos y errores. */
export function visibleLines(lines: readonly LogLine[], onlyProblems: boolean): readonly LogLine[] {
  return onlyProblems ? lines.filter((l) => l.level !== "info") : lines;
}

/**
 * ¿Hay que seguir el final al llegar líneas nuevas? Solo si la vista ya estaba al final (con
 * un margen de `slack` píxeles): si el usuario subió a leer, no se lo mueve.
 */
export function shouldStickToBottom(scrollTop: number, clientHeight: number, scrollHeight: number, slack = 24): boolean {
  return scrollHeight - (scrollTop + clientHeight) <= slack;
}

/** "14:03:12" en la hora local del equipo. */
export function formatLogTime(ms: number): string {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}
