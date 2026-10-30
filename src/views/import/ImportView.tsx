// Asistente de importación: elegir carpetas y modo, analizar, revisar el plan, ejecutar e
// informar. El estado vive en `lib/importFlow.ts`.

import { useEffect, useReducer, useState } from "react";
import type { ImportMode } from "../../api/types.ts";
import type { ReleaseTarget } from "../HistoryView.tsx";
import { trackJob } from "../../jobStore.ts";
import { errorText, useApp, useCall } from "../../context.tsx";
import { Icon } from "../../components/Icon.tsx";
import { Dialog, JobProgressView, Notice } from "../../components/ui.tsx";
import { ActivityLog, JobControls, useActivityLog } from "../../components/JobPanel.tsx";
import {
  INITIAL_IMPORT,
  PENDING_ANALYSIS_KEY,
  importReducer,
  parsePendingAnalysis,
  type PendingAnalysis,
  type Step,
} from "../../lib/importFlow.ts";
import { basename, batchTitle, formatBytes, formatCount, plural } from "../../lib/format.ts";

/** Lee el análisis sin terminar guardado (sin almacenamiento disponible, no hay nada). */
function loadPending(): PendingAnalysis | null {
  try {
    return parsePendingAnalysis(window.localStorage.getItem(PENDING_ANALYSIS_KEY));
  } catch {
    return null;
  }
}

function savePending(p: PendingAnalysis | null) {
  try {
    if (p) window.localStorage.setItem(PENDING_ANALYSIS_KEY, JSON.stringify(p));
    else window.localStorage.removeItem(PENDING_ANALYSIS_KEY);
  } catch {
    // Sin almacenamiento solo se pierde la sugerencia de continuar.
  }
}
import { PlanReview } from "./PlanReview.tsx";

const STEPS: { step: Step; label: string }[] = [
  { step: "select", label: "Origen" },
  { step: "analyzing", label: "Análisis" },
  { step: "review", label: "Revisión" },
  { step: "executing", label: "Importación" },
  { step: "report", label: "Informe" },
];

interface Props {
  onChanged(): void;
  onRelease(target: ReleaseTarget): void;
  onDone(): void;
}

