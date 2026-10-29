// Aritmética de fechas civiles (de pared), sin zona horaria. Las fechas viajan como texto
// "AAAA-MM-DD hh:mm:ss", igual que en la base. Mismos algoritmos que acervo-meta (Hinnant)
// para que la vista previa del ajuste de fecha coincida con lo que hará Rust.

export interface Civil {
  year: number;
  month: number;
  day: number;
  hour: number;
  minute: number;
  second: number;
}

export function isLeap(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

export function daysInMonth(year: number, month: number): number {
  if (month === 2) return isLeap(year) ? 29 : 28;
  if (month === 4 || month === 6 || month === 9 || month === 11) return 30;
  if (month >= 1 && month <= 12) return 31;
  return 0;
}

const RE = /^(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2})(?::(\d{2}))?$/;

/** Interpreta "AAAA-MM-DD hh:mm[:ss]" validando cada campo. */
export function parseCivil(text: string): Civil | null {
  const m = RE.exec(text.trim());
  if (!m) return null;
  const c: Civil = {
    year: Number(m[1]),
    month: Number(m[2]),
    day: Number(m[3]),
    hour: Number(m[4]),
    minute: Number(m[5]),
    second: m[6] === undefined ? 0 : Number(m[6]),
  };
  if (c.month < 1 || c.month > 12) return null;
  if (c.day < 1 || c.day > daysInMonth(c.year, c.month)) return null;
  if (c.hour > 23 || c.minute > 59 || c.second > 59) return null;
  return c;
}

const pad = (n: number, w = 2) => String(n).padStart(w, "0");

export function formatCivil(c: Civil): string {
  return `${pad(c.year, 4)}-${pad(c.month)}-${pad(c.day)} ${pad(c.hour)}:${pad(c.minute)}:${pad(c.second)}`;
}

/** Días desde 1970-01-01. */
export function daysFromCivil(y: number, m: number, d: number): number {
  const yy = m <= 2 ? y - 1 : y;
  const era = Math.floor(yy / 400);
  const yoe = yy - era * 400;
  const doy = Math.floor((153 * (m > 2 ? m - 3 : m + 9) + 2) / 5) + d - 1;
  const doe = yoe * 365 + Math.floor(yoe / 4) - Math.floor(yoe / 100) + doy;
  return era * 146097 + doe - 719468;
}

export function civilFromDays(z0: number): { year: number; month: number; day: number } {
  const z = z0 + 719468;
  const era = Math.floor(z / 146097);
  const doe = z - era * 146097;
  const yoe = Math.floor((doe - Math.floor(doe / 1460) + Math.floor(doe / 36524) - Math.floor(doe / 146096)) / 365);
  const y = yoe + era * 400;
  const doy = doe - (365 * yoe + Math.floor(yoe / 4) - Math.floor(yoe / 100));
  const mp = Math.floor((5 * doy + 2) / 153);
  const day = doy - Math.floor((153 * mp + 2) / 5) + 1;
  const month = mp < 10 ? mp + 3 : mp - 9;
  return { year: month <= 2 ? y + 1 : y, month, day };
}

export function toSeconds(c: Civil): number {
  return daysFromCivil(c.year, c.month, c.day) * 86400 + c.hour * 3600 + c.minute * 60 + c.second;
}

export function fromSeconds(secs: number): Civil {
  const days = Math.floor(secs / 86400);
  const rem = secs - days * 86400;
  const { year, month, day } = civilFromDays(days);
  return {
    year,
    month,
    day,
    hour: Math.floor(rem / 3600),
    minute: Math.floor((rem % 3600) / 60),
    second: rem % 60,
  };
}

/** Suma (o resta) segundos a una fecha de texto. Devuelve null si la entrada no es válida. */
export function shiftText(text: string, seconds: number): string | null {
  const c = parseCivil(text);
  if (!c || !Number.isFinite(seconds)) return null;
  return formatCivil(fromSeconds(toSeconds(c) + Math.trunc(seconds)));
}

/** Componentes de un desfase de reloj, tal como los escribe el usuario. */
export interface Offset {
  negative: boolean;
  days: number;
  hours: number;
  minutes: number;
  seconds: number;
}

export function offsetSeconds(o: Offset): number {
  const total = o.days * 86400 + o.hours * 3600 + o.minutes * 60 + o.seconds;
  return o.negative ? -total : total;
}

/** Raíz del nombre en la biblioteca para una fecha (ADR-0003), sin sufijo de colisión. */
export function libraryStem(text: string): string | null {
  const c = parseCivil(text);
  if (!c) return null;
  return `${pad(c.year, 4)}/${pad(c.month)}/${pad(c.year, 4)}-${pad(c.month)}-${pad(c.day)} ${pad(c.hour)}.${pad(c.minute)}.${pad(c.second)}`;
}

/** Resultado de un ajuste de fecha sobre una captura (null: el ajuste no aplica). */
export function applyAdjustment(
  capture: string | null,
  adj: { kind: "shift"; seconds: number } | { kind: "set"; date: string },
): string | null {
  if (adj.kind === "set") {
    const c = parseCivil(adj.date);
    return c ? formatCivil(c) : null;
  }
  return capture === null ? null : shiftText(capture, adj.seconds);
}

/** Convierte el valor de un `<input type="datetime-local">` a "AAAA-MM-DD hh:mm:ss". */
export function fromDatetimeLocal(value: string): string | null {
  const c = parseCivil(value.replace("T", " "));
  return c ? formatCivil(c) : null;
}

/** Cuántos ítems de una vista previa cambian de fecha y cuántos quedan como están. */
export function countAdjustable(preview: { newCapture: string | null }[]): { ok: number; failed: number } {
  const ok = preview.filter((p) => p.newCapture !== null).length;
  return { ok, failed: preview.length - ok };
}
