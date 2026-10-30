// Ajustes: tema, reconocimiento de caras, hilos de importación y mantenimiento (verificar).

import { useEffect, useState } from "react";
import type { FacesStatus, Settings } from "../api/types.ts";
import { useApp, useCall } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { Loading } from "../components/ui.tsx";
import { applyTheme } from "../lib/theme.ts";
import { PolicyEditor } from "../components/PolicyEditor.tsx";
import { formatCount } from "../lib/format.ts";
import { VerifyLibrary } from "./VerifyLibrary.tsx";

export function SettingsView({ version }: { version: string }) {
  const { backend } = useApp();
  const call = useCall();
  const [s, setS] = useState<Settings | null>(null);
  const [faces, setFaces] = useState<FacesStatus | null>(null);

  useEffect(() => {
    void call(() => backend.settingsGet()).then((v) => v && setS(v));
    void backend.facesStatus().then(setFaces, () => setFaces(null));
  }, [backend, call]);

  const save = async (next: Settings) => {
    setS(next);
    applyTheme(next.theme);
    await call(() => backend.settingsSet(next));
  };

  if (!s) return <Loading />;
  return (
    <div className="page">
      <div className="page-narrow" style={{ margin: "0 auto", maxWidth: 760 }}>
        <div className="page-head">
          <h1>Ajustes</h1>
        </div>

        <div className="setting">
          <div className="text">
            <strong>Tema</strong>
            <span className="muted">Claro, oscuro o el mismo que Windows.</span>
          </div>
          <div className="seg" role="radiogroup" aria-label="Tema">
            {(
              [
                ["system", "Sistema", "monitor"],
                ["light", "Claro", "sun"],
                ["dark", "Oscuro", "moon"],
              ] as const
            ).map(([value, label, icon]) => (
              <button key={value} role="radio" aria-checked={s.theme === value} aria-pressed={s.theme === value} onClick={() => void save({ ...s, theme: value })}>
                <Icon name={icon} size={15} /> {label}
              </button>
            ))}
          </div>
        </div>

        <div className="setting" style={{ alignItems: "flex-start", flexDirection: "column" }}>
          <div className="text">
            <strong>Qué versiones conservar</strong>
            <span className="muted">
              Cuando una foto existe en varias versiones (RAW, JPG, exportaciones, reescaladas), qué se guarda en la
              biblioteca por defecto. En cada importación puedes cambiarlo, y foto por foto también.
            </span>
          </div>
          <PolicyEditor value={s.retention} onChange={(retention) => void save({ ...s, retention })} />
        </div>

        <div className="setting">
          <div className="text">
            <strong>Reconocimiento de caras</strong>
            <span className="muted">
              Busca caras en segundo plano para que puedas filtrar por persona. Todo se procesa en este equipo.
            </span>
            {faces && (
              <span className="faint">
                {faces.device} · {formatCount(faces.done)} fotos analizadas, {formatCount(faces.pending)} pendientes ·{" "}
                {formatCount(faces.faces)} caras
                {faces.error ? ` · Error: ${faces.error}` : ""}
              </span>
            )}
          </div>
          <label className="check">
            <input type="checkbox" checked={s.facesEnabled} onChange={(e) => void save({ ...s, facesEnabled: e.target.checked })} />
            Activado
          </label>
        </div>

        <div className="setting">
          <div className="text">
            <strong>Dispositivo para las caras</strong>
            <span className="muted">Automático usa la tarjeta gráfica si hay una compatible; si no, el procesador.</span>
          </div>
          <select className="field" value={s.faceDevice} onChange={(e) => void save({ ...s, faceDevice: e.target.value as Settings["faceDevice"] })} aria-label="Dispositivo">
            <option value="auto">Automático</option>
            <option value="cpu">Solo procesador</option>
          </select>
        </div>

        <div className="setting">
          <div className="text">
            <strong>Archivos en paralelo al analizar</strong>
            <span className="muted">Más es más rápido en discos SSD; en discos mecánicos o USB conviene 2.</span>
          </div>
          <select className="field" value={s.importThreads} onChange={(e) => void save({ ...s, importThreads: Number(e.target.value) })} aria-label="Hilos de importación">
            {[1, 2, 4, 6, 8].map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </div>

        <div className="setting">
          <div className="text">
            <strong>Copias de video compatibles en segundo plano</strong>
            <span className="muted">
              Los videos que no se reproducen dentro de Acervo (MTS, AVI, MPG y otros) se convierten al abrirlos. Activado, se
              preparan con prioridad baja mientras no haya una importación en curso, hasta 8 GB en la caché. Los originales no
              se modifican.
            </span>
          </div>
          <label className="check">
            <input
              type="checkbox"
              checked={s.videoProxiesBackground}
              onChange={(e) => void save({ ...s, videoProxiesBackground: e.target.checked })}
            />
            Activado
          </label>
        </div>

        <section className="stack" style={{ gap: 10, padding: "18px 0" }}>
          <h2>Mantenimiento</h2>
          <VerifyLibrary />
        </section>

        <div className="setting" style={{ borderBottom: 0 }}>
          <div className="text">
            <strong>Acerca de</strong>
            <span className="muted">Acervo {version}. Sin telemetría: nada sale de este equipo.</span>
          </div>
        </div>
      </div>
    </div>
  );
}
