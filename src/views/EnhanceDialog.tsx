// Mejorar la calidad de videos (ADR-0022): opciones, qué se hará con cada video (desentrelazar,
// superresolución RTX o no, tamaño de salida, tamaño estimado) y el trabajo con su avance, pausa,
// cancelación y registro. Cada resultado queda como versión "mejorada" de su original.

import { useEffect, useState } from "react";
import type { EnhanceDenoise, EnhanceOptions, EnhancePreview, EnhanceReport, EnhanceSize, JobProgress } from "../api/types.ts";
import { useApp, useCall } from "../context.tsx";
import { Dialog, JobProgressView, Notice } from "../components/ui.tsx";
import { ActivityLog, JobControls, useActivityLog } from "../components/JobPanel.tsx";
import { capsText, DEFAULT_OPTIONS, planText, previewTotals, reportSummary, SIZE_LABELS } from "../lib/enhance.ts";
import { formatBytes, formatCount, plural } from "../lib/format.ts";

/** Videos que se revisan para la vista previa (cada uno se abre para sondearlo). */
const PREVIEW_LIMIT = 40;
/** Filas de la vista previa que se muestran. */
const SHOWN = 8;

interface Props {
  ids: number[];
  onClose: () => void;
  /** Al cerrar después de mejorar (con el resultado). */
  onDone: (report: EnhanceReport) => void;
}

