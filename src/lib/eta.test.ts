// Tests of the global percentage and the remaining time. Injected clock: `t` in milliseconds.

import { test } from "node:test";
import assert from "node:assert/strict";
import type { JobProgress } from "../api/types.ts";
import {
  JOB_STAGES,
  MAX_UNFINISHED,
  ema,
  etaView,
  finish,
  facesProgress,
  formatElapsed,
  formatRate,
  formatRemaining,
  middleEllipsis,
  newEta,
  observe,
  overallFraction,
  remainingSeconds,
  roundRemaining,
  shownRemaining,
  stageFraction,
  TAU_MS,
} from "./eta.ts";

const ev = (p: Partial<JobProgress>): JobProgress => ({
  job: "execute",
  stage: "execute",
  done: 0,
  total: 0,
  detail: null,
  bytesDone: 0,
  bytesTotal: 0,
  ...p,
});

/** Simulates a one-stage job that advances at a constant rate: `perSec` of 1000 per second. */
function steady(perSec: number, seconds: number, start = 0) {
  const s = newEta();
  for (let i = 0; i <= seconds; i++) {
    observe(s, ev({ done: Math.min(1000, i * perSec), total: 1000 }), start + i * 1000);
  }
  return s;
}

test("los pesos de cada trabajo suman 100", () => {
  for (const [job, stages] of Object.entries(JOB_STAGES)) {
    if (stages.length === 0) continue;
    assert.equal(stages.reduce((a, s) => a + s.weight, 0), 100, job);
  }
});

test("dentro de la etapa manda el avance en bytes si existe", () => {
  assert.equal(stageFraction(ev({ done: 9, total: 10, bytesDone: 1, bytesTotal: 4 })), 0.25);
  assert.equal(stageFraction(ev({ done: 3, total: 4 })), 0.75);
  assert.equal(stageFraction(ev({ done: 5, total: 0 })), null);
  assert.equal(stageFraction(ev({ done: 50, total: 10 })), 1);
});

test("el avance global del análisis combina las etapas con sus pesos", () => {
  const a = (stage: JobProgress["stage"], done: number, total: number) =>
    overallFraction(ev({ job: "analyze", stage, done, total }));
  assert.equal(a("scan", 500, 0), 0);
  assert.equal(a("analyze", 0, 100), 0.02);
  assert.ok(Math.abs(a("analyze", 50, 100) - 0.47) < 1e-9);
  assert.ok(Math.abs(a("dedupe", 0, 10) - 0.92) < 1e-9);
  assert.ok(Math.abs(a("near", 1, 2) - 0.97) < 1e-9);
  assert.equal(a("plan", 1, 1), 1);
});

test("un trabajo de una sola etapa o con etapa no prevista usa la fracción de la etapa", () => {
  assert.equal(overallFraction(ev({ job: "release", stage: "delete", done: 1, total: 4 })), 0.25);
  assert.equal(overallFraction(ev({ job: "execute", stage: "recover", done: 1, total: 2 })), 0.5);
});

test("el avance nunca retrocede y no llega a 100 antes de terminar", () => {
  const s = newEta();
  observe(s, ev({ done: 60, total: 100 }), 0);
  observe(s, ev({ done: 40, total: 100 }), 500);
  assert.equal(s.progress, 0.6);
  observe(s, ev({ done: 100, total: 100 }), 1000);
  assert.equal(s.progress, MAX_UNFINISHED);
  assert.equal(etaView(s, 1000).percent, 99);
  finish(s);
  assert.equal(etaView(s, 1000).percent, 100);
  assert.equal(etaView(s, 1000).remainingText, "Listo");
  assert.equal(etaView(s, 1000).remainingSeconds, 0);
});

test("un total que crece (caras) no hace retroceder la barra", () => {
  const s = newEta();
  observe(s, ev({ job: "faces", stage: "faces", done: 50, total: 100 }), 0);
  observe(s, ev({ job: "faces", stage: "faces", done: 55, total: 200 }), 1000);
  assert.equal(s.progress, 0.5);
});

test("no estima al principio: Calculando…", () => {
  const s = newEta();
  observe(s, ev({ done: 10, total: 1000 }), 0);
  observe(s, ev({ done: 20, total: 1000 }), 1000);
  assert.equal(remainingSeconds(s), null);
  assert.equal(etaView(s, 1000).remainingText, "Calculando…");
  assert.equal(etaView(s, 1000).remainingSeconds, null);
});

