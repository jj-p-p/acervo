// Geometría del visor y utilidades de edición (etiquetas, calificación).

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Rectángulo que ocupa una imagen con `object-fit: contain` dentro de un contenedor. */
export function containRect(cw: number, ch: number, iw: number, ih: number): Rect {
  if (cw <= 0 || ch <= 0 || iw <= 0 || ih <= 0) return { x: 0, y: 0, w: 0, h: 0 };
  const scale = Math.min(cw / iw, ch / ih);
  const w = iw * scale;
  const h = ih * scale;
  return { x: (cw - w) / 2, y: (ch - h) / 2, w, h };
}

/** Caja normalizada (0-1) de una cara llevada a píxeles del contenedor. */
export function faceRect(box: { x: number; y: number; w: number; h: number }, image: Rect): Rect {
  return { x: image.x + box.x * image.w, y: image.y + box.y * image.h, w: box.w * image.w, h: box.h * image.h };
}

/** Las orientaciones EXIF 5-8 intercambian ancho y alto. */
export function orientedSize(w: number | null, h: number | null, orientation: number | null): [number, number] | null {
  if (!w || !h) return null;
  return orientation !== null && orientation >= 5 && orientation <= 8 ? [h, w] : [w, h];
}

export const ZOOM_STEPS = [1, 1.5, 2, 3, 4, 6, 8];

export function nextZoom(current: number, dir: 1 | -1): number {
  if (dir > 0) return ZOOM_STEPS.find((z) => z > current + 1e-9) ?? ZOOM_STEPS[ZOOM_STEPS.length - 1];
  const smaller = ZOOM_STEPS.filter((z) => z < current - 1e-9);
  return smaller.length ? smaller[smaller.length - 1] : ZOOM_STEPS[0];
}

/** Normaliza el nombre de una etiqueta: recorta, colapsa espacios, máximo 64 caracteres. */
export function normalizeTag(name: string): string {
  return name.trim().replace(/\s+/g, " ").slice(0, 64);
}

/** Separa texto pegado con comas o punto y coma en etiquetas únicas (sin distinguir mayúsculas). */
export function splitTags(text: string): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const raw of text.split(/[,;]/)) {
    const t = normalizeTag(raw);
    const k = t.toLocaleLowerCase("es");
    if (t && !seen.has(k)) {
      seen.add(k);
      out.push(t);
    }
  }
  return out;
}

/** Quita tildes y pasa a minúsculas para comparar búsquedas. */
export function fold(text: string): string {
  return text.normalize("NFD").replace(/[̀-ͯ]/g, "").toLocaleLowerCase("es");
}

/** Sugerencias de autocompletado: primero las que empiezan con el texto, luego las que lo contienen. */
export function suggest<T extends { name: string }>(all: T[], query: string, exclude: Set<string>, max = 8): T[] {
  const q = fold(query.trim());
  if (!q) return [];
  const starts: T[] = [];
  const contains: T[] = [];
  for (const t of all) {
    const n = fold(t.name);
    if (exclude.has(n)) continue;
    if (n.startsWith(q)) starts.push(t);
    else if (n.includes(q)) contains.push(t);
  }
  return [...starts, ...contains].slice(0, max);
}

/** Clic sobre la estrella `n` cuando la calificación actual es `current`: repetir la limpia. */
export function nextRating(current: number, n: number): number {
  return current === n ? 0 : Math.max(0, Math.min(5, n));
}

/** Índice siguiente o anterior dentro de [0, total). */
export function stepIndex(index: number, dir: 1 | -1, total: number): number {
  if (total <= 0) return 0;
  return Math.max(0, Math.min(total - 1, index + dir));
}

/**
 * Qué hacer con un nombre escrito para una cara: si coincide con una persona existente (sin
 * distinguir mayúsculas ni tildes) se usa esa; si no, se crea una nueva. null si está vacío.
 */
export function resolvePerson<T extends { id: number; name: string }>(
  people: T[],
  typed: string,
): { kind: "existing"; person: T } | { kind: "new"; name: string } | null {
  const name = typed.trim().replace(/\s+/g, " ");
  if (!name) return null;
  const key = fold(name);
  const person = people.find((p) => fold(p.name.trim()) === key);
  return person ? { kind: "existing", person } : { kind: "new", name };
}
