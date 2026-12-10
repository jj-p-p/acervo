// Global percentage and remaining time of a long job, from the
// `job-progress` events. Pure logic: the clock is injected (milliseconds) so it can be tested.
//
// Global progress: each job is divided into stages with a weight (they add up to 100). Within the stage
// progress is measured by bytes if the backend reports them (`bytesTotal > 0`), which is fair
// when 8 MB photos and 4 GB videos coexist; otherwise, by count. The displayed value
// never goes backwards and never reaches 100 % before the job finishes.
//
// Remaining time: speed of the global progress smoothed with an exponential moving average
// over time (constant TAU_MS), sampled at most once per RATE_INTERVAL_MS so
// a burst of events does not dominate. A gap without events longer than PAUSE_GAP_MS is treated
// as a pause: it does not count as work time nor drag the speed down. No estimate is made until there are
// MIN_ELAPSED_MS of work and MIN_SAMPLES samples. The displayed text is rounded in brackets
// and only changes if the estimate moves far enough away, so it does not jump on every event.
//
// Explicit pause (ADR-0017): an event with `paused` freezes the estimate. Paused time
// counts neither as work nor as elapsed, and on resuming the speed is measured again
// from that moment, without the gap.

import type { FacesStatus, JobProgress, JobStage } from "../api/types.ts";

type Job = JobProgress["job"];

/**
 * Weights per stage (in the order they occur). The analysis spends almost all the time reading and
 * hashing each whole file; the scan only lists folders; the byte-by-byte comparison
 * rereads only the duplicate candidates; look-alikes and plan are in-memory computation.
 */
export const JOB_STAGES: Record<Job, { stage: JobStage; weight: number }[]> = {
  analyze: [
    { stage: "scan", weight: 2 },
    { stage: "analyze", weight: 90 },
    { stage: "dedupe", weight: 4 },
    { stage: "near", weight: 2 },
    { stage: "plan", weight: 2 },
  ],
  execute: [{ stage: "execute", weight: 100 }],
  undo: [{ stage: "undo", weight: 100 }],
  // Staging and deleting are separate commands: each run has a single stage.
  release: [],
  adjust: [{ stage: "adjust", weight: 100 }],
  faces: [{ stage: "faces", weight: 100 }],
  thumbs: [{ stage: "thumbs", weight: 100 }],
  verify: [{ stage: "verify", weight: 100 }],
  enhance: [{ stage: "enhance", weight: 100 }],
};

export const TAU_MS = 20_000;
export const RATE_INTERVAL_MS = 1_000;
export const PAUSE_GAP_MS = 30_000;
export const MIN_ELAPSED_MS = 5_000;
export const MIN_SAMPLES = 3;
/** Cap of the progress shown while the job has not finished. */
export const MAX_UNFINISHED = 0.99;

/** Progress 0-1 within the stage, or null if there is no total yet. */
export function stageFraction(p: JobProgress): number | null {
  if (p.bytesTotal > 0) return clamp01(p.bytesDone / p.bytesTotal);
  if (p.total > 0) return clamp01(p.done / p.total);
  return null;
}

/** Global progress 0-1 of the job according to the stages and their weights (without monotonicity or cap). */
export function overallFraction(p: JobProgress): number {
  const stages = JOB_STAGES[p.job] ?? [];
  const idx = stages.findIndex((s) => s.stage === p.stage);
  const frac = stageFraction(p) ?? 0;
  if (idx < 0) return frac; // single-stage job or unforeseen stage
  const total = stages.reduce((a, s) => a + s.weight, 0);
  const before = stages.slice(0, idx).reduce((a, s) => a + s.weight, 0);
  return clamp01((before + stages[idx].weight * frac) / total);
}

export interface EtaState {
  job: Job | null;
  stage: JobStage | null;
  /** First event of the job. */
  startedAt: number | null;
  /** Effective work time (without pauses) in ms. */
  workedMs: number;
  /** Last event received. */
  lastEventAt: number | null;
  /** Monotonic global progress. */
  progress: number;
  /** Last speed sample. */
  sampleAt: number | null;
  sampleProgress: number;
  /** Smoothed speed in fraction per ms. */
  rate: number | null;
  samples: number;
  /** Speeds of the current stage (files and bytes per second), smoothed. */
  speedAt: number | null;
  speedDone: number;
  speedBytes: number;
  filesPerSec: number | null;
  bytesPerSec: number | null;
  /** Last remaining time shown (seconds, already rounded) and when it was set. */
  shownSeconds: number | null;
  shownAt: number;
  finished: boolean;
  /** In explicit pause since `pausedAt`. */
  paused: boolean;
  pausedAt: number | null;
  /** Total paused time already closed (ms). */
  pausedMs: number;
}

