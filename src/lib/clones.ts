// Familias de versiones en la revisión del plan (ADR-0015 y ADR-0016): filtros, ahorro,
// etiquetas y reglas de edición por miembro.

import type { CloneFamily, ExclusionReason, FamilyMember } from "../api/types.ts";

export type CloneReason = "duplicate" | "raw_twin" | "raw_discarded" | "export" | "resized";

export const CLONE_REASONS: CloneReason[] = ["duplicate", "raw_twin", "raw_discarded", "export", "resized"];

export const CLONE_LABELS: Record<CloneReason, string> = {
  duplicate: "Copia idéntica",
  raw_twin: "JPG gemelo del RAW",
  raw_discarded: "RAW descartado",
  export: "Exportación",
  resized: "Reescalada",
};

export const CLONE_HELP: Record<CloneReason, string> = {
  duplicate: "Igual byte a byte a otra versión: nunca se guarda dos veces.",
  raw_twin: "El JPG que la cámara guardó junto al RAW de la misma toma. Se conserva el RAW.",
  raw_discarded: "El RAW de una toma cuyo JPG se conserva por tu política. Se conserva el JPG, no el RAW.",
  export: "Misma toma y misma cámara, pero exportada o editada (otro programa, otro formato o menos píxeles).",
  resized: "Misma imagen con menos píxeles y sin datos de captura (WhatsApp, redes sociales).",
};

export function isCloneReason(r: ExclusionReason | null): r is CloneReason {
  return r !== null && (CLONE_REASONS as string[]).includes(r);
}

/** Miembros que quedan como clon (no se conservan). */
export function clonesOf(f: CloneFamily): FamilyMember[] {
  return f.members.filter((m) => !m.kept);
}

export function masterOf(f: CloneFamily): FamilyMember | undefined {
  return f.members.find((m) => m.master);
}

/** Familias con al menos un clon de la clase pedida (null = todas). */
export function filterFamilies(families: CloneFamily[], reason: CloneReason | null): CloneFamily[] {
  if (reason === null) return families;
  return families.filter((f) => f.members.some((m) => !m.kept && m.reason === reason));
}

/** Bytes que ocupan los clones de la familia. */
export function familySavings(f: CloneFamily): number {
  return clonesOf(f).reduce((n, m) => n + m.size, 0);
}

export function keptCount(f: CloneFamily): number {
  return f.members.filter((m) => m.kept).length;
}

/** Desmarcar dejaría la familia sin ninguna versión conservada (el backend lo rechaza). */
export function wouldEmpty(f: CloneFamily, index: number): boolean {
  const m = f.members.find((x) => x.index === index);
  return !!m && m.kept && keptCount(f) <= 1;
}

/** Puede pasar a maestro: miembro de la familia, no maestro y no copia idéntica. */
export function canUseAsMaster(f: CloneFamily, index: number): boolean {
  const m = f.members.find((x) => x.index === index);
  return !!m && !m.master && m.reason !== "duplicate";
}

/** "24 MP" o "1,9 MP"; null si no hay dimensiones. */
export function megapixels(m: Pick<FamilyMember, "width" | "height">): string | null {
  if (!m.width || !m.height) return null;
  const mp = (m.width * m.height) / 1e6;
  const txt = mp >= 10 ? String(Math.round(mp)) : (Math.round(mp * 10) / 10).toString().replace(".", ",");
  return `${txt} MP`;
}
