// El mock fija las suposiciones de la interfaz sobre la consulta (la cuadrícula las
// necesita): los sin fecha van al final en cualquier orden por fecha, y los filtros se
// combinan con Y.

import { test } from "node:test";
import assert from "node:assert/strict";
import { buildMockDbForTests, queryItems } from "./mock.ts";

const db = buildMockDbForTests();
const q = (over: object = {}) => ({ offset: 0, limit: 10, sort: "date_desc" as const, ...over });

test("datos deterministas", () => {
  const again = buildMockDbForTests();
  assert.ok(db.items.length > 3000);
  assert.deepEqual(again.items.slice(0, 5).map((i) => i.hash), db.items.slice(0, 5).map((i) => i.hash));
});

test("agrupar versiones deja una sola tarjeta por familia (la del maestro)", () => {
  const all = queryItems(db, q({ limit: 1e6 }));
  const grouped = queryItems(db, q({ limit: 1e6, groupVersions: true }));
  const extra = db.items.filter((i) => i.familyId !== null && i.familyId !== i.id).length;
  assert.ok(extra > 0);
  assert.equal(all.length - grouped.length, extra);
  assert.ok(grouped.every((i) => i.familyId === null || i.familyId === i.id));
});

test("orden por fecha con los sin fecha al final", () => {
  for (const sort of ["date_desc", "date_asc"] as const) {
    const list = queryItems(db, q({ sort }));
    const firstNull = list.findIndex((i) => i.capture === null);
    assert.ok(firstNull > 0);
    assert.ok(list.slice(firstNull).every((i) => i.capture === null));
    const dated = list.slice(0, firstNull).map((i) => i.capture!);
    const sorted = [...dated].sort();
    assert.deepEqual(dated, sort === "date_asc" ? sorted : sorted.reverse());
  }
});

test("filtros combinados", () => {
  const raws = queryItems(db, q({ kinds: ["raw"], minRating: 3 }));
  assert.ok(raws.length > 0);
  assert.ok(raws.every((i) => i.kind === "raw" && i.rating >= 3));
  const y2019 = queryItems(db, q({ dateFrom: "2019-01-01", dateTo: "2019-12-31" }));
  assert.ok(y2019.length > 0 && y2019.every((i) => i.capture!.startsWith("2019")));
  const sinTilde = queryItems(db, q({ text: "valparaiso" }));
  assert.ok(sinTilde.length > 0 && sinTilde.every((i) => i.city === "Valparaíso"));
});
