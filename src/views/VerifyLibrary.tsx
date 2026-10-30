// Verificar biblioteca (ADR-0019): relee cada archivo y lo compara con lo importado. Solo lee.
// El estado vive fuera del componente: si cambias de pestaña mientras verifica, al volver se
// ve el avance o el resultado, no el botón de empezar.

import { useSyncExternalStore } from "react";
import type { Backend } from "../api/backend.ts";
import type { JobProgress, VerifyReport } from "../api/types.ts";
import { errorText, useApp, useCall } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { ActivityLog, JobControls, useActivityLog } from "../components/JobPanel.tsx";
import { JobProgressView, Notice } from "../components/ui.tsx";
import { trackJob } from "../jobStore.ts";
import {
  LAST_VERIFY_KEY,
  groupProblems,
  issueText,
  lastVerifyOf,
  lastVerifyText,
  parseLastVerify,
  verifySummary,
  type LastVerify,
} from "../lib/verify.ts";

/** Cuántos problemas de cada tipo se listan; el resto queda en el registro. */
const SHOWN = 200;

interface VerifyState {
  running: boolean;
  progress: JobProgress | null;
  result: VerifyReport | null;
  error: string | null;
  last: LastVerify | null;
}

function readLast(): LastVerify | null {
  try {
    return parseLastVerify(window.localStorage.getItem(LAST_VERIFY_KEY));
  } catch {
    return null;
  }
}

let state: VerifyState = { running: false, progress: null, result: null, error: null, last: readLast() };
const listeners = new Set<() => void>();
function set(patch: Partial<VerifyState>) {
  state = { ...state, ...patch };
  for (const l of listeners) l();
}

async function runVerify(backend: Backend) {
  if (state.running) return;
  set({ running: true, progress: null, result: null, error: null });
  let off: (() => void) | undefined;
  try {
    off = await backend.onProgress((p) => p.job === "verify" && set({ progress: p }));
    const r = await trackJob("verify", backend.libraryVerify());
    const last = lastVerifyOf(r, Date.now());
    try {
      window.localStorage.setItem(LAST_VERIFY_KEY, JSON.stringify(last));
    } catch {
      // Sin almacenamiento solo se pierde el resumen de la próxima sesión.
    }
    set({ result: r, last });
  } catch (e) {
    set({ error: errorText(e) });
  } finally {
    off?.();
    set({ running: false, progress: null });
  }
}

export function VerifyLibrary() {
  const { backend } = useApp();
  const call = useCall();
  const v = useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => state,
  );
  const activity = useActivityLog(["verify"]);
  const { running, progress, result, error, last } = v;

  const summary = result ? verifySummary(result) : null;
  return (
    <div className="card stack">
      <div className="row" style={{ alignItems: "flex-start", gap: 14 }}>
        <Icon name="shield" size={22} />
        <div className="stack" style={{ gap: 3, flex: 1, minWidth: 0 }}>
          <strong>Verificar biblioteca</strong>
          <span className="muted">
            Relee del disco cada archivo de la biblioteca y comprueba que sigue idéntico al que se importó. Solo lee: no
            cambia, mueve ni elimina nada. En un disco grande puede tardar horas; puedes pausarla o cancelarla.
          </span>
          {last && !running && <span className="faint">{lastVerifyText(last, Date.now())}.</span>}
        </div>
        <button
          className="btn btn-sm"
          onClick={() => {
            activity.clear();
            void runVerify(backend);
          }}
          disabled={running}
        >
          <Icon name="check" size={14} /> {running ? "Verificando…" : "Verificar"}
        </button>
      </div>
      {running && (
        <>
          <JobProgressView progress={progress} fallback="Comenzando" />
          <JobControls progress={progress} onCancel={() => void call(() => backend.importCancel())} />
        </>
      )}
      {error && <Notice kind="danger">{error}</Notice>}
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
