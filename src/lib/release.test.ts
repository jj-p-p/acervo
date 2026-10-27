import { test } from "node:test";
import assert from "node:assert/strict";
import type { ReleaseOverview } from "../api/types.ts";
import {
  canSelect,
  canStage,
  deleteEnabled,
  initialSelection,
  markReviewed,
  parseConfirmCount,
  selectedTotals,
  sumByVolume,
  toggleClass,
  volumeOf,
} from "./release.ts";

const overview = (inLib = 10): ReleaseOverview => ({
  importBatchId: 3,
  classes: [
    { class: "in_library", count: inLib, bytes: 1000 },
    { class: "raw_twins", count: 4, bytes: 40 },
    { class: "near_discarded", count: 2, bytes: 6 },
  ],
  perVolume: [{ volume: "D:\\", bytes: 1000 }],
});

test("por defecto solo se marca lo idéntico a la biblioteca", () => {
  const s = initialSelection(overview());
  assert.deepEqual([...s.selected], ["in_library"]);
  assert.equal(initialSelection(overview(0)).selected.size, 0);
});

test("gemelos y parecidas no se marcan sin revisión", () => {
  let s = initialSelection(overview());
  assert.equal(canSelect(s, "raw_twins"), false);
  assert.equal(toggleClass(s, "raw_twins"), s);
  assert.equal(toggleClass(s, "near_discarded"), s);
  s = markReviewed(s, "raw_twins");
  s = toggleClass(s, "raw_twins");
  assert.ok(s.selected.has("raw_twins"));
  assert.equal(canSelect(s, "near_discarded"), false);
  s = toggleClass(s, "in_library");
  assert.deepEqual([...s.selected], ["raw_twins"]);
});

test("totales y habilitación de preparar", () => {
  let s = initialSelection(overview());
  assert.deepEqual(selectedTotals(overview(), s), { count: 10, bytes: 1000 });
  s = toggleClass(markReviewed(s, "near_discarded"), "near_discarded");
  assert.deepEqual(selectedTotals(overview(), s), { count: 12, bytes: 1006 });
  assert.equal(canStage(overview(), s), true);
  assert.equal(canStage(overview(), { selected: new Set(), reviewed: new Set() }), false);
  // Una selección marcada sin revisión (estado corrupto) no se prepara.
  assert.equal(canStage(overview(), { selected: new Set(["raw_twins"]), reviewed: new Set() }), false);
  // Marcada pero sin archivos.
  const empty = overview(0);
  assert.equal(canStage(empty, { selected: new Set(["in_library"]), reviewed: new Set() }), false);
});

test("volumen de rutas locales, extendidas y de red", () => {
  assert.equal(volumeOf("d:\\Fotos\\a.jpg"), "D:\\");
  assert.equal(volumeOf("E:/DCIM/a.jpg"), "E:\\");
  assert.equal(volumeOf("\\\\?\\F:\\largo\\a.jpg"), "F:\\");
  assert.equal(volumeOf("\\\\nas\\fotos\\2019\\a.jpg"), "\\\\nas\\fotos\\");
  assert.equal(volumeOf("\\\\?\\UNC\\nas\\fotos\\a.jpg"), "\\\\nas\\fotos\\");
});

test("suma por disco combina el reparto del backend con los revisados", () => {
  const out = sumByVolume(
    [{ volume: "D:\\", bytes: 100 }, { volume: "e:\\", bytes: 300 }],
    [
      { original: "D:\\x\\a.jpg", size: 250, class: "raw_twins", hash: "a", keeperItemId: 1, keeperHash: "b" },
      { original: "F:\\y.jpg", size: 5, class: "near_discarded", hash: "c", keeperItemId: 2, keeperHash: "d" },
    ],
  );
  assert.deepEqual(out, [
    { volume: "D:\\", bytes: 350 },
    { volume: "E:\\", bytes: 300 },
    { volume: "F:\\", bytes: 5 },
  ]);
  assert.deepEqual(sumByVolume([], []), []);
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
});
