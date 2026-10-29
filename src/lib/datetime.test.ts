import { test } from "node:test";
import assert from "node:assert/strict";
import {
  civilFromDays,
  daysFromCivil,
  daysInMonth,
  formatCivil,
  fromSeconds,
  isLeap,
  libraryStem,
  offsetSeconds,
  parseCivil,
  shiftText,
  toSeconds,
} from "./datetime.ts";

test("años bisiestos con las reglas de 100 y 400", () => {
  assert.equal(isLeap(2024), true);
  assert.equal(isLeap(2023), false);
  assert.equal(isLeap(1900), false);
  assert.equal(isLeap(2000), true);
  assert.equal(daysInMonth(2024, 2), 29);
  assert.equal(daysInMonth(2023, 2), 28);
  assert.equal(daysInMonth(2023, 4), 30);
  assert.equal(daysInMonth(2023, 12), 31);
  assert.equal(daysInMonth(2023, 13), 0);
});

test("parseCivil valida cada campo", () => {
  assert.deepEqual(parseCivil("2019-03-12 18:42:07"), {
    year: 2019, month: 3, day: 12, hour: 18, minute: 42, second: 7,
  });
  assert.equal(parseCivil("2019-03-12 18:42")?.second, 0);
  assert.equal(parseCivil("2019-03-12T18:42:07")?.hour, 18);
  assert.equal(parseCivil("2019-02-29 00:00:00"), null);
  assert.equal(parseCivil("2020-02-29 00:00:00")?.day, 29);
  assert.equal(parseCivil("2019-13-01 00:00:00"), null);
  assert.equal(parseCivil("2019-00-01 00:00:00"), null);
  assert.equal(parseCivil("2019-04-31 00:00:00"), null);
  assert.equal(parseCivil("2019-03-00 12:00:00"), null);
  assert.equal(parseCivil("2019-04-30 24:00:00"), null);
  assert.equal(parseCivil("2019-04-30 23:60:00"), null);
  assert.equal(parseCivil("2019-04-30 23:59:60"), null);
  assert.equal(parseCivil("ayer"), null);
});

test("días civiles coinciden con referencias conocidas", () => {
  assert.equal(daysFromCivil(1970, 1, 1), 0);
  assert.equal(daysFromCivil(2000, 3, 1), 11017);
  assert.equal(daysFromCivil(1969, 12, 31), -1);
  for (const d of [-800000, -1, 0, 59, 60, 11016, 11017, 20000, 2932896]) {
    const c = civilFromDays(d);
    assert.equal(daysFromCivil(c.year, c.month, c.day), d);
  }
  assert.deepEqual(civilFromDays(11017), { year: 2000, month: 3, day: 1 });
});

test("ida y vuelta de segundos", () => {
  const c = parseCivil("2016-02-29 23:59:59")!;
  assert.equal(formatCivil(fromSeconds(toSeconds(c))), "2016-02-29 23:59:59");
  assert.equal(toSeconds(parseCivil("1970-01-02 00:00:01")!), 86401);
  assert.equal(formatCivil(fromSeconds(-1)), "1969-12-31 23:59:59");
});

test("shiftText cruza días, meses, años y bisiestos", () => {
  assert.equal(shiftText("2019-12-31 23:59:59", 1), "2020-01-01 00:00:00");
  assert.equal(shiftText("2020-02-28 12:00:00", 86400), "2020-02-29 12:00:00");
  assert.equal(shiftText("2019-02-28 12:00:00", 86400), "2019-03-01 12:00:00");
  assert.equal(shiftText("2019-03-01 00:30:00", -3600), "2019-02-28 23:30:00");
  assert.equal(shiftText("2019-03-12 18:42:07", 0), "2019-03-12 18:42:07");
  assert.equal(shiftText("no", 10), null);
  assert.equal(shiftText("2019-03-12 18:42:07", Number.NaN), null);
});

test("offsetSeconds respeta el signo", () => {
  const o = { negative: false, days: 1, hours: 2, minutes: 3, seconds: 4 };
  assert.equal(offsetSeconds(o), 86400 + 7200 + 180 + 4);
  assert.equal(offsetSeconds({ ...o, negative: true }), -(86400 + 7200 + 180 + 4));
});

test("libraryStem usa carpetas mensuales y puntos en la hora", () => {
  assert.equal(libraryStem("2019-03-12 18:42:07"), "2019/03/2019-03-12 18.42.07");
  assert.equal(libraryStem("0999-01-02 03:04:05"), "0999/01/0999-01-02 03.04.05");
  assert.equal(libraryStem("x"), null);
});

test("applyAdjustment: desfase sobre la captura y fecha fija", async () => {
  const { applyAdjustment, fromDatetimeLocal } = await import("./datetime.ts");
  assert.equal(applyAdjustment("2019-03-12 18:42:07", { kind: "shift", seconds: -3600 }), "2019-03-12 17:42:07");
  assert.equal(applyAdjustment(null, { kind: "shift", seconds: 60 }), null);
  assert.equal(applyAdjustment(null, { kind: "set", date: "2020-01-02 03:04" }), "2020-01-02 03:04:00");
  assert.equal(applyAdjustment("2019-03-12 18:42:07", { kind: "set", date: "2020-02-30 00:00:00" }), null);
  assert.equal(fromDatetimeLocal("2021-07-01T10:20"), "2021-07-01 10:20:00");
  assert.equal(fromDatetimeLocal("2021-07-01T10:20:33"), "2021-07-01 10:20:33");
  assert.equal(fromDatetimeLocal(""), null);
});

test("countAdjustable: separa los que cambian de los que quedan como están", async () => {
  const { countAdjustable } = await import("./datetime.ts");
  assert.deepEqual(countAdjustable([]), { ok: 0, failed: 0 });
  assert.deepEqual(
    countAdjustable([{ newCapture: "2020-11-20 00:00:00" }, { newCapture: null }, { newCapture: "2019-03-12 18:42:07" }]),
    { ok: 2, failed: 1 },
  );
});
