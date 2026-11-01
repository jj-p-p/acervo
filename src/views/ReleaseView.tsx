// Eliminar clones (ADR-0014 y ADR-0015): elegir clases, revisar lado a lado (cada maestro con sus
// clones) las que lo exigen, preparar (deshacible) y, en un paso aparte, eliminar con confirmación escrita.

import { useEffect, useState } from "react";
import type { ImportMode, JobProgress, ReleaseClass, ReleaseGroup, ReleaseOverview, ReleasePending, ReleaseReport } from "../api/types.ts";
import { media } from "../api/media.ts";
import { trackJob } from "../jobStore.ts";
import { errorText, useApp, useCall } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { Dialog, JobProgressView, Loading, Notice, Pager } from "../components/ui.tsx";
import { ActivityLog, JobControls, useActivityLog } from "../components/JobPanel.tsx";
import {
  CLASS_LABELS,
  CLASS_ORDER,
  NEEDS_REVIEW,
  available,
  canStage,
  classSections,
  deleteEnabled,
  initialSelection,
  markReviewed,
  parseConfirmCount,
  pendingReview,
  diskTotals,
  selectedTotals,
  toggleClass,
  type ReleaseSelection,
} from "../lib/release.ts";
import { basename, formatBytes, formatCount, plural } from "../lib/format.ts";

const CLASS_HELP: Record<ReleaseClass, string> = {
  duplicates: "Iguales byte a byte a un maestro que está en la biblioteca.",
  raw_twins: "El JPG que la cámara guardó junto a un RAW. En la biblioteca quedó el RAW. Revísalos antes de prepararlos.",
  raw_discarded: "RAW que no entraron porque tu política conserva el JPG. En la biblioteca quedó el JPG, no el RAW. Revísalos antes de prepararlos.",
  exports: "Exportaciones o ediciones de un maestro (Lightroom, otro formato, menos píxeles).",
  resized: "Versiones reescaladas o recomprimidas de un maestro (WhatsApp, redes sociales).",
  near_discarded: "Las parecidas que descartaste al revisar la importación.",
  in_library: "Importaste copiando, así que los originales siguen en su carpeta. Si los eliminas, la única copia será la de la biblioteca.",
};

/** Título de la pantalla; el botón que la abre desde el Historial dice "Liberar espacio". */
export const RELEASE_TITLE = "Liberar espacio en los discos de origen";

const FOLDER = "Acervo - clones por eliminar";

type Phase = "choose" | "staging" | "staged" | "deleting" | "deleted";

interface Props {
  importBatchId: number;
  mode: ImportMode | null;
  /** Nombre humano de la importación ("Importación del 3 de octubre"). */
  title: string;
  /** Preparación de otro día que espera la eliminación definitiva: abre en el paso 2. */
  resume?: ReleasePending | null;
  onChanged(): void;
  onBack(): void;
}

/** Informe de preparación equivalente a una preparación pendiente del diario. */
function pendingReport(p: ReleasePending): ReleaseReport {
  return { releaseBatchId: p.releaseBatchId, staged: p.staged, deleted: 0, bytes: p.stagedBytes, skipped: [], cancelled: false };
}

