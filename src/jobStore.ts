// Trabajo largo en curso, visible desde toda la app (indicador de la barra lateral, título de
// la ventana, "Cambiar de biblioteca" deshabilitado). Vive fuera de React para sobrevivir a que
// la pantalla que lanzó el trabajo se desmonte al cambiar de pestaña.

import { useSyncExternalStore } from "react";
import type { JobProgress } from "./api/types.ts";
import type { JobKind } from "./lib/jobs.ts";

export interface JobsSnapshot {
  /** Trabajo lanzado desde la interfaz y todavía sin terminar. */
  running: { job: JobKind; startedAt: number } | null;
  /** Último avance de ese trabajo. */
  progress: JobProgress | null;
}

let snap: JobsSnapshot = { running: null, progress: null };
let token = 0;
const listeners = new Set<() => void>();

function set(next: JobsSnapshot) {
  snap = next;
  for (const l of listeners) l();
}

/** Marca `job` en curso mientras `work` no termine (bien o mal) y devuelve su resultado. */
export function trackJob<T>(job: JobKind, work: Promise<T>): Promise<T> {
  // El backend admite un solo trabajo largo a la vez: si ya hay uno, este será rechazado y
  // no debe tapar al que de verdad está corriendo.
  if (snap.running) return work;
  const mine = ++token;
  set({ running: { job, startedAt: Date.now() }, progress: null });
  const done = () => {
    if (token === mine) set({ running: null, progress: null });
  };
  work.then(done, done);
  return work;
}

/** Anota un avance si corresponde al trabajo en curso. */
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
