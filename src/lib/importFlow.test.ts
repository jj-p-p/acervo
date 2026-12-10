import { test } from "node:test";
import assert from "node:assert/strict";
import type { PlanSummary, PlanView } from "../api/types.ts";
import {
  INITIAL_IMPORT,
  SPACE_MARGIN,
  canExecute,
  importReducer,
  applyNearDecision,
  confirmSummary,
  parsePendingAnalysis,
  cloneCount,
  sections,
  spaceOk,
  stageLabel,
  type ImportState,
} from "./importFlow.ts";

const summary = (over: Partial<PlanSummary> = {}): PlanSummary => ({
  scanned: 10, toImport: 5, toImportBytes: 100, companions: 1, duplicates: 2, alreadyInLibrary: 1,
  rawTwins: 1, rawDiscarded: 0, companionsExcluded: 0, exports: 2, resized: 3, cloneBytes: 500, nearGroups: 1, nearDiscarded: 0, undated: 1, screenshots: 0, excludedFolder: 0,
  otherFiles: 3, images: 3, raws: 1, videos: 1, ...over,
});
const plan = (over: Partial<PlanView> = {}, sum: Partial<PlanSummary> = {}): PlanView => ({
  mode: "copy", sources: ["C:\\Fotos"], summary: summary(sum), folders: [],
  bytesNeeded: 100, bytesFree: 100 + SPACE_MARGIN, errors: 2, ...over,
});
const review = (s: Partial<ImportState> = {}): ImportState => ({ ...INITIAL_IMPORT, step: "review", plan: plan(), ...s });

test("agregar carpetas sin duplicar (mayúsculas y barra final)", () => {
  let s = importReducer(INITIAL_IMPORT, { type: "addSources", paths: ["C:\\Fotos", "D:\\SD"] });
  s = importReducer(s, { type: "addSources", paths: ["c:\\fotos\\", "", "E:\\Otra"] });
  assert.deepEqual(s.sources, ["C:\\Fotos", "D:\\SD", "E:\\Otra"]);
  s = importReducer(s, { type: "removeSource", path: "D:\\SD" });
  assert.deepEqual(s.sources, ["C:\\Fotos", "E:\\Otra"]);
});

test("no se puede empezar sin carpetas", () => {
  assert.equal(importReducer(INITIAL_IMPORT, { type: "start" }).step, "select");
  const s = importReducer({ ...INITIAL_IMPORT, sources: ["C:\\x"] }, { type: "start" });
  assert.equal(s.step, "analyzing");
});

test("flujo completo: analizar, revisar, ejecutar, informe", () => {
  let s: ImportState = { ...INITIAL_IMPORT, sources: ["C:\\x"] };
  s = importReducer(s, { type: "start" });
  s = importReducer(s, { type: "progress", progress: { job: "analyze", stage: "scan", done: 1, total: 2, detail: null, bytesDone: 0, bytesTotal: 0 } });
  assert.equal(s.progress?.done, 1);
  s = importReducer(s, { type: "analyzed", plan: plan() });
  assert.equal(s.step, "review");
  assert.equal(s.progress, null);
  // Move (the default) requires confirming before executing.
  assert.equal(importReducer(s, { type: "execute" }).step, "review");
  s = importReducer(s, { type: "confirmMove", value: true });
  s = importReducer(s, { type: "execute" });
  assert.equal(s.step, "executing");
  const report = { batchId: 1, imported: 5, companions: 1, bytes: 100, failed: [], cancelled: false, sourcesRemoved: 0, sourcesKept: [] };
  s = importReducer(s, { type: "executed", report });
  assert.equal(s.step, "report");
  assert.equal(s.report?.batchId, 1);
  assert.deepEqual(importReducer(s, { type: "reset" }), INITIAL_IMPORT);
});

test("acciones fuera de su paso se ignoran", () => {
  const s = review();
  assert.equal(importReducer(s, { type: "analyzed", plan: plan() }), s);
  assert.equal(importReducer(s, { type: "addSources", paths: ["Z:\\"] }), s);
  assert.equal(importReducer(INITIAL_IMPORT, { type: "executed", report: {} as never }), INITIAL_IMPORT);
  assert.equal(importReducer(INITIAL_IMPORT, { type: "planUpdated", plan: plan() }), INITIAL_IMPORT);
});

