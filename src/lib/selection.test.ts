import { test } from "node:test";
import assert from "node:assert/strict";
import {
  EMPTY_SELECTION,
  applyClick,
  isEmpty,
  isSelected,
  resolveIds,
  selectAll,
  selectedCount,
} from "./selection.ts";

// Ítem en el índice i tiene id 100 + i; los índices 5 y 6 no están cargados.
const idAt = (i: number) => (i === 5 || i === 6 ? undefined : 100 + i);
const click = (index: number, ctrl = false, shift = false) => ({ index, id: 100 + index, ctrl, shift });

test("clic simple reemplaza la selección", () => {
  let s = applyClick(EMPTY_SELECTION, click(2), idAt);
  s = applyClick(s, click(4), idAt);
  assert.deepEqual([...s.ids], [104]);
  assert.equal(s.anchor, 4);
});

test("Ctrl alterna sin perder lo demás", () => {
  let s = applyClick(EMPTY_SELECTION, click(1), idAt);
  s = applyClick(s, click(3, true), idAt);
  assert.deepEqual([...s.ids].sort(), [101, 103]);
  s = applyClick(s, click(1, true), idAt);
  assert.deepEqual([...s.ids], [103]);
  assert.equal(s.anchor, 1);
});

test("Mayús selecciona el rango desde el ancla en ambos sentidos", () => {
  let s = applyClick(EMPTY_SELECTION, click(2), idAt);
  s = applyClick(s, click(4, false, true), idAt);
  assert.deepEqual([...s.ids].sort(), [102, 103, 104]);
  assert.equal(s.anchor, 2);
  s = applyClick(s, click(0, false, true), idAt);
  assert.deepEqual([...s.ids].sort(), [100, 101, 102]);
});

test("Mayús omite índices no cargados pero incluye el clicado", () => {
  let s = applyClick(EMPTY_SELECTION, click(4), idAt);
  s = applyClick(s, click(6, false, true), idAt);
  assert.deepEqual([...s.ids].sort(), [104, 106]);
});

test("Ctrl+Mayús agrega el rango a la selección existente", () => {
  let s = applyClick(EMPTY_SELECTION, click(0), idAt);
  s = applyClick(s, click(8, true), idAt);
  s = applyClick(s, click(10, true, true), idAt);
  assert.deepEqual([...s.ids].sort(), [100, 108, 109, 110]);
});

test("Mayús sin ancla se comporta como clic simple", () => {
  const s = applyClick(EMPTY_SELECTION, click(3, false, true), idAt);
  assert.deepEqual([...s.ids], [103]);
});

test("modo todo con excepciones", () => {
  let s = selectAll();
  assert.equal(selectedCount(s, 50), 50);
  assert.equal(isSelected(s, 999), true);
  s = applyClick(s, click(2, true), idAt);
  assert.equal(isSelected(s, 102), false);
  assert.equal(selectedCount(s, 50), 49);
  assert.deepEqual(resolveIds(s, () => [101, 102, 103]), [101, 103]);
  s = applyClick(s, click(2, true), idAt);
  assert.equal(isSelected(s, 102), true);
  s = applyClick(s, click(7), idAt);
  assert.equal(s.all, false);
  assert.deepEqual(resolveIds(s, () => [1, 2]), [107]);
});

test("vacía", () => {
  assert.equal(isEmpty(EMPTY_SELECTION, 10), true);
  assert.equal(isEmpty(selectAll(), 0), true);
  assert.equal(isEmpty(selectAll(), 1), false);
});
