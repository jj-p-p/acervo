// Política de conservación de versiones (ADR-0016), espejo en TS de la regla de Rust. Sirve
// para la vista previa en vivo del editor y para detectar el ajuste rápido activo. La
// decisión real la toma el backend; esta implementación debe coincidir con ella.

import type { KeepRule, RetentionPolicy, VersionKind } from "../api/types.ts";

export const KINDS: VersionKind[] = ["raw", "camera_jpeg", "export", "resized"];

export const KIND_LABELS: Record<VersionKind, string> = {
  raw: "RAW",
  camera_jpeg: "JPG de cámara",
  export: "Exportación",
  resized: "Reescalada",
};

export const RULE_LABELS: Record<KeepRule, string> = {
  never: "Nunca",
  as_extra: "Como versión extra",
  always: "Siempre",
};

type RuleField = "raw" | "cameraJpeg" | "export" | "resized";

const FIELD: Record<VersionKind, RuleField> = {
  raw: "raw",
  camera_jpeg: "cameraJpeg",
  export: "export",
  resized: "resized",
};

export function ruleOf(p: RetentionPolicy, kind: VersionKind): KeepRule {
  return p[FIELD[kind]];
}

export function setRule(p: RetentionPolicy, kind: VersionKind, rule: KeepRule): RetentionPolicy {
  return { ...p, [FIELD[kind]]: rule };
}

// ------------------------------------------------------------------ ajustes rápidos

export type PresetId = "best" | "raw_and_jpeg" | "best_plus_one" | "jpeg_only" | "all";

export interface Preset {
  id: PresetId;
  label: string;
  /** Explicación en lenguaje simple. */
  help: string;
  policy: RetentionPolicy;
}

const STD: VersionKind[] = ["raw", "camera_jpeg", "export", "resized"];

export const PRESETS: Preset[] = [
  {
    id: "best",
    label: "Solo la mejor versión",
    help: "Conservar una sola versión de cada foto: el RAW si existe; si no, el JPG original. Lo demás queda como clon.",
    policy: { priority: STD, raw: "never", cameraJpeg: "never", export: "never", resized: "never", maxExtras: 0 },
  },
  {
    id: "raw_and_jpeg",
    label: "RAW + JPG de cámara",
    help: "Conservar el RAW y también el JPG que hizo la cámara. Las exportaciones y reescaladas quedan como clones.",
    policy: { priority: STD, raw: "always", cameraJpeg: "always", export: "never", resized: "never", maxExtras: null },
  },
  {
    id: "best_plus_one",
    label: "La mejor + 1 versión si existe",
    help: "Conservar la mejor versión y, si hay otra, una más (la siguiente en preferencia).",
    policy: { priority: STD, raw: "as_extra", cameraJpeg: "as_extra", export: "as_extra", resized: "as_extra", maxExtras: 1 },
  },
  {
    id: "jpeg_only",
    label: "Solo el JPG",
    help: "Conservar el JPG (o la exportación si no hay JPG) y dejar el RAW como clon.",
    policy: {
      priority: ["camera_jpeg", "export", "raw", "resized"],
      raw: "never",
      cameraJpeg: "never",
      export: "never",
      resized: "never",
      maxExtras: 0,
    },
  },
  {
    id: "all",
    label: "Todas las versiones",
    help: "Conservar todas las versiones distintas. Solo se quitan las copias idénticas byte a byte.",
    policy: { priority: STD, raw: "always", cameraJpeg: "always", export: "always", resized: "always", maxExtras: null },
  },
];

export const DEFAULT_POLICY: RetentionPolicy = PRESETS[0].policy;

export function samePolicy(a: RetentionPolicy, b: RetentionPolicy): boolean {
  return (
    a.priority.length === b.priority.length &&
    a.priority.every((k, i) => k === b.priority[i]) &&
    KINDS.every((k) => ruleOf(a, k) === ruleOf(b, k)) &&
    a.maxExtras === b.maxExtras
  );
}

/** El ajuste rápido que coincide exactamente con la política, o null (personalizada). */
export function matchPreset(p: RetentionPolicy): PresetId | null {
  return PRESETS.find((x) => samePolicy(x.policy, p))?.id ?? null;
}

// ------------------------------------------------------------------ edición

/** `true` si la prioridad es una permutación de los cuatro tipos y el máximo es válido. */
export function isValidPolicy(p: RetentionPolicy): boolean {
  if (p.priority.length !== KINDS.length) return false;
  if (new Set(p.priority).size !== KINDS.length) return false;
  if (!p.priority.every((k) => KINDS.includes(k))) return false;
  return p.maxExtras === null || (Number.isSafeInteger(p.maxExtras) && p.maxExtras >= 0);
}

