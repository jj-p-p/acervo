// Ajuste de fecha: desfase de reloj (sumar o restar) o fecha fija, con vista previa.

import { useEffect, useState } from "react";
import type { DateAdjustment, ItemSummary, JobProgress } from "../api/types.ts";
import { useApp, useCall } from "../context.tsx";
import { Dialog, JobProgressView, Notice } from "../components/ui.tsx";
import { applyAdjustment, fromDatetimeLocal, libraryStem, offsetSeconds, type Offset } from "../lib/datetime.ts";
import { formatCapture, plural } from "../lib/format.ts";

interface Props {
  ids: number[];
  /** Ítems cargados para la vista previa (puede estar vacío en "seleccionar todo"). */
  sample: ItemSummary[];
  onClose: () => void;
  onDone: () => void;
}

export function AdjustDateDialog({ ids, sample, onClose, onDone }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const allUndated = sample.length > 0 && sample.every((s) => s.capture === null);
  const [kind, setKind] = useState<"shift" | "set">(allUndated ? "set" : "shift");
  const [offset, setOffset] = useState<Offset>({ negative: false, days: 0, hours: 0, minutes: 0, seconds: 0 });
  const [fixed, setFixed] = useState("");
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<JobProgress | null>(null);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void backend
      .onProgress((p) => p.job === "adjust" && setProgress(p))
      .then((u) => (alive ? (off = u) : u()));
    return () => {
      alive = false;
      off?.();
    };
  }, [backend]);

  const adjustment: DateAdjustment | null =
    kind === "shift"
      ? offsetSeconds(offset) !== 0
        ? { kind: "shift", seconds: offsetSeconds(offset) }
        : null
      : fromDatetimeLocal(fixed)
        ? { kind: "set", date: fromDatetimeLocal(fixed)! }
        : null;

  const preview = sample.slice(0, 6);
  const undatedInSample = sample.filter((s) => s.capture === null).length;

  const apply = async () => {
    if (!adjustment) return;
    setProgress(null);
    setBusy(true);
    const r = await call(() => backend.itemsAdjustDate(ids, adjustment));
    setBusy(false);
    setProgress(null);
    if (!r) return;
    if (r.problems.length) {
      window.alert(
        `Se ajustaron ${r.renamed}. No se pudieron ajustar ${r.problems.length}:\n\n` +
          r.problems.slice(0, 10).map((p) => `${p.path}: ${p.error}`).join("\n"),
      );
    }
    onDone();
  };

  const num = (key: keyof Omit<Offset, "negative">, label: string, max: number) => (
    <label className="stack" style={{ gap: 4 }}>
      <span className="muted" style={{ fontSize: 12.5 }}>
        {label}
      </span>
      <input
        className="field"
        type="number"
        min={0}
        max={max}
        style={{ width: 86 }}
        value={offset[key]}
        onChange={(e) => setOffset({ ...offset, [key]: Math.max(0, Math.min(max, Math.trunc(Number(e.target.value) || 0))) })}
      />
    </label>
  );

  return (
    <Dialog
      title={`Ajustar fecha de ${plural(ids.length, "elemento", "elementos")}`}
      icon="clock"
      wide
      onClose={onClose}
      dismissable={!busy}
      footer={
        <>
          <button className="btn" onClick={onClose} disabled={busy}>
            Cancelar
          </button>
          <button className="btn btn-primary" onClick={() => void apply()} disabled={busy || !adjustment}>
            {busy ? "Ajustando…" : "Ajustar y renombrar"}
          </button>
        </>
      }
    >
      <div className="stack">
        <div className="seg" role="group" aria-label="Tipo de ajuste">
          <button aria-pressed={kind === "shift"} onClick={() => setKind("shift")}>
            Corregir el reloj (desfase)
          </button>
          <button aria-pressed={kind === "set"} onClick={() => setKind("set")}>
            Poner una fecha fija
          </button>
        </div>

        {kind === "shift" ? (
          <>
            <p className="muted">
              Útil cuando la cámara tenía mal la hora: se suma o se resta lo mismo a todas, conservando el orden.
            </p>
            <div className="row wrap" style={{ alignItems: "flex-end" }}>
              <div className="seg" role="group" aria-label="Sentido">
                <button aria-pressed={!offset.negative} onClick={() => setOffset({ ...offset, negative: false })}>
                  Sumar
                </button>
                <button aria-pressed={offset.negative} onClick={() => setOffset({ ...offset, negative: true })}>
                  Restar
                </button>
              </div>
              {num("days", "Días", 36500)}
              {num("hours", "Horas", 23)}
              {num("minutes", "Minutos", 59)}
              {num("seconds", "Segundos", 59)}
            </div>
            {undatedInSample > 0 && (
              <Notice kind="warn">
                {plural(undatedInSample, "elemento no tiene", "elementos no tienen")} fecha: un desfase no les aplica. Usa una fecha fija para
                ellos.
              </Notice>
            )}
          </>
        ) : (
          <>
            <p className="muted">Todas quedan con la misma fecha y hora. Lo normal es usarlo con fotos sin fecha.</p>
            <input
              className="field"
              type="datetime-local"
              step={1}
              aria-label="Fecha y hora"
              value={fixed}
              onChange={(e) => setFixed(e.target.value)}
              style={{ width: 240 }}
            />
          </>
        )}

        {preview.length > 0 && adjustment && (
          <div>
            <div className="section-title">Vista previa</div>
            <table className="rows">
              <thead>
                <tr>
                  <th>Archivo</th>
                  <th>Fecha actual</th>
                  <th>Fecha nueva</th>
                  <th>Nombre nuevo</th>
                </tr>
              </thead>
              <tbody>
                {preview.map((s) => {
                  const next = applyAdjustment(s.capture, adjustment);
                  return (
                    <tr key={s.id}>
                      <td className="ellipsis">{s.name}</td>
                      <td>{formatCapture(s.capture)}</td>
                      <td>{next ? formatCapture(next) : <span className="faint">no cambia</span>}</td>
                      <td className="mono ellipsis">{next ? `${libraryStem(next)}…` : "—"}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
            {ids.length > preview.length && <p className="faint">y {plural(ids.length - preview.length, "más", "más")}.</p>}
          </div>
        )}
        {busy && <JobProgressView progress={progress} fallback="Ajustando fechas" />}
        <Notice>
          Se renombran los archivos de la biblioteca con sus compañeros y se anota la fecha en su .xmp. El original
          nunca se modifica y puedes deshacerlo desde el Historial.
        </Notice>
      </div>
    </Dialog>
  );
}
