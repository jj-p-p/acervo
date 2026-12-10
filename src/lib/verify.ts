// Verify library (ADR-0019): result texts.

import type { VerifyIssue, VerifyProblem, VerifyReport } from "../api/types.ts";
import { formatCount, plural } from "./format.ts";

const ISSUE: Record<VerifyIssue, string> = {
  missing: "Falta: no está en su carpeta",
  mismatch: "Su contenido no coincide con el que se importó",
  unreadable: "No se pudo leer",
};

/** Description of a problem for the final list. */
export function issueText(p: VerifyProblem): string {
  const base = ISSUE[p.issue];
  return p.issue === "unreadable" && p.detail ? `${base}: ${p.detail}` : base;
}

/** Problems grouped by kind, in the order in which it is best to read them. */
export function groupProblems(problems: VerifyProblem[]): { issue: VerifyIssue; label: string; items: VerifyProblem[] }[] {
  const order: VerifyIssue[] = ["missing", "mismatch", "unreadable"];
  return order
    .map((issue) => ({ issue, label: ISSUE[issue], items: problems.filter((p) => p.issue === issue) }))
    .filter((g) => g.items.length > 0);
}

/** Headline of the result: correct only if everything was checked and there were no problems. */
export function verifySummary(r: VerifyReport): { kind: "ok" | "warn"; title: string } {
  const problems = r.problems.length;
  if (r.cancelled) {
    return {
      kind: "warn",
      title: `Verificación cancelada: ${formatCount(r.checked)} de ${formatCount(r.total)} archivos revisados, ${plural(problems, "problema", "problemas")}.`,
    };
  }
  if (problems === 0) {
    return { kind: "ok", title: `Biblioteca verificada: los ${formatCount(r.total)} archivos coinciden con lo importado.` };
  }
  return {
    kind: "warn",
    title: `Biblioteca verificada: ${plural(problems, "archivo con problemas", "archivos con problemas")} de ${formatCount(r.total)}. No se cambió nada.`,
  };
}

/** Summary of the last verification that is kept between sessions. */
export interface LastVerify {
  /** Local instant in milliseconds. */
  at: number;
  total: number;
  checked: number;
  problems: number;
  cancelled: boolean;
}

export const LAST_VERIFY_KEY = "acervo.ultimaVerificacion";

export function lastVerifyOf(r: VerifyReport, at: number): LastVerify {
  return { at, total: r.total, checked: r.checked, problems: r.problems.length, cancelled: r.cancelled };
}

/** Reads the stored summary; what does not have the expected shape is ignored. */
export function parseLastVerify(raw: string | null): LastVerify | null {
  if (!raw) return null;
  try {
    const v = JSON.parse(raw) as Partial<LastVerify> | null;
    if (!v || typeof v !== "object") return null;
    const nums = [v.at, v.total, v.checked, v.problems];
    if (!nums.every((n) => typeof n === "number" && Number.isFinite(n) && n >= 0)) return null;
    return { at: v.at!, total: v.total!, checked: v.checked!, problems: v.problems!, cancelled: v.cancelled === true };
  } catch {
    return null;
  }
}

/**
 * "Última verificación: 12 de octubre, sin problemas (60.112 archivos)". The year is added if it
 * is not the current one. `offsetMinutes` as in `Date.getTimezoneOffset()` (injectable to test).
 */
export function lastVerifyText(v: LastVerify, nowMs: number, offsetMinutes = new Date(v.at).getTimezoneOffset()): string {
  const d = new Date(v.at - offsetMinutes * 60_000);
  const n = new Date(nowMs - offsetMinutes * 60_000);
  const months = ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];
  const when = `${d.getUTCDate()} de ${months[d.getUTCMonth()]}${d.getUTCFullYear() === n.getUTCFullYear() ? "" : ` de ${d.getUTCFullYear()}`}`;
  let what: string;
  if (v.cancelled) what = `cancelada (${formatCount(v.checked)} de ${formatCount(v.total)} archivos revisados)`;
  else if (v.problems === 0) what = `sin problemas (${formatCount(v.total)} archivos)`;
  else what = `${plural(v.problems, "archivo con problemas", "archivos con problemas")} de ${formatCount(v.total)}`;
  return `Última verificación: ${when}, ${what}`;
}
