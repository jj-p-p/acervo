import { test } from "node:test";
import assert from "node:assert/strict";
import type { VerifyProblem, VerifyReport } from "../api/types.ts";
import { groupProblems, issueText, verifySummary } from "./verify.ts";

const p = (relPath: string, issue: VerifyProblem["issue"], detail: string | null = null): VerifyProblem => ({
  relPath,
  issue,
  companion: false,
  detail,
});

const report = (over: Partial<VerifyReport> = {}): VerifyReport => ({
  total: 10,
  checked: 10,
  ok: 10,
  bytes: 0,
  problems: [],
  cancelled: false,
  ...over,
});

test("una biblioteca intacta es correcta", () => {
  const s = verifySummary(report());
  assert.equal(s.kind, "ok");
  assert.match(s.title, /10 archivos coinciden/);
});

test("con problemas avisa y aclara que no se cambió nada", () => {
  const s = verifySummary(report({ ok: 8, problems: [p("a.arw", "missing"), p("b.arw", "mismatch")] }));
  assert.equal(s.kind, "warn");
  assert.match(s.title, /2 archivos con problemas de 10/);
  assert.match(s.title, /No se cambió nada/);
});

test("una verificación cancelada nunca se muestra como correcta", () => {
  const s = verifySummary(report({ checked: 3, ok: 3, cancelled: true }));
  assert.equal(s.kind, "warn");
  assert.match(s.title, /cancelada: 3 de 10/);
});

test("los problemas se agrupan por tipo, faltantes primero, sin grupos vacíos", () => {
  const g = groupProblems([p("b", "mismatch"), p("a", "missing"), p("c", "mismatch")]);
  assert.deepEqual(
    g.map((x) => [x.issue, x.items.map((i) => i.relPath)]),
    [
      ["missing", ["a"]],
      ["mismatch", ["b", "c"]],
    ],
  );
});

test("el detalle solo se agrega a los ilegibles", () => {
  assert.equal(issueText(p("a", "unreadable", "acceso denegado")), "No se pudo leer: acceso denegado");
  assert.equal(issueText(p("a", "mismatch", "ignorado")), "Su contenido no coincide con el que se importó");
});
