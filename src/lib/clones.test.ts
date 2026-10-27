import { test } from "node:test";
import assert from "node:assert/strict";
import type { CloneFamily, FamilyMember } from "../api/types.ts";
import { canUseAsMaster, familySavings, filterFamilies, isCloneReason, markedClones, megapixels } from "./clones.ts";

const m = (index: number, over: Partial<FamilyMember> = {}): FamilyMember => ({
  index, source: `D:\\f${index}.jpg`, hash: String(index), size: 100 * index, width: 6000, height: 4000,
  capture: null, camera: null, software: null, reason: null, kept: false, ...over,
});

const fam = (id: number, clones: FamilyMember[]): CloneFamily => ({ id, master: m(id * 10), clones });

const families = [
  fam(1, [m(11, { reason: "duplicate" }), m(12, { reason: "raw_twin" })]),
  fam(2, [m(21, { reason: "resized", kept: true }), m(22, { reason: "export" })]),
  fam(3, [m(31, { reason: "duplicate" })]),
];

test("filtro por clase", () => {
  assert.deepEqual(filterFamilies(families, null).map((f) => f.id), [1, 2, 3]);
  assert.deepEqual(filterFamilies(families, "duplicate").map((f) => f.id), [1, 3]);
  assert.deepEqual(filterFamilies(families, "resized").map((f) => f.id), [2]);
  assert.deepEqual(filterFamilies(families, "export").map((f) => f.id), [2]);
});

test("el ahorro excluye los clones conservados", () => {
  assert.equal(familySavings(families[0]), 1100 + 1200);
  assert.equal(familySavings(families[1]), 2200);
  assert.equal(markedClones(families[1]), 1);
  assert.equal(markedClones(families[0]), 2);
});

test("solo un clon puede pasar a maestro", () => {
  assert.equal(canUseAsMaster(families[0], 11), true);
  assert.equal(canUseAsMaster(families[0], 10), false);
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
