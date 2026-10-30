// Porcentaje global y tiempo restante de un trabajo largo, a partir de los eventos
// `job-progress`. Lógica pura: el reloj se inyecta (milisegundos) para poder probarla.
//
// Avance global: cada trabajo se divide en etapas con un peso (suman 100). Dentro de la etapa
// el avance se mide por bytes si el backend los informa (`bytesTotal > 0`), que es lo justo
// cuando conviven fotos de 8 MB y videos de 4 GB; si no, por cantidad. El valor mostrado
// nunca retrocede y nunca llega a 100 % antes de que el trabajo termine.
//
// Tiempo restante: velocidad del avance global suavizada con una media móvil exponencial
// en el tiempo (constante TAU_MS), muestreada como mucho una vez por RATE_INTERVAL_MS para
// que una ráfaga de eventos no domine. Un hueco sin eventos mayor que PAUSE_GAP_MS se trata
// como pausa: no cuenta como tiempo de trabajo ni hunde la velocidad. No se estima hasta tener
// MIN_ELAPSED_MS de trabajo y MIN_SAMPLES muestras. El texto mostrado se redondea por tramos
// y solo cambia si la estimación se aleja lo suficiente, para que no salte a cada evento.
//
// Pausa explícita (ADR-0017): un evento con `paused` congela la estimación. El tiempo en pausa
// no cuenta como trabajo ni como transcurrido, y al reanudar la velocidad se vuelve a medir
// desde ese momento, sin el hueco.

import type { FacesStatus, JobProgress, JobStage } from "../api/types.ts";

type Job = JobProgress["job"];

/**
 * Pesos por etapa (en el orden en que ocurren). El análisis gasta casi todo el tiempo en leer y
 * hashear cada archivo completo; el escaneo solo lista carpetas; la comparación byte a byte
 * relee solo los candidatos a duplicado; parecidas y plan son cálculo en memoria.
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
  // Preparar y eliminar son comandos separados: cada corrida tiene una sola etapa.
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
/** Tope del avance mostrado mientras el trabajo no terminó. */
export const MAX_UNFINISHED = 0.99;

/** Avance 0-1 dentro de la etapa, o null si todavía no hay total. */
export function stageFraction(p: JobProgress): number | null {
  if (p.bytesTotal > 0) return clamp01(p.bytesDone / p.bytesTotal);
  if (p.total > 0) return clamp01(p.done / p.total);
  return null;
}

/** Avance global 0-1 del trabajo según las etapas y sus pesos (sin monotonía ni tope). */
export function overallFraction(p: JobProgress): number {
  const stages = JOB_STAGES[p.job] ?? [];
  const idx = stages.findIndex((s) => s.stage === p.stage);
  const frac = stageFraction(p) ?? 0;
  if (idx < 0) return frac; // trabajo de una sola etapa o etapa no prevista
  const total = stages.reduce((a, s) => a + s.weight, 0);
  const before = stages.slice(0, idx).reduce((a, s) => a + s.weight, 0);
  return clamp01((before + stages[idx].weight * frac) / total);
}

