// Lógica pura de "Eliminar clones" (ADR-0014 y ADR-0015): qué clases se proponen, cuáles
// exigen revisión lado a lado antes de preparar, cuánto se libera por disco y cuándo se
// habilita la eliminación definitiva.

import type { BatchInfo, ImportMode, ReleaseCandidate, ReleaseClass, ReleaseGroup, ReleaseOverview, ReleasePending } from "../api/types.ts";

/**
 * Clases que exigen revisión lado a lado antes de poder prepararse (ADR-0015). Todo lo que no
 * es idéntico byte a byte a algo de la biblioteca (revisión independiente, hallazgos 3 y 5).
 */
export const NEEDS_REVIEW: ReadonlySet<ReleaseClass> = new Set<ReleaseClass>([
  "raw_twins",
  "raw_discarded",
  "exports",
  "resized",
  "near_discarded",
]);

/**
 * Clases que vienen desmarcadas: el usuario debe elegirlas a conciencia. `in_library` son los
 * originales de una importación en modo copiar: si se eliminan, la única copia queda en la
 * biblioteca, así que nunca se proponen por defecto.
 */
export const OFF_BY_DEFAULT: ReadonlySet<ReleaseClass> = new Set<ReleaseClass>(["raw_twins", "raw_discarded", "in_library"]);

/** Orden de presentación: de más a menos segura. */
export const CLASS_ORDER: ReleaseClass[] = [
  "duplicates",
  "raw_twins",
  "raw_discarded",
  "exports",
  "resized",
  "near_discarded",
  "in_library",
];

export const CLASS_LABELS: Record<ReleaseClass, string> = {
  duplicates: "Copias idénticas",
  raw_twins: "JPG gemelos de un RAW",
  raw_discarded: "RAW descartados (en la biblioteca quedó el JPG)",
  exports: "Exportaciones",
  resized: "Reescaladas o recomprimidas",
  near_discarded: "Parecidas descartadas",
  in_library: "Originales ya copiados a la biblioteca",
};

/** Sección de la pantalla de elección: un título, si es de advertencia y sus clases. */
export interface ClassSection {
  key: "exact" | "versions" | "originals";
  title: string;
  warn: boolean;
  classes: ReleaseClass[];
}

/**
 * Agrupa las clases en secciones de más a menos segura: copias exactas, versiones distintas
 * (exigen revisión) y, solo si se importó copiando, los originales que ya tienen copia.
 */
export function classSections(mode: ImportMode | null): ClassSection[] {
  const out: ClassSection[] = [
    { key: "exact", title: "Copias exactas (seguro)", warn: false, classes: ["duplicates"] },
    {
      key: "versions",
      title: "Versiones distintas de la misma foto (revisa antes)",
      warn: false,
      classes: CLASS_ORDER.filter((c) => NEEDS_REVIEW.has(c)),
    },
  ];
  if (available("in_library", mode)) {
    out.push({ key: "originals", title: "Originales que ya tienen copia en la biblioteca", warn: true, classes: ["in_library"] });
  }
  return out;
}

export interface ReleaseSelection {
  selected: ReadonlySet<ReleaseClass>;
  reviewed: ReadonlySet<ReleaseClass>;
}

/** `in_library` solo existe si el lote se importó copiando (en modo mover el original ya se movió). */
export function available(cls: ReleaseClass, mode: ImportMode | null): boolean {
  return cls !== "in_library" || mode === "copy";
}

/**
 * Selección inicial: las clases disponibles con archivos, salvo las que vienen desmarcadas
 * (gemelos JPG y RAW descartados). Las que exigen revisión quedan marcadas pero bloqueadas
 * hasta revisarlas.
 */
export function initialSelection(o: ReleaseOverview, mode: ImportMode | null): ReleaseSelection {
  const selected = new Set<ReleaseClass>();
  for (const c of o.classes) {
    if (c.count > 0 && available(c.class, mode) && !OFF_BY_DEFAULT.has(c.class)) selected.add(c.class);
  }
  return { selected, reviewed: new Set() };
}

