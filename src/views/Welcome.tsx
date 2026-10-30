// Bienvenida: crear una biblioteca nueva o abrir una existente.

import { useState } from "react";
import type { AppState, LibraryInfo } from "../api/types.ts";
import { errorText, useApp } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { Notice } from "../components/ui.tsx";

export function Welcome({ state, onOpened }: { state: AppState; onOpened: (info: LibraryInfo) => void }) {
  const { backend } = useApp();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async (fn: () => Promise<LibraryInfo>) => {
    setBusy(true);
    setError(null);
    try {
      onOpened(await fn());
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const create = () =>
    run(async () => {
      const path = await backend.pickFolder("Elige una carpeta vacía para la biblioteca");
      if (path) return backend.libraryCreate(path);
      throw new Error("No elegiste ninguna carpeta.");
    });

  const open = (known?: string) =>
    run(async () => {
      const path = known ?? (await backend.pickFolder("Elige la carpeta de una biblioteca de Acervo"));
      if (path) return backend.libraryOpen(path);
      throw new Error("No elegiste ninguna carpeta.");
    });

  return (
    <div className="welcome">
      <div className="welcome-card">
        <div className="welcome-logo">
          <Icon name="logo" size={44} />
          <div>
            <h1>Acervo</h1>
            <p className="muted">Todas tus fotos y videos, ordenados por fecha, sin duplicados y en tu PC.</p>
          </div>
        </div>

        <button className="choice" disabled={busy} onClick={() => void create()}>
          <Icon name="folder-plus" size={28} />
          <span className="stack" style={{ gap: 2 }}>
            <strong>Crear una biblioteca nueva</strong>
            <span className="muted">
              Elige una carpeta vacía (idealmente en el disco con más espacio). Ahí quedarán tus fotos ordenadas en
              carpetas por año y mes.
            </span>
          </span>
        </button>

        <button className="choice" disabled={busy} onClick={() => void open()}>
          <Icon name="folder" size={28} />
          <span className="stack" style={{ gap: 2 }}>
            <strong>Abrir una biblioteca existente</strong>
            <span className="muted">La carpeta que contiene la subcarpeta oculta .acervo.</span>
          </span>
        </button>

        {error && <Notice kind="danger">{error}</Notice>}

        {state.recentLibraries.length > 0 && (
          <div>
            <div className="section-title">Recientes</div>
            <div className="recent">
              {state.recentLibraries.map((p) => (
                <button key={p} disabled={busy} onClick={() => void open(p)}>
                  <Icon name="folder" size={16} />
                  <span className="ellipsis">{p}</span>
                </button>
              ))}
            </div>
          </div>
        )}
        <p className="faint" style={{ fontSize: 12.5 }}>
          Versión {state.version}. Todo se procesa en este equipo: nada sale a internet.
        </p>
      </div>
    </div>
  );
}