export function newEta(): EtaState {
  return {
    job: null,
    stage: null,
    startedAt: null,
    workedMs: 0,
    lastEventAt: null,
    progress: 0,
    sampleAt: null,
    sampleProgress: 0,
    rate: null,
    samples: 0,
    speedAt: null,
    speedDone: 0,
    speedBytes: 0,
    filesPerSec: null,
    bytesPerSec: null,
    shownSeconds: null,
    shownAt: 0,
    finished: false,
    paused: false,
    pausedAt: null,
    pausedMs: 0,
  };
}

/** Incorporates an event. A different job resets the state. Mutates and returns `s`. */
export function observe(s: EtaState, p: JobProgress, now: number): EtaState {
  if (s.job !== p.job) Object.assign(s, newEta(), { job: p.job });
  if (s.startedAt === null) {
    s.startedAt = now;
    s.lastEventAt = now;
    s.sampleAt = now;
  }
  const gap = now - (s.lastEventAt ?? now);
  if (p.paused) {
    // Pause: what was done up to here counts; from here the clock stops.
    if (!s.paused) {
      if (gap <= PAUSE_GAP_MS) s.workedMs += gap;
      s.paused = true;
      s.pausedAt = now;
    }
    s.lastEventAt = now;
    s.progress = Math.max(s.progress, Math.min(overallFraction(p), MAX_UNFINISHED));
    return s;
  }
  if (s.paused) {
    // Resume: the gap in pause does not count and the speed is measured from now.
    s.paused = false;
    s.pausedMs += now - (s.pausedAt ?? now);
    s.pausedAt = null;
    s.lastEventAt = now;
    s.sampleAt = now;
    s.sampleProgress = s.progress;
    s.speedAt = null;
  }
  const gap2 = now - (s.lastEventAt ?? now);
  if (gap2 > PAUSE_GAP_MS) {
    // Pause: the stopped time does not count and the next sample starts from here.
    s.sampleAt = now;
    s.sampleProgress = s.progress;
    s.speedAt = null;
  } else {
    s.workedMs += gap2;
  }
  s.lastEventAt = now;

  if (s.stage !== p.stage) {
    s.stage = p.stage;
    s.speedAt = null;
    s.filesPerSec = null;
    s.bytesPerSec = null;
  }
  updateSpeed(s, p, now);

  s.progress = Math.max(s.progress, Math.min(overallFraction(p), MAX_UNFINISHED));

  if (s.sampleAt !== null && now - s.sampleAt >= RATE_INTERVAL_MS) {
    const dt = now - s.sampleAt;
    const inst = (s.progress - s.sampleProgress) / dt;
    s.rate = s.rate === null ? inst : ema(s.rate, inst, dt);
    s.samples += 1;
    s.sampleAt = now;
    s.sampleProgress = s.progress;
  }
  return s;
}

/** Marks the job as finished: 100 % and no remaining time. */
export function finish(s: EtaState): EtaState {
  s.finished = true;
  s.progress = 1;
  return s;
}

function updateSpeed(s: EtaState, p: JobProgress, now: number) {
  if (s.speedAt === null) {
    s.speedAt = now;
    s.speedDone = p.done;
    s.speedBytes = p.bytesDone;
    return;
  }
  const dt = now - s.speedAt;
  if (dt < RATE_INTERVAL_MS) return;
  const files = Math.max(0, p.done - s.speedDone) / (dt / 1000);
  const bytes = Math.max(0, p.bytesDone - s.speedBytes) / (dt / 1000);
  s.filesPerSec = s.filesPerSec === null ? files : ema(s.filesPerSec, files, dt);
  s.bytesPerSec = p.bytesTotal > 0 ? (s.bytesPerSec === null ? bytes : ema(s.bytesPerSec, bytes, dt)) : null;
  s.speedAt = now;
  s.speedDone = p.done;
  s.speedBytes = p.bytesDone;
}

/** Exponential moving average weighted by elapsed time. */
export function ema(prev: number, value: number, dtMs: number): number {
  const alpha = 1 - Math.exp(-dtMs / TAU_MS);
  return prev + alpha * (value - prev);
}

/** Estimated remaining seconds, or null if there is not enough data yet. */
export function remainingSeconds(s: EtaState): number | null {
  if (s.finished) return 0;
  if (s.paused) return null;
  if (s.workedMs < MIN_ELAPSED_MS || s.samples < MIN_SAMPLES) return null;
  if (s.rate === null || s.rate <= 0) return null;
  return (1 - s.progress) / s.rate / 1000;
}

/**
 * Rounding in brackets: under 1 min; exact minutes up to 10; in steps of 5 up to 1 h; in steps of
 * 15 up to 10 h; whole hours after that.
 */