test("errores y cancelación vuelven al paso correcto", () => {
  const analyzing = { ...INITIAL_IMPORT, step: "analyzing" as const, sources: ["C:\\x"] };
  assert.equal(importReducer(analyzing, { type: "failed", error: "x" }).step, "select");
  assert.equal(importReducer(analyzing, { type: "cancelled" }).step, "select");
  const executing = { ...review(), step: "executing" as const };
  const f = importReducer(executing, { type: "failed", error: "sin espacio" });
  assert.equal(f.step, "review");
  assert.equal(f.error, "sin espacio");
  assert.equal(importReducer(executing, { type: "cancelled" }).step, "executing");
});

test("modo mover exige confirmación y cambiar el modo la retira", () => {
  let s = review({ mode: "move" });
  assert.equal(canExecute(s), false);
  s = importReducer(s, { type: "confirmMove", value: true });
  assert.equal(canExecute(s), true);
  s = importReducer(s, { type: "setMode", mode: "copy" });
  s = importReducer(s, { type: "setMode", mode: "move" });
  assert.equal(s.moveConfirmed, false);
  assert.equal(importReducer(s, { type: "execute" }).step, "review");
});

test("espacio libre con margen de 1 GB", () => {
  assert.equal(spaceOk(plan({ bytesNeeded: 100, bytesFree: 100 + SPACE_MARGIN })), true);
  assert.equal(spaceOk(plan({ bytesNeeded: 100, bytesFree: 99 + SPACE_MARGIN })), false);
  assert.equal(spaceOk(plan({ bytesNeeded: 0, bytesFree: 0 })), true);
  assert.equal(canExecute(review({ plan: plan({ bytesFree: 10 }) })), false);
});

test("sin nada que importar no se ejecuta, en ningún modo", () => {
  assert.equal(canExecute(review({ plan: plan({}, { toImport: 0 }) })), false);
  assert.equal(canExecute(review({ mode: "move", moveConfirmed: true, plan: plan({}, { toImport: 0 }) })), false);
  assert.equal(canExecute(review({ mode: "copy", plan: plan({}, { toImport: 1 }) })), true);
  assert.equal(cloneCount(summary()), 2 + 1 + 2 + 3);
});

test("mover es el modo por defecto", () => {
  assert.equal(INITIAL_IMPORT.mode, "move");
});

test("secciones con sus cantidades", () => {
  const s = sections(plan({}, { nearDiscarded: 2, excludedFolder: 3 }));
  const get = (k: string) => s.find((x) => x.section === k)!.count;
  assert.equal(get("import"), 5);
  assert.equal(get("duplicates"), 3);
  assert.equal(get("excluded"), 5);
  assert.equal(get("errors"), 2);
  assert.equal(get("exports"), 2);
  assert.equal(get("resized"), 3);
  assert.equal(s.length, 10);
});

test("etiquetas de las etapas", () => {
  assert.equal(stageLabel("execute", "move"), "Moviendo y verificando");
  assert.equal(stageLabel("execute", "copy"), "Copiando y verificando");
  assert.equal(stageLabel("dedupe"), "Comparando duplicados byte a byte");
});

const prog = (job: "analyze" | "execute", done = 3) => ({
  job, stage: job === "analyze" ? "analyze" : "execute", done, total: 10, detail: null, bytesDone: 0, bytesTotal: 0,
}) as const;

test("tras recargar la pantalla se retoma el trabajo en curso y luego el plan", () => {
  let s = importReducer(INITIAL_IMPORT, { type: "resumeJob", progress: prog("analyze") });
  assert.equal(s.step, "analyzing");
  assert.equal(s.resumed, true);
  s = importReducer(s, { type: "resumeJob", progress: prog("analyze", 7) });
  assert.equal(s.progress?.done, 7, "el sondeo actualiza el avance");
  s = importReducer(s, { type: "restorePlan", plan: plan({ mode: "move", sources: ["E:\SD"] }) });
  assert.equal(s.step, "review");
  assert.equal(s.mode, "move");
  assert.deepEqual(s.sources, ["E:\SD"]);
  assert.equal(s.resumed, false);
  assert.equal(s.moveConfirmed, false, "mover se vuelve a confirmar");
});

test("retomar no pisa un flujo propio en curso", () => {
  const mine = review();
  assert.equal(importReducer(mine, { type: "resumeJob", progress: prog("execute") }), mine);
  assert.equal(importReducer(mine, { type: "restorePlan", plan: plan() }), mine);
  const faces = importReducer(INITIAL_IMPORT, { type: "resumeJob", progress: { ...prog("analyze"), job: "faces" } });
  assert.equal(faces, INITIAL_IMPORT, "otros trabajos no son de Importar");
});

