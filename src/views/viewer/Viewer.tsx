// Visor a pantalla completa: vista previa grande o video, zoom y panel de metadatos. Las caras
// se listan en el panel; solo la que se elige ahí se remarca sobre la foto.

import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ItemDetail, ItemSummary, Person } from "../../api/types.ts";
import { media } from "../../api/media.ts";
import { useApp, useCall } from "../../context.tsx";
import { Icon } from "../../components/Icon.tsx";
import { Loading, Stars } from "../../components/ui.tsx";
import { containRect, faceRect, nextRating, nextZoom, orientedSize, resolvePerson, stepIndex } from "../../lib/view.ts";
import {
  cameraLabel,
  companionLabel,
  dateSourceLabel,
  formatAperture,
  formatBytes,
  formatCapture,
  formatCount,
  formatDuration,
  formatExposure,
  kindLabel,
} from "../../lib/format.ts";
import { TagEditor } from "../TagEditor.tsx";
import { versionKindLabel } from "../../lib/enhance.ts";
import { AdjustDateDialog } from "../AdjustDateDialog.tsx";
import { EnhanceDialog } from "../EnhanceDialog.tsx";
import { VideoStage } from "./VideoStage.tsx";

interface Props {
  index: number;
  total: number;
  itemAt(index: number): ItemSummary | undefined;
  ensure(index: number): void;
  onIndex(index: number): void;
  onClose(): void;
  onChanged(): void;
  version: number;
}