export function EnhanceDialog({ ids, onClose, onDone }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const [options, setOptions] = useState<EnhanceOptions>(DEFAULT_OPTIONS);
  const [preview, setPreview] = useState<EnhancePreview | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [report, setReport] = useState<EnhanceReport | null>(null);
  const activity = useActivityLog(["enhance"]);
  const previewIds = ids.slice(0, PREVIEW_LIMIT).join(",");
  const optionsKey = JSON.stringify(options);

  useEffect(() => {
    let alive = true;
    setPreview(null);
    setPreviewError(null);
    const sample = previewIds.split(",").map(Number);
    void backend.videoEnhancePreview(sample, JSON.parse(optionsKey) as EnhanceOptions).then(
      (p) => alive && setPreview(p),
      (e) => alive && setPreviewError(String(e)),
    );
    return () => {
      alive = false;
    };
  }, [backend, previewIds, optionsKey]);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void backend.onProgress((p) => p.job === "enhance" && setProgress(p)).then((u) => (alive ? (off = u) : u()));
    return () => {
      alive = false;
      off?.();
    };
  }, [backend]);

  const caps = preview?.caps ?? null;
  const totals = preview ? previewTotals(preview) : null;
  const canSuper = !!caps && (caps.rtxVsr || caps.intelVsr);
  const set = (patch: Partial<EnhanceOptions>) => setOptions((o) => ({ ...o, ...patch }));

  const start = async () => {
    setBusy(true);
    setProgress(null);
    activity.clear();
    const r = await call(() => backend.videoEnhance(ids, options));
    setBusy(false);
    setProgress(null);
    if (r) setReport(r);
  };

  const close = () => (report ? onDone(report) : onClose());
  const summary = report ? reportSummary(report) : null;
  const shown = preview?.items.slice(0, SHOWN) ?? [];

  return (
    <Dialog
      title={`Mejorar calidad de ${plural(ids.length, "video", "videos")}`}
      icon="sparkle"
      wide
      onClose={close}
      dismissable={!busy}
      footer={
        report ? (
          <button className="btn btn-primary" onClick={close}>
            Cerrar
          </button>
        ) : (
          <>
            <button className="btn" onClick={onClose} disabled={busy}>
              Cancelar
            </button>
            <button
              className="btn btn-primary"
              onClick={() => void start()}
              disabled={busy || !caps?.videoProcessor || (totals !== null && totals.ready === 0)}
            >
              {busy ? "Mejorando…" : `Mejorar ${plural(ids.length, "video", "videos")}`}
            </button>
          </>
        )
      }
    >
      <div className="stack">
        {!report && !busy && (
          <>
            <p className="muted">
              Crea una versión nueva de cada video con mejor calidad: desentrelaza los videos de cámaras de cinta y AVCHD,
              reduce el ruido y los agranda con la superresolución de la GPU si está disponible. El original no se modifica.
            </p>
            <div className="stack" style={{ gap: 10 }}>
              <div className="row wrap" style={{ gap: 10 }}>
                <span className="muted" style={{ width: 130 }}>
                  Tamaño de salida
                </span>
                <div className="seg" role="group" aria-label="Tamaño de salida">
                  {(["double", "hd1080", "uhd2160"] as EnhanceSize[]).map((s) => (
                    <button key={s} aria-pressed={options.size === s} onClick={() => set({ size: s })}>
                      {SIZE_LABELS[s]}
                    </button>
                  ))}
                </div>
              </div>
              <div className="row wrap" style={{ gap: 10 }}>
                <span className="muted" style={{ width: 130 }}>
                  Reducir ruido
                </span>
                <div className="seg" role="group" aria-label="Reducir ruido">
                  {(
                    [
                      ["off", "No"],
                      ["low", "Suave"],
                      ["high", "Fuerte"],
                    ] as [EnhanceDenoise, string][]
                  ).map(([d, label]) => (
                    <button key={d} aria-pressed={options.denoise === d} onClick={() => set({ denoise: d })} disabled={!!caps && !caps.denoise}>
                      {label}
                    </button>
                  ))}
                </div>
              </div>
              <div className="row wrap" style={{ gap: 10 }}>
                <span className="muted" style={{ width: 130 }}>
                  Formato
                </span>
                <div className="seg" role="group" aria-label="Formato">
                  <button aria-pressed={options.codec === "h264"} onClick={() => set({ codec: "h264" })}>
                    H.264 (se ve en todas partes)
                  </button>
                  <button aria-pressed={options.codec === "hevc"} onClick={() => set({ codec: "hevc" })} disabled={!!caps && !caps.hevcEncoder}>
                    HEVC (ocupa menos)
                  </button>
                </div>
              </div>
              <label className="row" style={{ gap: 6 }}>
                <input type="checkbox" checked={options.deinterlace} onChange={(e) => set({ deinterlace: e.target.checked })} />
                Desentrelazar los videos entrelazados
              </label>
              <label className="row" style={{ gap: 6 }}>
                <input
                  type="checkbox"
                  checked={options.superResolution && canSuper}
                  disabled={!canSuper}
                  onChange={(e) => set({ superResolution: e.target.checked })}
                />
                Usar la superresolución de la GPU (RTX de NVIDIA o Intel)
              </label>
            </div>
          </>
        )}

        {caps && !report && <Notice kind={capsText(caps).kind}>{capsText(caps).text}</Notice>}
        {previewError && <Notice kind="danger">{previewError}</Notice>}

        {!report && !busy && (
          <div>
            <div className="section-title">Qué se hará</div>
            {!preview ? (
              <p className="faint">Revisando los videos…</p>
            ) : (
              <>
                <table className="rows">
                  <thead>
                    <tr>
                      <th>Video</th>
                      <th>Mejora</th>
                    </tr>
                  </thead>
                  <tbody>
                    {shown.map((it) => (
                      <tr key={it.id}>
                        <td className="ellipsis" title={it.name}>
                          {it.name}
                        </td>
                        <td>
                          {it.plan ? (
                            <div className="stack" style={{ gap: 2 }}>
                              <span>{planText(it.plan)}</span>
                              {it.plan.notes.map((n) => (
                                <span key={n} className="faint">
                                  {n}
                                </span>
                              ))}
                            </div>
                          ) : (
                            <span className="faint">No se puede: {it.error}</span>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                {preview.items.length > shown.length && <p className="faint">y {plural(preview.items.length - shown.length, "más", "más")}.</p>}
                {totals && (
                  <p className="muted">
                    {ids.length > PREVIEW_LIMIT ? `De los primeros ${formatCount(PREVIEW_LIMIT)}: ` : ""}
                    {plural(totals.ready, "video se puede mejorar", "videos se pueden mejorar")}
                    {totals.failed > 0 ? `, ${formatCount(totals.failed)} no` : ""}; ocuparán unos {formatBytes(totals.estimatedBytes)} en la
                    biblioteca.
                  </p>
                )}
              </>
            )}
          </div>
        )}

        {busy && (
          <>
            <JobProgressView progress={progress} fallback="Preparando la GPU" />
            <JobControls progress={progress} onCancel={() => void call(() => backend.importCancel())} />
          </>
        )}

        {summary && (
          <Notice kind={summary.kind}>
            <strong>{summary.title}</strong>
            {summary.lines.map((l) => (
              <span key={l} className="selectable">
                {l}
              </span>
            ))}
          </Notice>
        )}

        {(busy || activity.lines.length > 0) && <ActivityLog lines={activity.lines} />}

        {!report && (
          <Notice>
            Los videos se mejoran de a uno; puede tardar varios minutos por video. Pausar detiene el trabajo al terminar el video en
            curso. Cada versión mejorada queda junto a su original (con "(mejorada)" en el nombre) y puedes deshacerlo desde el
            Historial.
          </Notice>
        )}
      </div>
    </Dialog>
  );
}
