// Verificar biblioteca (ADR-0019): textos del resultado.

import type { VerifyIssue, VerifyProblem, VerifyReport } from "../api/types.ts";
import { formatCount, plural } from "./format.ts";

const ISSUE: Record<VerifyIssue, string> = {
  missing: "Falta: no está en su carpeta",
  mismatch: "Su contenido no coincide con el que se importó",
  unreadable: "No se pudo leer",
};

/** Descripción de un problema para la lista final. */
export function issueText(p: VerifyProblem): string {
  const base = ISSUE[p.issue];
  return p.issue === "unreadable" && p.detail ? `${base}: ${p.detail}` : base;
}

/** Problemas agrupados por tipo, en el orden en que conviene leerlos. */
export function groupProblems(problems: VerifyProblem[]): { issue: VerifyIssue; label: string; items: VerifyProblem[] }[] {
  const order: VerifyIssue[] = ["missing", "mismatch", "unreadable"];
  return order
    .map((issue) => ({ issue, label: ISSUE[issue], items: problems.filter((p) => p.issue === issue) }))
    .filter((g) => g.items.length > 0);
}

/** Titular del resultado: correcto solo si se revisó todo y no hubo problemas. */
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

/** Resumen de la última verificación que se guarda entre sesiones. */
export interface LastVerify {
  /** Instante local en milisegundos. */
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

/** Lee el resumen guardado; lo que no tenga la forma esperada se ignora. */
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
 * "Última verificación: 12 de octubre, sin problemas (60.112 archivos)". El año se agrega si no
 * es el actual. `offsetMinutes` como en `Date.getTimezoneOffset()` (inyectable para probar).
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
