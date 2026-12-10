// Global context: backend, notices (toasts) and utilities to call the backend showing
// errors in a useful way.

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Backend } from "./api/backend.ts";
import { Icon } from "./components/Icon.tsx";

interface Toast {
  id: number;
  kind: "ok" | "error" | "info";
  text: string;
}

interface Ctx {
  backend: Backend;
  toast: (kind: Toast["kind"], text: string) => void;
}

const AppContext = createContext<Ctx | null>(null);

export function useApp(): Ctx {
  const c = useContext(AppContext);
  if (!c) throw new Error("useApp fuera de AppProvider");
  return c;
}

/** Readable text of an error that came from the backend (Tauri delivers strings) or from JS. */
export function errorText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return "Ocurrió un error inesperado.";
}

export function AppProvider({ backend, children }: { backend: Backend; children: ReactNode }) {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const next = useRef(1);
  const toast = useCallback((kind: Toast["kind"], text: string) => {
    const id = next.current++;
    setToasts((t) => [...t.slice(-3), { id, kind, text }]);
    window.setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), kind === "error" ? 9000 : 4000);
  }, []);
  // A rejected promise nobody handled is not left silent (ADR-0024).
  useEffect(() => {
    const onRejection = (e: PromiseRejectionEvent) => {
      console.error("Promesa rechazada sin atender", e.reason);
      toast("error", errorText(e.reason));
    };
    window.addEventListener("unhandledrejection", onRejection);
    return () => window.removeEventListener("unhandledrejection", onRejection);
  }, [toast]);
  const value = useMemo(() => ({ backend, toast }), [backend, toast]);
  return (
    <AppContext.Provider value={value}>
      {children}
      <div className="toasts" aria-live="polite">
        {toasts.map((t) => (
          <div key={t.id} className={`toast toast-${t.kind}`} role={t.kind === "error" ? "alert" : "status"}>
            <Icon name={t.kind === "error" ? "alert" : t.kind === "ok" ? "check" : "info"} />
            <span className="selectable">{t.text}</span>
            <button
              className="btn btn-ghost btn-icon btn-sm"
              aria-label="Cerrar aviso"
              onClick={() => setToasts((all) => all.filter((x) => x.id !== t.id))}
            >
              <Icon name="x" size={14} />
            </button>
          </div>
        ))}
      </div>
    </AppContext.Provider>
  );
}

/** Runs a backend call and shows the error as a notice. Returns undefined if it failed. */
export function useCall() {
  const { toast } = useApp();
  return useCallback(
    async <T,>(fn: () => Promise<T>, okText?: string): Promise<T | undefined> => {
      try {
        const r = await fn();
        if (okText) toast("ok", okText);
        return r;
      } catch (e) {
        toast("error", errorText(e));
        return undefined;
      }
    },
    [toast],
  );
}