export function roundRemaining(seconds: number): number {
  if (seconds < 60) return 30;
  const min = seconds / 60;
  if (min < 10) return Math.round(min) * 60;
  if (min < 60) return Math.round(min / 5) * 5 * 60;
  if (min < 600) return Math.round(min / 15) * 15 * 60;
  return Math.round(min / 60) * 3600;
}

/** "menos de 1 min", "un minuto", "unos 7 min", "unos 40 min", "unos 2 h 15 min", "unas 11 h". */
export function formatRemaining(seconds: number): string {
  if (seconds < 60) return "menos de 1 min";
  const totalMin = Math.round(seconds / 60);
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  if (h === 0) return m === 1 ? "un minuto" : `unos ${m} min`;
  if (m === 0) return h === 1 ? "una hora" : `unas ${h} h`;
  return `unas ${h} h ${m} min`;
}

/** Minimum relative change to update the displayed text. */
export const SHOW_TOLERANCE = 0.2;

/**
 * Remaining time to display, stable: the bracket is recomputed and the displayed value is only
 * replaced if it differs by more than SHOW_TOLERANCE, or if the previous one was set more than a
 * minute ago (so the count goes down even if the estimate is steady). Mutates `s`.
 */
export function shownRemaining(s: EtaState, now: number): number | null {
  const raw = remainingSeconds(s);
  if (raw === null) return s.finished ? 0 : null;
  const rounded = roundRemaining(raw);
  const prev = s.shownSeconds;
  if (prev === null || Math.abs(rounded - prev) / prev > SHOW_TOLERANCE || now - s.shownAt >= 60_000) {
    s.shownSeconds = rounded;
    s.shownAt = now;
  }
  return s.shownSeconds;
}

export interface EtaView {
  /** Whole percentage 0-100 (100 only when finished). */
  percent: number;
  /** "Calculando…", "Quedan unos 40 min", "Listo". */
  remainingText: string;
  /** Remaining seconds shown (already rounded), or null if there is no estimate yet. */
  remainingSeconds: number | null;
  elapsedText: string;
  filesPerSec: number | null;
  bytesPerSec: number | null;
}

/** View for the interface. Mutates `s` only to stabilize the displayed time. */
export function etaView(s: EtaState, now: number): EtaView {
  const percent = s.finished ? 100 : Math.min(99, Math.floor(s.progress * 100));
  let remainingText: string;
  let remaining: number | null = null;
  if (s.finished) {
    remainingText = "Listo";
    remaining = 0;
  } else if (s.paused) remainingText = "En pausa";
  else {
    remaining = shownRemaining(s, now);
    remainingText = remaining === null ? "Calculando…" : `Quedan ${formatRemaining(remaining)}`;
  }
  const pausedNow = s.paused && s.pausedAt !== null ? Math.max(0, now - s.pausedAt) : 0;
  const elapsed = s.startedAt === null ? 0 : Math.max(0, now - s.startedAt - s.pausedMs - pausedNow);
  return {
    percent,
    remainingText,
    remainingSeconds: remaining,
    elapsedText: formatElapsed(elapsed),
    filesPerSec: s.paused ? null : s.filesPerSec,
    bytesPerSec: s.paused ? null : s.bytesPerSec,
  };
}

/** "45 s", "12 min", "2 h 05 min". */
export function formatElapsed(ms: number): string {
  const sec = Math.max(0, Math.floor(ms / 1000));
  if (sec < 60) return `${sec} s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min} min`;
  return `${Math.floor(min / 60)} h ${String(min % 60).padStart(2, "0")} min`;
}

/** "38,5 archivos/s" or "2,1 archivos/s"; null if there is no data. */
export function formatRate(n: number | null, unit: string): string | null {
  if (n === null || !Number.isFinite(n)) return null;
  const digits = n < 10 ? 1 : 0;
  return `${n.toLocaleString("es", { minimumFractionDigits: digits, maximumFractionDigits: digits })} ${unit}`;
}

/** Trims a long path in the middle keeping the beginning and the file name. */
export function middleEllipsis(text: string, max: number): string {
  if (text.length <= max) return text;
  if (max < 5) return text.slice(0, max);
  const keep = max - 1;
  const tail = Math.ceil(keep * 0.6);
  const head = keep - tail;
  return `${text.slice(0, head)}…${text.slice(text.length - tail)}`;
}

/**
 * The faces process emits no events: its state is queried every few seconds. This
 * turns it into an equivalent progress (null if nothing is pending).
 */
export function facesProgress(s: FacesStatus | null): JobProgress | null {
  if (!s || s.pending <= 0) return null;
  return {
    job: "faces",
    stage: "faces",
    done: s.done,
    total: s.done + s.pending,
    detail: null,
    bytesDone: 0,
    bytesTotal: 0,
  };
}

function clamp01(x: number): number {
  if (!Number.isFinite(x)) return 0;
  return Math.min(1, Math.max(0, x));
}
