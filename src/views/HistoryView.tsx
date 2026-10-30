// Historial de lotes (importaciones, ajustes de fecha, liberaciones, mejoras de video) con deshacer.

import { useCallback, useEffect, useState } from "react";
import type { BatchInfo, JobProgress, UndoReport } from "../api/types.ts";
import { useApp, useCall } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { Dialog, Empty, JobProgressView, Loading, Notice } from "../components/ui.tsx";
import { formatInstant, plural } from "../lib/format.ts";
import { VerifyLibrary } from "./VerifyLibrary.tsx";

const KIND: Record<BatchInfo["kind"], string> = {
  import: "Importación",
  adjust: "Ajuste de fecha",
  release: "Eliminación de clones",
  enhance: "Mejora de videos",
};

const STATE: Record<BatchInfo["state"], { label: string; cls: string }> = {
  running: { label: "En curso", cls: "badge-accent" },
  done: { label: "Terminado", cls: "badge-ok" },
  failed: { label: "Con errores", cls: "badge-danger" },
  cancelled: { label: "Cancelado", cls: "badge-warn" },
  undone: { label: "Deshecho", cls: "" },
};

interface Props {
  revision: number;
  onChanged(): void;
  onRelease(importBatchId: number, mode: BatchInfo["mode"]): void;
}

export function HistoryView({ revision, onChanged, onRelease }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const [batches, setBatches] = useState<BatchInfo[] | null>(null);
  const [confirm, setConfirm] = useState<BatchInfo | null>(null);
  const [undoing, setUndoing] = useState(false);
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [result, setResult] = useState<UndoReport | null>(null);

  const load = useCallback(async () => {
    const b = await call(() => backend.batchesList());
    setBatches(b ?? []);
  }, [backend, call]);

  useEffect(() => {
    void load();
  }, [load, revision]);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void backend.onProgress((p) => p.job === "undo" && setProgress(p)).then((u) => (alive ? (off = u) : u()));
    return () => {
      alive = false;
      off?.();
    };
  }, [backend]);

  const undo = async () => {
    if (!confirm) return;
    setUndoing(true);
    setProgress(null);
    const r = await call(() => backend.batchUndo(confirm.id));
    setUndoing(false);
    setConfirm(null);
    if (r) {
      setResult(r);
      onChanged();
      void load();
    }
  };

  return (
    <div className="page">
      <div className="page-narrow" style={{ margin: "0 auto" }}>
        <div className="page-head">
          <h1>Historial</h1>
        </div>
        <VerifyLibrary />
        {result && (
          <div style={{ marginBottom: 14 }}>
            <Notice kind={result.problems.length ? "warn" : "ok"}>
              <strong>
                Deshecho: {plural(result.restored, "archivo devuelto", "archivos devueltos")} a su lugar,{" "}
                {plural(result.removed, "copia quitada", "copias quitadas")} de la biblioteca.
              </strong>
              {result.problems.map((p) => (
                <span key={p.path} className="selectable">
                  <span className="mono">{p.path}</span>: {p.error}
                </span>
              ))}
            </Notice>
          </div>
        )}
        {!batches ? (
          <Loading />
        ) : batches.length === 0 ? (
          <Empty icon="history" title="Todavía no hay nada en el historial">
            <p>Cada importación, ajuste de fecha o liberación de espacio queda aquí y se puede deshacer.</p>
          </Empty>
        ) : (
          <div className="stack">
            {batches.map((b) => (
              <div key={b.id} className="card row" style={{ alignItems: "flex-start", gap: 14 }}>
                <Icon name={b.kind === "import" ? "import" : b.kind === "adjust" ? "clock" : b.kind === "enhance" ? "sparkle" : "shield"} size={22} />
                <div className="stack" style={{ gap: 3, flex: 1, minWidth: 0 }}>
                  <div className="row">
                    <strong>
                      {KIND[b.kind]} n.º {b.id}
                    </strong>
                    {b.mode && <span className="badge">{b.mode === "copy" ? "copiar" : "mover"}</span>}
                    <span className={`badge ${STATE[b.state].cls}`}>{STATE[b.state].label}</span>
                  </div>
                  <span className="muted">
                    {formatInstant(b.startedAt)} · {plural(b.items, "elemento", "elementos")}
                  </span>
                  {b.sources.length > 0 && (
                    <span className="faint mono ellipsis" title={b.sources.join("\n")}>
                      {b.sources.join(" · ")}
                    </span>
                  )}
                </div>
                <div className="row">
                  {b.kind === "import" && b.state === "done" && (
                    <button className="btn btn-sm" onClick={() => onRelease(b.id, b.mode)}>
                      <Icon name="shield" size={14} /> Eliminar clones
                    </button>
                  )}
                  {b.state !== "undone" && b.state !== "running" && (
                    <button className="btn btn-sm" onClick={() => setConfirm(b)}>
                      <Icon name="undo" size={14} /> Deshacer
                    </button>
                  )}
                </div>
              </div>
            ))}
          </div>
        )}
      </div>
      {confirm && (
        <Dialog
          title={`Deshacer ${KIND[confirm.kind].toLowerCase()} n.º ${confirm.id}`}
          icon="undo"
          onClose={() => setConfirm(null)}
          dismissable={!undoing}
          footer={
            <>
              <button className="btn" onClick={() => setConfirm(null)} disabled={undoing}>
                Cancelar
              </button>
              <button className="btn btn-danger" onClick={() => void undo()} disabled={undoing}>
                {undoing ? "Deshaciendo…" : "Deshacer"}
              </button>
            </>
          }
        >
          <div className="stack">
            <p>
              {confirm.kind === "import" && confirm.mode === "move" && "Los archivos movidos vuelven a su carpeta original (los que venían de otro disco se copian de vuelta con verificación). Si un archivo no puede volver, su copia se conserva en la biblioteca."}
              {confirm.kind === "import" && confirm.mode !== "move" && "Se quitan de la biblioteca solo las copias cuyo original sigue intacto en su lugar. Si borraste o cambiaste un original, su copia se conserva en la biblioteca. Los originales no se tocan."}
              {confirm.kind === "adjust" && "Los archivos recuperan su nombre y su fecha anteriores."}
              {confirm.kind === "enhance" &&
                "Se quitan de la biblioteca las versiones mejoradas que siguen intactas. Los originales no se tocan; si un original ya no está, su versión mejorada se conserva."}
              {confirm.kind === "release" &&
                "Los archivos preparados vuelven a su carpeta original. Lo que ya se eliminó definitivamente no se puede recuperar."}
            </p>
            {undoing && <JobProgressView progress={progress} fallback="Comenzando" />}
          </div>
        </Dialog>
      )}
    </div>
  );
}
