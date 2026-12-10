import { test } from "node:test";
import assert from "node:assert/strict";
import type { RetentionPolicy } from "../api/types.ts";
import {
  DEFAULT_POLICY,
  EXAMPLE_FAMILY,
  KINDS,
  PRESETS,
  evaluate,
  isValidPolicy,
  matchPreset,
  moveKind,
  placeKind,
  ruleOf,
  setMaxExtras,
  setRule,
  type PresetId,
  type VersionCandidate,
} from "./retention.ts";

const preset = (id: PresetId) => PRESETS.find((p) => p.id === id)!.policy;
const sorted = (xs: number[]) => [...xs].sort((a, b) => a - b);

// Example: 0 RAW, 1 twin JPG, 2 export of the RAW (larger), 3 export of the JPG.
test("los cinco ajustes rápidos sobre la familia de ejemplo", () => {
  const cases: [PresetId, number, number[]][] = [
    ["best", 0, [0]],
    ["raw_and_jpeg", 0, [0, 1]],
    ["best_plus_one", 0, [0, 1]],
    ["jpeg_only", 1, [1]],
    ["all", 0, [0, 1, 2, 3]],
  ];
  for (const [id, master, kept] of cases) {
    const e = evaluate(preset(id), EXAMPLE_FAMILY)!;
    assert.equal(e.master, master, id);
    assert.deepEqual(sorted(e.kept), kept, id);
    assert.deepEqual(sorted(e.clones), [0, 1, 2, 3].filter((i) => !kept.includes(i)), id);
  }
});

test("sin RAW, el maestro es el JPG; sin JPG, la mejor exportación", () => {
  const noRaw = EXAMPLE_FAMILY.filter((m) => m.kind !== "raw");
  assert.equal(evaluate(preset("best"), noRaw)!.master, 1);
  const onlyExports = EXAMPLE_FAMILY.filter((m) => m.kind === "export");
  // Within the kind, the one with the most pixels wins.
  assert.equal(evaluate(preset("best"), onlyExports)!.master, 2);
  // "Solo el JPG" without a JPG: the export (next in its priority), not the RAW.
  const rawAndExports = EXAMPLE_FAMILY.filter((m) => m.kind !== "camera_jpeg");
  assert.equal(evaluate(preset("jpeg_only"), rawAndExports)!.master, 2);
  // RAW only: even if the RAW rule is "never", the master is kept.
  const onlyRaw = EXAMPLE_FAMILY.filter((m) => m.kind === "raw");
  assert.deepEqual(evaluate(preset("jpeg_only"), onlyRaw)!.kept, [0]);
});

test("invariante: toda política conserva al menos un miembro, el maestro", () => {
  const rules = ["never", "as_extra", "always"] as const;
  for (const r of rules) {
    for (const max of [0, 1, 2, null]) {
      const p: RetentionPolicy = { priority: [...KINDS].reverse(), raw: r, cameraJpeg: r, export: r, resized: r, maxExtras: max };
      for (let n = 1; n <= EXAMPLE_FAMILY.length; n++) {
        const e = evaluate(p, EXAMPLE_FAMILY.slice(0, n))!;
        assert.ok(e.kept.length >= 1);
        assert.ok(e.kept.includes(e.master));
        assert.equal(e.kept.length + e.clones.length, n);
      }
    }
  }
  assert.equal(evaluate(DEFAULT_POLICY, []), null);
});

test("max_extras limita las versiones extra en orden de prioridad y calidad", () => {
  const extras = (max: number | null) => evaluate(setMaxExtras(preset("best_plus_one"), max), EXAMPLE_FAMILY)!.kept;
  assert.deepEqual(extras(0), [0]);
  assert.deepEqual(extras(1), [0, 1]);
  // Among exports the one with the most pixels wins (2 before 3).
  assert.deepEqual(extras(2), [0, 1, 2]);
  assert.deepEqual(extras(3), [0, 1, 2, 3]);
  assert.deepEqual(extras(null), [0, 1, 2, 3]);
});

test("los 'always' cuentan en el total de extras", () => {
  // JPG always; exports as extra; maximum 1: the JPG already takes the quota.
  let p = setRule(setRule(preset("best"), "camera_jpeg", "always"), "export", "as_extra");
  p = setMaxExtras(p, 1);
  assert.deepEqual(sorted(evaluate(p, EXAMPLE_FAMILY)!.kept), [0, 1]);
  p = setMaxExtras(p, 2);
  assert.deepEqual(sorted(evaluate(p, EXAMPLE_FAMILY)!.kept), [0, 1, 2]);
  // With maximum 0, an 'always' is kept anyway.
  p = setMaxExtras(p, 0);
  assert.deepEqual(sorted(evaluate(p, EXAMPLE_FAMILY)!.kept), [0, 1]);
});

