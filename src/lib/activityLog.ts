// Activity log of a long job (ADR-0017): the lines arrive in batches from the
// backend (`job-log`); here they are accumulated with a memory cap and filtered. Pure logic.

import type { LogLine } from "../api/types.ts";

/** Lines kept in memory (the newest). The log file has all of them. */
export const MAX_LINES = 2000;

/** Appends a batch at the end and keeps only the last `cap` lines. It does not mutate the input. */
export function appendCapped(lines: readonly LogLine[], batch: readonly LogLine[], cap = MAX_LINES): LogLine[] {
  if (cap <= 0) return [];
  if (batch.length >= cap) return batch.slice(batch.length - cap);
  const keep = Math.max(0, lines.length + batch.length - cap);
  return [...lines.slice(keep), ...batch];
}

/** Lines to show: all, or only warnings and errors. */
export function visibleLines(lines: readonly LogLine[], onlyProblems: boolean): readonly LogLine[] {
  return onlyProblems ? lines.filter((l) => l.level !== "info") : lines;
}

/**
 * Should the end be followed when new lines arrive? Only if the view was already at the end (with
 * a margin of `slack` pixels): if the user scrolled up to read, it is not moved.
 */
export function shouldStickToBottom(scrollTop: number, clientHeight: number, scrollHeight: number, slack = 24): boolean {
  return scrollHeight - (scrollTop + clientHeight) <= slack;
}

/** "14:03:12" in the machine's local time. */
export function formatLogTime(ms: number): string {
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
}
