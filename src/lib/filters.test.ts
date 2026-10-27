import { test } from "node:test";
import assert from "node:assert/strict";
import { EMPTY_FILTERS, activeCount, groupsByMonth, toQuery, toggleIn, validDay } from "./filters.ts";

test("sin filtros solo viajan paginación y orden", () => {
  assert.deepEqual(toQuery({ ...EMPTY_FILTERS, groupVersions: false }, 40, 20), { offset: 40, limit: 20, sort: "date_desc" });
  assert.equal(activeCount(EMPTY_FILTERS), 0);
});

test("cada filtro llega a la consulta", () => {
  const q = toQuery(
    {
      ...EMPTY_FILTERS,
      text: "  playa ",
      dateFrom: "2019-01-01",
      dateTo: "2019-12-31",
      kinds: ["raw"],
      categories: ["undated"],
      cameras: ["Sony ILCE-6000"],
      tagIds: [3],
      personIds: [7, 8],
      country: "Chile",
      city: "Valparaíso",
      minRating: 4,
      favoriteOnly: true,
      gpsOnly: true,
      groupVersions: true,
      sort: "date_asc",
    },
    0,
    100,
  );
  assert.deepEqual(q, {
    offset: 0,
    limit: 100,
    sort: "date_asc",
    text: "playa",
    dateFrom: "2019-01-01",
    dateTo: "2019-12-31",
    kinds: ["raw"],
    categories: ["undated"],
    cameras: ["Sony ILCE-6000"],
    tagIds: [3],
    personIds: [7, 8],
    country: "Chile",
    city: "Valparaíso",
    minRating: 4,
    favorite: true,
    hasGps: true,
    groupVersions: true,
  });
});

test("fechas inválidas se ignoran y el rango invertido se corrige", () => {
  const q = toQuery({ ...EMPTY_FILTERS, dateFrom: "2019-02-30", dateTo: "2020-01-01" }, 0, 1);
  assert.equal(q.dateFrom, undefined);
  assert.equal(q.dateTo, "2020-01-01");
  const r = toQuery({ ...EMPTY_FILTERS, dateFrom: "2021-05-01", dateTo: "2020-01-01" }, 0, 1);
  assert.equal(r.dateFrom, "2020-01-01");
  assert.equal(r.dateTo, "2021-05-01");
  assert.equal(validDay("2020-1-01"), null);
  assert.equal(validDay(" 2020-02-29 "), "2020-02-29");
});

test("la calificación se acota a 5 y cero no filtra", () => {
  assert.equal(toQuery({ ...EMPTY_FILTERS, minRating: 9 }, 0, 1).minRating, 5);
  assert.equal(toQuery({ ...EMPTY_FILTERS, minRating: 0 }, 0, 1).minRating, undefined);
});

test("la consulta no comparte arreglos con el estado", () => {
  const f = { ...EMPTY_FILTERS, tagIds: [1] };
  const q = toQuery(f, 0, 1);
  q.tagIds!.push(2);
  assert.deepEqual(f.tagIds, [1]);
});

test("agrupar versiones está activo por defecto y no cuenta como filtro", () => {
  assert.equal(toQuery(EMPTY_FILTERS, 0, 1).groupVersions, true);
  assert.equal(activeCount(EMPTY_FILTERS), 0);
  assert.equal(toQuery({ ...EMPTY_FILTERS, groupVersions: false }, 0, 1).groupVersions, undefined);
});

test("activeCount cuenta grupos de filtros", () => {
  assert.equal(activeCount({ ...EMPTY_FILTERS, text: " " }), 0);
  assert.equal(activeCount({ ...EMPTY_FILTERS, text: "x", kinds: ["image", "raw"], favoriteOnly: true }), 3);
  assert.equal(activeCount({ ...EMPTY_FILTERS, country: "Chile", city: "Arica" }), 1);
  assert.equal(activeCount({ ...EMPTY_FILTERS, dateFrom: "2020-01-01", dateTo: "2020-02-01" }), 1);
  assert.equal(activeCount({ ...EMPTY_FILTERS, sort: "date_asc" }), 0);
});

test("toggleIn y agrupación", () => {
  assert.deepEqual(toggleIn([1, 2], 2), [1]);
  assert.deepEqual(toggleIn([1], 3), [1, 3]);
  assert.equal(groupsByMonth("date_desc"), true);
  assert.equal(groupsByMonth("added_desc"), false);
});