/** Mueve un tipo una posición en la prioridad (dir -1 = sube). */
export function moveKind(p: RetentionPolicy, kind: VersionKind, dir: -1 | 1): RetentionPolicy {
  const i = p.priority.indexOf(kind);
  const j = i + dir;
  if (i < 0 || j < 0 || j >= p.priority.length) return p;
  const priority = [...p.priority];
  [priority[i], priority[j]] = [priority[j], priority[i]];
  return { ...p, priority };
}

/** Lleva un tipo a la posición `to` (arrastrar y soltar). */
export function placeKind(p: RetentionPolicy, kind: VersionKind, to: number): RetentionPolicy {
  const i = p.priority.indexOf(kind);
  if (i < 0) return p;
  const priority = p.priority.filter((k) => k !== kind);
  priority.splice(Math.max(0, Math.min(priority.length, to)), 0, kind);
  return { ...p, priority };
}

export function setMaxExtras(p: RetentionPolicy, value: number | null): RetentionPolicy {
  if (value === null) return { ...p, maxExtras: null };
  return { ...p, maxExtras: Number.isFinite(value) ? Math.max(0, Math.trunc(value)) : 0 };
}

// ------------------------------------------------------------------ evaluación

export interface VersionCandidate {
  index: number;
  kind: VersionKind;
  pixels: number;
  size: number;
  path: string;
  /** Copia idéntica byte a byte de otro miembro: nunca se guarda dos veces. */
  duplicate?: boolean;
}

export interface Evaluation {
  master: number;
  /** Índices conservados (incluye el maestro), en orden de decisión. */
  kept: number[];
  clones: number[];
}

/** Mejor primero dentro de un tipo: más píxeles, más bytes, ruta más corta, ruta alfabética. */
function quality(a: VersionCandidate, b: VersionCandidate): number {
  return b.pixels - a.pixels || b.size - a.size || a.path.length - b.path.length || (a.path < b.path ? -1 : a.path > b.path ? 1 : 0);
}

/**
 * Aplica la política a una familia. `forcedMaster` es el maestro elegido a mano. Devuelve
 * null solo si la familia no tiene ningún miembro que no sea copia idéntica.
 */
export function evaluate(p: RetentionPolicy, members: VersionCandidate[], forcedMaster: number | null = null): Evaluation | null {
  const distinct = members.filter((m) => !m.duplicate);
  if (distinct.length === 0) return null;
  const rank = (k: VersionKind) => {
    const r = p.priority.indexOf(k);
    return r < 0 ? KINDS.length : r;
  };
  const ordered = [...distinct].sort((a, b) => rank(a.kind) - rank(b.kind) || quality(a, b));
  const master = distinct.find((m) => m.index === forcedMaster) ?? ordered[0];

  const kept: number[] = [master.index];
  const rest = ordered.filter((m) => m.index !== master.index);
  for (const m of rest) if (ruleOf(p, m.kind) === "always") kept.push(m.index);
  let extras = kept.length - 1;
  for (const m of rest) {
    if (ruleOf(p, m.kind) !== "as_extra") continue;
    if (p.maxExtras !== null && extras >= p.maxExtras) break;
    kept.push(m.index);
    extras++;
  }
  const keptSet = new Set(kept);
  const clones = members.filter((m) => !keptSet.has(m.index)).map((m) => m.index);
  return { master: master.index, kept, clones };
}

/** Familia de ejemplo del usuario: un RAW, su JPG gemelo, un export del RAW y uno del JPG. */
export const EXAMPLE_FAMILY: (VersionCandidate & { label: string })[] = [
  { index: 0, kind: "raw", pixels: 24_000_000, size: 24_100_000, path: "DSC03021.ARW", label: "DSC03021.ARW (RAW)" },
  { index: 1, kind: "camera_jpeg", pixels: 24_000_000, size: 7_600_000, path: "DSC03021.JPG", label: "DSC03021.JPG (JPG de la cámara)" },
  { index: 2, kind: "export", pixels: 8_400_000, size: 3_100_000, path: "Exportadas/DSC03021-raw.jpg", label: "DSC03021-raw.jpg (exportado del RAW)" },
  { index: 3, kind: "export", pixels: 2_800_000, size: 1_200_000, path: "Exportadas/DSC03021-jpg.jpg", label: "DSC03021-jpg.jpg (exportado del JPG)" },
];
