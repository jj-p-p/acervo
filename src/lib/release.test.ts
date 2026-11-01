import { test } from "node:test";
import assert from "node:assert/strict";
import type { BatchInfo, ReleaseCandidate, ReleaseOverview, ReleasePending } from "../api/types.ts";
import {
  groupByKeeper,
  available,
  canStage,
  classSections,
  deleteEnabled,
  initialSelection,
  markReviewed,
  parseConfirmCount,
  releaseAction,
  pendingReview,
  selectedTotals,
  diskTotals,
  sumByVolume,
  toggleClass,
  volumeOf,
} from "./release.ts";

const overview = (over: Partial<Record<string, number>> = {}): ReleaseOverview => ({
  importBatchId: 3,
  classes: [
    { class: "duplicates", count: over.duplicates ?? 10, bytes: 1000 },
    { class: "raw_twins", count: over.raw_twins ?? 4, bytes: 40 },
    { class: "raw_discarded", count: over.raw_discarded ?? 1, bytes: 25 },
    { class: "exports", count: over.exports ?? 2, bytes: 20 },
    { class: "resized", count: over.resized ?? 3, bytes: 3 },
    { class: "near_discarded", count: over.near_discarded ?? 0, bytes: 0 },
    { class: "in_library", count: over.in_library ?? 7, bytes: 700 },
  ],
  perVolume: [{ class: "duplicates", volume: "D:\\", bytes: 1000 }],
});

test("in_library solo existe para lotes importados copiando", () => {
  assert.equal(available("in_library", "copy"), true);
  assert.equal(available("in_library", "move"), false);
  assert.equal(available("in_library", null), false);
  assert.equal(available("duplicates", "move"), true);
});

test("selección inicial: clases con archivos salvo gemelos, RAW descartados y originales copiados", () => {
  const move = initialSelection(overview(), "move");
  assert.deepEqual([...move.selected].sort(), ["duplicates", "exports", "resized"]);
  // Tras importar copiando, los originales nunca vienen marcados: serían la única copia fuera.
  const copy = initialSelection(overview(), "copy");
  assert.deepEqual([...copy.selected].sort(), ["duplicates", "exports", "resized"]);
  assert.equal(copy.reviewed.size, 0);
  // Se pueden marcar a mano.
  assert.ok(toggleClass(copy, "in_library", "copy").selected.has("in_library"));
});

test("secciones: copias exactas, versiones a revisar y originales solo al copiar", () => {
  const move = classSections("move");
  assert.deepEqual(
    move.map((s) => s.key),
    ["exact", "versions"],
  );
  assert.deepEqual(move[0].classes, ["duplicates"]);
  assert.deepEqual(move[1].classes, ["raw_twins", "raw_discarded", "exports", "resized", "near_discarded"]);
  const copy = classSections("copy");
  assert.deepEqual(
    copy.map((s) => s.key),
    ["exact", "versions", "originals"],
  );
  assert.deepEqual(copy[2].classes, ["in_library"]);
  assert.equal(copy[2].warn, true);
  assert.equal(copy[0].warn, false);
  // Cada clase disponible aparece exactamente una vez.
  const all = copy.flatMap((s) => s.classes).sort();
  assert.deepEqual(all, ["duplicates", "exports", "in_library", "near_discarded", "raw_discarded", "raw_twins", "resized"]);
});

test("exportaciones y reescaladas exigen revisión antes de preparar", () => {
  let s = initialSelection(overview(), "move");
  assert.deepEqual(pendingReview(overview(), s), ["exports", "resized"]);
  assert.equal(canStage(overview(), s, "move"), false);
  s = markReviewed(s, "exports");
  assert.equal(canStage(overview(), s, "move"), false);
  s = markReviewed(s, "resized");
  assert.equal(canStage(overview(), s, "move"), true);
  // Desmarcar una clase pendiente también desbloquea.
  const t = toggleClass(toggleClass(initialSelection(overview(), "move"), "exports", "move"), "resized", "move");
  assert.equal(canStage(overview(), t, "move"), true);
  // Las clases seguras no piden revisión.
  assert.deepEqual(pendingReview(overview(), { selected: new Set(["duplicates", "in_library"]), reviewed: new Set() }), []);
  // Una clase marcada sin archivos no exige revisión.
  assert.deepEqual(pendingReview(overview(), { selected: new Set(["near_discarded"]), reviewed: new Set() }), []);
});

