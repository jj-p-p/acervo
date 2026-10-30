// Controles y registro de un trabajo largo (ADR-0017): Pausar/Reanudar junto a Cancelar, y el
// panel "Registro" con lo que el trabajo va haciendo.

import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { JobProgress, LogLine } from "../api/types.ts";
import { useApp, useCall } from "../context.tsx";
import { appendCapped, formatLogTime, shouldStickToBottom, visibleLines } from "../lib/activityLog.ts";
import { cancelCopy, needsCancelConfirm } from "../lib/jobs.ts";
import { useJobs } from "../jobStore.ts";
import { Icon } from "./Icon.tsx";
import { Dialog } from "./ui.tsx";

/**
 * Pausar/Reanudar y Cancelar. `paused` viene del último avance (el backend lo vuelve a emitir
 * al pausar); mientras llega, se muestra el estado pedido. Tras un minuto de trabajo, Cancelar
 * pide confirmación explicando qué queda hecho; el foco queda en "Seguir trabajando".
 */
export function JobControls({ progress, onCancel, cancelLabel = "Cancelar" }: { progress: JobProgress | null; onCancel: () => void; cancelLabel?: string }) {
  const { backend } = useApp();
  const call = useCall();
  const [requested, setRequested] = useState<boolean | null>(null);
  const reported = progress?.paused ?? false;
  // Cuando el backend confirma el estado pedido, manda de nuevo lo que informa.
  useEffect(() => {
    if (requested !== null && requested === reported) setRequested(null);
  }, [requested, reported]);
  const paused = requested ?? reported;
  const { running } = useJobs();
  const [asking, setAsking] = useState(false);
  const copy = cancelCopy(progress ?? { job: running?.job ?? "execute", stage: "execute" });
  const askCancel = () => {
    if (needsCancelConfirm(running ? Date.now() - running.startedAt : null)) setAsking(true);
    else onCancel();
  };
  const toggle = async () => {
    const next = !paused;
    setRequested(next);
    const ok = await call(() => (next ? backend.jobPause() : backend.jobResume()));
    if (ok === undefined) setRequested(null);
  };
  return (
    <div className="row" style={{ gap: 8 }}>
      <button className="btn" onClick={() => void toggle()} aria-pressed={paused}>
        <Icon name={paused ? "play" : "pause"} size={14} /> {paused ? "Reanudar" : "Pausar"}
      </button>
      <button className="btn btn-ghost job-cancel" onClick={askCancel}>
        {cancelLabel}
      </button>
      {paused && <span className="muted">El archivo en curso termina y se verifica antes de detenerse.</span>}
      {asking && (
        <Dialog
          title={copy.title}
          icon="alert"
          onClose={() => setAsking(false)}
          footer={
            <>
              <button
                className="btn"
                onClick={() => {
                  setAsking(false);
                  onCancel();
                }}
              >
                Cancelar
              </button>
              <button className="btn btn-primary" data-autofocus onClick={() => setAsking(false)}>
                Seguir trabajando
              </button>
            </>
          }
        >
          <p>{copy.text}</p>
        </Dialog>
      )}
    </div>
  );
}

/**
 * Suscripción al registro de actividad de los trabajos indicados. Conviene llamarlo en la vista
 * que lanza el trabajo (siempre montada) para no perder las primeras líneas; `clear` lo vacía
 * al empezar un trabajo nuevo.
 */
export function useActivityLog(jobs: JobProgress["job"][]): { lines: LogLine[]; clear: () => void } {
  const { backend } = useApp();
  const [lines, setLines] = useState<LogLine[]>([]);
  const key = jobs.join(",");
  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    const wanted = new Set(key.split(","));
    void backend
      .onLog((b) => {
        if (wanted.has(b.job)) setLines((prev) => appendCapped(prev, b.lines));
      })
      .then((u) => {
        if (alive) off = u;
        else u();
      });
    return () => {
      alive = false;
      off?.();
    };
  }, [backend, key]);
  return { lines, clear: () => setLines([]) };
}

/** Panel plegable "Registro": lo más nuevo al final, sigue el final salvo que subas a leer. */
export function ActivityLog({ lines }: { lines: LogLine[] }) {
  const { backend } = useApp();
  const call = useCall();
  const [onlyProblems, setOnlyProblems] = useState(false);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const stick = useRef(true);

  const shown = visibleLines(lines, onlyProblems);
  const problems = lines.filter((l) => l.level !== "info").length;

  useLayoutEffect(() => {
    const el = box.current;
    if (el && open && stick.current) el.scrollTop = el.scrollHeight;
  }, [shown, open]);

  return (
    <details className="card activity-log" open={open} onToggle={(e) => setOpen((e.target as HTMLDetailsElement).open)}>
      <summary>
        <strong>Registro</strong>{" "}
        <span className="muted">
          ({lines.length} {lines.length === 1 ? "línea" : "líneas"}
          {problems > 0 ? `, ${problems} con avisos o errores` : ""})
        </span>
      </summary>
      <div className="row wrap" style={{ gap: 12, margin: "8px 0" }}>
        <label className="row" style={{ gap: 6 }}>
          <input type="checkbox" checked={onlyProblems} onChange={(e) => setOnlyProblems(e.target.checked)} /> Solo errores y avisos
        </label>
        <span className="spacer" />
        <button className="btn btn-sm" onClick={() => void call(() => backend.logsOpenFolder())}>
          <Icon name="folder" size={14} /> Abrir carpeta de registros
        </button>
      </div>
      <div
        ref={box}
        className="activity-lines mono selectable"
        role="log"
        aria-live="off"
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = shouldStickToBottom(el.scrollTop, el.clientHeight, el.scrollHeight);
        }}
      >
        {shown.length === 0 ? (
          <div className="faint">{onlyProblems ? "Sin errores ni avisos por ahora." : "Todavía no hay actividad."}</div>
        ) : (
          shown.map((l, i) => (
            <div key={`${l.t}-${i}`} className={`log-line log-${l.level}`}>
              <span className="faint">{formatLogTime(l.t)}</span> {l.level === "error" && <Icon name="alert" size={12} />} {l.text}
            </div>
          ))
        )}
      </div>
    </details>
  );
}
