import { test } from "node:test";
import assert from "node:assert/strict";
import {
  fold,
  nextRating,
  nextZoom,
  normalizeTag,
  splitTags,
  stepIndex,
  suggest,
} from "./view.ts";

test("zoom por pasos con topes", () => {
  assert.equal(nextZoom(1, 1), 1.5);
  assert.equal(nextZoom(8, 1), 8);
  assert.equal(nextZoom(1.5, -1), 1);
  assert.equal(nextZoom(1, -1), 1);
  assert.equal(nextZoom(2.5, -1), 2);
});

test("etiquetas normalizadas y separadas", () => {
  assert.equal(normalizeTag("  playa   norte "), "playa norte");
  assert.equal(normalizeTag("x".repeat(80)).length, 64);
  assert.deepEqual(splitTags("Playa, playa; Familia ,, Viaje 2019"), ["Playa", "Familia", "Viaje 2019"]);
});

test("autocompletado sin tildes, prefijos primero, excluye las ya puestas", () => {
  const all = [{ name: "Cumpleaños" }, { name: "Año nuevo" }, { name: "Campo" }, { name: "Ñuñoa" }];
  assert.deepEqual(suggest(all, "an", new Set()).map((t) => t.name), ["Año nuevo", "Cumpleaños"]);
  assert.deepEqual(suggest(all, "c", new Set([fold("Campo")])).map((t) => t.name), ["Cumpleaños"]);
  assert.deepEqual(suggest(all, "  ", new Set()), []);
  assert.deepEqual(suggest(all, "a", new Set(), 1).map((t) => t.name), ["Año nuevo"]);
});

test("calificación y navegación", () => {
  assert.equal(nextRating(3, 3), 0);
  assert.equal(nextRating(3, 5), 5);
  assert.equal(nextRating(0, 9), 5);
  assert.equal(stepIndex(0, -1, 10), 0);
  assert.equal(stepIndex(9, 1, 10), 9);
  assert.equal(stepIndex(4, 1, 10), 5);
  assert.equal(stepIndex(4, 1, 0), 0);
});
