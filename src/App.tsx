// Raíz de la interfaz: bienvenida si no hay biblioteca abierta; si no, barra lateral y vistas.

import { useCallback, useEffect, useState } from "react";
import type { AppState, ImportMode, RecoveryReport } from "./api/types.ts";
import { applyTheme } from "./lib/theme.ts";
import { useApp, useCall } from "./context.tsx";
import { Icon, type IconName } from "./components/Icon.tsx";
import { Loading } from "./components/ui.tsx";
import { ErrorBoundary } from "./components/ErrorBoundary.tsx";
import { RecoveryDialog } from "./components/RecoveryDialog.tsx";
import { needsAttention } from "./lib/recovery.ts";
import { Welcome } from "./views/Welcome.tsx";
import { LibraryView } from "./views/library/LibraryView.tsx";
import { ImportView } from "./views/import/ImportView.tsx";
import { PeopleView } from "./views/PeopleView.tsx";
import { HistoryView } from "./views/HistoryView.tsx";
import { SettingsView } from "./views/SettingsView.tsx";
import { ReleaseView } from "./views/ReleaseView.tsx";
import { formatCount } from "./lib/format.ts";

export type Route =
  | { view: "library" }
  | { view: "import" }
  | { view: "people" }
  | { view: "history" }
  | { view: "settings" }
  | { view: "release"; importBatchId: number; mode: ImportMode | null };

const NAV: { view: "library" | "import" | "people" | "history" | "settings"; label: string; icon: IconName }[] = [
  { view: "library", label: "Biblioteca", icon: "grid" },
  { view: "import", label: "Importar", icon: "import" },
  { view: "people", label: "Personas", icon: "people" },
  { view: "history", label: "Historial", icon: "history" },
  { view: "settings", label: "Ajustes", icon: "settings" },
];

export function App() {
  const { backend } = useApp();
  const call = useCall();
  const [state, setState] = useState<AppState | null>(null);
  const [route, setRoute] = useState<Route>({ view: "library" });
  // Último "Eliminar clones" abierto: se mantiene montado aunque se cambie de pestaña.
  const [release, setRelease] = useState<{ importBatchId: number; mode: ImportMode | null } | null>(null);
  useEffect(() => {
    if (route.view === "release") setRelease({ importBatchId: route.importBatchId, mode: route.mode });
  }, [route]);
  // Cambia cuando la biblioteca cambió (importar, deshacer, liberar) para recargar vistas.
  const [revision, setRevision] = useState(0);
  const [loadError, setLoadError] = useState<string | null>(null);
  // Lo que la recuperación encontró al abrir la biblioteca (ADR-0024).
  const [recovery, setRecovery] = useState<RecoveryReport | null>(null);

  const refresh = useCallback(async () => {
    try {
      setState(await backend.appState());
      setLoadError(null);
    } catch (e) {
      setLoadError(String(e));
    }
  }, [backend]);

  useEffect(() => {
    void refresh();
    backend.settingsGet().then(
      (s) => applyTheme(s.theme),
      () => undefined,
    );
  }, [backend, refresh]);

  const changed = useCallback(() => {
    setRevision((r) => r + 1);
    void refresh();
  }, [refresh]);

  if (loadError) {
    return (
      <div className="welcome">
        <div className="welcome-card">
          <h1>No se pudo iniciar</h1>
          <p className="muted selectable">{loadError}</p>
          <button className="btn btn-primary" onClick={() => void refresh()}>
            Reintentar
          </button>
        </div>
      </div>
    );
  }
  if (!state) return <Loading label="Abriendo Acervo" />;
  const recoveryDialog = recovery && <RecoveryDialog report={recovery} onClose={() => setRecovery(null)} />;
  if (!state.library) {
    return (
      <>
        <Welcome
          state={state}
          onOpened={(info) => {
            setRoute({ view: "library" });
            setRecovery(info.recovery && needsAttention(info.recovery) ? info.recovery : null);
            changed();
          }}
        />
        {recoveryDialog}
      </>
    );
  }

  const lib = state.library;
  const current = route.view === "release" ? "history" : route.view;
  return (
    <div className="app">
      <nav className="sidebar" aria-label="Secciones">
        <div className="brand">
          <Icon name="logo" size={26} />
          <span className="brand-name">Acervo</span>
        </div>
        {NAV.map((n) => (
          <button
            key={n.view}
            className="nav-item"
            aria-current={current === n.view ? "page" : undefined}
            onClick={() => setRoute({ view: n.view })}
            title={n.label}
          >
            <Icon name={n.icon} />
            <span className="label">{n.label}</span>
          </button>
        ))}
        <div className="sidebar-foot">
          <div className="ellipsis" title={lib.path}>
            <strong>{lib.name}</strong>
          </div>
          <div className="muted ellipsis" title={lib.path}>
            {lib.path}
          </div>
          <div className="faint">{formatCount(lib.itemCount)} elementos</div>
          <button
            className="btn btn-ghost btn-sm"
            style={{ marginTop: 6, paddingLeft: 0 }}
            onClick={async () => {
              await call(() => backend.libraryClose());
              void refresh();
            }}
          >
            <Icon name="folder" size={15} /> Cambiar de biblioteca
          </button>
        </div>
      </nav>
      <main className="main">
        {/* Cada vista con su propio límite de errores: un fallo al dibujar el visor no
            desmonta Importar ni el resto (ADR-0024). */}
        {route.view === "library" && (
          <ErrorBoundary inline>
            <LibraryView revision={revision} onChanged={changed} />
          </ErrorBoundary>
        )}
        {/* Importar y Eliminar clones siguen montadas al cambiar de pestaña: su trabajo corre en
            segundo plano y al volver deben mostrar el progreso, no el paso 1. */}
        <div style={{ display: route.view === "import" ? "contents" : "none" }}>
          <ErrorBoundary inline>
            <ImportView
              onChanged={changed}
              onRelease={(id, mode) => setRoute({ view: "release", importBatchId: id, mode })}
              onDone={() => setRoute({ view: "library" })}
            />
          </ErrorBoundary>
        </div>
        {route.view === "people" && (
          <ErrorBoundary inline>
            <PeopleView revision={revision} onChanged={changed} />
          </ErrorBoundary>
        )}
        {route.view === "history" && (
          <ErrorBoundary inline>
            <HistoryView revision={revision} onChanged={changed} onRelease={(id, mode) => setRoute({ view: "release", importBatchId: id, mode })} />
          </ErrorBoundary>
        )}
        {route.view === "settings" && (
          <ErrorBoundary inline>
            <SettingsView version={state.version} />
          </ErrorBoundary>
        )}
        {release && (
          <div style={{ display: route.view === "release" ? "contents" : "none" }}>
            <ErrorBoundary inline>
              <ReleaseView
                key={release.importBatchId}
                importBatchId={release.importBatchId}
                mode={release.mode}
                onChanged={changed}
                onBack={() => setRoute({ view: "history" })}
              />
            </ErrorBoundary>
          </div>
        )}
      </main>
      {recoveryDialog}
    </div>
  );
}
