// Viewer player (ADR-0021): the original if <video> plays it; otherwise, a compatible
// copy prepared on opening (with progress, cancelled on closing or switching video);
// and if that is not possible either, the reason and "Abrir con la app de Windows".

import { useEffect, useRef, useState } from "react";
import { media } from "../../api/media.ts";
import { useApp, useCall } from "../../context.tsx";
import { Icon } from "../../components/Icon.tsx";
import { Loading, ProgressBar } from "../../components/ui.tsx";
import { fromPlayback, isConverting, needsPrepare, onMediaError, onStatus, progressLabel, type VideoView } from "../../lib/videoPlayback.ts";

const POLL_MS = 500;

export function VideoStage({ id, thumb }: { id: number; thumb: string }) {
  const { backend } = useApp();
  const call = useCall();
  const [view, setViewState] = useState<VideoView>({ kind: "loading" });
  // Copy of the view to read it outside render (polling and <video> error).
  const viewRef = useRef<VideoView>(view);
  const setView = (v: VideoView) => {
    viewRef.current = v;
    setViewState(v);
  };
  // Action of the effect in progress, for the <video> error handler.
  const prepareRef = useRef<() => void>(() => undefined);

  useEffect(() => {
    let alive = true;
    let waiting = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    setView({ kind: "loading" });

    const fail = (e: unknown) => {
      if (alive) setView({ kind: "failed", message: e instanceof Error ? e.message : String(e) });
    };
    const poll = () => {
      timer = setTimeout(async () => {
        try {
          const s = await backend.videoStatus(id);
          if (!alive) return;
          const next = onStatus(viewRef.current, s);
          setView(next);
          waiting = isConverting(next);
          if (waiting) poll();
        } catch (e) {
          waiting = false;
          fail(e);
        }
      }, POLL_MS);
    };
    const prepare = () => {
      waiting = true;
      backend.videoPrepare(id).then((s) => {
        if (!alive) return;
        const v = viewRef.current;
        const next = onStatus(v.kind === "converting" ? v : { kind: "converting", progress: null, reason: null }, s);
        setView(next);
        waiting = isConverting(next);
        if (waiting) poll();
      }, (e) => {
        waiting = false;
        fail(e);
      });
    };
    prepareRef.current = prepare;

    backend.videoPlayback(id).then((p) => {
      if (!alive) return;
      setView(fromPlayback(p));
      if (needsPrepare(p)) prepare();
      else if (p.proxy.state === "running") {
        waiting = true;
        poll();
      }
    }, fail);

    return () => {
      alive = false;
      clearTimeout(timer);
      // Closing the viewer or moving to another video cancels the copy that was awaited.
      if (waiting) void backend.videoCancel(id).catch(() => undefined);
    };
  }, [backend, id]);

  const openExternal = (
    <button className="btn" onClick={() => void call(() => backend.itemOpenExternal(id))}>
      <Icon name="external" size={16} /> Abrir con la app de Windows
    </button>
  );

  switch (view.kind) {
    case "loading":
      return <Loading />;
    case "play":
      return (
        <video
          key={view.source}
          className="viewer-video"
          src={view.source === "proxy" ? media.proxy(id) : media.video(id)}
          controls
          autoPlay
          onError={() => {
            const r = onMediaError(view);
            setView(r.view);
            if (r.prepare) prepareRef.current();
          }}
        />
      );
    case "converting":
      return (
        <div className="stack video-state" role="status" aria-live="polite">
          <img className="viewer-img" style={{ maxHeight: "50vh" }} src={thumb} alt="" />
          <p>{progressLabel(view.progress)}</p>
          <div style={{ width: 280 }}>
            <ProgressBar ratio={view.progress} label="Avance de la copia compatible" />
          </div>
          <p className="video-state-note">
            {view.reason ? `${view.reason[0].toUpperCase()}${view.reason.slice(1)}. ` : ""}La copia se guarda para la próxima vez; el original no se modifica.
            Si cierras el visor, la preparación se detiene.
          </p>
          <BackgroundToggle />
          {openExternal}
        </div>
      );
    case "failed":
      return (
        <div className="stack video-state" role="alert">
          <img className="viewer-img" style={{ maxHeight: "50vh" }} src={thumb} alt="" />
          <p>{view.message}</p>
          {openExternal}
        </div>
      );
  }
}

/**
 * Offers to prepare videos in the background (setting `videoProxiesBackground`) so as not to
 * have to wait with the viewer open. It disappears if already enabled.
 */
function BackgroundToggle() {
  const { backend } = useApp();
  const call = useCall();
  const [state, setState] = useState<"unknown" | "off" | "on" | "enabled">("unknown");
  useEffect(() => {
    let alive = true;
    backend.settingsGet().then(
      (s) => alive && setState(s.videoProxiesBackground ? "on" : "off"),
      () => undefined,
    );
    return () => {
      alive = false;
    };
  }, [backend]);
  if (state === "unknown" || state === "on") return null;
  if (state === "enabled") {
    return <p className="video-state-note">Listo: los videos se prepararán en segundo plano mientras no haya una importación en curso.</p>;
  }
  return (
    <button
      className="btn btn-ghost btn-sm"
      onClick={async () => {
        const s = await call(() => backend.settingsGet());
        if (!s) return;
        if (await call(() => backend.settingsSet({ ...s, videoProxiesBackground: true }).then(() => true))) setState("enabled");
      }}
    >
      Preparar los videos en segundo plano
    </button>
  );
}
