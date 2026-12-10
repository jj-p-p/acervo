// State of the viewer's video player (ADR-0021): play the original, prepare and
// play the compatible copy, or explain why it cannot be played. Pure logic: the viewer
// feeds it with the backend's responses and the events of <video>.

import type { ProxyStatus, VideoPlayback } from "../api/types.ts";

export type VideoView =
  | { kind: "loading" }
  | { kind: "play"; source: "original" | "proxy" }
  | { kind: "converting"; progress: number | null; reason: string | null }
  | { kind: "failed"; message: string };

const NOT_PLAYABLE = "Este video no se pudo reproducir dentro de Acervo.";

/** Initial view according to what the backend decided. */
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

/** The copy must be requested on opening: the original is no good and the copy is neither ready nor in progress. */
export function needsPrepare(p: VideoPlayback): boolean {
  return p.mode === "proxy" && (p.proxy.state === "none" || p.proxy.state === "failed");
}

/** The progress must keep being queried. */
export function isConverting(v: VideoView): boolean {
  return v.kind === "converting";
}

/** New state of the copy while waiting. It only changes the view if it was
 *  converting (a late notice does not interrupt what is already playing). */
export function onStatus(v: VideoView, s: ProxyStatus): VideoView {
  if (v.kind !== "converting") return v;
  return fromStatus(s, v.reason);
}

/** `<video>` could not handle the source. If it was the original, it moves on to preparing the copy
 *  (`prepare: true`); if it was already the copy, there is nothing more to try. */
export function onMediaError(v: VideoView): { view: VideoView; prepare: boolean } {
  if (v.kind === "play" && v.source === "original") {
    return { view: { kind: "converting", progress: null, reason: "Windows no pudo reproducir el original" }, prepare: true };
  }
  if (v.kind === "play" && v.source === "proxy") {
    return { view: { kind: "failed", message: "La copia compatible tampoco se pudo reproducir." }, prepare: false };
  }
  return { view: v, prepare: false };
}

/** Progress text: "Preparando una copia compatible… 42 %". */
export function progressLabel(progress: number | null): string {
  const base = "Preparando una copia compatible…";
  if (progress === null || !Number.isFinite(progress)) return base;
  const pct = Math.min(99, Math.max(0, Math.floor(progress * 100)));
  return `${base} ${pct} %`;
}

function capitalize(s: string): string {
  return s ? s[0].toUpperCase() + s.slice(1) : s;
}
