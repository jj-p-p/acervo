// Aviso bloqueante al abrir una biblioteca cuya recuperación encontró algo (ADR-0024).

import type { Problem, RecoveryReport } from "../api/types.ts";
import { recoverySummary } from "../lib/recovery.ts";
import { Dialog, Notice } from "./ui.tsx";

function List({ items }: { items: Problem[] }) {
  return (
    <ul className="stack" style={{ gap: 6, paddingLeft: 18, margin: 0 }}>
      {items.map((x, i) => (
        <li key={`${x.path}-${i}`} className="selectable">
          <span className="mono">{x.path}</span>
          <div className="muted">{x.error}</div>
        </li>
      ))}
    </ul>
  );
}

export function RecoveryDialog({ report, onClose }: { report: RecoveryReport; onClose: () => void }) {
  const s = recoverySummary(report);
  return (
    <Dialog
      title={s.title}
      icon="alert"
      wide
      dismissable={false}
      onClose={onClose}
      footer={
        <button className="btn btn-primary" data-autofocus onClick={onClose}>
          Entendido
        </button>
      }
    >
      <div className="stack" style={{ gap: 12 }}>
        <Notice kind={s.serious ? "danger" : "warn"}>{s.intro}</Notice>
        {s.alerts.length > 0 && <List items={s.alerts} />}
        {s.problems.length > 0 && <List items={s.problems} />}
        {s.more > 0 && (
          <p className="muted">
            Y {s.more} más. La lista completa quedó en el registro de diagnóstico (registro.log).
          </p>
        )}
      </div>
    </Dialog>
  );
}
