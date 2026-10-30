import { test } from "node:test";
import assert from "node:assert/strict";
import type { RecoveryReport } from "../api/types.ts";
import { MAX_LISTED, needsAttention, recoverySummary } from "./recovery.ts";

const report = (over: Partial<RecoveryReport> = {}): RecoveryReport => ({
  completed: 0, failed: 0, reverted: 0, postponed: 0, problems: [], alerts: [], ...over,
});
const p = (i: number) => ({ path: `D:\\Fotos\\${i}.jpg`, error: `motivo ${i}` });

test("solo se avisa si hay alertas o problemas", () => {
  assert.equal(needsAttention(report({ completed: 3, failed: 2, reverted: 1 })), false);
  assert.equal(needsAttention(report({ problems: [p(1)] })), true);
  assert.equal(needsAttention(report({ alerts: [p(1)] })), true);
});

test("las alertas graves van primero y cambian el título", () => {
  const s = recoverySummary(report({ alerts: [p(1)], problems: [p(2)] }));
  assert.equal(s.serious, true);
  assert.match(s.title, /Atención/);
  assert.match(s.intro, /1 archivo necesita tu atención/);
  assert.deepEqual(s.alerts, [p(1)]);
  assert.deepEqual(s.problems, [p(2)]);
  assert.equal(s.more, 0);
});

test("solo problemas: pendientes, sin alarma", () => {
  const s = recoverySummary(report({ problems: [p(1), p(2)] }));
  assert.equal(s.serious, false);
  assert.match(s.intro, /2 casos no se pudieron resolver/);
  assert.match(s.intro, /no se tocaron/);
});

test("la lista se recorta y cuenta el resto, priorizando alertas", () => {
  const alerts = Array.from({ length: 5 }, (_, i) => p(i));
  const problems = Array.from({ length: 10 }, (_, i) => p(100 + i));
  const s = recoverySummary(report({ alerts, problems }));
  assert.equal(s.alerts.length, 5);
  assert.equal(s.problems.length, MAX_LISTED - 5);
  assert.equal(s.more, 15 - MAX_LISTED);
  const many = recoverySummary(report({ alerts: Array.from({ length: 20 }, (_, i) => p(i)) }));
  assert.equal(many.alerts.length, MAX_LISTED);
  assert.equal(many.problems.length, 0);
  assert.equal(many.more, 20 - MAX_LISTED);
});
