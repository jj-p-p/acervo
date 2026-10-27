// Lógica pura de "Liberar espacio" (ADR-0014): qué clases se pueden marcar, cuánto se libera
// por disco y cuándo se habilita la eliminación definitiva.

import type { ReleaseCandidate, ReleaseClass, ReleaseOverview } from "../api/types.ts";

/** Clases que exigen revisión lado a lado antes de poder marcarse. */
export const NEEDS_REVIEW: ReadonlySet<ReleaseClass> = new Set<ReleaseClass>(["raw_twins", "near_discarded"]);

export const CLASS_LABELS: Record<ReleaseClass, string> = {
  in_library: "Importados y duplicados exactos",
  raw_twins: "JPG gemelos de un RAW",
  near_discarded: "Parecidas descartadas",
};

export interface ReleaseSelection {
  selected: ReadonlySet<ReleaseClass>;
  reviewed: ReadonlySet<ReleaseClass>;
}

/** Selección inicial: solo lo idéntico a la biblioteca, si hay algo. */
export function initialSelection(o: ReleaseOverview): ReleaseSelection {
  const inLib = o.classes.find((c) => c.class === "in_library");
  return { selected: new Set(inLib && inLib.count > 0 ? ["in_library"] : []), reviewed: new Set() };
}

export function canSelect(s: ReleaseSelection, cls: ReleaseClass): boolean {
  return !NEEDS_REVIEW.has(cls) || s.reviewed.has(cls);
}

/** Marca o desmarca una clase; las que exigen revisión no se marcan sin ella. */
export function toggleClass(s: ReleaseSelection, cls: ReleaseClass): ReleaseSelection {
  const selected = new Set(s.selected);
  if (selected.has(cls)) selected.delete(cls);
  else if (canSelect(s, cls)) selected.add(cls);
  else return s;
  return { ...s, selected };
}

export function markReviewed(s: ReleaseSelection, cls: ReleaseClass): ReleaseSelection {
  const reviewed = new Set(s.reviewed);
  reviewed.add(cls);
  return { ...s, reviewed };
}

/** Archivos y bytes de las clases marcadas. */
export function selectedTotals(o: ReleaseOverview, s: ReleaseSelection): { count: number; bytes: number } {
  let count = 0;
  let bytes = 0;
  for (const c of o.classes) {
    if (!s.selected.has(c.class)) continue;
    count += c.count;
    bytes += c.bytes;
  }
  return { count, bytes };
}

/** Se puede preparar si alguna clase marcada tiene archivos y todas las marcadas son válidas. */
export function canStage(o: ReleaseOverview, s: ReleaseSelection): boolean {
  for (const cls of s.selected) if (!canSelect(s, cls)) return false;
  return selectedTotals(o, s).count > 0;
}

/** Raíz del volumen de una ruta Windows: "D:\\", "\\\\servidor\\recurso\\". */
export function volumeOf(path: string): string {
  const p = path.replace(/\//g, "\\");
  const unc = /^\\\\(?:\?\\UNC\\)?([^\\]+)\\([^\\]+)/i.exec(p);
  if (unc && !/^\\\\\?\\[a-z]:/i.test(p)) return `\\\\${unc[1]}\\${unc[2]}\\`;
  const drive = /^(?:\\\\\?\\)?([a-z]):/i.exec(p);
  if (drive) return `${drive[1].toUpperCase()}:\\`;
  return p;
}

/**
 * Suma bytes por disco. `base` es el reparto que entrega el backend (`perVolume`) y
 * `extra` candidatos sueltos (las clases revisadas, cargadas completas), que se suman a él.
 * Resultado ordenado de mayor a menor.
 */
export function sumByVolume(
  base: { volume: string; bytes: number }[],
  extra: ReleaseCandidate[],
): { volume: string; bytes: number }[] {
  const m = new Map<string, number>();
  for (const v of base) {
    const k = volumeOf(v.volume);
    m.set(k, (m.get(k) ?? 0) + v.bytes);
  }
  for (const c of extra) {
    const k = volumeOf(c.original);
    m.set(k, (m.get(k) ?? 0) + c.size);
  }
  return [...m.entries()]
    .map(([volume, bytes]) => ({ volume, bytes }))
    .sort((a, b) => b.bytes - a.bytes || a.volume.localeCompare(b.volume));
}

/**
 * Interpreta lo que el usuario escribió para confirmar la eliminación. Acepta dígitos y
 * puntos de miles bien puestos ("1.234"), nada más.
 */
export function parseConfirmCount(text: string): number | null {
  const t = text.trim();
  if (/^\d+$/.test(t)) return Number(t);
  if (/^\d{1,3}(\.\d{3})+$/.test(t)) return Number(t.replace(/\./g, ""));
  return null;
}

/** El botón de eliminación definitiva solo se habilita con la cantidad exacta preparada. */
export function deleteEnabled(text: string, staged: number): boolean {
  if (!Number.isSafeInteger(staged) || staged <= 0) return false;
  return parseConfirmCount(text) === staged;
}