export function Viewer({ index, total, itemAt, ensure, onIndex, onClose, onChanged }: Props) {
  const { backend } = useApp();
  const call = useCall();
  const summary = itemAt(index);
  const [detail, setDetail] = useState<ItemDetail | null>(null);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const [loaded, setLoaded] = useState(false);
  // URL a resolución completa ya descargada: se usa en lugar de la vista previa al acercar.
  const [fullSrc, setFullSrc] = useState<string | null>(null);
  const [faceOpen, setFaceOpen] = useState<number | null>(null);
  // Cara remarcada sobre la foto (clic en su fila del panel).
  const [marked, setMarked] = useState<number | null>(null);
  const [people, setPeople] = useState<Person[]>([]);
  const [adjusting, setAdjusting] = useState(false);
  const [enhancing, setEnhancing] = useState(false);
  // Panel de información: visible por defecto en ventanas anchas; se alterna con "I".
  const [panel, setPanel] = useState(() => typeof window === "undefined" || window.innerWidth > 900);
  const closeRef = useRef<HTMLButtonElement>(null);

  // Al abrir, el foco pasa al visor; al cerrar vuelve a donde estaba (la cuadrícula).
  useEffect(() => {
    const prev = document.activeElement as HTMLElement | null;
    closeRef.current?.focus();
    return () => prev?.focus?.();
  }, []);
  const drag = useRef<{ x: number; y: number; px: number; py: number } | null>(null);
  const [stage, setStage] = useState({ w: 0, h: 0 });
  const stageRef = useRef<HTMLDivElement>(null);

  useEffect(() => ensure(index), [index, ensure]);

  // Versión elegida dentro de la misma toma (ADR-0016); null = la de la cuadrícula.
  const [versionId, setVersionId] = useState<number | null>(null);
  useEffect(() => setVersionId(null), [summary?.id]);
  const id = versionId ?? summary?.id ?? null;
  const reloadDetail = async () => {
    if (id === null) return;
    const d = await call(() => backend.itemDetail(id));
    if (d) setDetail(d);
  };
  useEffect(() => {
    setDetail(null);
    setZoom(1);
    setPan({ x: 0, y: 0 });
    setLoaded(false);
    setFullSrc(null);
    setFaceOpen(null);
    setMarked(null);
    if (id !== null) void reloadDetail();
  }, [id]);

  useEffect(() => {
    void backend.peopleList().then(setPeople, () => setPeople([]));
  }, [backend]);

  useLayoutEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setStage({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const update = async (patch: Parameters<typeof backend.itemsUpdate>[1]) => {
    if (!detail) return;
    const ok = await call(() => backend.itemsUpdate([detail.id], patch).then(() => true));
    if (ok) {
      await reloadDetail();
      onChanged();
    }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || adjusting || enhancing) return;
      if (e.key === "Escape") onClose();
      else if (e.key === "ArrowRight") onIndex(stepIndex(index, 1, total));
      else if (e.key === "ArrowLeft") onIndex(stepIndex(index, -1, total));
      else if (e.key === "+" || e.key === "=") setZoom((z) => nextZoom(z, 1));
      else if (e.key === "-") setZoom((z) => nextZoom(z, -1));
      else if (e.key === "0" && detail) void update({ rating: 0 });
      else if (/^[1-5]$/.test(e.key) && detail) void update({ rating: nextRating(detail.rating, Number(e.key)) });
      else if ((e.key === "f" || e.key === "F") && detail) void update({ favorite: !detail.favorite });
      else if ((e.key === "i" || e.key === "I") && !e.ctrlKey && !e.altKey) setPanel((v) => !v);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const isVideoItem = summary?.kind === "video";
  // Al acercar por primera vez se carga la imagen completa en segundo plano; mientras tanto se
  // ve la vista previa ampliada, y el cambio no mueve nada porque ocupa el mismo rectángulo.
  useEffect(() => {
    if (zoom <= 1 || fullSrc || isVideoItem || id === null) return;
    let alive = true;
    const url = media.full(id);
    const img = new Image();
    img.onload = () => alive && setFullSrc(url);
    img.src = url;
    return () => {
      alive = false;
    };
  }, [zoom, fullSrc, isVideoItem, id]);

  const isVideo = summary?.kind === "video";
  // Cara elegida en el panel, remarcada sobre la foto con el mismo zoom y desplazamiento.
  const dims = detail ? orientedSize(detail.width, detail.height, detail.orientation) : null;
  const imgRect = dims ? containRect(stage.w, stage.h, dims[0], dims[1]) : null;
  const markedId = marked ?? faceOpen;
  const highlighted = markedId !== null && !isVideo ? detail?.faces.find((f) => f.id === markedId) : undefined;

  return (
    <div className={`viewer ${panel ? "panel-on" : "panel-off"}`} role="dialog" aria-modal="true" aria-label="Visor">
      <div
        ref={stageRef}
        className={`viewer-stage${zoom > 1 ? " zoomed" : ""}`}
        onWheel={(e) => {
          if (isVideo) return;
          setZoom((z) => nextZoom(z, e.deltaY < 0 ? 1 : -1));
          if (zoom <= 1) setPan({ x: 0, y: 0 });
        }}
        onMouseDown={(e) => {
          if (zoom > 1) drag.current = { x: e.clientX, y: e.clientY, px: pan.x, py: pan.y };
        }}
        onMouseMove={(e) => {
          if (drag.current) setPan({ x: drag.current.px + e.clientX - drag.current.x, y: drag.current.py + e.clientY - drag.current.y });
        }}
        onMouseUp={() => (drag.current = null)}
        onMouseLeave={() => (drag.current = null)}
      >
        <div className="viewer-top">
          <button ref={closeRef} className="btn btn-icon" onClick={onClose} aria-label="Cerrar visor (Esc)">
            <Icon name="x" />
          </button>
          <span className="ellipsis">{summary?.name ?? ""}</span>
          <span className="spacer" />
          <span className="faint" style={{ color: "#a8a49c" }}>
            {formatCount(index + 1)} de {formatCount(total)}
          </span>
          {!isVideo && (
            <>
              <button className="btn btn-icon" onClick={() => setZoom((z) => nextZoom(z, -1))} aria-label="Alejar" disabled={zoom <= 1}>
                <Icon name="zoom-out" />
              </button>
              <button className="btn btn-icon" onClick={() => setZoom((z) => nextZoom(z, 1))} aria-label="Acercar">
                <Icon name="zoom-in" />
              </button>
            </>
          )}
          <button className="btn btn-icon" onClick={() => setPanel((v) => !v)} aria-pressed={panel} aria-label="Información (I)" title="Información (I)">
            <Icon name="info" />
          </button>
        </div>

        {!summary ? (
          <Loading />
        ) : isVideo ? (
          <VideoStage key={id ?? summary.id} id={id ?? summary.id} thumb={media.thumb(summary.hash)} />
        ) : (
          <>
            <img
              key={id ?? summary.id}
              className="viewer-img"
              src={fullSrc ?? media.preview(id ?? summary.id)}
              alt={summary.name}
              draggable={false}
              onLoad={() => setLoaded(true)}
              style={{
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
                backgroundImage: loaded ? undefined : `url("${media.thumb(summary.hash)}")`,
                backgroundSize: "contain",
              }}
            />
            {highlighted && imgRect && (
              <div className="face-layer" style={{ transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})` }} aria-hidden="true">
                {(() => {
                  const r = faceRect(highlighted, imgRect);
                  return <div className="face-box" style={{ left: r.x, top: r.y, width: r.w, height: r.h, borderWidth: 2 / zoom }} />;
                })()}
              </div>
            )}
          </>
        )}

        <button className="btn viewer-nav prev" disabled={index <= 0} onClick={() => onIndex(stepIndex(index, -1, total))} aria-label="Anterior">
          <Icon name="chevron-left" size={22} />
        </button>
        <button className="btn viewer-nav next" disabled={index >= total - 1} onClick={() => onIndex(stepIndex(index, 1, total))} aria-label="Siguiente">
          <Icon name="chevron-right" size={22} />
        </button>
      </div>

      <aside className="viewer-panel" aria-label="Información">
        {!detail ? (
          <Loading />
        ) : (
          <>
            <div className="stack" style={{ gap: 6 }}>
              <h2 className="ellipsis" title={detail.name}>
                {detail.name}
              </h2>
              <div className="row">
                <Stars value={detail.rating} onChange={(n) => void update({ rating: nextRating(detail.rating, n) })} />
                <span className="spacer" />
                <button
                  className="btn btn-ghost btn-icon btn-sm"
                  aria-pressed={detail.favorite}
                  aria-label={detail.favorite ? "Quitar de favoritas (F)" : "Marcar como favorita (F)"}
                  onClick={() => void update({ favorite: !detail.favorite })}
                  style={{ color: detail.favorite ? "var(--accent)" : undefined }}
                >
                  <Icon name={detail.favorite ? "heart-filled" : "heart"} />
                </button>
              </div>
            </div>

            {detail.versions.length > 1 && (
              <div>
                <div className="section-title">Versiones de esta toma</div>
                <div className="stack" style={{ gap: 4 }} role="radiogroup" aria-label="Versiones">
                  {detail.versions.map((v) => (
                    <button
                      key={v.id}
                      className="btn btn-sm"
                      role="radio"
                      aria-checked={v.id === detail.id}
                      style={{ justifyContent: "flex-start", borderColor: v.id === detail.id ? "var(--accent)" : undefined }}
                      onClick={() => setVersionId(v.id)}
                    >
                      <span className="badge">{versionKindLabel(v.kind)}</span>
                      <span className="ellipsis">{v.name}</span>
                      {v.master && <span className="badge badge-accent">maestro</span>}
                    </button>
                  ))}
                </div>
              </div>
            )}

            <div className="meta-list">
              <Icon name="calendar" />
              <div>
                <div>{formatCapture(detail.capture)}</div>
                <div className="faint">Fuente: {dateSourceLabel(detail.dateSource)}</div>
                <button className="btn btn-sm" style={{ marginTop: 6 }} onClick={() => setAdjusting(true)}>
                  <Icon name="clock" size={14} /> Ajustar fecha
                </button>
              </div>
              <Icon name={detail.kind === "video" ? "play" : detail.kind === "raw" ? "aperture" : "image"} />
              <div>
                <div>
                  {kindLabel(detail.kind)} {detail.format}
                  {detail.width && detail.height ? ` · ${detail.width} × ${detail.height}` : ""}
                </div>
                <div className="faint">
                  {formatBytes(detail.size)}
                  {detail.durationMs !== null ? ` · ${formatDuration(detail.durationMs)}` : ""}
                </div>
              </div>
              {(detail.make || detail.model) && (
                <>
                  <Icon name="camera" />
                  <div>
                    <div>{cameraLabel(detail.make, detail.model)}</div>
                    {detail.lens && <div className="faint">{detail.lens}</div>}
                    {(detail.iso || detail.exposure || detail.fNumber || detail.focalMm) && (
                      <div className="faint">
                        {[
                          detail.fNumber ? formatAperture(detail.fNumber) : null,
                          detail.exposure ? formatExposure(detail.exposure) : null,
                          detail.iso ? `ISO ${detail.iso}` : null,
                          detail.focalMm ? `${String(detail.focalMm).replace(".", ",")} mm` : null,
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </div>
                    )}
                  </div>
                </>
              )}
              {(detail.city || detail.country || detail.lat !== null) && (
                <>
                  <Icon name="pin" />
                  <div>
                    <div>{[detail.city, detail.country].filter(Boolean).join(", ") || "Ubicación"}</div>
                    {detail.lat !== null && detail.lon !== null && (
                      <div className="faint mono">
                        {detail.lat.toFixed(5)}, {detail.lon.toFixed(5)}
                      </div>
                    )}
                  </div>
                </>
              )}
              <Icon name="folder" />
              <div style={{ minWidth: 0 }}>
                <div className="mono" style={{ wordBreak: "break-all" }}>
                  {detail.relPath}
                </div>
                <div className="faint" style={{ wordBreak: "break-all" }}>
                  Original: {detail.originalPath}
                </div>
                {detail.companions.map((c) => (
                  <div key={c.relPath} className="faint">
                    {companionLabel(c.kind)}: <span className="mono">{c.relPath.split("/").pop()}</span>
                  </div>
                ))}
              </div>
            </div>

            <div className="row wrap">
              <button className="btn btn-sm" onClick={() => void call(() => backend.itemReveal(detail.id))}>
                <Icon name="reveal" size={14} /> Mostrar en el Explorador
              </button>
              <button className="btn btn-sm" onClick={() => void call(() => backend.itemOpenExternal(detail.id))}>
                <Icon name="external" size={14} /> Abrir con…
              </button>
              {detail.kind === "video" && (
                <button className="btn btn-sm" onClick={() => setEnhancing(true)}>
                  <Icon name="sparkle" size={14} /> Mejorar calidad
                </button>
              )}
            </div>

            <div>
              <div className="section-title">Personas</div>
              {detail.faces.length === 0 ? (
                <p className="faint">
                  {detail.kind === "video" ? "No se encontraron caras en este video (o aún no se analizó)." : "No se encontraron caras (o aún no se analizó)."}
                </p>
              ) : (
                <div className="stack" style={{ gap: 6 }}>
                  {detail.faces.map((f) => (
                    <FaceRow
                      key={f.id}
                      faceId={f.id}
                      personId={f.personId}
                      personName={f.personName}
                      frameMs={f.frameMs}
                      people={people}
                      open={faceOpen === f.id}
                      marked={markedId === f.id}
                      onMark={() => setMarked(marked === f.id ? null : f.id)}
                      onOpen={() => setFaceOpen(faceOpen === f.id ? null : f.id)}
                      onDone={async () => {
                        setFaceOpen(null);
                        await reloadDetail();
                        void backend.peopleList().then(setPeople, () => undefined);
                        onChanged();
                      }}
                    />
                  ))}
                </div>
              )}
            </div>

            <div>
              <div className="section-title">Etiquetas</div>
              <TagEditor
                tags={detail.tags}
                onAdd={(names) => void update({ addTags: names })}
                onRemove={(tid) => void update({ removeTagIds: [tid] })}
              />
            </div>

            <div>
              <div className="section-title">Descripción</div>
              <DescriptionField key={detail.id} value={detail.description} onSave={(d) => void update({ description: d })} />
            </div>
          </>
        )}
      </aside>
      {enhancing && detail && (
        <EnhanceDialog
          ids={[detail.id]}
          onClose={() => setEnhancing(false)}
          onDone={async (r) => {
            setEnhancing(false);
            onChanged();
            // Muestra la versión mejorada; la lista "Versiones de esta toma" permite volver al original.
            if (r.enhanced.length > 0) setVersionId(r.enhanced[0].itemId);
            else await reloadDetail();
          }}
        />
      )}
      {adjusting && detail && (
        <AdjustDateDialog
          ids={[detail.id]}
          sample={[detail]}
          onClose={() => setAdjusting(false)}
          onDone={async () => {
            setAdjusting(false);
            await reloadDetail();
            onChanged();
          }}
        />
      )}
    </div>
  );
}

function DescriptionField({ value, onSave }: { value: string; onSave: (v: string) => void }) {
  const [text, setText] = useState(value);
  return (
    <textarea
      className="field"
      rows={3}
      style={{ width: "100%" }}
      value={text}
      placeholder="Agrega una descripción"
      aria-label="Descripción"
      onChange={(e) => setText(e.target.value)}
      onBlur={() => {
        if (text !== value) onSave(text);
      }}
    />
  );
}

function FaceRow(props: {
  faceId: number;
  personId: number | null;
  personName: string | null;
  /** Instante del fotograma si la cara es de un video. */
  frameMs?: number | null;
  people: Person[];
  open: boolean;
  marked: boolean;
  onMark: () => void;
  onOpen: () => void;
  onDone: () => void | Promise<void>;
}) {
  const { backend } = useApp();
  const call = useCall();
  const [name, setName] = useState("");
  const listId = `viewer-people-${props.faceId}`;
  const assign = async (personId: number | null) => {
    if (await call(() => backend.facesAssign([props.faceId], personId).then(() => true))) await props.onDone();
  };
  // Un nombre que ya existe asigna esa persona; uno nuevo la crea (como en "Sin nombre").
  const assignTyped = async () => {
    const r = resolvePerson(props.people, name);
    if (!r) return;
    const id = r.kind === "existing" ? r.person.id : await call(() => backend.personCreate(r.name));
    if (id !== undefined) {
      setName("");
      await assign(id);
    }
  };
  const typed = resolvePerson(props.people, name);
  return (
    <div className="stack" style={{ gap: 6 }}>
      <div className="row">
        <button
          className={`face-row-mark${props.marked ? " marked" : ""}`}
          onClick={props.onMark}
          aria-pressed={props.marked}
          title="Remarcar en la foto"
        >
          <img src={media.face(props.faceId)} alt="" width={36} height={36} />
          <span className="ellipsis">{props.personName ?? <span className="faint">Sin nombre</span>}</span>
        </button>
        {props.frameMs != null && <span className="faint" title="Momento del video donde aparece">{formatDuration(props.frameMs)}</span>}
        <span className="spacer" />
        <button className="btn btn-sm" onClick={props.onOpen} aria-expanded={props.open}>
          {props.personId === null ? "Nombrar" : "Cambiar"}
        </button>
      </div>
      {props.open && (
        <div className="card stack" style={{ padding: 10, gap: 8 }}>
          <form
            className="row"
            style={{ gap: 6 }}
            onSubmit={(e) => {
              e.preventDefault();
              void assignTyped();
            }}
          >
            <input
              className="field"
              list={listId}
              aria-label="Nombre de la persona"
              placeholder="Escribe o elige un nombre"
              value={name}
              maxLength={120}
              autoFocus
              onChange={(e) => setName(e.target.value)}
              style={{ flex: 1, minWidth: 0 }}
            />
            <datalist id={listId}>
              {props.people.map((p) => (
                <option key={p.id} value={p.name} />
              ))}
            </datalist>
            <button className="btn btn-sm btn-primary" type="submit" disabled={!typed}>
              {typed?.kind === "new" ? "Crear" : "Asignar"}
            </button>
          </form>
          {props.personId !== null && (
            <button className="btn btn-sm btn-ghost" onClick={() => void assign(null)}>
              No es {props.personName}: quitar
            </button>
          )}
        </div>
      )}
    </div>
  );
}
