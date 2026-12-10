// Long job in progress, visible from the whole app (sidebar indicator, window title,
// "Cambiar de biblioteca" disabled). It lives outside React to survive the screen that launched the job
// being unmounted when switching tabs.

import { useSyncExternalStore } from "react";
import type { JobProgress } from "./api/types.ts";
import type { JobKind } from "./lib/jobs.ts";

export interface JobsSnapshot {
  /** Job launched from the interface and not yet finished. */
  running: { job: JobKind; startedAt: number } | null;
  /** Last progress of that job. */
  progress: JobProgress | null;
}

let snap: JobsSnapshot = { running: null, progress: null };
let token = 0;
const listeners = new Set<() => void>();

function set(next: JobsSnapshot) {
  snap = next;
  for (const l of listeners) l();
}

/** Marks `job` as in progress until `work` finishes (well or badly) and returns its result. */
export function trackJob<T>(job: JobKind, work: Promise<T>): Promise<T> {
  // The backend allows only one long job at a time: if there is already one, this one will be rejected and
  // must not cover the one that is really running.
  if (snap.running) return work;
  const mine = ++token;
  set({ running: { job, startedAt: Date.now() }, progress: null });
  const done = () => {
    if (token === mine) set({ running: null, progress: null });
  };
  work.then(done, done);
  return work;
}

/** Notes a progress update if it belongs to the job in progress. */
export function noteProgress(p: JobProgress) {
  if (snap.running?.job === p.job) set({ ...snap, progress: p });
}

export function useJobs(): JobsSnapshot {
  return useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => snap,
  );
}