test("a ritmo constante estima el tiempo restante correcto", () => {
  // 10 per second of 1000: after 20 s, 800 remain → 80 s.
  const s = steady(10, 20);
  const r = remainingSeconds(s)!;
  assert.ok(Math.abs(r - 80) < 1, `estimó ${r}`);
});

test("hace falta tiempo mínimo además de muestras", () => {
  const s = newEta();
  // Many samples but within 4 s: it keeps computing.
  for (let i = 0; i <= 4; i++) observe(s, ev({ done: i * 10, total: 1000 }), i * 1000);
  assert.equal(remainingSeconds(s), null);
  observe(s, ev({ done: 60, total: 1000 }), 6000);
  assert.notEqual(remainingSeconds(s), null);
});

test("una ráfaga de eventos en el mismo segundo no cambia la velocidad", () => {
  const s = steady(10, 20);
  const before = s.rate;
  for (let k = 1; k <= 50; k++) observe(s, ev({ done: 200 + k, total: 1000 }), 20_000 + k * 10);
  assert.equal(s.rate, before);
});

test("una pausa larga no cuenta como trabajo ni hunde la velocidad", () => {
  const s = steady(10, 20);
  const rate = s.rate!;
  const worked = s.workedMs;
  // 10 minutes without events and it continues at the same rate.
  observe(s, ev({ done: 210, total: 1000 }), 20_000 + 600_000);
  assert.equal(s.workedMs, worked);
  observe(s, ev({ done: 220, total: 1000 }), 20_000 + 601_000);
  assert.ok(Math.abs(s.rate! - rate) / rate < 0.05, `velocidad ${s.rate} vs ${rate}`);
});

test("un hueco corto sí cuenta como trabajo", () => {
  const s = newEta();
  observe(s, ev({ done: 1, total: 10 }), 0);
  observe(s, ev({ done: 2, total: 10 }), 10_000);
  assert.equal(s.workedMs, 10_000);
});

test("la media móvil pondera por el tiempo", () => {
  assert.equal(ema(10, 20, 0), 10);
  const one = ema(10, 20, TAU_MS);
  assert.ok(Math.abs(one - (10 + 10 * (1 - Math.exp(-1)))) < 1e-9);
  assert.ok(ema(10, 20, 10 * TAU_MS) > 19.99);
});

test("si el ritmo cambia, la estimación se adapta", () => {
  const s = steady(10, 20);
  // It changes to 2 per second for 120 s.
  for (let i = 1; i <= 120; i++) observe(s, ev({ done: 200 + i * 2, total: 1000 }), 20_000 + i * 1000);
  const r = remainingSeconds(s)!;
  // Quedan 560 a 2/s = 280 s.
  assert.ok(Math.abs(r - 280) / 280 < 0.1, `estimó ${r}`);
});

test("un trabajo nuevo reinicia el estado", () => {
  const s = steady(10, 20);
  observe(s, ev({ job: "undo", stage: "undo", done: 1, total: 10 }), 30_000);
  assert.equal(s.job, "undo");
  assert.equal(s.samples, 0);
  assert.equal(s.startedAt, 30_000);
  assert.equal(s.progress, 0.1);
});

test("total cero sin bytes no avanza ni rompe", () => {
  const s = newEta();
  observe(s, ev({ job: "analyze", stage: "scan", done: 300, total: 0 }), 0);
  assert.equal(s.progress, 0);
  assert.equal(etaView(s, 0).percent, 0);
});

test("velocidad en archivos y bytes por segundo de la etapa", () => {
  const s = newEta();
  for (let i = 0; i <= 10; i++) {
    observe(s, ev({ done: i * 5, total: 1000, bytesDone: i * 5_000_000, bytesTotal: 1e10 }), i * 1000);
  }
  assert.ok(Math.abs(s.filesPerSec! - 5) < 1e-9);
  assert.ok(Math.abs(s.bytesPerSec! - 5_000_000) < 1e-6);
  // Without reported bytes there is no MB/s.
  const t = newEta();
  for (let i = 0; i <= 3; i++) observe(t, ev({ done: i, total: 10 }), i * 1000);
  assert.equal(t.bytesPerSec, null);
  assert.ok(t.filesPerSec! > 0);
});

