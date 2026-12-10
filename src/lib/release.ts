// Pure logic of "Eliminar clones" (ADR-0014 and ADR-0015): which classes are proposed, which
// require side-by-side review before staging, how much is freed per disk and when
// final deletion is enabled.

import type { BatchInfo, ImportMode, ReleaseCandidate, ReleaseClass, ReleaseGroup, ReleaseOverview, ReleasePending } from "../api/types.ts";

/**
 * Classes that require side-by-side review before they can be staged (ADR-0015). Everything that is not
 * byte-identical to something in the library (independent review, findings 3 and 5).
 */
export const NEEDS_REVIEW: ReadonlySet<ReleaseClass> = new Set<ReleaseClass>([
  "raw_twins",
  "raw_discarded",
  "exports",
  "resized",
  "near_discarded",
]);

/**
 * Classes that come unchecked: the user must choose them consciously. `in_library` are the
 * originals of an import in copy mode: if deleted, the only copy is left in the
 * library, so they are never proposed by default.
 */
export const OFF_BY_DEFAULT: ReadonlySet<ReleaseClass> = new Set<ReleaseClass>(["raw_twins", "raw_discarded", "in_library"]);

/** Presentation order: from most to least safe. */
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

/** Section of the selection screen: a title, whether it is a warning and its classes. */
export interface ClassSection {
  key: "exact" | "versions" | "originals";
  title: string;
  warn: boolean;
  classes: ReleaseClass[];
}

/**
 * Groups the classes into sections from most to least safe: exact copies, different versions
 * (they require review) and, only if imported by copying, the originals that already have a copy.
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

/** `in_library` only exists if the batch was imported by copying (in move mode the original was already moved). */
export function available(cls: ReleaseClass, mode: ImportMode | null): boolean {
  return cls !== "in_library" || mode === "copy";
}

/**
 * Initial selection: the available classes with files, except those that come unchecked
 * (JPG twins and discarded RAW). Those that require review are left checked but blocked
 * until reviewed.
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

/** Checked classes that still require review. */
export function pendingReview(o: ReleaseOverview, s: ReleaseSelection): ReleaseClass[] {
  return CLASS_ORDER.filter((c) => {
    const sum = o.classes.find((x) => x.class === c);
    return s.selected.has(c) && NEEDS_REVIEW.has(c) && !s.reviewed.has(c) && (sum?.count ?? 0) > 0;
  });
}

/** Files and bytes of the checked and available classes. */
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

/** It can be staged if something is checked and all the classes that require it were reviewed. */
export function canStage(o: ReleaseOverview, s: ReleaseSelection, mode: ImportMode | null): boolean {
  if (pendingReview(o, s).length > 0) return false;
  return selectedTotals(o, s, mode).count > 0;
}

/** Volume root of a Windows path: "D:\\", "\\\\servidor\\recurso\\". */
export function volumeOf(path: string): string {
  const p = path.replace(/\//g, "\\");
  const unc = /^\\\\(?:\?\\UNC\\)?([^\\]+)\\([^\\]+)/i.exec(p);
  if (unc && !/^\\\\\?\\[a-z]:/i.test(p)) return `\\\\${unc[1]}\\${unc[2]}\\`;
  const drive = /^(?:\\\\\?\\)?([a-z]):/i.exec(p);
  if (drive) return `${drive[1].toUpperCase()}:\\`;
  return p;
}

/**
 * Adds bytes per disk. `base` is the split the backend delivers (`perVolume`) and
 * `extra` loose candidates added to it. Result from largest to smallest.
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

/** Space to free per disk counting only the chosen classes. */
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
 * Interprets what the user typed to confirm the deletion. It accepts digits and
 * correctly placed thousands dots ("1.234"), nothing else.
 */
export function parseConfirmCount(text: string): number | null {
  const t = text.trim();
  if (/^\d+$/.test(t)) return Number(t);
  if (/^\d{1,3}(\.\d{3})+$/.test(t)) return Number(t.replace(/\./g, ""));
  return null;
}

/** The final deletion button is only enabled with the exact staged count. */
export function deleteEnabled(text: string, staged: number): boolean {
  if (!Number.isSafeInteger(staged) || staged <= 0) return false;
  return parseConfirmCount(text) === staged;
}

/**
 * Groups candidates by the master that is kept, like the core's `group_by_keeper`: groups
 * in library order (by path) and clones of each group by path. `keeperRel` gives the
 * library path of each master.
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
 * History action on a release: while staging, go back to its progress (if the
 * screen is still open); once staged, finish with the final deletion. A release
 * in progress never offers to delete: what was moved up to then is not complete.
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
