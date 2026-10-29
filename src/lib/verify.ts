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