test("el cambio de etapa reinicia la velocidad de la etapa", () => {
  const s = newEta();
  for (let i = 0; i <= 3; i++) observe(s, ev({ job: "analyze", stage: "analyze", done: i * 10, total: 100 }), i * 1000);
  assert.notEqual(s.filesPerSec, null);
  observe(s, ev({ job: "analyze", stage: "dedupe", done: 0, total: 5 }), 4000);
  assert.equal(s.filesPerSec, null);
});

test("redondeo por tramos", () => {
  assert.equal(roundRemaining(5), 30);
  assert.equal(roundRemaining(7 * 60 + 20), 7 * 60);
  assert.equal(roundRemaining(41 * 60), 40 * 60);
  assert.equal(roundRemaining(43 * 60), 45 * 60);
  assert.equal(roundRemaining(2 * 3600 + 20 * 60), 2 * 3600 + 15 * 60);
  assert.equal(roundRemaining(11.6 * 3600), 12 * 3600);
});

test("formato humano del tiempo restante", () => {
  assert.equal(formatRemaining(30), "menos de 1 min");
  assert.equal(formatRemaining(60), "un minuto");
  assert.equal(formatRemaining(7 * 60), "unos 7 min");
  assert.equal(formatRemaining(40 * 60), "unos 40 min");
  assert.equal(formatRemaining(3600), "una hora");
  assert.equal(formatRemaining(2 * 3600 + 15 * 60), "unas 2 h 15 min");
  assert.equal(formatRemaining(11 * 3600), "unas 11 h");
});

test("el texto mostrado no salta con variaciones pequeñas", () => {
  const s = steady(10, 20); // ~80 s, redondeado a 1 min
  const first = shownRemaining(s, 20_000)!;
  // Simulates slightly different estimates: the displayed value is kept.
  s.rate = s.rate! * 1.1;
  assert.equal(shownRemaining(s, 25_000), first);
  // A big change does update it.
  s.rate = s.rate! / 4;
  assert.notEqual(shownRemaining(s, 26_000), first);
});

test("el valor mostrado se renueva cada minuto aunque la estimación sea pareja", () => {
  const s = steady(1, 30); // 1 of 1000 per second: ~970 s
  const first = shownRemaining(s, 30_000)!;
  s.progress = 0.2; // it advanced, but less than 20 % change in the bracket
  s.rate = 0.001 / 1000;
  const mid = shownRemaining(s, 50_000);
  assert.equal(mid, first);
  assert.notEqual(shownRemaining(s, 91_000), undefined);
  assert.equal(s.shownAt, 91_000);
});

test("tiempo transcurrido y velocidad formateados", () => {
  assert.equal(formatElapsed(45_000), "45 s");
  assert.equal(formatElapsed(12 * 60_000 + 5_000), "12 min");
  assert.equal(formatElapsed(2 * 3600_000 + 5 * 60_000), "2 h 05 min");
  assert.equal(formatRate(null, "archivos/s"), null);
  assert.equal(formatRate(2.14, "archivos/s"), "2,1 archivos/s");
  assert.equal(formatRate(38.6, "MB/s"), "39 MB/s");
});

test("recorte de rutas por el medio", () => {
  const p = "E:\\Fotos\\Viajes\\2019\\Chile\\Sur\\Carretera Austral\\DSC01234.ARW";
  const r = middleEllipsis(p, 30);
  assert.equal(r.length, 30);
  assert.ok(r.startsWith("E:\\Fotos"));
  assert.ok(r.endsWith("DSC01234.ARW"));
  assert.ok(r.includes("…"));
  assert.equal(middleEllipsis("corto", 30), "corto");
});

test("la vista completa durante un trabajo real", () => {
  const s = steady(10, 30);
  const v = etaView(s, 30_000);
  assert.equal(v.percent, 30);
  assert.equal(v.remainingText, "Quedan un minuto");
  assert.equal(v.remainingSeconds, 60, "los segundos mostrados coinciden con el texto");
  assert.equal(v.elapsedText, "30 s");
});