export function ImportView({ onChanged, onRelease, onDone }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const [s, dispatch] = useReducer(importReducer, INITIAL_IMPORT);
  const [undoing, setUndoing] = useState(false);
  const [confirmUndo, setConfirmUndo] = useState(false);
  const activity = useActivityLog(["analyze", "execute"]);
  // Análisis empezado en otra sesión y todavía no importado ni descartado.
  const [pending, setPending] = useState<PendingAnalysis | null>(() => loadPending());

  // Al montar (también tras recargar la pantalla o tras un error de la vista), retoma lo que
  // el backend tenga: un análisis o una importación en curso, o un plan en revisión. Mientras
  // el trabajo retomado sigue, se consulta cada tanto hasta que termine (ADR-0024).
  useEffect(() => {
    let alive = true;
    let timer: number | undefined;
    const sync = async (polling: boolean) => {
      const st = await backend.appState().catch(() => null);
      if (!alive || !st) return;
      const job = st.busyJob && (st.busyJob.job === "analyze" || st.busyJob.job === "execute") ? st.busyJob : null;
      if (job) {
        dispatch({ type: "resumeJob", progress: job });
        timer = window.setTimeout(() => void sync(true), 1500);
        return;
      }
      if (st.hasSession) {
        const plan = await backend.importPlanView().catch(() => null);
        if (alive && plan) dispatch({ type: "restorePlan", plan });
        return;
      }
      if (polling) {
        dispatch({ type: "resumedEnded" });
        onChanged();
      }
    };
    void sync(false);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
    // Solo al montar: el resto del flujo lo llevan las acciones del usuario.
  }, [backend]);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void backend
      .onProgress((p) => {
        if (p.job === "analyze" || p.job === "execute") dispatch({ type: "progress", progress: p });
      })
      .then((u) => {
        if (alive) off = u;
        else u();
      });
    return () => {
      alive = false;
      off?.();
    };
  }, [backend]);

  const addFolders = async () => {
    const paths = await call(() => backend.pickFolders("Elige las carpetas o discos con fotos"));
    if (paths?.length) dispatch({ type: "addSources", paths });
  };

  const analyze = async (resume?: PendingAnalysis) => {
    const sources = resume ? resume.sources : s.sources;
    const mode = resume ? resume.mode : s.mode;
    activity.clear();
    dispatch(resume ? { type: "resume", sources, mode } : { type: "start" });
    const p = { sources, mode };
    savePending(p);
    setPending(p);
    try {
      const plan = await trackJob("analyze", backend.importAnalyze(sources, mode));
      dispatch({ type: "analyzed", plan });
    } catch (e) {
      dispatch({ type: "failed", error: errorText(e) });
    }
  };

  const forgetPending = () => {
    savePending(null);
    setPending(null);
  };

  const cancelAnalyze = async () => {
    await call(() => backend.importCancel());
    dispatch({ type: "cancelled" });
  };

  const execute = async () => {
    activity.clear();
    dispatch({ type: "execute" });
    try {
      const report = await trackJob("execute", backend.importExecute());
      forgetPending();
      dispatch({ type: "executed", report });
      onChanged();
    } catch (e) {
      dispatch({ type: "failed", error: errorText(e) });
      // Si se interrumpió a mitad de camino, el backend ya no ofrece el mismo plan.
      const st = await backend.appState().catch(() => null);
      if (st && st.hasSession === false) {
        dispatch({ type: "sessionLost" });
        onChanged();
      }
    }
  };

  const discard = async () => {
    await call(() => backend.importDiscard());
    forgetPending();
    dispatch({ type: "reset" });
  };

  const undo = async () => {
    if (!s.report) return;
    setUndoing(true);
    const r = await call(() => trackJob("undo", backend.batchUndo(s.report!.batchId)));
    setUndoing(false);
    setConfirmUndo(false);
    if (r) {
      onChanged();
      dispatch({ type: "reset" });
    }
  };

  const idx = STEPS.findIndex((x) => x.step === s.step);

  return (
    <div className="page">
      <div className="page-narrow" style={{ margin: "0 auto" }}>
        <div className="page-head">
          <h1>Importar</h1>
        </div>
        <ol className="steps" aria-label="Pasos" style={{ listStyle: "none", padding: 0 }}>
          {STEPS.map((x, i) => (
            <li key={x.step} className={`step${i === idx ? " on" : i < idx ? " done" : ""}`} aria-current={i === idx ? "step" : undefined}>
              {i > 0 && <span className="sep" />}
              <span className="num">{i < idx ? <Icon name="check" size={12} /> : i + 1}</span>
              {x.label}
            </li>
          ))}
        </ol>

        {s.error && (
          <div style={{ marginBottom: 14 }}>
            <Notice kind="danger">{s.error}</Notice>
          </div>
        )}
        {s.info && (
          <div style={{ marginBottom: 14 }}>
            <Notice>{s.info}</Notice>
          </div>
        )}

        {s.step === "select" && (
          <div className="stack" style={{ gap: 20 }}>
            {pending && (
              <div className="card stack" style={{ gap: 10 }}>
                <strong>
                  Tienes un análisis sin terminar de {plural(pending.sources.length, "carpeta", "carpetas")} (
                  {pending.sources.map((p) => basename(p) || p).join(", ")}).
                </strong>
                <span className="muted">
                  Lo ya analizado quedó guardado: al continuar se retoma desde ahí, en modo{" "}
                  {pending.mode === "move" ? "mover" : "copiar"}.
                </span>
                <div className="row">
                  <button className="btn btn-primary" onClick={() => void analyze(pending)}>
                    Continuar el análisis
                  </button>
                  <button className="btn btn-ghost" onClick={forgetPending}>
                    Descartar
                  </button>
                </div>
              </div>
            )}
            <section className="stack">
              <h2>1. ¿De dónde traigo las fotos?</h2>
              <p className="muted">
                Agrega todas las carpetas y discos que quieras ordenar. Se revisan con sus subcarpetas; las carpetas de
                sistema y de programas se omiten solas.
              </p>
              {s.sources.length > 0 && (
                <div className="source-list">
                  {s.sources.map((p) => (
                    <div key={p} className="item">
                      <Icon name="folder" />
                      <span className="ellipsis mono" style={{ flex: 1 }} title={p}>
                        {p}
                      </span>
                      <button className="btn btn-ghost btn-icon btn-sm" aria-label={`Quitar ${p}`} onClick={() => dispatch({ type: "removeSource", path: p })}>
                        <Icon name="x" size={14} />
                      </button>
                    </div>
                  ))}
                </div>
              )}
              <div>
                <button className="btn" onClick={() => void addFolders()}>
                  <Icon name="plus" size={16} /> Agregar carpetas
                </button>
              </div>
            </section>

            <section className="stack">
              <h2>2. ¿Cómo las traigo?</h2>
              <div className="mode-cards" role="radiogroup" aria-label="Modo de importación">
                <ModeCard
                  mode="move"
                  current={s.mode}
                  onPick={(m) => dispatch({ type: "setMode", mode: m })}
                  icon="move"
                  title="Mover (recomendado)"
                  points={[
                    "Cada original (el maestro) pasa a la biblioteca; en el mismo disco es instantáneo.",
                    "Desde otro disco se copia, se verifica byte a byte y recién entonces se quita de su lugar anterior.",
                    "Los clones (copias, JPG gemelos, exportaciones, reescaladas) no se tocan: los eliminas después, con revisión.",
                    "Todo queda en el historial y se puede deshacer.",
                  ]}
                />
                <ModeCard
                  mode="copy"
                  current={s.mode}
                  onPick={(m) => dispatch({ type: "setMode", mode: m })}
                  icon="copy"
                  title="Copiar (probar sin tocar nada)"
                  points={[
                    "Los originales quedan exactamente donde están.",
                    "Cada copia se verifica byte a byte antes de darla por buena.",
                    "Necesita espacio libre para las copias.",
                    "Más adelante, si quieres liberar espacio, puedes eliminar los originales que ya quedaron copiados (desde Historial).",
                  ]}
                />
              </div>
            </section>

            <div className="row">
              <span className="spacer" />
              <button className="btn btn-primary btn-lg" disabled={s.sources.length === 0} onClick={() => void analyze()}>
                Analizar {s.sources.length > 0 ? plural(s.sources.length, "carpeta", "carpetas") : ""}
              </button>
            </div>
          </div>
        )}

        {s.step === "analyzing" && (
          <div className="big-progress">
            <h2>Analizando sin modificar nada</h2>
            <p className="muted">
              Se lee cada archivo completo para calcular su huella, se leen sus fechas y se comparan los posibles
              duplicados byte a byte. Con muchos archivos puede tardar; puedes pausar o cancelar cuando quieras. Lo ya
              analizado queda guardado: si cancelas o cierras la app, al volver a analizar las mismas carpetas se
              continúa desde ahí.
            </p>
            <JobProgressView progress={s.progress} fallback="Preparando" />
            <JobControls progress={s.progress} onCancel={() => void cancelAnalyze()} />
            <ActivityLog lines={activity.lines} />
          </div>
        )}

        {s.step === "review" && s.plan && (
          <PlanReview
            state={s}
            onPlan={(plan) => dispatch({ type: "planUpdated", plan })}
            onConfirmMove={(v) => dispatch({ type: "confirmMove", value: v })}
            onExecute={() => void execute()}
            onDiscard={() => void discard()}
          />
        )}

        {s.step === "executing" && (
          <div className="big-progress">
            <h2>{s.mode === "move" ? "Moviendo y verificando" : "Copiando y verificando"}</h2>
            <p className="muted">
              Cada archivo se escribe con un nombre temporal, se verifica byte a byte y recién entonces toma su nombre
              final. Si pausas o cancelas, el archivo en curso termina primero: lo ya hecho queda hecho y nada queda a
              medias.
            </p>
            <JobProgressView progress={s.progress} fallback="Preparando" mode={s.mode} />
            <JobControls progress={s.progress} onCancel={() => void call(() => backend.importCancel())} />
            <ActivityLog lines={activity.lines} />
          </div>
        )}

        {s.step === "report" && s.report && (
          <div className="stack" style={{ gap: 18 }}>
            <Notice kind={s.report.failed.length ? "warn" : "ok"}>
              <strong>
                {s.report.cancelled ? "Importación cancelada" : "Importación terminada"}: {plural(s.report.imported, "elemento importado", "elementos importados")}.
              </strong>
              {s.report.failed.length > 0 && <span>{plural(s.report.failed.length, "archivo no se pudo importar", "archivos no se pudieron importar")}; detalle abajo.</span>}
            </Notice>
            <div className="stat-grid">
              <Stat value={formatCount(s.report.imported)} label="Importados" accent />
              <Stat value={formatCount(s.report.companions)} label="Compañeros" />
              {s.report.sourcesRemoved > 0 && <Stat value={formatCount(s.report.sourcesRemoved)} label="Movidos desde otro disco" />}
              <Stat value={formatBytes(s.report.bytes)} label="Escritos" />
              <Stat value={formatCount(s.report.failed.length)} label="Con problemas" />
            </div>
            {s.report.sourcesKept.length > 0 && (
              <Notice kind="warn">
                <strong>
                  {plural(s.report.sourcesKept.length, "archivo se copió pero su original quedó en su lugar", "archivos se copiaron pero sus originales quedaron en su lugar")}.
                </strong>
                {s.report.sourcesKept.slice(0, 20).map((p) => (
                  <span key={p.path} className="selectable">
                    <span className="mono">{p.path}</span>: {p.error}
                  </span>
                ))}
              </Notice>
            )}
            {s.report.failed.length > 0 && (
              <div className="card">
                <div className="section-title">Archivos con problemas</div>
                <table className="rows">
                  <tbody>
                    {s.report.failed.map((f) => (
                      <tr key={f.path}>
                        <td className="mono ellipsis selectable" title={f.path}>
                          {f.path}
                        </td>
                        <td className="selectable">{f.error}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            <div className="card stack">
              <h3>¿Qué sigue?</h3>
              <p className="muted">
                Revisa la biblioteca. Cuando estés conforme, libera espacio eliminando los clones de los discos de origen: Acervo
                comprueba cada uno contra su maestro antes de proponerlo, y la eliminación definitiva la confirmas tú.
              </p>
              <div className="row wrap">
                <button className="btn btn-primary" onClick={onDone}>
                  <Icon name="grid" size={16} /> Ver la biblioteca
                </button>
                <button
                  className="btn"
                  onClick={() =>
                    onRelease({
                      importBatchId: s.report!.batchId,
                      mode: s.mode,
                      title: batchTitle("import", new Date().toISOString().replace(/\.\d+Z$/, "Z")),
                      resume: null,
                    })
                  }
                >
                  <Icon name="shield" size={16} /> Liberar espacio
                </button>
                <button className="btn" onClick={() => dispatch({ type: "reset" })}>
                  <Icon name="import" size={16} /> Importar más
                </button>
                <span className="spacer" />
                <button className="btn btn-danger" onClick={() => setConfirmUndo(true)}>
                  <Icon name="undo" size={16} /> Deshacer esta importación
                </button>
              </div>
            </div>
          </div>
        )}
      </div>
      {confirmUndo && s.report && (
        <Dialog
          title="Deshacer la importación"
          icon="undo"
          onClose={() => setConfirmUndo(false)}
          dismissable={!undoing}
          footer={
            <>
              <button className="btn" onClick={() => setConfirmUndo(false)} disabled={undoing}>
                Cancelar
              </button>
              <button className="btn btn-danger" onClick={() => void undo()} disabled={undoing}>
                {undoing ? "Deshaciendo…" : "Deshacer"}
              </button>
            </>
          }
        >
          <p>
            {s.mode === "move"
              ? "Los archivos movidos vuelven a su carpeta original (los que venían de otro disco se copian de vuelta con verificación). Si un archivo no puede volver, su copia se conserva en la biblioteca."
              : "Se quitan de la biblioteca solo las copias cuyo original sigue intacto en su lugar. Si borraste o cambiaste un original, su copia se conserva en la biblioteca. Los originales no se tocan."}
          </p>
        </Dialog>
      )}
    </div>
  );
}

function ModeCard(props: {
  mode: ImportMode;
  current: ImportMode;
  onPick: (m: ImportMode) => void;
  icon: "copy" | "move";
  title: string;
  points: string[];
}) {
  const on = props.mode === props.current;
  return (
    <button className="mode-card" role="radio" aria-checked={on} aria-pressed={on} onClick={() => props.onPick(props.mode)}>
      <span className="title">
        <Icon name={props.icon} />
        {props.title}
      </span>
      <ul>
        {props.points.map((p) => (
          <li key={p}>{p}</li>
        ))}
      </ul>
    </button>
  );
}

export function Stat({ value, label, accent }: { value: string; label: string; accent?: boolean }) {
  return (
    <div className={`stat${accent ? " accent" : ""}`}>
      <div className="value">{value}</div>
      <div className="label">{label}</div>
    </div>
  );
}
