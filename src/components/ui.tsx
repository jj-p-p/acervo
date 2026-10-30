// Componentes pequeños reutilizables: diálogo, barra de progreso, estrellas, vacío.

import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon, type IconName } from "./Icon.tsx";
import type { JobProgress } from "../api/types.ts";
import { stageLabel } from "../lib/importFlow.ts";
import { finishText, formatCount } from "../lib/format.ts";
import { currentFile, stageStep } from "../lib/jobs.ts";
import { etaView, formatRate, newEta, observe, type EtaView } from "../lib/eta.ts";

interface DialogProps {
  title: string;
  icon?: IconName;
  wide?: boolean;
  onClose: () => void;
  children: ReactNode;
  footer?: ReactNode;
  /** Mientras es falso, Esc y el clic fuera no cierran (operación en curso). */
  dismissable?: boolean;
}

export function Dialog({ title, icon, wide, onClose, children, footer, dismissable = true }: DialogProps) {
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    const first =
      ref.current?.querySelector<HTMLElement>("[data-autofocus]") ??
      ref.current?.querySelector<HTMLElement>("input, textarea, select, button:not([data-close])");
    first?.focus();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && dismissable) {
        e.stopPropagation();
        onClose();
      }
      if (e.key === "Tab" && ref.current) {
        const items = [...ref.current.querySelectorAll<HTMLElement>("button, input, textarea, select, [tabindex]")].filter(
          (el) => !el.hasAttribute("disabled") && el.tabIndex >= 0,
        );
        if (items.length === 0) return;
        const firstEl = items[0];
        const lastEl = items[items.length - 1];
        if (e.shiftKey && document.activeElement === firstEl) {
          e.preventDefault();
          lastEl.focus();
        } else if (!e.shiftKey && document.activeElement === lastEl) {
          e.preventDefault();
          firstEl.focus();
        }
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      prev?.focus?.();
    };
  }, [onClose, dismissable]);
  return (
    <div
      className="backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget && dismissable) onClose();
      }}
    >
      <div ref={ref} className={`dialog${wide ? " dialog-wide" : ""}`} role="dialog" aria-modal="true" aria-label={title}>
        <div className="dialog-head">
          {icon && <Icon name={icon} size={20} />}
          <h2>{title}</h2>
          <span className="spacer" />
          {dismissable && (
            <button className="btn btn-ghost btn-icon btn-sm" data-close onClick={onClose} aria-label="Cerrar">
              <Icon name="x" />
            </button>
          )}
        </div>
        <div className="dialog-body">{children}</div>
        {footer && <div className="dialog-foot">{footer}</div>}
      </div>
    </div>
  );
}

export function ProgressBar({ ratio, label }: { ratio: number | null; label?: string }) {
  return (
    <div
      className={`progress${ratio === null ? " indeterminate" : ""}`}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={ratio === null ? undefined : Math.round(ratio * 100)}
    >
      <div style={ratio === null ? undefined : { width: `${ratio * 100}%` }} />
    </div>
  );
}

/**
 * Sigue un trabajo y devuelve su porcentaje y tiempo restante. Se refresca cada segundo para
 * que el tiempo transcurrido avance aunque no lleguen eventos.
 */
export function useEta(progress: JobProgress | null): EtaView | null {
  const state = useRef(newEta());
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    // Sin progreso (trabajo nuevo o terminado) se empieza de cero.
    if (progress) observe(state.current, progress, Date.now());
    else state.current = newEta();
  }, [progress]);
  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, []);
  return state.current.startedAt === null ? null : etaView(state.current, Math.max(now, state.current.lastEventAt ?? now));
}

/**
 * Avance de un trabajo: etapa ("Etapa 2 de 5 · …"), porcentaje, tiempo restante y hora de fin,
 * archivo en curso, velocidad y transcurrido. El archivo en curso ocupa una sola línea de
 * altura fija con puntos suspensivos: un nombre largo nunca empuja los controles hacia abajo.
 * A los lectores de pantalla solo se anuncian los cambios de etapa, no cada archivo.
 */
