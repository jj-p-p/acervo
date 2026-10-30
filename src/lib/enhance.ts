// Mejorar la calidad de videos (ADR-0022): textos y cuentas del diálogo, sin interfaz.

import type { EnhanceCaps, EnhanceOptions, EnhancePlan, EnhancePreview, EnhanceReport, EnhanceSize, LibraryVersionKind, Upscaler } from "../api/types.ts";
import { KIND_LABELS } from "./retention.ts";
import { formatBytes, formatCount, plural } from "./format.ts";

export const DEFAULT_OPTIONS: EnhanceOptions = {
  size: "hd1080",
  codec: "h264",
  deinterlace: true,
  denoise: "low",
  superResolution: true,
};

export const SIZE_LABELS: Record<EnhanceSize, string> = {
  double: "El doble",
  hd1080: "Hasta 1080p",
  uhd2160: "Hasta 4K",
};

export function upscalerText(u: Upscaler): string {
  switch (u.kind) {
    case "rtx_vsr":
      return "Superresolución RTX de NVIDIA";
    case "intel_vsr":
      return "Superresolución de Intel";
    case "standard":
      return "Escalado de alta calidad del controlador";
    case "model":
      return `Modelo ${u.name} (x${u.factor})`;
    case "none":
      return "Sin agrandar";
  }
}

/** Qué ofrece el equipo, en una frase. */
export function capsText(caps: EnhanceCaps): { kind: "ok" | "warn"; text: string } {
  if (!caps.videoProcessor) {
    return { kind: "warn", text: "Este equipo no tiene un procesador de video en la GPU: no se pueden mejorar videos." };
  }
  const gpu = caps.gpu || "la GPU";
  const extras = [
    caps.deinterlace ? (caps.deinterlaceAdaptive ? "desentrelazado adaptativo" : "desentrelazado simple") : null,
    caps.denoise ? "reducción de ruido" : null,
  ].filter(Boolean);
  const extraText = extras.length ? `, con ${extras.join(" y ")}` : "";
  if (caps.rtxVsr) return { kind: "ok", text: `Superresolución RTX disponible en ${gpu}${extraText}.` };
  if (caps.intelVsr) return { kind: "ok", text: `Superresolución de Intel disponible en ${gpu}${extraText}.` };
  return {
    kind: "warn",
    text: `${gpu} no ofrece superresolución por IA: se usará el escalado de alta calidad del controlador${extraText}.`,
  };
}

/** Resumen de lo que se le hace a un video: "640 × 480 → 1440 × 1080 · Desentrelazar · …". */
export function planText(p: EnhancePlan): string {
  const parts = [`${p.sourceWidth} × ${p.sourceHeight} → ${p.width} × ${p.height}`];
  if (p.deinterlace) parts.push("Desentrelazar");
  if (p.denoise !== "off") parts.push(p.denoise === "high" ? "Reducir ruido (fuerte)" : "Reducir ruido");
  parts.push(upscalerText(p.upscaler));
  parts.push(p.codec === "hevc" ? "HEVC" : "H.264");
  parts.push(`unos ${formatBytes(p.estimatedBytes)}`);
  return parts.join(" · ");
}

export interface PreviewTotals {
  ready: number;
  failed: number;
  estimatedBytes: number;
  /** Cuántos usan la superresolución del fabricante. */
  superResolution: number;
  deinterlaced: number;
}

export function previewTotals(p: EnhancePreview): PreviewTotals {
  const plans = p.items.map((i) => i.plan).filter((x): x is EnhancePlan => x !== null);
  return {
    ready: plans.length,
    failed: p.items.length - plans.length,
    estimatedBytes: plans.reduce((s, x) => s + x.estimatedBytes, 0),
    superResolution: plans.filter((x) => x.upscaler.kind === "rtx_vsr" || x.upscaler.kind === "intel_vsr").length,
    deinterlaced: plans.filter((x) => x.deinterlace).length,
  };
}

/** Resumen del resultado del trabajo. */
export function reportSummary(r: EnhanceReport): { kind: "ok" | "warn"; title: string; lines: string[] } {
  const lines: string[] = [];
  const idle = r.enhanced.filter((e) => /Superresolución/.test(e.upscaler) && !e.superResolutionEngaged).length;
  if (idle > 0) {
    lines.push(
      `En ${plural(idle, "video", "videos")} la superresolución no cambió la imagen. Revisa que "Superresolución" esté activada en la mejora de video RTX del panel de NVIDIA y no reproduzcas otros videos mientras se mejoran: el controlador la aplica a un solo video a la vez.`,
    );
  }
  for (const p of r.problems.slice(0, 10)) lines.push(`${p.path}: ${p.error}`);
  if (r.problems.length > 10) lines.push(`y ${formatCount(r.problems.length - 10)} más; la lista completa está en el registro.`);
  const done = plural(r.enhanced.length, "video mejorado", "videos mejorados");
  const title = r.cancelled
    ? `Cancelado: ${done} antes de detenerse.`
    : r.problems.length > 0
      ? `${done}; ${plural(r.problems.length, "no se pudo", "no se pudieron")} mejorar.`
      : `Listo: ${done}. Quedaron como versión "mejorada" de cada original.`;
  return { kind: r.problems.length > 0 || r.cancelled || idle > 0 ? "warn" : "ok", title, lines };
}

/** Etiqueta del tipo de una versión en el visor, incluidas las generadas por la app. */
export function versionKindLabel(kind: LibraryVersionKind | null): string {
  if (kind === null) return "Versión";
  return kind === "enhanced" ? "Mejorada" : KIND_LABELS[kind];
}