export function toggleClass(s: ReleaseSelection, cls: ReleaseClass, mode: ImportMode | null): ReleaseSelection {
  const selected = new Set(s.selected);
  if (selected.has(cls)) selected.delete(cls);
  else if (available(cls, mode)) selected.add(cls);
  else return s;
  return { ...s, selected };
}

export function markReviewed(s: ReleaseSelection, cls: ReleaseClass): ReleaseSelection {
  const reviewed = new Set(s.reviewed);
  reviewed.add(cls);
  return { ...s, reviewed };
}

/** Clases marcadas que todavía exigen revisión. */
export function pendingReview(o: ReleaseOverview, s: ReleaseSelection): ReleaseClass[] {
  return CLASS_ORDER.filter((c) => {
    const sum = o.classes.find((x) => x.class === c);
    return s.selected.has(c) && NEEDS_REVIEW.has(c) && !s.reviewed.has(c) && (sum?.count ?? 0) > 0;
  });
}

/** Archivos y bytes de las clases marcadas y disponibles. */
export function selectedTotals(o: ReleaseOverview, s: ReleaseSelection, mode: ImportMode | null): { count: number; bytes: number } {
  let count = 0;
  let bytes = 0;
  for (const c of o.classes) {
    if (!s.selected.has(c.class) || !available(c.class, mode)) continue;
    count += c.count;
    bytes += c.bytes;
  }
  return { count, bytes };
}

/** Se puede preparar si hay algo marcado y todas las clases que lo exigen fueron revisadas. */
export function canStage(o: ReleaseOverview, s: ReleaseSelection, mode: ImportMode | null): boolean {
  if (pendingReview(o, s).length > 0) return false;
  return selectedTotals(o, s, mode).count > 0;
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
 * `extra` candidatos sueltos que se suman a él. Resultado de mayor a menor.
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

/** Espacio a liberar por disco contando solo las clases elegidas. */
export function diskTotals(
  perVolume: { class: ReleaseClass; volume: string; bytes: number }[],
  chosen: Iterable<ReleaseClass>,
): { volume: string; bytes: number }[] {
  const set = new Set(chosen);
  return sumByVolume(
    perVolume.filter((v) => set.has(v.class)),
    [],
  );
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

/**
 * Agrupa candidatos por el maestro que se conserva, como `group_by_keeper` del núcleo: grupos
 * en el orden de la biblioteca (por ruta) y clones de cada grupo por ruta. `keeperRel` da la
 * ruta en la biblioteca de cada maestro.
 */
export function groupByKeeper(candidates: ReleaseCandidate[], keeperRel: (itemId: number) => string): ReleaseGroup[] {
  const m = new Map<number, ReleaseGroup>();
  for (const c of candidates) {
    let g = m.get(c.keeperItemId);
    if (!g) {
      g = { keeperItemId: c.keeperItemId, keeperHash: c.keeperHash, keeperRel: keeperRel(c.keeperItemId), clones: [] };
      m.set(c.keeperItemId, g);
    }
    g.clones.push(c);
  }
  const cmp = (a: string, b: string) => (a < b ? -1 : a > b ? 1 : 0);
  const groups = [...m.values()];
  for (const g of groups) g.clones.sort((a, b) => cmp(a.original, b.original));
  return groups.sort((a, b) => cmp(a.keeperRel, b.keeperRel) || a.keeperItemId - b.keeperItemId);
}

/**
 * Acción del Historial sobre una liberación: mientras prepara, volver a su progreso (si la
 * pantalla sigue abierta); ya preparada, terminar con la eliminación definitiva. Una
 * liberación en curso nunca ofrece eliminar: lo trasladado hasta ahí no está completo.
 */
export function releaseAction(
  b: BatchInfo,
  pending: ReleasePending[],
  progressOpen: boolean,
): { kind: "progress" } | { kind: "finish"; pending: ReleasePending } | null {
  if (b.kind !== "release") return null;
  if (b.state === "running") return progressOpen ? { kind: "progress" } : null;
  const p = pending.find((x) => x.releaseBatchId === b.id && x.staged > 0);
  return p ? { kind: "finish", pending: p } : null;
}
