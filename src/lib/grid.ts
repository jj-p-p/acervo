// Geometry of the virtual grid: sections by month, visible rows and positions.
// Pure: it does not touch the DOM. The `Grid` component uses it to render only what is visible.

import type { MonthBucket } from "../api/types.ts";
import { formatMonth } from "./format.ts";

export interface Section {
  key: string;
  /** Header title, or null if the grid does not group. */
  title: string | null;
  year: number | null;
  month: number | null;
  /** Global index (in query order) of the section's first item. */
  start: number;
  count: number;
  /** Vertical position of the header (or of the first row if there is no header). */
  top: number;
  rows: number;
  height: number;
}

export interface Layout {
  sections: Section[];
  cols: number;
  cell: number;
  gap: number;
  header: number;
  total: number;
  height: number;
}

export interface LayoutInput {
  /** Months in query order. Ignored if `grouped` is false. */
  buckets: MonthBucket[];
  total: number;
  cols: number;
  cell: number;
  gap: number;
  header: number;
  grouped: boolean;
}

/** Columns and cell side that fill the available width with cells of at least `minCell`. */
export function columnsFor(width: number, minCell: number, gap: number): { cols: number; cell: number } {
  const usable = Math.max(0, width);
  const cols = Math.max(1, Math.floor((usable + gap) / (minCell + gap)));
  const cell = Math.max(1, Math.floor((usable - gap * (cols - 1)) / cols));
  return { cols, cell };
}

/**
 * Builds the sections. Undated items go last, in a "Sin fecha" section with
 * what is left between `total` and the sum of the months (contract with the Rust query).
 */
export function buildLayout(input: LayoutInput): Layout {
  const { cols, cell, gap, header, grouped } = input;
  const total = Math.max(0, input.total);
  const rowH = cell + gap;
  const sections: Section[] = [];
  let top = 0;
  let start = 0;
  const push = (key: string, title: string | null, year: number | null, month: number | null, count: number) => {
    if (count <= 0) return;
    const rows = Math.ceil(count / cols);
    const head = title === null ? 0 : header;
    const height = head + rows * rowH;
    sections.push({ key, title, year, month, start, count, top, rows, height });
    top += height;
    start += count;
  };
  if (grouped) {
    for (const b of input.buckets) {
      const count = Math.min(b.count, total - start);
      push(`${b.year}-${b.month}`, formatMonth(b.year, b.month), b.year, b.month, count);
    }
    push("undated", "Sin fecha", null, null, total - start);
  } else {
    push("all", null, null, null, total);
  }
  return { sections, cols, cell, gap, header, total, height: top };
}

export interface VisibleCell {
  index: number;
  x: number;
  y: number;
}

export interface Visible {
  headers: Section[];
  cells: VisibleCell[];
  /** Range [first, last] of visible indexes (includes margin), or null if there are none. */
  first: number | null;
  last: number | null;
}

/** Cells and headers that intersect the window [scrollTop - margin, scrollTop + height + margin]. */
export function visible(layout: Layout, scrollTop: number, viewport: number, overscan: number): Visible {
  const lo = scrollTop - overscan;
  const hi = scrollTop + viewport + overscan;
  const rowH = layout.cell + layout.gap;
  const headers: Section[] = [];
  const cells: VisibleCell[] = [];
  for (const s of layout.sections) {
    if (s.top + s.height <= lo || s.top >= hi) continue;
    const head = s.title === null ? 0 : layout.header;
    if (head > 0 && s.top + head > lo) headers.push(s);
    const rowsTop = s.top + head;
    const firstRow = Math.max(0, Math.floor((lo - rowsTop) / rowH));
    const lastRow = Math.min(s.rows - 1, Math.floor((hi - rowsTop) / rowH));
    for (let r = firstRow; r <= lastRow; r++) {
      for (let c = 0; c < layout.cols; c++) {
        const local = r * layout.cols + c;
        if (local >= s.count) break;
        cells.push({ index: s.start + local, x: c * rowH, y: rowsTop + r * rowH });
      }
    }
  }
  return {
    headers,
    cells,
    first: cells.length ? cells[0].index : null,
    last: cells.length ? cells[cells.length - 1].index : null,
  };
}

/** Vertical position of the row containing item `index`, or null if it does not exist. */
export function rowTopOf(layout: Layout, index: number): number | null {
  for (const s of layout.sections) {
    if (index >= s.start && index < s.start + s.count) {
      const head = s.title === null ? 0 : layout.header;
      return s.top + head + Math.floor((index - s.start) / layout.cols) * (layout.cell + layout.gap);
    }
  }
  return null;
}

/** Position of a month's header (or of the nearest one that exists in that year), to jump to. */
export function monthTop(layout: Layout, year: number, month: number | null): number | null {
  const exact = layout.sections.find((s) => s.year === year && (month === null || s.month === month));
  if (exact) return exact.top;
  return null;
}

/** Section (month) where position `y` falls, to highlight the timeline. */
export function sectionAt(layout: Layout, y: number): Section | null {
  for (const s of layout.sections) {
    if (y >= s.top && y < s.top + s.height) return s;
  }
  return layout.sections.length ? layout.sections[layout.sections.length - 1] : null;
}

/** Pages (of size `size`) needed to cover [first, last]. */
export function pagesFor(first: number, last: number, size: number): number[] {
  if (last < first || size <= 0) return [];
  const out: number[] = [];
  for (let p = Math.floor(first / size); p <= Math.floor(last / size); p++) out.push(p);
  return out;
}

/** Undated items: what the query counts above the sum of the months. */
export function undatedCount(buckets: MonthBucket[], total: number): number {
  const dated = buckets.reduce((n, b) => n + Math.max(0, b.count), 0);
  return Math.max(0, total - dated);
}

/** Position of the section with that key (for example "undated"), or null if it does not exist. */
export function sectionTop(layout: Layout, key: string): number | null {
  return layout.sections.find((s) => s.key === key)?.top ?? null;
}
