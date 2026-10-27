// Familias de clones en la revisión del plan (ADR-0015): filtros, ahorro y etiquetas.

import type { CloneFamily, ExclusionReason, FamilyMember } from "../api/types.ts";

export type CloneReason = "duplicate" | "raw_twin" | "export" | "resized";

export const CLONE_REASONS: CloneReason[] = ["duplicate", "raw_twin", "export", "resized"];

export const CLONE_LABELS: Record<CloneReason, string> = {
  duplicate: "Copia idéntica",
  raw_twin: "JPG gemelo del RAW",
  export: "Exportación",
  resized: "Reescalada",
};

export const CLONE_HELP: Record<CloneReason, string> = {
  duplicate: "Igual byte a byte al maestro.",
  raw_twin: "El JPG que la cámara guardó junto al RAW de la misma toma.",
  export: "Misma toma y misma cámara, pero exportada o editada (otro programa, otro formato o menos píxeles).",
  resized: "Misma imagen con menos píxeles y sin datos de captura (WhatsApp, redes sociales).",
};

export function isCloneReason(r: ExclusionReason | null): r is CloneReason {
  return r !== null && (CLONE_REASONS as string[]).includes(r);
}

/** Familias que tienen al menos un clon de la clase pedida (null = todas). */
export function filterFamilies(families: CloneFamily[], reason: CloneReason | null): CloneFamily[] {
  if (reason === null) return families;
  return families.filter((f) => f.clones.some((c) => c.reason === reason));
}

/** Bytes que se liberarían con los clones que siguen marcados (no conservados). */
export function familySavings(f: CloneFamily): number {
  return f.clones.reduce((n, c) => n + (c.kept ? 0 : c.size), 0);
}

/** Cuántos clones de la familia siguen marcados como clones. */
export function markedClones(f: CloneFamily): number {
  return f.clones.filter((c) => !c.kept).length;
}

/** Solo un clon de la familia puede pasar a ser maestro. */
export function canUseAsMaster(f: CloneFamily, index: number): boolean {
  return f.master.index !== index && f.clones.some((c) => c.index === index);
}

/** "24 MP" o "1,9 MP"; null si no hay dimensiones. */
export function megapixels(m: Pick<FamilyMember, "width" | "height">): string | null {
  if (!m.width || !m.height) return null;
  const mp = (m.width * m.height) / 1e6;
  const txt = mp >= 10 ? String(Math.round(mp)) : (Math.round(mp * 10) / 10).toString().replace(".", ",");
  return `${txt} MP`;
}