test("el estado de caras se convierte en avance", () => {
  const base = { faces: 10, running: true, paused: false, device: "CPU", error: null };
  assert.equal(facesProgress(null), null);
  assert.equal(facesProgress({ ...base, pending: 0, done: 40 }), null);
  const p = facesProgress({ ...base, pending: 60, done: 40 })!;
  assert.equal(p.total, 100);
  assert.equal(p.done, 40);
  assert.equal(overallFraction(p), 0.4);
});

test("con tiempo suficiente pero pocas muestras sigue calculando", () => {
  const s = newEta();
  observe(s, ev({ done: 10, total: 1000 }), 0);
  observe(s, ev({ done: 70, total: 1000 }), 6000);
  observe(s, ev({ done: 80, total: 1000 }), 7000);
  assert.equal(s.samples, 2);
  assert.ok(s.workedMs >= 5000);
  assert.equal(remainingSeconds(s), null);
});

test("un cambio de tramo pequeño no cambia el texto mostrado", () => {
  const s = newEta();
  Object.assign(s, { workedMs: 60_000, samples: 10, progress: 0.5 });
  // 0.5 of progress remains: 40 min → rate = 0.5 / (40 min in ms).
  s.rate = 0.5 / (40 * 60_000);
  assert.equal(shownRemaining(s, 100_000), 40 * 60);
  // Now the estimate is 43 min (bracket of 45): a difference of 12.5 %, it is kept.
  s.rate = 0.5 / (43 * 60_000);
  assert.equal(shownRemaining(s, 110_000), 40 * 60);
  // At 55 min the difference exceeds 20 %: it is updated.
  s.rate = 0.5 / (55 * 60_000);
  assert.equal(shownRemaining(s, 120_000), 55 * 60);
});

// ---------------------------------------------------------------- explicit pause (ADR-0017)

test("en pausa explícita no hay tiempo restante y el texto lo dice", () => {
  const s = steady(10, 20);
  assert.ok(remainingSeconds(s) !== null);
  observe(s, ev({ done: 200, total: 1000, paused: true }), 20_500);
  assert.equal(remainingSeconds(s), null);
  const v = etaView(s, 25_000);
  assert.equal(v.remainingText, "En pausa");
  assert.equal(v.filesPerSec, null);
  assert.equal(v.percent, 20, "el avance se conserva");
});

test("el tiempo en pausa no cuenta como trabajo ni como transcurrido", () => {
  const s = steady(10, 20);
  const worked = s.workedMs;
  observe(s, ev({ done: 200, total: 1000, paused: true }), 20_000);
  // A short pause (less than the gap already treated as a pause) does not count either.
  observe(s, ev({ done: 200, total: 1000, paused: true }), 25_000);
  assert.equal(etaView(s, 29_000).elapsedText, "20 s", "el transcurrido se congela en pausa");
  observe(s, ev({ done: 200, total: 1000 }), 29_000);
  assert.equal(s.workedMs, worked);
  assert.equal(s.paused, false);
  assert.equal(etaView(s, 30_000).elapsedText, "21 s");
});

test("al reanudar, la velocidad no se hunde por el hueco", () => {
  const s = steady(10, 20);
  const before = s.rate!;
  observe(s, ev({ done: 200, total: 1000, paused: true }), 20_000);
  observe(s, ev({ done: 200, total: 1000 }), 26_000);
  for (let i = 1; i <= 5; i++) observe(s, ev({ done: 200 + i * 10, total: 1000 }), 26_000 + i * 1000);
  assert.ok(Math.abs(s.rate! - before) / before < 0.05, `${s.rate} frente a ${before}`);
  const sec = remainingSeconds(s)!;
  assert.ok(sec > 70 && sec < 80, `quedan ${sec} s`);
});

test("pausado desde el primer evento", () => {
  const s = newEta();
  observe(s, ev({ done: 0, total: 1000, paused: true }), 0);
  assert.equal(etaView(s, 60_000).remainingText, "En pausa");
  assert.equal(etaView(s, 60_000).elapsedText, "0 s");
  observe(s, ev({ done: 0, total: 1000 }), 60_000);
  for (let i = 1; i <= 10; i++) observe(s, ev({ done: i * 10, total: 1000 }), 60_000 + i * 1000);
  assert.equal(etaView(s, 70_000).elapsedText, "10 s");
  assert.ok(remainingSeconds(s) !== null);
});