test("la prioridad decide qué extra entra primero", () => {
  let p = setMaxExtras(preset("best_plus_one"), 1);
  p = moveKind(p, "export", -1); // raw, export, camera_jpeg, resized
  assert.deepEqual(p.priority, ["raw", "export", "camera_jpeg", "resized"]);
  assert.deepEqual(evaluate(p, EXAMPLE_FAMILY)!.kept, [0, 2]);
});

test("maestro elegido a mano", () => {
  const e = evaluate(preset("raw_and_jpeg"), EXAMPLE_FAMILY, 3)!;
  assert.equal(e.master, 3);
  assert.deepEqual(sorted(e.kept), [0, 1, 3]);
  // A nonexistent index is ignored.
  assert.equal(evaluate(preset("best"), EXAMPLE_FAMILY, 99)!.master, 0);
});

test("las copias idénticas nunca se conservan ni son maestro", () => {
  const fam: VersionCandidate[] = [
    { index: 0, kind: "camera_jpeg", pixels: 10, size: 100, path: "a/x.jpg", duplicate: true },
    { index: 1, kind: "camera_jpeg", pixels: 10, size: 100, path: "b/longer/x.jpg" },
  ];
  const e = evaluate(preset("all"), fam)!;
  assert.equal(e.master, 1);
  assert.deepEqual(e.kept, [1]);
  assert.deepEqual(e.clones, [0]);
  assert.equal(evaluate(preset("all"), [fam[0]]), null);
});

test("desempates dentro del tipo: bytes y luego ruta más corta", () => {
  const fam: VersionCandidate[] = [
    { index: 0, kind: "export", pixels: 10, size: 100, path: "largo/largo/a.jpg" },
    { index: 1, kind: "export", pixels: 10, size: 200, path: "z/b.jpg" },
    { index: 2, kind: "export", pixels: 10, size: 200, path: "c.jpg" },
  ];
  assert.equal(evaluate(DEFAULT_POLICY, fam)!.master, 2);
  assert.deepEqual(evaluate(setMaxExtras(preset("best_plus_one"), null), fam)!.kept, [2, 1, 0]);
});

test("detección del ajuste rápido", () => {
  for (const p of PRESETS) assert.equal(matchPreset(p.policy), p.id);
  assert.equal(matchPreset(setMaxExtras(preset("best_plus_one"), 2)), null);
  assert.equal(matchPreset(moveKind(preset("best"), "resized", -1)), null);
  assert.equal(matchPreset(setRule(preset("all"), "resized", "never")), null);
  assert.equal(matchPreset({ ...preset("raw_and_jpeg"), maxExtras: 0 }), null);
});

test("edición: mover, colocar, máximos y validez", () => {
  const p = preset("best");
  assert.equal(moveKind(p, "raw", -1), p);
  assert.equal(moveKind(p, "resized", 1), p);
  assert.deepEqual(placeKind(p, "resized", 0).priority, ["resized", "raw", "camera_jpeg", "export"]);
  assert.deepEqual(placeKind(p, "raw", 9).priority, ["camera_jpeg", "export", "resized", "raw"]);
  assert.equal(setMaxExtras(p, -3).maxExtras, 0);
  assert.equal(setMaxExtras(p, 2.7).maxExtras, 2);
  assert.equal(setMaxExtras(p, Number.NaN).maxExtras, 0);
  assert.equal(ruleOf(setRule(p, "camera_jpeg", "always"), "camera_jpeg"), "always");
  assert.equal(isValidPolicy(p), true);
  assert.equal(isValidPolicy({ ...p, priority: ["raw", "raw", "export", "resized"] }), false);
  assert.equal(isValidPolicy({ ...p, priority: ["raw", "export", "resized"] }), false);
  assert.equal(isValidPolicy({ ...p, maxExtras: -1 }), false);
  assert.equal(isValidPolicy({ ...p, maxExtras: 1.5 }), false);
  for (const x of PRESETS) assert.equal(isValidPolicy(x.policy), true);
});

// Parity with Rust: crates/acervo-core/src/plan/tests/families.rs reads the same file.
test("casos compartidos con el plan de Rust", async () => {
  const { readFileSync } = await import("node:fs");
  const cases = JSON.parse(readFileSync(new URL("./retention-cases.json", import.meta.url), "utf8")) as {
    name: string;
    policy: RetentionPolicy;
    forcedMaster: number | null;
    master: number;
    kept: number[];
  }[];
  assert.ok(cases.length >= 10);
  for (const c of cases) {
    assert.ok(isValidPolicy(c.policy), c.name);
    const e = evaluate(c.policy, EXAMPLE_FAMILY, c.forcedMaster)!;
    assert.equal(e.master, c.master, c.name);
    assert.deepEqual(sorted(e.kept), c.kept, c.name);
  }
});
