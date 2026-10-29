// Pruebas del estado del reproductor de video (ADR-0021).

import { test } from "node:test";
import assert from "node:assert/strict";
import type { ProxyStatus, VideoPlayback } from "../api/types.ts";
import { fromPlayback, isConverting, needsPrepare, onMediaError, onStatus, progressLabel } from "./videoPlayback.ts";

const st = (state: ProxyStatus["state"], progress = 0, error: string | null = null): ProxyStatus => ({ state, progress, error });
const pb = (mode: VideoPlayback["mode"], proxy: ProxyStatus, reason: string | null = null): VideoPlayback => ({ mode, reason, proxy });

test("un video directo reproduce el original salvo que ya exista la copia", () => {
  assert.deepEqual(fromPlayback(pb("direct", st("none"))), { kind: "play", source: "original" });
  // Una copia hecha antes (porque el original falló) se prefiere.
  assert.deepEqual(fromPlayback(pb("direct", st("ready", 1))), { kind: "play", source: "proxy" });
  assert.equal(needsPrepare(pb("direct", st("none"))), false);
});

test("un video que necesita copia la pide, la espera o la reproduce", () => {
  const none = pb("proxy", st("none"), "el audio está en AC-3");
  assert.equal(needsPrepare(none), true);
  assert.deepEqual(fromPlayback(none), { kind: "converting", progress: null, reason: "el audio está en AC-3" });
  assert.equal(isConverting(fromPlayback(none)), true);

  const running = pb("proxy", st("running", 0.3));
  assert.equal(needsPrepare(running), false, "no se pide dos veces");
  assert.deepEqual(fromPlayback(running), { kind: "converting", progress: 0.3, reason: null });

  assert.deepEqual(fromPlayback(pb("proxy", st("ready", 1))), { kind: "play", source: "proxy" });
  // Un fallo anterior se reintenta al abrirlo de nuevo.
  assert.equal(needsPrepare(pb("proxy", st("failed", 0, "x"))), true);
});

test("un video que no se puede reproducir explica por qué", () => {
  const v = fromPlayback(pb("unsupported", st("none"), "el archivo está incompleto"));
  assert.deepEqual(v, { kind: "failed", message: "El archivo está incompleto." });
  assert.equal(needsPrepare(pb("unsupported", st("none"))), false);
  assert.equal(isConverting(v), false);
});

test("el avance actualiza la conversión y termina en reproducción o en error", () => {
  let v = fromPlayback(pb("proxy", st("none"), "AVI"));
  v = onStatus(v, st("running", 0.5));
  assert.deepEqual(v, { kind: "converting", progress: 0.5, reason: "AVI" });
  // Avance desconocido (sin duración).
  assert.deepEqual(onStatus(v, st("running", -1)), { kind: "converting", progress: null, reason: "AVI" });
  assert.deepEqual(onStatus(v, st("ready", 1)), { kind: "play", source: "proxy" });
  assert.deepEqual(onStatus(v, st("failed", 0, "no se pudo preparar una copia compatible: dañado")), {
    kind: "failed",
    message: "No se pudo preparar una copia compatible: dañado.",
  });
  // Un aviso tardío no interrumpe lo que ya se reproduce.
  const playing = { kind: "play", source: "original" } as const;
  assert.equal(onStatus(playing, st("failed", 0, "x")), playing);
});

test("si el original falla se prepara la copia; si falla la copia, se rinde", () => {
  const a = onMediaError({ kind: "play", source: "original" });
  assert.equal(a.prepare, true);
  assert.equal(a.view.kind, "converting");
  const b = onMediaError({ kind: "play", source: "proxy" });
  assert.equal(b.prepare, false);
  assert.equal(b.view.kind, "failed");
  const c = onMediaError({ kind: "loading" });
  assert.deepEqual(c, { view: { kind: "loading" }, prepare: false });
});

test("texto del avance", () => {
  assert.equal(progressLabel(null), "Preparando una copia compatible…");
  assert.equal(progressLabel(0.424), "Preparando una copia compatible… 42 %");
  assert.equal(progressLabel(1), "Preparando una copia compatible… 99 %");
  assert.equal(progressLabel(-0.5), "Preparando una copia compatible… 0 %");
  assert.equal(progressLabel(Number.NaN), "Preparando una copia compatible…");
});