test("toggle respeta la disponibilidad", () => {
  const s = initialSelection(overview(), "move");
  assert.equal(toggleClass(s, "in_library", "move"), s);
  const c = toggleClass(s, "in_library", "copy");
  assert.ok(c.selected.has("in_library"));
  assert.ok(!toggleClass(s, "duplicates", "move").selected.has("duplicates"));
});

test("totales y preparar sin nada", () => {
  const s = { selected: new Set(["duplicates", "in_library"] as const), reviewed: new Set<never>() };
  assert.deepEqual(selectedTotals(overview(), s, "move"), { count: 10, bytes: 1000 });
  assert.deepEqual(selectedTotals(overview(), s, "copy"), { count: 17, bytes: 1700 });
  assert.equal(canStage(overview(), { selected: new Set(), reviewed: new Set() }, "move"), false);
  assert.equal(canStage(overview({ duplicates: 0 }), { selected: new Set(["duplicates"]), reviewed: new Set() }, "move"), false);
});

test("volumen de rutas locales, extendidas y de red", () => {
  assert.equal(volumeOf("d:\\Fotos\\a.jpg"), "D:\\");
  assert.equal(volumeOf("E:/DCIM/a.jpg"), "E:\\");
  assert.equal(volumeOf("\\\\?\\F:\\largo\\a.jpg"), "F:\\");
  assert.equal(volumeOf("\\\\nas\\fotos\\2019\\a.jpg"), "\\\\nas\\fotos\\");
  assert.equal(volumeOf("\\\\?\\UNC\\nas\\fotos\\a.jpg"), "\\\\nas\\fotos\\");
});

test("suma por disco combina el reparto del backend con candidatos sueltos", () => {
  const out = sumByVolume(
    [{ volume: "D:\\", bytes: 100 }, { volume: "e:\\", bytes: 300 }],
    [
      { original: "D:\\x\\a.jpg", size: 250, class: "exports", hash: "a", keeperItemId: 1, keeperHash: "b" },
      { original: "F:\\y.jpg", size: 5, class: "resized", hash: "c", keeperItemId: 2, keeperHash: "d" },
    ],
  );
  assert.deepEqual(out, [
    { volume: "D:\\", bytes: 350 },
    { volume: "E:\\", bytes: 300 },
    { volume: "F:\\", bytes: 5 },
  ]);
  assert.deepEqual(sumByVolume([], []), []);
});

test("el espacio por disco cuenta solo las clases elegidas", () => {
  const per = [
    { class: "duplicates" as const, volume: "D:\\", bytes: 100 },
    { class: "raw_twins" as const, volume: "D:\\", bytes: 40 },
    { class: "raw_twins" as const, volume: "E:\\", bytes: 7 },
    { class: "exports" as const, volume: "E:\\", bytes: 3 },
  ];
  assert.deepEqual(diskTotals(per, ["duplicates"]), [{ volume: "D:\\", bytes: 100 }]);
  assert.deepEqual(diskTotals(per, ["duplicates", "raw_twins"]), [
    { volume: "D:\\", bytes: 140 },
    { volume: "E:\\", bytes: 7 },
  ]);
  assert.deepEqual(diskTotals(per, []), []);
});

