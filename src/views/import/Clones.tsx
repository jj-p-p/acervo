// Familias de clones lado a lado (ADR-0015): el maestro destacado y sus clones, con casilla
// para desmarcar un clon (se importa como foto propia) y "Usar como maestro".

import { useCallback, useEffect, useState } from "react";
import type { CloneFamily, FamilyMember, PlanSummary, PlanView } from "../../api/types.ts";
import { media } from "../../api/media.ts";
import { useApp, useCall } from "../../context.tsx";
import { Loading } from "../../components/ui.tsx";
import {
  CLONE_HELP,
  CLONE_LABELS,
  CLONE_REASONS,
  canUseAsMaster,
  familySavings,
  filterFamilies,
  isCloneReason,
  megapixels,
  type CloneReason,
} from "../../lib/clones.ts";
import { basename, formatBytes, formatCapture, formatCount } from "../../lib/format.ts";

const PAGE = 40;

const countFor = (s: PlanSummary, r: CloneReason) =>
  r === "duplicate" ? s.duplicates : r === "raw_twin" ? s.rawTwins : r === "export" ? s.exports : s.resized;

export function Clones({ summary, onPlan }: { summary: PlanSummary; onPlan: (p: PlanView) => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [filter, setFilter] = useState<CloneReason | null>(null);
  const [page, setPage] = useState(0);
  const [data, setData] = useState<{ total: number; families: CloneFamily[] } | null>(null);
  const [busy, setBusy] = useState(false);

  const load = useCallback(async () => {
    const d = await call(() => backend.importCloneFamilies(page * PAGE, PAGE));
    setData(d ?? { total: 0, families: [] });
  }, [backend, call, page]);

  useEffect(() => {
    void load();
  }, [load]);

  const act = async (fn: () => Promise<PlanView>) => {
    setBusy(true);
    const plan = await call(fn);
    setBusy(false);
    if (plan) {
      onPlan(plan);
      await load();
    }
  };

  if (!data) return <Loading />;
  if (data.total === 0) return <p className="muted" style={{ padding: "16px 0" }}>No se encontraron clones.</p>;
  const shown = filterFamilies(data.families, filter);
  const pages = Math.ceil(data.total / PAGE);

  return (
    <div className="stack">
      <p className="muted">
        Cada familia tiene un maestro (el original que entra a la biblioteca) y sus clones, que no entran ni se tocan
        ahora. Desmarca un clon si quieres conservarlo como foto propia. En total, los clones ocupan{" "}
        <strong>{formatBytes(summary.cloneBytes)}</strong>.
      </p>
      <div className="row wrap">
        <button className="chip" aria-pressed={filter === null} onClick={() => setFilter(null)}>
          Todas
        </button>
        {CLONE_REASONS.map((r) => (
          <button key={r} className="chip" aria-pressed={filter === r} onClick={() => setFilter(r)} title={CLONE_HELP[r]}>
            {CLONE_LABELS[r]} <span className="count">{formatCount(countFor(summary, r))}</span>
          </button>
        ))}
      </div>
      {filter && <p className="faint">{CLONE_HELP[filter]}</p>}
      {shown.length === 0 && <p className="muted">Ninguna familia de esta página tiene clones de esa clase.</p>}
      {shown.map((f) => (
        <div key={f.id} className="near-group">
          <div className="row">
            <strong>Familia {f.id}</strong>
            <span className="muted">
              {f.clones.length} {f.clones.length === 1 ? "clon" : "clones"} · se liberarían {formatBytes(familySavings(f))}
            </span>
          </div>
          <div className="near-members">
            <Member m={f.master} master />
            {f.clones.map((c) => (
              <Member
                key={c.index}
                m={c}
                disabled={busy}
                onKept={(kept) => void act(() => backend.importSetCloneKept(c.index, kept))}
                onMaster={canUseAsMaster(f, c.index) ? () => void act(() => backend.importSetMaster(f.id, c.index)) : undefined}
              />
            ))}
          </div>
        </div>
      ))}
      {pages > 1 && (
        <div className="row">
          <button className="btn btn-sm" disabled={page === 0} onClick={() => setPage((p) => p - 1)}>
            Anterior
          </button>
          <span className="muted">
            Página {page + 1} de {pages} ({formatCount(data.total)} familias)
          </span>
          <button className="btn btn-sm" disabled={page >= pages - 1} onClick={() => setPage((p) => p + 1)}>
            Siguiente
          </button>
        </div>
      )}
    </div>
  );
}

function Member(props: { m: FamilyMember; master?: boolean; disabled?: boolean; onKept?: (kept: boolean) => void; onMaster?: () => void }) {
  const { m, master } = props;
  const dims = m.width && m.height ? `${m.width} × ${m.height}` : null;
  return (
    <div
      className={`near-member${!master && m.kept ? " discarded" : ""}`}
      style={master ? { borderColor: "var(--accent)", boxShadow: "0 0 0 1px var(--accent)" } : undefined}
    >
      <img src={media.thumb(m.hash)} alt="" loading="lazy" />
      <div className="info">
        {master ? (
          <span className="badge badge-accent" style={{ alignSelf: "flex-start" }}>
            Maestro: entra a la biblioteca
          </span>
        ) : (
          <span className="badge badge-warn" style={{ alignSelf: "flex-start" }}>
            {isCloneReason(m.reason) ? CLONE_LABELS[m.reason] : "Clon"}
          </span>
        )}
        <strong className="ellipsis" title={m.source}>
          {basename(m.source)}
        </strong>
        <span className="faint mono ellipsis" title={m.source} style={{ fontSize: 11.5 }}>
          {m.source}
        </span>
        <span className="muted">
          {[dims, megapixels(m), formatBytes(m.size)].filter(Boolean).join(" · ")}
        </span>
        <span className="muted">{formatCapture(m.capture)}</span>
        <span className="faint">{[m.camera, m.software].filter(Boolean).join(" · ") || "Sin datos de cámara"}</span>
        {!master && (
          <div className="row wrap" style={{ marginTop: 4 }}>
            <label className="check">
              <input type="checkbox" checked={!m.kept} disabled={props.disabled} onChange={(e) => props.onKept?.(!e.target.checked)} />
              Es un clon
            </label>
            {props.onMaster && (
              <button className="btn btn-sm" disabled={props.disabled} onClick={props.onMaster}>
                Usar como maestro
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}
