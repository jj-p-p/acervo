import { test } from "node:test";
import assert from "node:assert/strict";
import {
  containRect,
  resolvePerson,
  faceRect,
  fold,
  nextRating,
  nextZoom,
  normalizeTag,
  orientedSize,
  splitTags,
  stepIndex,
  suggest,
} from "./view.ts";

test("containRect centra con la escala menor", () => {
  assert.deepEqual(containRect(1000, 500, 4000, 3000), { x: 500 - 333.3333333333333, y: 0, w: 666.6666666666666, h: 500 });
  assert.deepEqual(containRect(400, 800, 400, 200), { x: 0, y: 300, w: 400, h: 200 });
  assert.deepEqual(containRect(0, 10, 10, 10), { x: 0, y: 0, w: 0, h: 0 });
});

test("faceRect escala la caja normalizada", () => {
  const img = { x: 10, y: 20, w: 200, h: 100 };
  assert.deepEqual(faceRect({ x: 0.5, y: 0.25, w: 0.1, h: 0.2 }, img), { x: 110, y: 45, w: 20, h: 20 });
});

test("orientación 5-8 intercambia lados", () => {
  assert.deepEqual(orientedSize(6000, 4000, 6), [4000, 6000]);
  assert.deepEqual(orientedSize(6000, 4000, 8), [4000, 6000]);
  assert.deepEqual(orientedSize(6000, 4000, 5), [4000, 6000]);
  assert.deepEqual(orientedSize(6000, 4000, 3), [6000, 4000]);
  assert.deepEqual(orientedSize(6000, 4000, 4), [6000, 4000]);
  assert.deepEqual(orientedSize(6000, 4000, null), [6000, 4000]);
  assert.equal(orientedSize(null, 4000, 1), null);
});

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

test("un nombre escrito usa la persona existente aunque cambien mayúsculas, tildes o espacios", () => {
  const people = [
    { id: 1, name: "Ana María" },
    { id: 2, name: "José" },
  ];
  assert.deepEqual(resolvePerson(people, "ana maria"), { kind: "existing", person: people[0] });
  assert.deepEqual(resolvePerson(people, "  JOSE "), { kind: "existing", person: people[1] });
  assert.deepEqual(resolvePerson(people, "Ana   María"), { kind: "existing", person: people[0] });
  assert.deepEqual(resolvePerson(people, "Ana"), { kind: "new", name: "Ana" });
  assert.deepEqual(resolvePerson(people, " Pedro  Pablo "), { kind: "new", name: "Pedro Pablo" });
  assert.equal(resolvePerson(people, "   "), null);
  assert.deepEqual(resolvePerson([], "Ana"), { kind: "new", name: "Ana" });
});
