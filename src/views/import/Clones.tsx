// Familias de versiones lado a lado (ADR-0015 y ADR-0016): el maestro destacado, qué se
// conserva por la política, decisiones manuales por miembro y "Usar como maestro".

import { useCallback, useEffect, useState } from "react";
import type { CloneFamily, FamilyMember, PlanSummary, PlanView } from "../../api/types.ts";
import { media } from "../../api/media.ts";
import { errorText, useApp, useCall } from "../../context.tsx";
import { Loading, Notice } from "../../components/ui.tsx";
import {
  CLONE_HELP,
  CLONE_LABELS,
  CLONE_REASONS,
  canUseAsMaster,
  clonesOf,
  familySavings,
  filterFamilies,
  isCloneReason,
  keptCount,
  megapixels,
  wouldEmpty,
  type CloneReason,
} from "../../lib/clones.ts";
import { KIND_LABELS } from "../../lib/retention.ts";
import { basename, formatBytes, formatCapture, formatCount } from "../../lib/format.ts";

const PAGE = 40;

const countFor = (s: PlanSummary, r: CloneReason) =>
  r === "duplicate"
    ? s.duplicates
    : r === "raw_twin"
      ? s.rawTwins
      : r === "raw_discarded"
        ? s.rawDiscarded
        : r === "export"
          ? s.exports
          : s.resized;

export function Clones({ summary, onPlan }: { summary: PlanSummary; onPlan: (p: PlanView) => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [filter, setFilter] = useState<CloneReason | null>(null);
  const [page, setPage] = useState(0);
  const [data, setData] = useState<{ total: number; families: CloneFamily[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const [familyError, setFamilyError] = useState<{ id: number; text: string } | null>(null);

  const load = useCallback(async () => {
    const d = await call(() => backend.importCloneFamilies(page * PAGE, PAGE));
    setData(d ?? { total: 0, families: [] });
  }, [backend, call, page]);

  useEffect(() => {
    void load();
  }, [load, summary]);

  /** Los rechazos del backend (familia vacía, etc.) se muestran dentro de la familia. */
  const act = async (familyId: number, fn: () => Promise<PlanView>) => {
    setBusy(true);
    setFamilyError(null);
    try {
      onPlan(await fn());
      await load();
    } catch (e) {
      setFamilyError({ id: familyId, text: errorText(e) });
    } finally {
      setBusy(false);
    }
  };

  if (!data) return <Loading />;
  if (data.total === 0) return <p className="muted" style={{ padding: "16px 0" }}>No hay fotos con varias versiones ni copias.</p>;
  const shown = filterFamilies(data.families, filter);
  const pages = Math.ceil(data.total / PAGE);

  return (
    <div className="stack">
      <p className="muted">
        Cada familia reúne las versiones de una misma toma. El maestro y las versiones que conservas entran a la
        biblioteca; los clones no entran ni se tocan ahora. Los clones ocupan <strong>{formatBytes(summary.cloneBytes)}</strong>.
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
              {keptCount(f)} {keptCount(f) === 1 ? "se conserva" : "se conservan"} · {clonesOf(f).length}{" "}
              {clonesOf(f).length === 1 ? "clon" : "clones"} ({formatBytes(familySavings(f))})
            </span>
          </div>
          {familyError?.id === f.id && (
            <div style={{ marginTop: 8 }}>
              <Notice kind="danger">{familyError.text}</Notice>
            </div>
          )}
          <div className="near-members">
            {f.members.map((m) => (
              <Member
                key={m.index}
                m={m}
                disabled={busy}
                emptyGuard={wouldEmpty(f, m.index)}
                onKept={(kept) => void act(f.id, () => backend.importSetMemberKept(m.index, kept))}
                onMaster={canUseAsMaster(f, m.index) ? () => void act(f.id, () => backend.importSetMaster(f.id, m.index)) : undefined}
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

interface MemberProps {
  m: FamilyMember;
  disabled: boolean;
  /** Desmarcarlo dejaría la familia sin versiones. */
  emptyGuard: boolean;
  onKept(kept: boolean | null): void;
  onMaster?: () => void;
}

function Member({ m, disabled, emptyGuard, onKept, onMaster }: MemberProps) {
  const dims = m.width && m.height ? `${m.width} × ${m.height}` : null;
  const duplicate = m.reason === "duplicate";
  const badge = m.master
    ? { cls: "badge-accent", text: "Maestro" }
    : m.kept
      ? { cls: "badge-ok", text: "Se conserva" }
      : { cls: "", text: isCloneReason(m.reason) ? `Clon: ${CLONE_LABELS[m.reason].toLowerCase()}` : "Clon" };
  return (
    <div
      className={`near-member${m.kept ? "" : " discarded"}`}
      style={m.master ? { borderColor: "var(--accent)", boxShadow: "0 0 0 1px var(--accent)" } : undefined}
    >
      <img src={media.thumb(m.hash)} alt="" loading="lazy" />
      <div className="info">
        <div className="row wrap" style={{ gap: 4 }}>
          <span className={`badge ${badge.cls}`}>{badge.text}</span>
          <span className="badge">{KIND_LABELS[m.kind]}</span>
          {m.manual && <span className="badge badge-accent" title="Decisión tuya, no de la política">a mano</span>}
        </div>
        <strong className="ellipsis" title={m.source}>
          {basename(m.source)}
        </strong>
        <span className="faint mono ellipsis" title={m.source} style={{ fontSize: 11.5 }}>
          {m.source}
        </span>
        <span className="muted">{[dims, megapixels(m), formatBytes(m.size)].filter(Boolean).join(" · ")}</span>
        <span className="muted">{formatCapture(m.capture)}</span>
        <span className="faint">{[m.camera, m.software].filter(Boolean).join(" · ") || "Sin datos de cámara"}</span>
        <div className="row wrap" style={{ marginTop: 4 }}>
          <label className="check" title={m.master ? "El maestro siempre se conserva" : duplicate ? "Las copias idénticas nunca se guardan dos veces" : undefined}>
            <input
              type="checkbox"
              checked={m.kept}
              disabled={disabled || m.master || duplicate || emptyGuard}
              onChange={(e) => onKept(e.target.checked)}
            />
            Conservar
          </label>
          {m.manual && (
            <button className="btn btn-sm btn-ghost" disabled={disabled} onClick={() => onKept(null)}>
              Volver a la política
            </button>
          )}
          {onMaster && (
            <button className="btn btn-sm" disabled={disabled} onClick={onMaster}>
              Usar como maestro
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
