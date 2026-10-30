import { test } from "node:test";
import assert from "node:assert/strict";
import type { EnhanceCaps, EnhancePlan, EnhancePreview, EnhanceReport } from "../api/types.ts";
import { capsText, planText, previewTotals, reportSummary, upscalerText, versionKindLabel } from "./enhance.ts";

const caps = (over: Partial<EnhanceCaps> = {}): EnhanceCaps => ({
  gpu: "NVIDIA GeForce RTX 5060",
  vendor: "nvidia",
  videoProcessor: true,
  rtxVsr: true,
  intelVsr: false,
  deinterlaceAdaptive: true,
  deinterlace: true,
  denoise: true,
  hevcEncoder: true,
  models: [],
  ...over,
});

const plan = (over: Partial<EnhancePlan> = {}): EnhancePlan => ({
  sourceWidth: 720,
  sourceHeight: 576,
  width: 1440,
  height: 1080,
  upscaler: { kind: "rtx_vsr" },
  deinterlace: true,
  denoise: "low",
  codec: "h264",
  bitrate: 8_000_000,
  estimatedBytes: 50 * 1024 * 1024,
  notes: [],
  ...over,
});

test("capsText dice qué superresolución hay o por qué no", () => {
  assert.deepEqual(capsText(caps()).kind, "ok");
  assert.match(capsText(caps()).text, /Superresolución RTX disponible en NVIDIA GeForce RTX 5060, con desentrelazado adaptativo y reducción de ruido/);
  assert.match(capsText(caps({ rtxVsr: false, intelVsr: true, gpu: "Intel Arc" })).text, /Intel disponible en Intel Arc/);
  const none = capsText(caps({ rtxVsr: false, denoise: false, deinterlaceAdaptive: false }));
  assert.equal(none.kind, "warn");
  assert.match(none.text, /escalado de alta calidad del controlador, con desentrelazado simple\./);
  assert.match(capsText(caps({ videoProcessor: false })).text, /no se pueden mejorar/);
});

test("planText resume tamaño, filtros, escalador, códec y tamaño estimado", () => {
  assert.equal(planText(plan()), "720 × 576 → 1440 × 1080 · Desentrelazar · Reducir ruido · Superresolución RTX de NVIDIA · H.264 · unos 50 MB");
  const p = planText(plan({ deinterlace: false, denoise: "off", upscaler: { kind: "standard" }, codec: "hevc" }));
  assert.ok(!p.includes("Desentrelazar") && !p.includes("ruido"));
  assert.match(p, /Escalado de alta calidad del controlador · HEVC/);
  assert.match(planText(plan({ denoise: "high" })), /Reducir ruido \(fuerte\)/);
  assert.equal(upscalerText({ kind: "model", name: "realesr-general-x4v3", factor: 4 }), "Modelo realesr-general-x4v3 (x4)");
  assert.equal(upscalerText({ kind: "none" }), "Sin agrandar");
});

test("previewTotals cuenta los que se pueden mejorar y suma lo estimado", () => {
  const p: EnhancePreview = {
    caps: caps(),
    estimatedBytes: 0,
    items: [
      { id: 1, name: "a.mts", sourceBytes: 1, source: null, plan: plan(), error: null },
      { id: 2, name: "b.3gp", sourceBytes: 1, source: null, plan: plan({ upscaler: { kind: "standard" }, deinterlace: false, estimatedBytes: 10 }), error: null },
      { id: 3, name: "c.avi", sourceBytes: 1, source: null, plan: null, error: "dañado" },
    ],
  };
  assert.deepEqual(previewTotals(p), { ready: 2, failed: 1, estimatedBytes: 50 * 1024 * 1024 + 10, superResolution: 1, deinterlaced: 1 });
});

test("reportSummary distingue listo, con problemas, cancelado y superresolución sin efecto", () => {
  const ok: EnhanceReport = {
    batchId: 3,
    enhanced: [{ sourceId: 1, itemId: 9, relPath: "a (mejorada).mp4", width: 1440, height: 1080, upscaler: "Superresolución RTX de NVIDIA", superResolutionEngaged: true }],
    problems: [],
    cancelled: false,
  };
  assert.equal(reportSummary(ok).kind, "ok");
  assert.match(reportSummary(ok).title, /^Listo: 1 video mejorado/);
  const idle = { ...ok, enhanced: [{ ...ok.enhanced[0], superResolutionEngaged: false }] };
  assert.equal(reportSummary(idle).kind, "warn");
  assert.match(reportSummary(idle).lines[0], /panel de NVIDIA/);
  const bad = { ...ok, problems: [{ path: "b.avi", error: "dañado" }] };
  assert.match(reportSummary(bad).title, /1 no se pudo mejorar/);
  assert.equal(reportSummary(bad).lines[0], "b.avi: dañado");
  const many = { ...ok, problems: Array.from({ length: 12 }, (_, i) => ({ path: `v${i}`, error: "x" })) };
  assert.match(reportSummary(many).lines.at(-1)!, /y 2 más/);
  assert.match(reportSummary({ ...ok, cancelled: true }).title, /^Cancelado/);
});

test("versionKindLabel nombra también la versión mejorada", () => {
  assert.equal(versionKindLabel("enhanced"), "Mejorada");
  assert.equal(versionKindLabel("camera_jpeg"), "JPG de cámara");
  assert.equal(versionKindLabel(null), "Versión");
});