export interface EtaState {
  job: Job | null;
  stage: JobStage | null;
  /** Primer evento del trabajo. */
  startedAt: number | null;
  /** Tiempo de trabajo efectivo (sin pausas) en ms. */
  workedMs: number;
  /** Último evento recibido. */
  lastEventAt: number | null;
  /** Avance global monótono. */
  progress: number;
  /** Última muestra de velocidad. */
  sampleAt: number | null;
  sampleProgress: number;
  /** Velocidad suavizada en fracción por ms. */
  rate: number | null;
  samples: number;
  /** Velocidades de la etapa actual (archivos y bytes por segundo), suavizadas. */
  speedAt: number | null;
  speedDone: number;
  speedBytes: number;
  filesPerSec: number | null;
  bytesPerSec: number | null;
  /** Último tiempo restante mostrado (segundos, ya redondeado) y cuándo se fijó. */
  shownSeconds: number | null;
  shownAt: number;
  finished: boolean;
  /** En pausa explícita desde `pausedAt`. */
  paused: boolean;
  pausedAt: number | null;
  /** Tiempo total en pausa ya cerrado (ms). */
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

/** Incorpora un evento. Un trabajo distinto reinicia el estado. Muta y devuelve `s`. */
export function observe(s: EtaState, p: JobProgress, now: number): EtaState {
  if (s.job !== p.job) Object.assign(s, newEta(), { job: p.job });
  if (s.startedAt === null) {
    s.startedAt = now;
    s.lastEventAt = now;
    s.sampleAt = now;
  }
  const gap = now - (s.lastEventAt ?? now);
  if (p.paused) {
    // Pausa: lo hecho hasta aquí cuenta; desde aquí el reloj se detiene.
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
    // Reanudar: el hueco en pausa no cuenta y la velocidad se mide desde ahora.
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
    // Pausa: el tiempo detenido no cuenta y la próxima muestra parte de aquí.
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

/** Marca el trabajo como terminado: 100 % y sin tiempo restante. */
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

/** Media móvil exponencial con peso según el tiempo transcurrido. */
export function ema(prev: number, value: number, dtMs: number): number {
  const alpha = 1 - Math.exp(-dtMs / TAU_MS);
  return prev + alpha * (value - prev);
}

/** Segundos restantes estimados, o null si todavía no hay datos suficientes. */
export function remainingSeconds(s: EtaState): number | null {
  if (s.finished) return 0;
  if (s.paused) return null;
  if (s.workedMs < MIN_ELAPSED_MS || s.samples < MIN_SAMPLES) return null;
  if (s.rate === null || s.rate <= 0) return null;
  return (1 - s.progress) / s.rate / 1000;
}

/**
 * Redondeo por tramos: menos de 1 min; minutos exactos hasta 10; de 5 en 5 hasta 1 h; de 15
 * en 15 hasta 10 h; horas enteras después.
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

/** Cambio relativo mínimo para actualizar el texto mostrado. */
export const SHOW_TOLERANCE = 0.2;

/**
 * Tiempo restante a mostrar, estable: se recalcula el tramo y solo se reemplaza el valor
 * mostrado si difiere en más de SHOW_TOLERANCE, o si el anterior se fijó hace más de un
 * minuto (para que el conteo baje aunque la estimación sea pareja). Muta `s`.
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
  /** Porcentaje entero 0-100 (100 solo al terminar). */
  percent: number;
  /** "Calculando…", "Quedan unos 40 min", "Listo". */
  remainingText: string;
  /** Segundos restantes mostrados (ya redondeados), o null si todavía no hay estimación. */
  remainingSeconds: number | null;
  elapsedText: string;
  filesPerSec: number | null;
  bytesPerSec: number | null;
}

/** Vista para la interfaz. Muta `s` solo para estabilizar el tiempo mostrado. */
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

/** "38,5 archivos/s" o "2,1 archivos/s"; null si no hay dato. */
export function formatRate(n: number | null, unit: string): string | null {
  if (n === null || !Number.isFinite(n)) return null;
  const digits = n < 10 ? 1 : 0;
  return `${n.toLocaleString("es", { minimumFractionDigits: digits, maximumFractionDigits: digits })} ${unit}`;
}

/** Recorta una ruta larga por el medio conservando el principio y el nombre del archivo. */
export function middleEllipsis(text: string, max: number): string {
  if (text.length <= max) return text;
  if (max < 5) return text.slice(0, max);
  const keep = max - 1;
  const tail = Math.ceil(keep * 0.6);
  const head = keep - tail;
  return `${text.slice(0, head)}…${text.slice(text.length - tail)}`;
}

/**
 * El proceso de caras no emite eventos: su estado se consulta cada pocos segundos. Esto lo
 * convierte en un avance equivalente (null si no queda nada pendiente).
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
