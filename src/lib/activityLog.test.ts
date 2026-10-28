// Pruebas del registro de actividad en la interfaz: tope de memoria, filtro y seguimiento del
// final.

import { test } from "node:test";
import assert from "node:assert/strict";
import type { LogLine } from "../api/types.ts";
import { MAX_LINES, appendCapped, formatLogTime, shouldStickToBottom, visibleLines } from "./activityLog.ts";

const line = (n: number, level: LogLine["level"] = "info"): LogLine => ({ t: n, level, text: `línea ${n}` });
const range = (a: number, b: number) => Array.from({ length: b - a }, (_, i) => line(a + i));

test("agrega al final, en orden", () => {
  assert.deepEqual(appendCapped([line(1)], [line(2), line(3)], 10), [line(1), line(2), line(3)]);
});

test("descarta las más viejas al pasar el tope", () => {
  const out = appendCapped(range(0, 8), range(8, 12), 10);
  assert.equal(out.length, 10);
  assert.deepEqual(out[0], line(2));
  assert.deepEqual(out[9], line(11));
});

test("un lote mayor que el tope deja solo sus últimas líneas", () => {
  assert.deepEqual(appendCapped(range(0, 3), range(3, 20), 5), range(15, 20));
});

test("justo en el tope no descarta nada", () => {
  assert.deepEqual(appendCapped(range(0, 6), range(6, 10), 10), range(0, 10));
});

test("no muta la lista recibida y el tope por defecto es 2000", () => {
  const base = range(0, MAX_LINES);
  const copy = [...base];
  const out = appendCapped(base, [line(5000)]);
  assert.deepEqual(base, copy);
  assert.equal(MAX_LINES, 2000);
  assert.equal(out.length, MAX_LINES);
  assert.deepEqual(out[0], line(1));
  assert.deepEqual(out[MAX_LINES - 1], line(5000));
});

test("tope cero no guarda nada", () => {
  assert.deepEqual(appendCapped(range(0, 3), range(3, 5), 0), []);
});

test("filtro: todo, o solo avisos y errores", () => {
  const lines = [line(1), line(2, "warn"), line(3, "error"), line(4)];
  assert.deepEqual(visibleLines(lines, false), lines);
  assert.deepEqual(
    visibleLines(lines, true).map((l) => l.t),
    [2, 3],
  );
});

test("sigue el final solo si la vista ya estaba al final", () => {
  assert.equal(shouldStickToBottom(600, 400, 1000), true);
  assert.equal(shouldStickToBottom(590, 400, 1000), true);
  assert.equal(shouldStickToBottom(500, 400, 1000), false);
  assert.equal(shouldStickToBottom(0, 400, 300), true);
});

test("hora local con dos dígitos", () => {
  assert.equal(formatLogTime(new Date(2026, 9, 28, 4, 5, 6).getTime()), "04:05:06");
});