export function ReleaseView({ importBatchId, mode, title, resume, onChanged, onBack }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const [overview, setOverview] = useState<ReleaseOverview | null>(null);
  const [sel, setSel] = useState<ReleaseSelection | null>(null);
  const [reviewing, setReviewing] = useState<ReleaseClass | null>(null);
  const [phase, setPhase] = useState<Phase>(resume ? "staged" : "choose");
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [staged, setStaged] = useState<ReleaseReport | null>(resume ? pendingReport(resume) : null);
  const [deleted, setDeleted] = useState<ReleaseReport | null>(null);
  const [typed, setTyped] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [undoing, setUndoing] = useState(false);
  const activity = useActivityLog(["release"]);

  useEffect(() => {
    let alive = true;
    void backend.releaseOverview(importBatchId).then(
      (o) => {
        if (!alive) return;
        setOverview(o);
        setSel(initialSelection(o, mode));
      },
      (e) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [backend, importBatchId, mode]);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void backend
      .onProgress((p) => p.job === "release" && setProgress(p))
      .then((u) => (alive ? (off = u) : u()));
    return () => {
      alive = false;
      off?.();
    };
  }, [backend]);

  if (error && !overview && phase === "choose") {
    return (
      <div className="page">
        <Notice kind="danger">{error}</Notice>
        <button className="btn" style={{ marginTop: 12 }} onClick={onBack}>
          Volver al Historial
        </button>
      </div>
    );
  }
  if (phase === "choose" && (!overview || !sel)) return <Loading label="Buscando los clones de esta importación" />;

  const summaries = overview
    ? CLASS_ORDER.map((c) => overview.classes.find((x) => x.class === c)).filter(
        (c): c is NonNullable<typeof c> => !!c && available(c.class, mode),
      )
    : [];
  const totals = overview && sel ? selectedTotals(overview, sel, mode) : { count: 0, bytes: 0 };
  const pending = overview && sel ? pendingReview(overview, sel) : [];
  const perDisk =
    overview && sel
      ? diskTotals(
          overview.perVolume,
          [...sel.selected].filter((c) => available(c, mode)),
        )
      : [];

  const stage = async () => {
    if (!sel) return;
    activity.clear();
    setPhase("staging");
    setProgress(null);
    setError(null);
    try {
      const chosen = [...sel.selected].filter((c) => available(c, mode));
      const r = await trackJob("release", backend.releaseStage(importBatchId, chosen));
      setStaged(r);
      setPhase("staged");
      onChanged();
    } catch (e) {
      setError(errorText(e));
      setPhase("choose");
    }
  };

  const undoStage = async () => {
    if (!staged) return;
    setUndoing(true);
    const r = await call(() => trackJob("undo", backend.batchUndo(staged.releaseBatchId)), "Preparación deshecha: los archivos volvieron a su lugar.");
    setUndoing(false);
    if (r) {
      setStaged(null);
      setTyped("");
      setPhase("choose");
      onChanged();
    }
  };

  const remove = async () => {
    if (!staged) return;
    const n = parseConfirmCount(typed);
    if (n === null || !deleteEnabled(typed, staged.staged)) return;
    activity.clear();
    setPhase("deleting");
    setProgress(null);
    setError(null);
    try {
      const r = await trackJob("release", backend.releaseDelete(staged.releaseBatchId, n));
      setDeleted(r);
      setPhase("deleted");
      onChanged();
    } catch (e) {
      setError(errorText(e));
      setPhase("staged");
    }
  };

  return (
    <div className="page">
      <div className="page-narrow" style={{ margin: "0 auto" }}>
        <div className="page-head">
          <button className="btn btn-ghost btn-icon" onClick={onBack} aria-label="Volver al Historial">
            <Icon name="chevron-left" />
          </button>
          <h1>{RELEASE_TITLE}</h1>
          <span className="muted">{title}</span>
        </div>

        {error && (
          <div style={{ marginBottom: 14 }}>
            <Notice kind="danger">{error}</Notice>
          </div>
        )}

        {phase === "choose" && overview && sel && (
          <div className="stack" style={{ gap: 18 }}>
            <Notice>
              <strong>Tu biblioteca no se toca.</strong>
              <span>
                Aquí solo se eliminan archivos sobrantes en las carpetas de origen (por ejemplo D:\, E:\). Cada foto
                conserva su versión principal en la biblioteca.
              </span>
            </Notice>
            <p className="muted">
              Nada se elimina en este paso: primero se preparan, y la eliminación es un paso aparte que confirmas tú.
            </p>
            {classSections(mode).map((section) => {
              const rows = summaries.filter((c) => section.classes.includes(c.class));
              if (rows.length === 0) return null;
              return (
                <section key={section.key} className="stack" style={{ gap: 8 }}>
                  <h3 className={`row${section.warn ? " warn-title" : ""}`} style={{ gap: 6 }}>
                    {section.warn && <Icon name="alert" size={16} />}
                    {section.title}
                  </h3>
                  {section.key === "originals" && (
                    <Notice kind="warn">
                      <span>{CLASS_HELP.in_library}</span>
                    </Notice>
                  )}
                  <div className={`card stack${section.warn ? " card-warn" : ""}`} style={{ gap: 0, padding: 0 }}>
                    {rows.map((c, i) => {
                      const needs = NEEDS_REVIEW.has(c.class);
                      const reviewed = sel.reviewed.has(c.class);
                      return (
                        <div key={c.class} className="row" style={{ padding: "14px 16px", borderTop: i ? "1px solid var(--border)" : undefined, alignItems: "flex-start" }}>
                          <label className="check" style={{ marginTop: 2 }}>
                            <input
                              type="checkbox"
                              checked={sel.selected.has(c.class)}
                              disabled={c.count === 0}
                              onChange={() => setSel(toggleClass(sel, c.class, mode))}
                              aria-label={CLASS_LABELS[c.class]}
                            />
                          </label>
                          <div className="stack" style={{ gap: 2, flex: 1 }}>
                            <strong>{CLASS_LABELS[c.class]}</strong>
                            {c.class !== "in_library" && (
                              <span className="muted" style={{ fontSize: 13 }}>
                                {CLASS_HELP[c.class]}
                              </span>
                            )}
                            {needs && c.count > 0 && sel.selected.has(c.class) && !reviewed && (
                              <span className="badge badge-warn" style={{ alignSelf: "flex-start" }}>
                                Revisión obligatoria antes de preparar
                              </span>
                            )}
                            {reviewed && (
                              <span className="badge badge-ok" style={{ alignSelf: "flex-start" }}>
                                Revisado
                              </span>
                            )}
                          </div>
                          <div className="stack" style={{ gap: 2, alignItems: "flex-end", minWidth: 140 }}>
                            <strong>{formatBytes(c.bytes)}</strong>
                            <span className="muted">{plural(c.count, "archivo", "archivos")}</span>
                            {c.count > 0 && c.class !== "in_library" && (
                              <button className={`btn btn-sm${needs && !reviewed && sel.selected.has(c.class) ? " btn-primary" : ""}`} onClick={() => setReviewing(c.class)}>
                                Revisar lado a lado
                              </button>
                            )}
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </section>
              );
            })}

            {perDisk.length > 0 && (
              <div className="card stack">
                <h3>Espacio por disco</h3>
                <table className="rows">
                  <tbody>
                    {perDisk.map((v) => (
                      <tr key={v.volume}>
                        <td className="mono">{v.volume}</td>
                        <td style={{ textAlign: "right" }}>{formatBytes(v.bytes)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            <div className="card stack">
              <h3>Paso 1: preparar</h3>
              <ul className="muted" style={{ margin: 0, paddingLeft: 18 }}>
                <li>Se comprueba, ahora, que el maestro de cada clon sigue en la biblioteca con su contenido intacto; las copias idénticas se comparan además byte a byte.</li>
                <li>
                  Cada clon se traslada a la carpeta <span className="mono">{FOLDER}</span> de su mismo disco (es instantáneo: no
                  se copia nada).
                </li>
                <li>Lo que no pase la comprobación se deja donde está y se informa.</li>
                <li>Esta preparación se puede deshacer por completo.</li>
              </ul>
              {pending.length > 0 && (
                <Notice kind="warn">
                  Antes de preparar, revisa lado a lado: {pending.map((c) => CLASS_LABELS[c].toLowerCase()).join(", ")}. O desmárcalas.
                </Notice>
              )}
              <div className="row">
                <span className="muted">
                  Marcado: {plural(totals.count, "archivo", "archivos")}, {formatBytes(totals.bytes)}.
                </span>
                <span className="spacer" />
                <button className="btn btn-primary" disabled={!canStage(overview, sel, mode)} onClick={() => void stage()}>
                  Preparar {plural(totals.count, "archivo", "archivos")}
                </button>
              </div>
            </div>
          </div>
        )}

        {(phase === "staging" || phase === "deleting") && (
          <div className="big-progress">
            <h2>{phase === "staging" ? "Preparando" : "Eliminando"}</h2>
            <p className="muted">
              {phase === "staging"
                ? "Comprobando cada clon contra su maestro antes de trasladarlo."
                : "Justo antes de eliminar cada archivo se comprueba que ni él ni su maestro cambiaron desde la preparación."}
            </p>
            <JobProgressView progress={progress} fallback="Comenzando" />
            <JobControls progress={progress} onCancel={() => void call(() => backend.importCancel())} />
            <ActivityLog lines={activity.lines} />
          </div>
        )}

        {phase === "staged" && staged && (
          <div className="stack" style={{ gap: 18 }}>
            <Notice kind="ok">
              <strong>
                {plural(staged.staged, "archivo preparado", "archivos preparados")} ({formatBytes(staged.bytes)}).
              </strong>
              <span>
                Están en la carpeta <span className="mono">{FOLDER}</span> de cada disco. Todavía no se eliminó nada.
              </span>
            </Notice>
            <Skipped report={staged} />
            <div className="row">
              <button className="btn" disabled={undoing} onClick={() => void undoStage()}>
                <Icon name="undo" size={16} /> {undoing ? "Deshaciendo…" : "Deshacer la preparación"}
              </button>
            </div>

            <div className="card stack" style={{ borderColor: "var(--danger)" }}>
              <h3>Paso 2: eliminar definitivamente</h3>
              <Notice kind="danger">
                <strong>No hay papelera.</strong>
                <span>
                  Los archivos preparados se eliminarán del disco para siempre. La preparación ya los comparó con sus
                  maestros; justo antes de eliminar cada uno se comprueba que ni él ni su maestro cambiaron desde entonces. Si
                  algo no cuadra, ese archivo no se elimina.
                </span>
              </Notice>
              <label className="stack" style={{ gap: 6 }}>
                <span>
                  Para confirmar, escribe la cantidad exacta de archivos preparados: <strong>{formatCount(staged.staged)}</strong>
                </span>
                <input
                  className="field"
                  style={{ width: 200 }}
                  inputMode="numeric"
                  autoComplete="off"
                  value={typed}
                  onChange={(e) => setTyped(e.target.value)}
                  aria-label="Cantidad de archivos a eliminar"
                />
              </label>
              <div className="row">
                <span className="spacer" />
                <button className="btn btn-danger" disabled={!deleteEnabled(typed, staged.staged)} onClick={() => void remove()}>
                  Eliminar {plural(staged.staged, "archivo", "archivos")} definitivamente
                </button>
              </div>
            </div>
          </div>
        )}

        {phase === "deleted" && deleted && (
          <div className="stack" style={{ gap: 18 }}>
            <Notice kind={deleted.skipped.length ? "warn" : "ok"}>
              <strong>
                {plural(deleted.deleted, "archivo eliminado", "archivos eliminados")}: {formatBytes(deleted.bytes)} liberados.
              </strong>
              {deleted.cancelled && <span>Se canceló antes de terminar; lo que no se eliminó sigue preparado.</span>}
            </Notice>
            <Skipped report={deleted} />
            <div>
              <button className="btn btn-primary" onClick={onBack}>
                Volver al Historial
              </button>
            </div>
          </div>
        )}
      </div>

      {reviewing && (
        <ReviewDialog
          importBatchId={importBatchId}
          cls={reviewing}
          onClose={() => setReviewing(null)}
          onReviewed={() => {
            setSel((s) => (s ? markReviewed(s, reviewing) : s));
            setReviewing(null);
          }}
        />
      )}
    </div>
  );
}

function Skipped({ report }: { report: ReleaseReport }) {
  if (report.skipped.length === 0) return null;
  return (
    <div className="card">
      <div className="section-title">Omitidos ({formatCount(report.skipped.length)}): quedan donde estaban</div>
      <table className="rows">
        <tbody>
          {report.skipped.map((p) => (
            <tr key={p.path}>
              <td className="mono ellipsis selectable" title={p.path}>
                {p.path}
              </td>
              <td className="selectable">{p.error}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** Grupos (maestros) por página de revisión. */
const REVIEW_PAGE = 100;

/** Revisión lado a lado: cada maestro que queda en la biblioteca junto a los clones que se eliminarían. */
function ReviewDialog(props: { importBatchId: number; cls: ReleaseClass; onClose: () => void; onReviewed: () => void }) {
  const { backend } = useApp();
  const [page, setPage] = useState(0);
  const [data, setData] = useState<{ total: number; clones: number; groups: ReleaseGroup[] } | null>(null);
  const [seen, setSeen] = useState<Set<number>>(new Set());
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    setData(null);
    backend.releaseGroups(props.importBatchId, props.cls, page * REVIEW_PAGE, REVIEW_PAGE).then(
      (d) => {
        if (!alive) return;
        setData(d);
        setSeen((s) => new Set(s).add(page));
      },
      (e) => alive && setError(errorText(e)),
    );
    return () => {
      alive = false;
    };
  }, [backend, props.importBatchId, props.cls, page]);

  const pages = data ? Math.max(1, Math.ceil(data.total / REVIEW_PAGE)) : 1;
  // Para las clases de revisión obligatoria hay que pasar por todas las páginas.
  const allSeen = !NEEDS_REVIEW.has(props.cls) || seen.size >= pages;

  // Re Pág / Av Pág cambian de página sin buscar los botones.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "PageDown" && e.key !== "PageUp") return;
      e.preventDefault();
      setPage((p) => (e.key === "PageDown" ? Math.min(pages - 1, p + 1) : Math.max(0, p - 1)));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [pages]);

  return (
    <Dialog
      title={`Revisar: ${CLASS_LABELS[props.cls]}`}
      icon="stack"
      wide
      onClose={props.onClose}
      footer={
        <>
          {pages > 1 && (
            <>
              <Pager page={page} pages={pages} onPage={setPage} />
              {NEEDS_REVIEW.has(props.cls) && (
                <span className={allSeen ? "muted" : "warn-text"}>
                  Páginas revisadas: {formatCount(Math.min(seen.size, pages))} de {formatCount(pages)}
                </span>
              )}
              <span className="spacer" />
            </>
          )}
          <button className="btn" onClick={props.onClose}>
            Cancelar
          </button>
          <button className="btn btn-primary" disabled={!data || data.total === 0 || !allSeen} onClick={props.onReviewed} title={allSeen ? undefined : "Revisa todas las páginas (Av Pág pasa a la siguiente)"}>
            Los revisé: son clones
          </button>
        </>
      }
    >
      {error ? (
        <Notice kind="danger">{error}</Notice>
      ) : !data ? (
        <Loading />
      ) : (
        <div className="stack">
          <p className="muted">
            {plural(data.clones, "clon", "clones")} de {plural(data.total, "maestro", "maestros")}. A la izquierda, el maestro
            que queda en la biblioteca; a la derecha, sus clones, que se eliminarían. Si alguno no corresponde, cancela y
            desmarca esta clase.
          </p>
          {data.groups.map((g) => (
            <div key={g.keeperItemId} className="release-group">
              <div className="near-member keeper">
                <img src={media.thumb(g.keeperHash)} alt="" loading="lazy" />
                <div className="info">
                  <span className="badge badge-ok" style={{ alignSelf: "flex-start" }}>
                    Maestro: se conserva
                  </span>
                  <strong className="ellipsis" title={g.keeperRel}>
                    {basename(g.keeperRel)}
                  </strong>
                  <span className="faint mono ellipsis" title={g.keeperRel}>
                    {g.keeperRel}
                  </span>
                </div>
              </div>
              <div className="near-members">
                {g.clones.map((c) => (
                  <div key={c.original} className="near-member">
                    <img src={media.thumb(c.hash)} alt="" loading="lazy" />
                    <div className="info">
                      <span className="badge badge-warn" style={{ alignSelf: "flex-start" }}>
                        Clon: se elimina
                      </span>
                      <strong className="ellipsis" title={c.original}>
                        {basename(c.original)}
                      </strong>
                      <span className="faint mono ellipsis" title={c.original}>
                        {c.original}
                      </span>
                      <span className="muted">{formatBytes(c.size)}</span>
                    </div>
                  </div>
                ))}
              </div>
            </div>
          ))}
        </div>
      )}
    </Dialog>
  );
}
