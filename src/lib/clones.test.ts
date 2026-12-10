import { test } from "node:test";
import assert from "node:assert/strict";
import type { CloneFamily, FamilyMember } from "../api/types.ts";
import {
  canUseAsMaster,
  clonesOf,
  familySavings,
  filterFamilies,
  isCloneReason,
  keptCount,
  masterOf,
  megapixels,
  wouldEmpty,
} from "./clones.ts";

const m = (index: number, over: Partial<FamilyMember> = {}): FamilyMember => ({
  index, source: `D:\\f${index}.jpg`, hash: String(index), size: 100 * index, width: 6000, height: 4000,
  capture: null, camera: null, software: null, kind: "camera_jpeg", master: false, kept: false, manual: false,
  reason: null, ...over,
});

const families: CloneFamily[] = [
  { id: 1, members: [m(10, { kind: "raw", master: true, kept: true }), m(11, { reason: "duplicate" }), m(12, { reason: "raw_twin" })] },
  { id: 2, members: [m(20, { master: true, kept: true }), m(21, { kind: "resized", kept: true, manual: true }), m(22, { kind: "export", reason: "export" })] },
  { id: 3, members: [m(30, { master: true, kept: true }), m(31, { reason: "duplicate" })] },
];

test("filtro por clase solo mira los clones", () => {
  assert.deepEqual(filterFamilies(families, null).map((f) => f.id), [1, 2, 3]);
  assert.deepEqual(filterFamilies(families, "duplicate").map((f) => f.id), [1, 3]);
  assert.deepEqual(filterFamilies(families, "export").map((f) => f.id), [2]);
  // A kept member with a reason does not count as a clone.
  const kept: CloneFamily = { id: 9, members: [m(90, { master: true, kept: true }), m(91, { kept: true, reason: "resized" })] };
  assert.deepEqual(filterFamilies([kept], "resized"), []);
});

test("ahorro, clones y conservadas", () => {
  assert.equal(familySavings(families[0]), 1100 + 1200);
  assert.equal(familySavings(families[1]), 2200);
  assert.deepEqual(clonesOf(families[1]).map((x) => x.index), [22]);
  assert.equal(keptCount(families[1]), 2);
  assert.equal(masterOf(families[1])?.index, 20);
});

test("no se puede dejar la familia vacía", () => {
  assert.equal(wouldEmpty(families[2], 30), true);
  assert.equal(wouldEmpty(families[1], 20), false);
  assert.equal(wouldEmpty(families[2], 31), false);
  assert.equal(wouldEmpty(families[2], 99), false);
});

test("maestro elegible", () => {
  assert.equal(canUseAsMaster(families[0], 12), true);
  assert.equal(canUseAsMaster(families[0], 10), false);
  assert.equal(canUseAsMaster(families[0], 11), false);
  assert.equal(canUseAsMaster(families[0], 21), false);
});

test("megapíxeles y razones", () => {
  assert.equal(megapixels({ width: 6000, height: 4000 }), "24 MP");
  assert.equal(megapixels({ width: 1600, height: 1200 }), "1,9 MP");
  assert.equal(megapixels({ width: null, height: 4000 }), null);
  assert.equal(isCloneReason("export"), true);
  assert.equal(isCloneReason("excluded_folder"), false);
  assert.equal(isCloneReason(null), false);
});

test("los RAW descartados son clones; los compañeros de algo excluido no", () => {
  assert.equal(isCloneReason("raw_discarded"), true);
  assert.equal(isCloneReason("companion_of_excluded"), false);
  assert.equal(isCloneReason("excluded_folder"), false);
});
