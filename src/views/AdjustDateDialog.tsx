// Ajuste de fecha: desfase de reloj (sumar o restar), fecha fija o la fecha del nombre original
// del archivo, con vista previa.

import { useEffect, useState } from "react";
import type { AdjustPreview, AdjustReport, DateAdjustment, ItemSummary, JobProgress } from "../api/types.ts";
import { trackJob } from "../jobStore.ts";
import { useApp, useCall } from "../context.tsx";
import { Dialog, JobProgressView, Notice } from "../components/ui.tsx";
import { applyAdjustment, countAdjustable, fromDatetimeLocal, libraryStem, offsetSeconds, type Offset } from "../lib/datetime.ts";
import { basename, formatCapture, formatCount, plural } from "../lib/format.ts";

/** Ítems que se consultan al backend para la vista previa de "fecha del nombre". */
const NAME_PREVIEW_LIMIT = 500;
/** Problemas que se listan al terminar. */
const RESULT_SHOWN = 200;

interface Props {
  ids: number[];
  /** Ítems cargados para la vista previa (puede estar vacío en "seleccionar todo"). */
  sample: ItemSummary[];
  /** La vista está filtrada a "Sin fecha" (con "seleccionar todo" no hay muestra). */
  onlyUndated?: boolean;
  onClose: () => void;
  onDone: () => void;
}

export function AdjustDateDialog({ ids, sample, onlyUndated = false, onClose, onDone }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const allUndated = onlyUndated || (sample.length > 0 && sample.every((s) => s.capture === null));
  const [kind, setKind] = useState<"shift" | "set" | "from_name">(allUndated ? "from_name" : "shift");
  const [offset, setOffset] = useState<Offset>({ negative: false, days: 0, hours: 0, minutes: 0, seconds: 0 });
  const [fixed, setFixed] = useState("");
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<AdjustReport | null>(null);
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [namePreview, setNamePreview] = useState<AdjustPreview[] | null>(null);
  const previewIds = ids.slice(0, NAME_PREVIEW_LIMIT).join(",");

  useEffect(() => {
    if (kind !== "from_name") return;
    let alive = true;
    setNamePreview(null);
    const sampleIds = previewIds ? previewIds.split(",").map(Number) : [];
    void backend.itemsAdjustPreview(sampleIds, { kind: "from_name" }).then(
      (p) => alive && setNamePreview(p),
      () => alive && setNamePreview([]),
    );
    return () => {
      alive = false;
    };
  }, [backend, kind, previewIds]);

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

  const named = namePreview ? countAdjustable(namePreview) : null;
  const nothingFromName = named !== null && named.ok === 0 && ids.length <= NAME_PREVIEW_LIMIT;
  const adjustment: DateAdjustment | null =
    kind === "from_name"
      ? { kind: "from_name" }
      : kind === "shift"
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
    const r = await call(() => trackJob("adjust", backend.itemsAdjustDate(ids, adjustment)));
    setBusy(false);
    setProgress(null);
    if (!r) return;
    // Con problemas, el resultado se muestra en el mismo diálogo antes de cerrar.
    if (r.problems.length) setResult(r);
    else onDone();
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

  if (result) {
    return (
      <Dialog
        title="Resultado del ajuste de fecha"
        icon="clock"
        wide
        onClose={onDone}
        footer={
          <button className="btn btn-primary" onClick={onDone}>
            Cerrar
          </button>
        }
      >
        <div className="stack">
          <Notice kind="warn">
            <strong>
              {plural(result.renamed, "elemento ajustado", "elementos ajustados")};{" "}
              {plural(result.problems.length, "no se pudo ajustar", "no se pudieron ajustar")}.
            </strong>
            <span>Los que no se pudieron ajustar conservan su fecha y su nombre.</span>
          </Notice>
          <table className="rows">
            <tbody>
              {result.problems.slice(0, RESULT_SHOWN).map((p) => (
                <tr key={p.path}>
                  <td className="mono ellipsis selectable" title={p.path}>
                    {p.path}
                  </td>
                  <td className="selectable">{p.error}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {result.problems.length > RESULT_SHOWN && (
            <span className="muted">y {formatCount(result.problems.length - RESULT_SHOWN)} más.</span>
          )}
        </div>
      </Dialog>
    );
  }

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
          <button className="btn btn-primary" onClick={() => void apply()} disabled={busy || !adjustment || (kind === "from_name" && nothingFromName)}>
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
          <button aria-pressed={kind === "from_name"} onClick={() => setKind("from_name")}>
            Usar la fecha del nombre del archivo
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
        ) : kind === "from_name" ? (
          <>
            <p className="muted">
              Toma la fecha del nombre original de cada archivo, como en IMG_20190312_184207 o IMG-20201120-WA0015. Si
              el nombre trae solo el día, queda a las 00:00:00 y los del mismo día se numeran en el orden de su nombre.
              Los que no traen una fecha válida no se tocan.
            </p>
            {named === null ? (
              <p className="faint">Revisando los nombres…</p>
            ) : (
              <Notice kind={named.ok === 0 ? "warn" : undefined}>
                {ids.length > NAME_PREVIEW_LIMIT ? `De los primeros ${formatCount(namePreview!.length)}, ` : ""}
                {plural(named.ok, "elemento tiene", "elementos tienen")} fecha en el nombre
                {named.failed > 0 ? `; ${formatCount(named.failed)} no (quedan como están)` : ""}.
              </Notice>
            )}
            {namePreview && namePreview.length > 0 && (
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
                    {namePreview.slice(0, 6).map((p) => (
                      <tr key={p.id}>
                        <td className="ellipsis">{basename(p.relPath)}</td>
                        <td>{formatCapture(p.current)}</td>
                        <td>{p.newCapture ? formatCapture(p.newCapture) : <span className="faint">no cambia</span>}</td>
                        <td className="mono ellipsis">{p.newCapture ? `${libraryStem(p.newCapture)}…` : "—"}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                {ids.length > 6 && <p className="faint">y {plural(ids.length - 6, "más", "más")}.</p>}
              </div>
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

        {preview.length > 0 && adjustment && adjustment.kind !== "from_name" && (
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