export function JobProgressView({ progress, fallback, mode }: { progress: JobProgress | null; fallback: string; mode?: "copy" | "move" | null }) {
  const eta = useEta(progress);
  const paused = progress?.paused ?? false;
  const label = progress ? stageLabel(progress.stage, mode ?? null) : fallback;
  const step = progress ? stageStep(progress) : null;
  const title = step ? `Etapa ${step.index} de ${step.count} · ${label}` : label;
  const file = progress ? currentFile(progress.detail) : null;
  const finish = eta && eta.percent < 100 && !paused ? finishText(Date.now(), eta.remainingSeconds) : null;
  const speed = [
    formatRate(eta?.filesPerSec ?? null, "archivos/s"),
    formatRate(eta && eta.bytesPerSec !== null ? eta.bytesPerSec / 1e6 : null, "MB/s"),
  ].filter(Boolean);
  return (
    <div className="job-progress">
      <span className="sr-only" aria-live="polite">
        {paused ? `En pausa · ${title}` : title}
      </span>
      <div className="row">
        <span className="job-percent">{eta ? `${eta.percent} %` : "…"}</span>
        <div className="stack" style={{ gap: 2, minWidth: 0 }}>
          <strong className="row" style={{ gap: 6 }}>
            <Icon name={paused ? "pause" : "spinner"} size={14} /> {paused ? `En pausa · ${title}` : title}
          </strong>
          <span className="muted">
            {eta ? eta.remainingText : "Calculando…"}
            {finish && ` · ${finish}`}
          </span>
        </div>
        <span className="spacer" />
        {progress && progress.total > 0 && (
          <span className="muted">
            {formatCount(progress.done)} de {formatCount(progress.total)}
          </span>
        )}
        {progress && progress.total === 0 && progress.done > 0 && <span className="muted">{formatCount(progress.done)}</span>}
      </div>
      <ProgressBar ratio={eta ? eta.percent / 100 : null} label={label} />
      <div className="job-now muted" title={progress?.detail ?? undefined}>
        {file ? `Ahora: ${file}` : "\u00a0"}
      </div>
      <div className="row muted job-meta">
        {speed.length > 0 && <span>{speed.join(" · ")}</span>}
        <span className="spacer" />
        {eta && <span>Transcurrido: {eta.elapsedText}</span>}
      </div>
      <div className="faint job-awake">El equipo no entrará en suspensión mientras trabajo.</div>
    </div>
  );
}

export function Stars({ value, onChange, size = 16 }: { value: number; onChange?: (n: number) => void; size?: number }) {
  return (
    <span className="stars" role={onChange ? "radiogroup" : undefined} aria-label={`Calificación: ${value} de 5`}>
      {[1, 2, 3, 4, 5].map((n) =>
        onChange ? (
          <button
            key={n}
            className={n <= value ? "on" : ""}
            role="radio"
            aria-checked={n === value}
            aria-label={`${n} ${n === 1 ? "estrella" : "estrellas"}`}
            onClick={() => onChange(n)}
          >
            <Icon name={n <= value ? "star-filled" : "star"} size={size} />
          </button>
        ) : (
          <span key={n} className={n <= value ? "on" : ""}>
            <Icon name={n <= value ? "star-filled" : "star"} size={size} />
          </span>
        ),
      )}
    </span>
  );
}

export function Empty({ icon, title, children }: { icon: IconName; title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <Icon name={icon} size={40} />
      <h2>{title}</h2>
      {children}
    </div>
  );
}

export function Notice({ kind = "info", children }: { kind?: "info" | "warn" | "danger" | "ok"; children: ReactNode }) {
  const icon: IconName = kind === "danger" || kind === "warn" ? "alert" : kind === "ok" ? "check" : "info";
  return (
    <div className={`notice${kind === "info" ? "" : ` notice-${kind}`}`} role={kind === "danger" ? "alert" : undefined}>
      <Icon name={icon} />
      <div className="stack" style={{ gap: 4 }}>
        {children}
      </div>
    </div>
  );
}

export function Loading({ label = "Cargando" }: { label?: string }) {
  return (
    <div className="center-fill">
      <div className="row muted">
        <Icon name="spinner" /> {label}
      </div>
    </div>
  );
}

/** Paginador: Anterior · Página N de M · Siguiente. `page` empieza en 0. */
export function Pager({ page, pages, onPage }: { page: number; pages: number; onPage: (p: number) => void }) {
  if (pages <= 1) return null;
  return (
    <span className="pager">
      <button className="btn btn-sm" disabled={page <= 0} onClick={() => onPage(Math.max(0, page - 1))}>
        <Icon name="chevron-left" size={14} /> Anterior
      </button>
      <span className="muted">
        Página {formatCount(page + 1)} de {formatCount(pages)}
      </span>
      <button className="btn btn-sm" disabled={page >= pages - 1} onClick={() => onPage(Math.min(pages - 1, page + 1))}>
        Siguiente <Icon name="chevron-right" size={14} />
      </button>
    </span>
  );
}