test("la eliminación exige la cantidad exacta", () => {
  assert.equal(deleteEnabled("1234", 1234), true);
  assert.equal(deleteEnabled(" 1.234 ", 1234), true);
  assert.equal(deleteEnabled("1233", 1234), false);
  assert.equal(deleteEnabled("12345", 1234), false);
  assert.equal(deleteEnabled("", 1234), false);
  assert.equal(deleteEnabled("1,234", 1234), false);
  assert.equal(deleteEnabled("12.34", 1234), false);
  assert.equal(deleteEnabled("0", 0), false);
  assert.equal(deleteEnabled("todo", 5), false);
  assert.equal(parseConfirmCount("007"), 7);
  assert.equal(parseConfirmCount("1.000.000"), 1000000);
  assert.equal(parseConfirmCount("-3"), null);
  assert.equal(parseConfirmCount("1,234"), null);
});

test("gemelos JPG y RAW descartados vienen desmarcados y, si se marcan, exigen revisión", () => {
  let s = initialSelection(overview(), "move");
  assert.equal(s.selected.has("raw_twins"), false);
  assert.equal(s.selected.has("raw_discarded"), false);
  s = toggleClass(s, "raw_twins", "move");
  s = toggleClass(s, "raw_discarded", "move");
  assert.deepEqual(pendingReview(overview(), s), ["raw_twins", "raw_discarded", "exports", "resized"]);
  s = markReviewed(markReviewed(markReviewed(markReviewed(s, "raw_twins"), "raw_discarded"), "exports"), "resized");
  assert.equal(canStage(overview(), s, "move"), true);
});

test("groupByKeeper reúne los clones de cada maestro en el orden de la biblioteca", () => {
  const c = (original: string, keeperItemId: number): ReleaseCandidate => ({
    original,
    size: 1,
    class: "duplicates",
    hash: "h",
    keeperItemId,
    keeperHash: `k${keeperItemId}`,
  });
  const rel: Record<number, string> = { 1: "2019/05/a.jpg", 2: "2020/01/b.jpg", 3: "2020/01/c.jpg" };
  const groups = groupByKeeper([c("E:/b/x.jpg", 2), c("H:/a/x.jpg", 1), c("D:/c/x.jpg", 2), c("G:/y.jpg", 3)], (id) => rel[id]);
  assert.deepEqual(
    groups.map((g) => [g.keeperItemId, g.keeperRel, g.keeperHash, g.clones.map((x) => x.original)]),
    [
      [1, "2019/05/a.jpg", "k1", ["H:/a/x.jpg"]],
      [2, "2020/01/b.jpg", "k2", ["D:/c/x.jpg", "E:/b/x.jpg"]],
      [3, "2020/01/c.jpg", "k3", ["G:/y.jpg"]],
    ],
  );
  assert.deepEqual(groupByKeeper([], () => ""), []);
});

test("Historial: una liberación en curso lleva a su progreso y nunca ofrece eliminar", () => {
  const batch = (id: number, kind: BatchInfo["kind"], state: BatchInfo["state"]): BatchInfo => ({
    id,
    kind,
    mode: null,
    startedAt: "2026-10-31T19:58:05",
    finishedAt: null,
    state,
    items: 1,
    sources: [],
  });
  const pend = (releaseBatchId: number, staged: number): ReleasePending => ({
    releaseBatchId,
    importBatchId: 1,
    staged,
    stagedBytes: staged * 10,
    deleted: 0,
    deletedBytes: 0,
  });
  // En curso, con archivos ya trasladados: progreso si la pantalla sigue abierta, nada si no.
  assert.deepEqual(releaseAction(batch(7, "release", "running"), [pend(7, 23590)], true), { kind: "progress" });
  assert.equal(releaseAction(batch(7, "release", "running"), [pend(7, 23590)], false), null);
  // Preparada: terminar con la eliminación definitiva.
  assert.deepEqual(releaseAction(batch(7, "release", "done"), [pend(7, 5)], false), { kind: "finish", pending: pend(7, 5) });
  // Sin nada preparado, de otro lote o que no es una liberación: nada.
  assert.equal(releaseAction(batch(7, "release", "done"), [pend(7, 0)], true), null);
  assert.equal(releaseAction(batch(7, "release", "done"), [pend(8, 5)], true), null);
  assert.equal(releaseAction(batch(1, "import", "running"), [pend(1, 5)], true), null);
});
