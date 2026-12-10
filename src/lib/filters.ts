// State of the library filters and its translation to `MediaQuery`.

import type { Category, MediaKind, MediaQuery } from "../api/types.ts";
import { parseCivil } from "./datetime.ts";

export type SortOrder = "date_desc" | "date_asc" | "added_desc";

export interface Filters {
  text: string;
  /** "YYYY-MM-DD" or empty. */
  dateFrom: string;
  dateTo: string;
  kinds: MediaKind[];
  categories: Category[];
  cameras: string[];
  tagIds: number[];
  personIds: number[];
  country: string;
  city: string;
  minRating: number;
  favoriteOnly: boolean;
  gpsOnly: boolean;
  /** One card per version family (ADR-0016). */
  groupVersions: boolean;
  sort: SortOrder;
}

export const EMPTY_FILTERS: Filters = {
  text: "",
  dateFrom: "",
  dateTo: "",
  kinds: [],
  categories: [],
  cameras: [],
  tagIds: [],
  personIds: [],
  country: "",
  city: "",
  minRating: 0,
  favoriteOnly: false,
  gpsOnly: false,
  groupVersions: true,
  sort: "date_desc",
};

/** A valid "YYYY-MM-DD" date or null. */
export function validDay(text: string): string | null {
  const t = text.trim();
  if (!/^\d{4}-\d{2}-\d{2}$/.test(t)) return null;
  return parseCivil(`${t} 00:00:00`) ? t : null;
}

/** Translates the filters to the backend query, omitting what does not filter. */
export function toQuery(f: Filters, offset: number, limit: number): MediaQuery {
  const q: MediaQuery = { offset, limit, sort: f.sort };
  const text = f.text.trim();
  if (text) q.text = text;
  let from = validDay(f.dateFrom);
  let to = validDay(f.dateTo);
  if (from && to && from > to) [from, to] = [to, from];
  if (from) q.dateFrom = from;
  if (to) q.dateTo = to;
  if (f.kinds.length) q.kinds = [...f.kinds];
  if (f.categories.length) q.categories = [...f.categories];
  if (f.cameras.length) q.cameras = [...f.cameras];
  if (f.tagIds.length) q.tagIds = [...f.tagIds];
  if (f.personIds.length) q.personIds = [...f.personIds];
  if (f.country) q.country = f.country;
  if (f.city) q.city = f.city;
  if (f.minRating > 0) q.minRating = Math.min(5, Math.round(f.minRating));
  if (f.favoriteOnly) q.favorite = true;
  if (f.gpsOnly) q.hasGps = true;
  if (f.groupVersions) q.groupVersions = true;
  return q;
}

/** Number of active filters (not counting the order), for the bar's indicator. */
export function activeCount(f: Filters): number {
  let n = 0;
  if (f.text.trim()) n++;
  if (validDay(f.dateFrom) || validDay(f.dateTo)) n++;
  n += f.kinds.length ? 1 : 0;
  n += f.categories.length ? 1 : 0;
  n += f.cameras.length ? 1 : 0;
  n += f.tagIds.length ? 1 : 0;
  n += f.personIds.length ? 1 : 0;
  if (f.country || f.city) n++;
  if (f.minRating > 0) n++;
  if (f.favoriteOnly) n++;
  if (f.gpsOnly) n++;
  return n;
}

/** Adds or removes a value from a list (for the filter chips). */
export function toggleIn<T>(list: T[], value: T): T[] {
  return list.includes(value) ? list.filter((v) => v !== value) : [...list, value];
}

/** `true` if the order groups by month (the grid shows headers). */
export function groupsByMonth(sort: SortOrder): boolean {
  return sort !== "added_desc";
}
