// Etiquetar varios ítems a la vez.

import { useState } from "react";
import { useApp, useCall } from "../context.tsx";
import { Dialog } from "../components/ui.tsx";
import { TagEditor } from "./TagEditor.tsx";
import { plural } from "../lib/format.ts";

export function TagDialog({ ids, onClose, onDone }: { ids: number[]; onClose: () => void; onDone: () => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [names, setNames] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const apply = async () => {
    setBusy(true);
    const ok = await call(() => backend.itemsUpdate(ids, { addTags: names }).then(() => true), "Etiquetas agregadas.");
    setBusy(false);
    if (ok) onDone();
  };
  return (
    <Dialog
      title={`Etiquetar ${plural(ids.length, "elemento", "elementos")}`}
      icon="tag"
      onClose={onClose}
      dismissable={!busy}
      footer={
        <>
          <button className="btn" onClick={onClose} disabled={busy}>
            Cancelar
          </button>
          <button className="btn btn-primary" onClick={() => void apply()} disabled={busy || names.length === 0}>
            Agregar etiquetas
          </button>
        </>
      }
    >
      <p className="muted" style={{ marginBottom: 10 }}>
        Las etiquetas se guardan en la biblioteca y en el archivo .xmp de cada foto. Los originales no se tocan.
      </p>
      <TagEditor
        tags={names.map((n, i) => ({ id: -(i + 1), name: n }))}
        onAdd={(more) => setNames((cur) => [...cur, ...more])}
        onRemove={(id) => setNames((cur) => cur.filter((_, i) => -(i + 1) !== id))}
        placeholder="Escribe una etiqueta y pulsa Enter"
      />
    </Dialog>
  );
}
