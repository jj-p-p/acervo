// Formatting of numbers, sizes, durations and dates for display. Neutral Spanish.

import { parseCivil } from "./datetime.ts";

export const MONTHS = [
  "enero", "febrero", "marzo", "abril", "mayo", "junio",
  "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre",
];

export const MONTHS_SHORT = ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic"];

/** Thousands separator with a dot, as used in Spanish. */
export function formatCount(n: number): string {
  const sign = n < 0 ? "-" : "";
  const s = String(Math.trunc(Math.abs(n)));
  return sign + s.replace(/\B(?=(\d{3})+(?!\d))/g, ".");
}

/** Bytes in binary units with one decimal and a decimal comma: "1,5 GB". */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = bytes;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  if (i === 0) return `${Math.round(v)} B`;
  const txt = v >= 100 ? String(Math.round(v)) : v.toFixed(1).replace(/\.0$/, "");
  return `${txt.replace(".", ",")} ${units[i]}`;
}

/** Duration "m:ss" or "h:mm:ss". */
export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "—";
  const total = Math.round(ms / 1000);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const ss = String(s).padStart(2, "0");
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${ss}`;
  return `${m}:${ss}`;
}

/** "12 de marzo de 2019, 18:42". Invalid text is returned as is; null → "Sin fecha". */
export function formatCapture(text: string | null): string {
  if (text === null) return "Sin fecha";
  const c = parseCivil(text);
  if (!c) return text;
  const hh = String(c.hour).padStart(2, "0");
  const mm = String(c.minute).padStart(2, "0");
  return `${c.day} de ${MONTHS[c.month - 1]} de ${c.year}, ${hh}:${mm}`;
}

/** "marzo de 2019". */
export function formatMonth(year: number, month: number): string {
  const name = MONTHS[month - 1] ?? "?";
  return `${name.charAt(0).toUpperCase()}${name.slice(1)} de ${year}`;
}

/** Exposure time as "1/250 s" or "2 s". */
export function formatExposure(text: string | null): string {
  return text === null ? "—" : `${text} s`;
}

export function formatAperture(f: number | null): string {
  return f === null ? "—" : `f/${String(Math.round(f * 10) / 10).replace(".", ",")}`;
}

export function plural(n: number, one: string, many: string): string {
  return `${formatCount(n)} ${n === 1 ? one : many}`;
}

/** File name from a Windows or POSIX path. */
export function basename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export function dirname(path: string): string {
  const i = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
  return i <= 0 ? path : path.slice(0, i);
}

const DATE_SOURCE_LABELS: Record<string, string> = {
  exif: "EXIF de la cámara",
  exif_digitized: "EXIF (fecha de digitalización)",
  video: "metadatos del video",
  sony_xml: "XML de Sony",
  file_name: "nombre del archivo",
  file_name_and_mtime: "nombre del archivo y hora de modificación",
  file_name_date_only: "día del nombre del archivo (sin hora)",
  manual: "ajustada a mano",
};

export function dateSourceLabel(source: string | null): string {
  if (source === null) return "sin fecha confiable";
  return DATE_SOURCE_LABELS[source] ?? source;
}

const REASON_LABELS: Record<string, string> = {
  duplicate: "Duplicado idéntico",
  already_in_library: "Ya está en la biblioteca",
  raw_twin: "JPG gemelo de un RAW",
  near_duplicate_discarded: "Parecida descartada",
  export: "Exportación del maestro",
  resized: "Versión reescalada del maestro",
  raw_discarded: "RAW descartado (quedó el JPG)",
  companion_of_excluded: "Acompaña a un archivo que quedó fuera (no se toca)",
  excluded_folder: "Carpeta excluida",
};

export function reasonLabel(reason: string | null): string {
  if (reason === null) return "";
  return REASON_LABELS[reason] ?? reason;
}

const KIND_LABELS: Record<string, string> = { image: "Foto", raw: "RAW", video: "Video" };

export function kindLabel(kind: string | null): string {
  return kind === null ? "Otro" : KIND_LABELS[kind] ?? kind;
}

const COMPANION_LABELS: Record<string, string> = {
  sony_xml: "XML de Sony",
  thm: "Miniatura THM",
  aae: "Ediciones de Apple",
  xmp: "XMP",
  srt: "Telemetría SRT",
  live_video: "Video de Live Photo",
};

export function companionLabel(kind: string): string {
  return COMPANION_LABELS[kind] ?? kind;
}

/** Readable camera: the model, preceded by the make only if the model does not already include it. */
export function cameraLabel(make: string | null, model: string | null): string {
  const mk = (make ?? "").trim();
  const md = (model ?? "").trim();
  if (!md) return mk;
  if (!mk || md.toLowerCase().includes(mk.toLowerCase())) return md;
  return `${mk} ${md}`;
}

/**
 * UTC instant from the backend ("2026-10-27T21:24:10Z") in local time with the same format as
 * the capture dates. `offsetMinutes` is `Date.getTimezoneOffset()`'s (injectable to
 * test without depending on the machine's zone).
 */
export function formatInstant(iso: string, offsetMinutes = new Date(iso).getTimezoneOffset()): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})Z$/.exec(iso);
  if (!m) return iso;
  const utc = Date.UTC(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +m[6]);
  const d = new Date(utc - offsetMinutes * 60_000);
  const p = (n: number) => String(n).padStart(2, "0");
  return formatCapture(
    `${d.getUTCFullYear()}-${p(d.getUTCMonth() + 1)}-${p(d.getUTCDate())} ${p(d.getUTCHours())}:${p(d.getUTCMinutes())}:${p(d.getUTCSeconds())}`,
  );
}

/** Local date (year, month 1-12, day, hour, minute) of an instant in ms with the given offset. */
function localParts(ms: number, offsetMinutes: number) {
  const d = new Date(ms - offsetMinutes * 60_000);
  return { y: d.getUTCFullYear(), mo: d.getUTCMonth() + 1, d: d.getUTCDate(), h: d.getUTCHours(), mi: d.getUTCMinutes() };
}

const BATCH_KIND: Record<"import" | "adjust" | "release" | "enhance", string> = {
  import: "Importación",
  adjust: "Ajuste de fecha",
  release: "Liberación de espacio",
  enhance: "Mejora de videos",
};

/**
 * Human title of a history batch: "Importación del 3 de octubre" (with the year if it is not
 * the current one). No internal numbers. `nowMs` and `offsetMinutes` are injected to test.
 */
export function batchTitle(
  kind: "import" | "adjust" | "release" | "enhance",
  iso: string,
  nowMs = Date.now(),
  offsetMinutes = new Date(iso).getTimezoneOffset(),
): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})Z$/.exec(iso);
  if (!m) return BATCH_KIND[kind];
  const at = localParts(Date.UTC(+m[1], +m[2] - 1, +m[3], +m[4], +m[5], +m[6]), offsetMinutes);
  const now = localParts(nowMs, offsetMinutes);
  const year = at.y === now.y ? "" : ` de ${at.y}`;
  return `${BATCH_KIND[kind]} del ${at.d} de ${MONTHS[at.mo - 1]}${year}`;
}

/**
 * Estimated end time: "Terminaría hacia las 23:40", "Terminaría mañana hacia las 03:10" or
 * "Terminaría el 3 de noviembre hacia las 10:00". null if there is no estimate.
 */
export function finishText(nowMs: number, remainingSeconds: number | null, offsetMinutes = new Date(nowMs).getTimezoneOffset()): string | null {
  if (remainingSeconds === null || !Number.isFinite(remainingSeconds) || remainingSeconds < 0) return null;
  const now = localParts(nowMs, offsetMinutes);
  const end = localParts(nowMs + remainingSeconds * 1000, offsetMinutes);
  const hhmm = `${String(end.h).padStart(2, "0")}:${String(end.mi).padStart(2, "0")}`;
  const dayMs = (p: { y: number; mo: number; d: number }) => Date.UTC(p.y, p.mo - 1, p.d);
  const days = Math.round((dayMs(end) - dayMs(now)) / 86_400_000);
  if (days <= 0) return `Terminaría hacia las ${hhmm}`;
  if (days === 1) return `Terminaría mañana hacia las ${hhmm}`;
  return `Terminaría el ${end.d} de ${MONTHS[end.mo - 1]} hacia las ${hhmm}`;
}
