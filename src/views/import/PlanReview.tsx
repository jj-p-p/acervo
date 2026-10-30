// Revisión del plan de importación: resumen, espacio, carpetas, secciones paginadas,
// parecidas lado a lado y confirmación.

import { useEffect, useState } from "react";
import type { NearGroupView, PlanRow, PlanSection, PlanView } from "../../api/types.ts";
import { media } from "../../api/media.ts";
import { useApp, useCall } from "../../context.tsx";
import { Icon } from "../../components/Icon.tsx";
import { Loading, Notice, Pager } from "../../components/ui.tsx";
import {
  SPACE_MARGIN,
  applyNearDecision,
  canExecute,
  cloneCount,
  confirmSummary,
  sections,
  spaceOk,
  type ImportState,
} from "../../lib/importFlow.ts";
import { Clones } from "./Clones.tsx";
import { PolicyEditor } from "../../components/PolicyEditor.tsx";
import { PRESETS, matchPreset } from "../../lib/retention.ts";
import type { RetentionPolicy } from "../../api/types.ts";
import { basename, dateSourceLabel, formatBytes, formatCapture, formatCount, kindLabel, plural, reasonLabel } from "../../lib/format.ts";
import { Stat } from "./ImportView.tsx";

const PAGE = 100;
/** Grupos de parecidas por página. */
const NEAR_PAGE = 40;

interface Props {
  state: ImportState;
  onPlan(plan: PlanView): void;
  onConfirmMove(v: boolean): void;
  onExecute(): void;
  onDiscard(): void;
}

