// Estado del reproductor de video del visor (ADR-0021): reproducir el original, preparar y
// reproducir la copia compatible, o explicar por qué no se puede. Lógica pura: el visor la
// alimenta con las respuestas del backend y los eventos de <video>.

import type { ProxyStatus, VideoPlayback } from "../api/types.ts";

export type VideoView =
  | { kind: "loading" }
  | { kind: "play"; source: "original" | "proxy" }
  | { kind: "converting"; progress: number | null; reason: string | null }
  | { kind: "failed"; message: string };

const NOT_PLAYABLE = "Este video no se pudo reproducir dentro de Acervo.";

/** Vista inicial según lo que decidió el backend. */
export function fromPlayback(p: VideoPlayback): VideoView {
  if (p.mode === "unsupported") return { kind: "failed", message: p.reason ? capitalize(p.reason) + "." : NOT_PLAYABLE };
  if (p.mode === "direct" && p.proxy.state !== "ready") return { kind: "play", source: "original" };
  return fromStatus(p.proxy, p.reason);
}

function fromStatus(s: ProxyStatus, reason: string | null): VideoView {
  switch (s.state) {
    case "ready":
      return { kind: "play", source: "proxy" };
    case "failed":
      return { kind: "failed", message: s.error ? capitalize(s.error) + "." : NOT_PLAYABLE };
    default:
      return { kind: "converting", progress: s.state === "running" && s.progress >= 0 ? s.progress : null, reason };
  }
}

/** Hay que pedir la copia al abrir: el original no sirve y la copia no está ni en curso. */
export function needsPrepare(p: VideoPlayback): boolean {
  return p.mode === "proxy" && (p.proxy.state === "none" || p.proxy.state === "failed");
}

/** Hay que seguir consultando el avance. */
export function isConverting(v: VideoView): boolean {
  return v.kind === "converting";
}

/** Nuevo estado de la copia mientras se espera. Solo cambia la vista si se estaba
 *  convirtiendo (un aviso tardío no interrumpe lo que ya se reproduce). */
export function onStatus(v: VideoView, s: ProxyStatus): VideoView {
  if (v.kind !== "converting") return v;
  return fromStatus(s, v.reason);
}

/** `<video>` no pudo con la fuente. Si era el original, se pasa a preparar la copia
 *  (`prepare: true`); si ya era la copia, no hay más que intentar. */
export function onMediaError(v: VideoView): { view: VideoView; prepare: boolean } {
  if (v.kind === "play" && v.source === "original") {
    return { view: { kind: "converting", progress: null, reason: "Windows no pudo reproducir el original" }, prepare: true };
  }
  if (v.kind === "play" && v.source === "proxy") {
    return { view: { kind: "failed", message: "La copia compatible tampoco se pudo reproducir." }, prepare: false };
  }
  return { view: v, prepare: false };
}

/** Texto del avance: "Preparando una copia compatible… 42 %". */
export function progressLabel(progress: number | null): string {
  const base = "Preparando una copia compatible…";
  if (progress === null || !Number.isFinite(progress)) return base;
  const pct = Math.min(99, Math.max(0, Math.floor(progress * 100)));
  return `${base} ${pct} %`;
}

function capitalize(s: string): string {
  return s ? s[0].toUpperCase() + s.slice(1) : s;
}
