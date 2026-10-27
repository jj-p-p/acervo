import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App.tsx";
import { AppProvider } from "./context.tsx";
import { ErrorBoundary } from "./components/ErrorBoundary.tsx";
import { createTauriBackend } from "./api/tauri.ts";
import { createMockBackend } from "./api/mock.ts";
import { setMediaUrls } from "./api/media.ts";
import type { Backend } from "./api/backend.ts";
import "./styles.css";

// Con Tauri se usa el backend real; en el navegador (`pnpm dev`) el simulado.
const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
let backend: Backend;
if (inTauri) {
  backend = createTauriBackend();
} else {
  const mock = createMockBackend();
  backend = mock.backend;
  setMediaUrls(mock.urls);
}

createRoot(document.getElementById("root") as HTMLElement).render(
  <StrictMode>
    <ErrorBoundary>
      <AppProvider backend={backend}>
        <App />
      </AppProvider>
    </ErrorBoundary>
  </StrictMode>,
);
