// Verificar biblioteca (ADR-0019): relee cada archivo y lo compara con lo importado. Solo lee.

import { useEffect, useState } from "react";
import type { JobProgress, VerifyReport } from "../api/types.ts";
import { useApp, useCall } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { ActivityLog, JobControls, useActivityLog } from "../components/JobPanel.tsx";
import { JobProgressView, Notice } from "../components/ui.tsx";
import { groupProblems, issueText, verifySummary } from "../lib/verify.ts";

/** Cuántos problemas de cada tipo se listan; el resto queda en el registro. */
const SHOWN = 200;

export function VerifyLibrary() {
  const { backend } = useApp();
  const call = useCall();
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<JobProgress | null>(null);
  const [result, setResult] = useState<VerifyReport | null>(null);
  const activity = useActivityLog(["verify"]);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void backend.onProgress((p) => p.job === "verify" && setProgress(p)).then((u) => (alive ? (off = u) : u()));
    return () => {
      alive = false;
      off?.();
    };
  }, [backend]);

  const start = async () => {
    setRunning(true);
    setProgress(null);
    setResult(null);
    activity.clear();
    const r = await call(() => backend.libraryVerify());
    setRunning(false);
    setProgress(null);
    if (r) setResult(r);
  };

  const summary = result ? verifySummary(result) : null;
  return (
    <div className="card stack" style={{ marginBottom: 14 }}>
      <div className="row" style={{ alignItems: "flex-start", gap: 14 }}>
        <Icon name="shield" size={22} />
        <div className="stack" style={{ gap: 3, flex: 1, minWidth: 0 }}>
          <strong>Verificar biblioteca</strong>
          <span className="muted">
            Relee del disco cada archivo de la biblioteca y comprueba que sigue idéntico al que se importó. Solo lee: no
            cambia, mueve ni elimina nada. En un disco grande puede tardar horas; puedes pausarla o cancelarla.
          </span>
        </div>
        <button className="btn btn-sm" onClick={() => void start()} disabled={running}>
          <Icon name="check" size={14} /> {running ? "Verificando…" : "Verificar"}
        </button>
      </div>
      {running && (
        <>
          <JobProgressView progress={progress} fallback="Comenzando" />
          <JobControls progress={progress} onCancel={() => void call(() => backend.importCancel())} />
        </>
      )}
      {result && summary && (
        <Notice kind={summary.kind}>
          <strong>{summary.title}</strong>
          {groupProblems(result.problems).map((g) => (
            <div key={g.issue} className="stack" style={{ gap: 2 }}>
              <span>
                {g.label} ({g.items.length}):
              </span>
              {g.items.slice(0, SHOWN).map((p) => (
                <span key={p.relPath} className="selectable">
                  <span className="mono">{p.relPath}</span>
                  {p.companion ? " (compañero)" : ""}
                  {p.issue === "unreadable" ? ` · ${issueText(p)}` : ""}
                </span>
              ))}
              {g.items.length > SHOWN && <span className="muted">y {g.items.length - SHOWN} más; la lista completa está en el registro.</span>}
            </div>
          ))}
        </Notice>
      )}
      {(running || activity.lines.length > 0) && <ActivityLog lines={activity.lines} />}
    </div>
  );
}