export function PlanReview({ state, onPlan, onConfirmMove, onExecute, onDiscard }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const plan = state.plan!;
  const sum = plan.summary;
  const [tab, setTab] = useState<PlanSection | "near" | "clones">(cloneCount(plan.summary) > 0 ? "clones" : "import");
  const [busy, setBusy] = useState(false);

  const toggleFolder = async (path: string, exclude: boolean) => {
    const current = plan.folders.filter((f) => f.excluded).map((f) => f.path);
    const dirs = exclude ? [...current, path] : current.filter((p) => p !== path);
    setBusy(true);
    const next = await call(() => backend.importSetExcludedDirs(dirs));
    setBusy(false);
    if (next) onPlan(next);
  };

  const setRetention = async (policy: RetentionPolicy) => {
    setBusy(true);
    const next = await call(() => backend.importSetRetention(policy));
    setBusy(false);
    if (next) onPlan(next);
  };

  const tabs = sections(plan);

  return (
    <div className="stack" style={{ gap: 18 }}>
      <Notice>
        <strong>Todavía no se tocó ningún archivo.</strong>
        <span>Revisa el plan; los cambios en la política, las familias, las carpetas y las parecidas se recalculan al instante.</span>
      </Notice>

      <div className="stat-grid">
        <Stat value={formatCount(sum.toImport)} label={`se importan (${formatBytes(sum.toImportBytes)})`} accent />
        <Stat value={formatCount(cloneCount(sum))} label={`clones (${formatBytes(sum.cloneBytes)})`} />
        <Stat value={formatCount(sum.alreadyInLibrary)} label="ya en la biblioteca" />
        <Stat value={formatCount(sum.nearGroups)} label="grupos de parecidas" />
        <Stat value={formatCount(sum.undated)} label="sin fecha" />
        <Stat value={formatCount(sum.scanned)} label="archivos revisados" />
      </div>
      {sum.undated > 0 && (
        <p className="faint" style={{ margin: 0 }}>
          {plural(sum.undated, "elemento no tiene fecha", "elementos no tienen fecha")}: entran igual, a la carpeta Sin fecha.
          Podrás ponerles fecha después desde Biblioteca › Sin fecha.
        </p>
      )}
      <p className="muted">
        {plural(sum.images, "foto", "fotos")}, {plural(sum.raws, "RAW", "RAW")} y {plural(sum.videos, "video", "videos")} nuevos.{" "}
        {sum.companions > 0 && `${plural(sum.companions, "archivo asociado", "archivos asociados")} (XMP, THM…) los acompañan. `}
        {sum.otherFiles > 0 && `${plural(sum.otherFiles, "archivo que no es foto ni video se ignora", "archivos que no son fotos ni videos se ignoran")}.`}
      </p>

      {spaceOk(plan) ? (
        <p className="muted row">
          <Icon name="check" size={14} className="faint" /> Espacio: se escribirán {formatBytes(plan.bytesNeeded)} y hay {formatBytes(plan.bytesFree)} libres.
        </p>
      ) : (
        <Notice kind="danger">
          <strong>No hay espacio suficiente.</strong>
          <span>
            Se necesitan {formatBytes(plan.bytesNeeded)} más un margen de {formatBytes(SPACE_MARGIN)}, y hay {formatBytes(plan.bytesFree)} libres en el
            disco de la biblioteca. Excluye carpetas o libera espacio.
          </span>
        </Notice>
      )}

      <details className="card">
        <summary style={{ cursor: "pointer" }}>
          <strong>Qué versiones conservar</strong>{" "}
          <span className="muted">({PRESETS.find((p) => p.id === matchPreset(plan.retention))?.label ?? "personalizado"}; solo para esta importación)</span>
        </summary>
        <div style={{ marginTop: 12 }}>
          <PolicyEditor value={plan.retention} disabled={busy} onChange={(p) => void setRetention(p)} />
        </div>
      </details>

      {plan.folders.length > 0 && (
        <details className="card">
          <summary style={{ cursor: "pointer" }}>
            <strong>Carpetas encontradas</strong> <span className="muted">({plan.folders.filter((f) => f.excluded).length} excluidas)</span>
          </summary>
          <table className="rows" style={{ marginTop: 10 }}>
            <tbody>
              {plan.folders.map((f) => (
                <tr key={f.path} style={{ opacity: f.excluded ? 0.55 : 1 }}>
                  <td className="mono ellipsis" title={f.path}>
                    {f.path}
                  </td>
                  <td style={{ width: 120 }} className="muted">
                    {plural(f.count, "archivo", "archivos")}
                  </td>
                  <td style={{ width: 120, textAlign: "right" }}>
                    <button className="btn btn-sm" disabled={busy} onClick={() => void toggleFolder(f.path, !f.excluded)}>
                      {f.excluded ? "Incluir" : "Excluir"}
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </details>
      )}

      <div>
        <div className="tabs" role="tablist">
          <button role="tab" aria-selected={tab === "clones"} onClick={() => setTab("clones")}>
            Clones <span className="badge">{formatCount(cloneCount(sum))}</span>
          </button>
          {tabs.map((t) => (
            <button key={t.section} role="tab" aria-selected={tab === t.section} onClick={() => setTab(t.section)}>
              {t.label} <span className="badge">{formatCount(t.count)}</span>
            </button>
          ))}
          <button role="tab" aria-selected={tab === "near"} onClick={() => setTab("near")}>
            Parecidas <span className="badge">{formatCount(sum.nearGroups)}</span>
          </button>
        </div>
        {tab === "clones" ? (
          <Clones summary={sum} onPlan={onPlan} />
        ) : tab === "near" ? (
          <NearGroups onPlan={onPlan} />
        ) : (
          <Rows key={`${tab}-${JSON.stringify(sum)}`} section={tab} />
        )}
      </div>

      <div className="card stack">
        <h3>Confirmar</h3>
        {state.mode === "copy" ? (
          <p className="muted">
            Se copiarán {plural(sum.toImport, "elemento", "elementos")} a la biblioteca. Los originales no se tocan: es la forma de probar sin cambiar nada.
          </p>
        ) : (
          <Notice kind="warn">
            <strong>Modo mover.</strong>
            <span>
              Cada maestro se traslada a la biblioteca: en el mismo disco es instantáneo; desde otro disco se copia, se
              verifica byte a byte y recién entonces se quita de su lugar anterior. Los clones no se tocan ahora: los
              eliminas después, con revisión, desde Historial › Liberar espacio. Todo se puede deshacer desde el Historial.
            </span>
          </Notice>
        )}
        <div className="row">
          <button className="btn" onClick={onDiscard}>
            Descartar el plan
          </button>
        </div>
      </div>

      {/* Barra fija: el resumen, la confirmación y el botón siempre a la vista. */}
      <div className="confirm-bar" role="region" aria-label="Confirmar la importación">
        <span className="confirm-summary">{confirmSummary(sum, formatBytes(sum.toImportBytes), formatCount)}</span>
        <span className="spacer" />
        {state.mode === "move" && (
          <label className="check">
            <input type="checkbox" checked={state.moveConfirmed} onChange={(e) => onConfirmMove(e.target.checked)} />
            Entiendo que los archivos cambiarán de carpeta.
          </label>
        )}
        <button className="btn btn-primary btn-lg" disabled={!canExecute(state)} onClick={onExecute}>
          {state.mode === "move" ? "Mover" : "Copiar"} {plural(sum.toImport, "elemento", "elementos")}
        </button>
      </div>
    </div>
  );
}

function Rows({ section }: { section: PlanSection }) {
  const { backend } = useApp();
  const call = useCall();
  const [page, setPage] = useState(0);
  const [data, setData] = useState<{ total: number; rows: PlanRow[] } | null>(null);
  useEffect(() => {
    let alive = true;
    setData(null);
    void call(() => backend.importPlanRows(section, page * PAGE, PAGE)).then((d) => alive && d && setData(d));
    return () => {
      alive = false;
    };
  }, [backend, call, section, page]);

  if (!data) return <Loading />;
  if (data.total === 0) return <p className="muted" style={{ padding: "16px 0" }}>Nada en esta sección.</p>;
  const pages = Math.ceil(data.total / PAGE);
  const showDest = section === "import" || section === "undated" || section === "screenshots" || section === "companions";
  return (
    <div className="stack">
      <SectionHint section={section} />
      <table className="rows">
        <thead>
          <tr>
            <th style={{ width: 52 }} />
            <th>Origen</th>
            <th style={{ width: "34%" }}>{showDest ? "Destino" : section === "errors" ? "Problema" : "Motivo"}</th>
            <th style={{ width: 170 }}>Fecha</th>
            <th style={{ width: 80 }}>Tamaño</th>
          </tr>
        </thead>
        <tbody>
          {data.rows.map((r) => (
            <tr key={r.index}>
              <td className="thumb">{r.kind && <img src={media.thumb(r.hash)} alt="" loading="lazy" />}</td>
              <td>
                <div className="ellipsis" title={r.source}>
                  {basename(r.source)}
                </div>
                <div className="faint mono ellipsis" title={r.source} style={{ fontSize: 11.5 }}>
                  {r.source}
                </div>
              </td>
              <td>
                {showDest ? (
                  <span className="mono ellipsis" title={r.dest ?? ""} style={{ display: "block" }}>
                    {r.dest}
                  </span>
                ) : section === "errors" ? (
                  <span className="selectable">{r.error}</span>
                ) : (
                  <>
                    <div>{reasonLabel(r.reason)}</div>
                    {r.keeper && (
                      <div className="faint ellipsis" title={r.keeper} style={{ fontSize: 12 }}>
                        Se conserva: {basename(r.keeper)}
                      </div>
                    )}
                  </>
                )}
              </td>
              <td>
                {r.capture ? (
                  <>
                    <div>{formatCapture(r.capture)}</div>
                    <div className="faint" style={{ fontSize: 12 }}>
                      {dateSourceLabel(r.dateSource)}
                    </div>
                  </>
                ) : r.suggestion ? (
                  <span className="faint" title="Fecha de modificación: no se usa para nombrar">
                    ¿{formatCapture(r.suggestion)}?
                  </span>
                ) : (
                  <span className="faint">Sin fecha</span>
                )}
              </td>
              <td className="muted">
                {formatBytes(r.size)}
                <div className="faint" style={{ fontSize: 12 }}>
                  {kindLabel(r.kind)}
                </div>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {pages > 1 && (
        <div className="row">
          <Pager page={page} pages={pages} onPage={setPage} />
          <span className="muted">{formatCount(data.total)} en total</span>
        </div>
      )}
    </div>
  );
}

function SectionHint({ section }: { section: PlanSection }) {
  const text: Record<PlanSection, string> = {
    import: "Cada archivo con su nombre nuevo: año/mes/fecha y hora. Si dos fotos son del mismo segundo, la segunda lleva _2.",
    duplicates: "Idénticos byte a byte a otro archivo que sí entra (o que ya está en la biblioteca). Se importa una sola copia.",
    raw_twins: "JPG de la misma toma que un RAW: misma cámara, misma fecha al segundo y la misma imagen. Se conserva el RAW.",
    exports: "Exportaciones o ediciones de una foto que sí entra (otro programa, otro formato o menos píxeles). No entran ni se tocan.",
    resized: "Versiones reescaladas o recomprimidas (WhatsApp, redes) de una foto que sí entra. No entran ni se tocan.",
    undated: "Sin fecha confiable: van a la carpeta Sin fecha. La fecha de modificación se muestra solo como sugerencia.",
    screenshots: "Capturas de pantalla: van a la carpeta Capturas, por año y mes.",
    companions: "Archivos asociados a una foto o video (XMP, THM, XML de Sony, Live Photo) que toman su mismo nombre.",
    excluded: "Archivos de carpetas que excluiste o parecidas que descartaste.",
    errors: "No se pudieron leer. No impiden importar lo demás.",
  };
  return <p className="muted">{text[section]}</p>;
}

function NearGroups({ onPlan }: { onPlan: (p: PlanView) => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [groups, setGroups] = useState<NearGroupView[] | null>(null);
  const [page, setPage] = useState(0);
  const load = async () => {
    const g = await call(() => backend.importNearGroups());
    setGroups(g ?? []);
  };
  useEffect(() => {
    void load();
  }, []);

  if (!groups) return <Loading />;
  if (groups.length === 0) return <p className="muted" style={{ padding: "16px 0" }}>No hay fotos parecidas.</p>;

  const toggle = async (g: NearGroupView, index: number) => {
    const current = g.members.filter((m) => m.discarded).map((m) => m.index);
    const discard = current.includes(index) ? current.filter((i) => i !== index) : [...current, index];
    if (discard.length >= g.members.length) return;
    const plan = await call(() => backend.importSetNearDecision(g.id, discard));
    if (plan) {
      onPlan(plan);
      // Solo cambió este grupo: se actualiza aquí, sin volver a pedir miles de grupos.
      setGroups((all) => (all ? applyNearDecision(all, g.id, discard) : all));
    }
  };

  const pages = Math.ceil(groups.length / NEAR_PAGE);
  const current = Math.min(page, Math.max(0, pages - 1));
  const shown = groups.slice(current * NEAR_PAGE, (current + 1) * NEAR_PAGE);

  return (
    <div className="stack">
      <p className="muted">
        Fotos que se ven iguales pero no son idénticas (por ejemplo, una reenviada por WhatsApp). Nada se descarta solo:
        marca las que no quieras. Siempre queda al menos una de cada grupo.
      </p>
      {shown.map((g, i) => {
        const kept = g.members.filter((m) => !m.discarded).length;
        return (
          <div key={g.id} className="near-group">
            <div className="row">
              <strong>Grupo {formatCount(current * NEAR_PAGE + i + 1)}</strong>
              <span className="muted">
                se conservan {kept} de {g.members.length}
              </span>
            </div>
            <div className="near-members">
              {g.members.map((m) => (
                <div key={m.index} className={`near-member${m.discarded ? " discarded" : ""}`}>
                  <img src={media.thumb(m.hash)} alt="" />
                  <div className="info">
                    <strong className="ellipsis" title={m.source}>
                      {basename(m.source)}
                    </strong>
                    <span className="muted">
                      {m.width && m.height ? `${m.width} × ${m.height} · ` : ""}
                      {formatBytes(m.size)}
                    </span>
                    <span className="muted">{formatCapture(m.capture)}</span>
                    <span className="faint">{m.camera ?? "Sin datos de cámara"}</span>
                    <button
                      className={`btn btn-sm${m.discarded ? "" : " btn-danger"}`}
                      disabled={!m.discarded && kept <= 1}
                      onClick={() => void toggle(g, m.index)}
                    >
                      {m.discarded ? "Conservar" : "Descartar"}
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </div>
        );
      })}
      {pages > 1 && (
        <div className="row">
          <Pager page={current} pages={pages} onPage={setPage} />
          <span className="muted">{plural(groups.length, "grupo", "grupos")}</span>
        </div>
      )}
    </div>
  );
}
