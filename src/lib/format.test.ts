import { test } from "node:test";
import assert from "node:assert/strict";
import {
  basename,
  dateSourceLabel,
  dirname,
  formatAperture,
  formatBytes,
  formatCapture,
  formatCount,
  formatDuration,
  formatMonth,
  plural,
  reasonLabel,
  cameraLabel,
  formatInstant,
} from "./format.ts";

test("formatCount agrupa miles con punto", () => {
  assert.equal(formatCount(0), "0");
  assert.equal(formatCount(999), "999");
  assert.equal(formatCount(1000), "1.000");
  assert.equal(formatCount(1234567), "1.234.567");
  assert.equal(formatCount(-4500), "-4.500");
});

test("formatBytes usa unidades binarias y coma decimal", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(1023), "1023 B");
  assert.equal(formatBytes(1024), "1 KB");
  assert.equal(formatBytes(1536), "1,5 KB");
  assert.equal(formatBytes(1610612736), "1,5 GB");
  assert.equal(formatBytes(150 * 1024 * 1024), "150 MB");
  assert.equal(formatBytes(5 * 1024 ** 5), "5120 TB");
  assert.equal(formatBytes(-1), "—");
});

test("formatDuration con y sin horas", () => {
  assert.equal(formatDuration(0), "0:00");
  assert.equal(formatDuration(5_400), "0:05");
  assert.equal(formatDuration(62_000), "1:02");
  assert.equal(formatDuration(3_723_000), "1:02:03");
  assert.equal(formatDuration(-5), "—");
});

test("formatCapture en español", () => {
  assert.equal(formatCapture("2019-03-12 18:42:07"), "12 de marzo de 2019, 18:42");
  assert.equal(formatCapture("2021-01-05 07:03:00"), "5 de enero de 2021, 07:03");
  assert.equal(formatCapture("2021-12-31 23:59:59"), "31 de diciembre de 2021, 23:59");
  assert.equal(formatCapture(null), "Sin fecha");
  assert.equal(formatCapture("basura"), "basura");
});

test("formatMonth capitaliza", () => {
  assert.equal(formatMonth(2019, 3), "Marzo de 2019");
  assert.equal(formatMonth(2019, 12), "Diciembre de 2019");
  assert.equal(formatMonth(2019, 1), "Enero de 2019");
});

test("etiquetas y rutas", () => {
  assert.equal(plural(1, "foto", "fotos"), "1 foto");
  assert.equal(plural(2000, "foto", "fotos"), "2.000 fotos");
  assert.equal(formatAperture(2.8), "f/2,8");
  assert.equal(formatAperture(null), "—");
  assert.equal(basename("C:\\Fotos\\viaje\\IMG_1.JPG"), "IMG_1.JPG");
  assert.equal(basename("2019/03/a.jpg"), "a.jpg");
  assert.equal(dirname("C:\\Fotos\\viaje\\IMG_1.JPG"), "C:\\Fotos\\viaje");
  assert.equal(dateSourceLabel(null), "sin fecha confiable");
  assert.equal(dateSourceLabel("exif"), "EXIF de la cámara");
  assert.equal(dateSourceLabel("file_name_date_only"), "día del nombre del archivo (sin hora)");
  assert.equal(reasonLabel("raw_twin"), "JPG gemelo de un RAW");
  assert.equal(reasonLabel(null), "");
});

test("cámara sin repetir la marca", () => {
  assert.equal(cameraLabel("Canon", "Canon EOS 80D"), "Canon EOS 80D");
  assert.equal(cameraLabel("SONY", "ILCE-6000"), "SONY ILCE-6000");
  assert.equal(cameraLabel(null, "iPhone 12"), "iPhone 12");
  assert.equal(cameraLabel("Apple", null), "Apple");
  assert.equal(cameraLabel(null, null), "");
});

test("instantes UTC del backend en hora local", () => {
  // Chile en invierno (UTC-4): getTimezoneOffset() = 240.
  assert.equal(formatInstant("2026-07-01T02:30:00Z", 240), "30 de junio de 2026, 22:30");
  assert.equal(formatInstant("2026-10-27T21:24:10Z", 0), "27 de octubre de 2026, 21:24");
  assert.equal(formatInstant("no es fecha", 0), "no es fecha");
});