test("un trabajo retomado que termina sin plan vuelve al origen con un aviso", () => {
  let s = importReducer(INITIAL_IMPORT, { type: "resumeJob", progress: prog("execute") });
  s = importReducer(s, { type: "resumedEnded" });
  assert.equal(s.step, "select");
  assert.match(s.info ?? "", /Historial/);
  assert.equal(importReducer(review(), { type: "resumedEnded" }).step, "review", "sin retomar no hace nada");
});

test("una importación interrumpida no vuelve a ofrecer el mismo plan", () => {
  let s = importReducer(review({ moveConfirmed: true }), { type: "execute" });
  s = importReducer(s, { type: "failed", error: "la importación se interrumpió" });
  assert.equal(s.step, "review");
  s = importReducer(s, { type: "sessionLost" });
  assert.equal(s.step, "select");
  assert.equal(s.plan, null);
  assert.equal(s.error, "la importación se interrumpió", "el error queda a la vista");
});

test("retomar un análisis reemplaza origen y modo y empieza a analizar", () => {
  const base = importReducer(INITIAL_IMPORT, { type: "addSources", paths: ["C:\viejo"] });
  const s = importReducer(base, { type: "resume", sources: ["D:\Fotos", "E:\\"], mode: "copy" });
  assert.equal(s.step, "analyzing");
  assert.deepEqual(s.sources, ["D:\Fotos", "E:\\"]);
  assert.equal(s.mode, "copy");
  // Without folders or outside step 1 it does nothing.
  assert.equal(importReducer(INITIAL_IMPORT, { type: "resume", sources: [], mode: "move" }), INITIAL_IMPORT);
  assert.equal(importReducer(s, { type: "resume", sources: ["F:\\"], mode: "move" }), s);
});

test("el análisis pendiente guardado se valida antes de ofrecerlo", () => {
  assert.deepEqual(parsePendingAnalysis(JSON.stringify({ sources: ["D:\Fotos"], mode: "move" })), { sources: ["D:\Fotos"], mode: "move" });
  assert.deepEqual(parsePendingAnalysis(JSON.stringify({ sources: ["D:\a", 3, "", "E:\\"], mode: "copy" })), { sources: ["D:\a", "E:\\"], mode: "copy" });
  assert.equal(parsePendingAnalysis(null), null);
  assert.equal(parsePendingAnalysis(""), null);
  assert.equal(parsePendingAnalysis("{no es json"), null);
  assert.equal(parsePendingAnalysis(JSON.stringify({ sources: ["D:\\"], mode: "otro" })), null);
  assert.equal(parsePendingAnalysis(JSON.stringify({ sources: [], mode: "move" })), null);
  assert.equal(parsePendingAnalysis(JSON.stringify({ sources: "D:\\", mode: "move" })), null);
  assert.equal(parsePendingAnalysis(JSON.stringify(null)), null);
});

test("la decisión de un grupo de parecidas se aplica solo a ese grupo", () => {
  const m = (index: number, discarded = false) => ({
    index, source: `D:\${index}.jpg`, hash: "h", size: 1, width: null, height: null, capture: null, camera: null, discarded,
  });
  const groups = [
    { id: 7, members: [m(0), m(1, true), m(2)] },
    { id: 9, members: [m(3), m(4)] },
  ];
  const next = applyNearDecision(groups, 7, [0, 2]);
  assert.deepEqual(next[0].members.map((x) => x.discarded), [true, false, true]);
  assert.equal(next[1], groups[1], "los demás grupos no cambian");
  assert.deepEqual(groups[0].members.map((x) => x.discarded), [false, true, false], "no muta la entrada");
  assert.deepEqual(applyNearDecision(groups, 99, [0]), groups);
});

test("el resumen de la barra de confirmación cuenta lo que entra y los clones", () => {
  const sum = { ...summary(), toImport: 48210, duplicates: 9000, rawTwins: 300, exports: 40, resized: 4 } as PlanSummary;
  assert.equal(confirmSummary(sum, "612 GB", (n) => String(n)), "Se importan 48210 (612 GB) · Clones: 9344, no se tocan ahora");
  const none = { ...sum, duplicates: 0, rawTwins: 0, exports: 0, resized: 0 } as PlanSummary;
  assert.equal(confirmSummary(none, "1 GB", (n) => String(n)), "Se importan 48210 (1 GB)");
});
