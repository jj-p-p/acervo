import { test } from "node:test";
import assert from "node:assert/strict";
import { buildLayout, columnsFor, monthTop, pagesFor, rowTopOf, sectionAt, sectionTop, undatedCount, visible } from "./grid.ts";

const base = { cols: 4, cell: 100, gap: 10, header: 40 };

test("columnsFor llena el ancho sin bajar del mínimo", () => {
  assert.deepEqual(columnsFor(1000, 150, 10), { cols: 6, cell: 158 });
  assert.deepEqual(columnsFor(100, 150, 10), { cols: 1, cell: 100 });
  assert.deepEqual(columnsFor(310, 150, 10), { cols: 2, cell: 150 });
  assert.equal(columnsFor(0, 150, 10).cols, 1);
});

test("secciones por mes con resto sin fecha", () => {
  const l = buildLayout({
    ...base,
    grouped: true,
    total: 12,
    buckets: [
      { year: 2020, month: 5, count: 5 },
      { year: 2020, month: 4, count: 4 },
    ],
  });
  assert.deepEqual(
    l.sections.map((s) => [s.key, s.title, s.start, s.count, s.top, s.rows, s.height]),
    [
      ["2020-5", "Mayo de 2020", 0, 5, 0, 2, 40 + 2 * 110],
      ["2020-4", "Abril de 2020", 5, 4, 260, 1, 150],
      ["undated", "Sin fecha", 9, 3, 410, 1, 150],
    ],
  );
  assert.equal(l.height, 560);
});

test("meses que exceden el total se recortan y meses vacíos no aparecen", () => {
  const l = buildLayout({
    ...base,
    grouped: true,
    total: 6,
    buckets: [
      { year: 2020, month: 5, count: 0 },
      { year: 2020, month: 4, count: 5 },
      { year: 2020, month: 3, count: 5 },
    ],
  });
  assert.deepEqual(l.sections.map((s) => [s.key, s.count]), [["2020-4", 5], ["2020-3", 1]]);
});

test("sin agrupar no hay encabezados", () => {
  const l = buildLayout({ ...base, grouped: false, total: 9, buckets: [{ year: 2020, month: 1, count: 9 }] });
  assert.equal(l.sections.length, 1);
  assert.equal(l.sections[0].title, null);
  assert.equal(l.height, 3 * 110);
  assert.deepEqual(buildLayout({ ...base, grouped: false, total: 0, buckets: [] }).sections, []);
});

test("visible devuelve solo las filas de la ventana con posiciones correctas", () => {
  const l = buildLayout({ ...base, grouped: false, total: 100, buckets: [] });
  const v = visible(l, 220, 110, 0);
  // Filas 2 y 3 (y = 220 y 330): la 3 empieza justo en el borde inferior y entra.
  assert.equal(v.first, 8);
  assert.equal(v.last, 15);
  assert.deepEqual(v.cells[0], { index: 8, x: 0, y: 220 });
  assert.deepEqual(v.cells[3], { index: 11, x: 330, y: 220 });
  assert.equal(v.headers.length, 0);
});

test("visible respeta el final de la sección y los encabezados", () => {
  const l = buildLayout({
    ...base,
    grouped: true,
    total: 7,
    buckets: [
      { year: 2021, month: 2, count: 5 },
      { year: 2021, month: 1, count: 2 },
    ],
  });
  const v = visible(l, 0, 10_000, 0);
  assert.deepEqual(v.cells.map((c) => c.index), [0, 1, 2, 3, 4, 5, 6]);
  assert.deepEqual(v.headers.map((h) => h.key), ["2021-2", "2021-1"]);
  // Primer ítem del segundo mes: debajo de su encabezado.
  const second = v.cells.find((c) => c.index === 5)!;
  assert.deepEqual(second, { index: 5, x: 0, y: l.sections[1].top + 40 });
  // Con la ventana más abajo del encabezado del primer mes, ese encabezado no se devuelve.
  const w = visible(l, 45, 50, 0);
  assert.equal(w.headers.length, 0);
  assert.equal(visible(l, 99_999, 100, 0).first, null);
});

test("rowTopOf, monthTop y sectionAt", () => {
  const l = buildLayout({
    ...base,
    grouped: true,
    total: 9,
    buckets: [
      { year: 2021, month: 2, count: 5 },
      { year: 2020, month: 12, count: 4 },
    ],
  });
  assert.equal(rowTopOf(l, 0), 40);
  assert.equal(rowTopOf(l, 4), 40 + 110);
  assert.equal(rowTopOf(l, 5), l.sections[1].top + 40);
  assert.equal(rowTopOf(l, 9), null);
  assert.equal(monthTop(l, 2020, 12), l.sections[1].top);
  assert.equal(monthTop(l, 2021, null), 0);
  assert.equal(monthTop(l, 1999, 1), null);
  assert.equal(sectionAt(l, 10)?.key, "2021-2");
  assert.equal(sectionAt(l, l.sections[1].top)?.key, "2020-12");
  assert.equal(sectionAt(l, 1e9)?.key, "2020-12");
});

test("pagesFor cubre el rango completo", () => {
  assert.deepEqual(pagesFor(0, 0, 100), [0]);
  assert.deepEqual(pagesFor(99, 100, 100), [0, 1]);
  assert.deepEqual(pagesFor(250, 420, 100), [2, 3, 4]);
  assert.deepEqual(pagesFor(5, 4, 100), []);
});

test("los ítems sin fecha son lo que sobra de los meses y su sección se puede ubicar", () => {
  const buckets = [
    { year: 2020, month: 5, count: 3 },
    { year: 2019, month: 1, count: 2 },
  ];
  assert.equal(undatedCount(buckets, 9), 4);
  assert.equal(undatedCount(buckets, 5), 0);
  assert.equal(undatedCount(buckets, 2), 0, "nunca negativo");
  assert.equal(undatedCount([], 7), 7);
  const layout = buildLayout({ buckets, total: 9, cols: 2, cell: 100, gap: 0, header: 30, grouped: true });
  // 2020-5: 30 + 2 filas; 2019-1: 30 + 1 fila; luego "Sin fecha".
  assert.equal(sectionTop(layout, "undated"), 230 + 130);
  assert.equal(sectionTop(layout, "2019-1"), 230);
  assert.equal(sectionTop(buildLayout({ buckets, total: 5, cols: 2, cell: 100, gap: 0, header: 30, grouped: true }), "undated"), null);
});
