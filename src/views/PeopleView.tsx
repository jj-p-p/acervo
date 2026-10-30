// Personas: grupos de caras sin nombre, personas con sus caras, sugerencias y estado.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Cluster, FaceRef, FacesStatus, ItemSummary, Person } from "../api/types.ts";
import { media } from "../api/media.ts";
import { useApp, useCall } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { Dialog, Empty, Loading, Pager, ProgressBar, useEta } from "../components/ui.tsx";
import { Viewer } from "./viewer/Viewer.tsx";
import { facesProgress } from "../lib/eta.ts";
import { fold } from "../lib/view.ts";
import { formatCount, formatDuration, plural } from "../lib/format.ts";

const PAGE = 60;

/** Texto amable para un error del reconocimiento de caras (el detalle técnico va aparte). */
function facesErrorText(): string {
  return "El reconocimiento de caras no está disponible en este equipo. Tus fotos no se ven afectadas.";
}

export function PeopleView({ revision, onChanged, onSettings }: { revision: number; onChanged: () => void; onSettings: () => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [tab, setTab] = useState<"people" | "clusters">("people");
  const [people, setPeople] = useState<Person[] | null>(null);
  const [status, setStatus] = useState<FacesStatus | null>(null);
  const [open, setOpen] = useState<Person | null>(null);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [unnamed, setUnnamed] = useState<number | null>(null);

  useEffect(() => {
    backend.settingsGet().then(
      (s) => setEnabled(s.facesEnabled),
      () => setEnabled(null),
    );
    backend.faceClusters(0, 1).then(
      (d) => setUnnamed(d.total),
      () => setUnnamed(null),
    );
  }, [backend, revision]);

  const loadPeople = useCallback(async () => {
    const p = await call(() => backend.peopleList());
    setPeople(p ?? []);
  }, [backend, call]);

  useEffect(() => {
    void loadPeople();
  }, [loadPeople, revision]);

  useEffect(() => {
    let alive = true;
    const tick = () => backend.facesStatus().then((s) => alive && setStatus(s), () => undefined);
    void tick();
    const t = window.setInterval(tick, 3000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [backend]);

  const changed = () => {
    void loadPeople();
    onChanged();
  };

  // Los hooks van antes de cualquier retorno: abrir una persona no puede cambiar su cantidad.
  const total = status ? status.done + status.pending : 0;
  const facesEta = useEta(useMemo(() => facesProgress(status), [status]));

  if (open) {
    return (
      <PersonDetail
        person={open}
        people={people ?? []}
        onBack={() => {
          setOpen(null);
          void loadPeople();
        }}
        onChanged={changed}
      />
    );
  }

  return (
    <div className="page">
      <div className="page-head">
        <h1>Personas</h1>
        <span className="spacer" />
        {status && (
          <div className="row" style={{ minWidth: 300 }}>
            <div className="stack" style={{ gap: 4, flex: 1 }}>
              <span className="muted" style={{ fontSize: 12.5 }} title={status.error ?? undefined}>
                {status.error
                  ? facesErrorText()
                  : status.pending > 0
                    ? `${status.paused ? "En pausa" : "Buscando caras"}: ${formatCount(status.done)} de ${formatCount(total)} fotos y videos${
                        facesEta ? ` · ${facesEta.percent} %${status.paused ? "" : ` · ${facesEta.remainingText}`}` : ""
                      } · ${status.device}`
                    : `${formatCount(status.faces)} caras en ${formatCount(status.done)} fotos y videos · ${status.device}`}
              </span>
              {status.pending > 0 && <ProgressBar ratio={facesEta ? facesEta.percent / 100 : null} label="Avance de caras" />}
            </div>
            {status.pending > 0 && (
              <button
                className="btn btn-sm"
                onClick={async () => {
                  await call(() => backend.facesSetPaused(!status.paused));
                  setStatus({ ...status, paused: !status.paused });
                }}
              >
                <Icon name={status.paused ? "play" : "pause"} size={13} /> {status.paused ? "Reanudar" : "Pausar"}
              </button>
            )}
          </div>
        )}
      </div>
      <div className="tabs" role="tablist">
        <button role="tab" aria-selected={tab === "people"} onClick={() => setTab("people")}>
          Personas <span className="badge">{people ? formatCount(people.length) : "…"}</span>
        </button>
        <button role="tab" aria-selected={tab === "clusters"} onClick={() => setTab("clusters")}>
          Sin nombre {unnamed !== null && unnamed > 0 && <span className="badge">{formatCount(unnamed)}</span>}
        </button>
      </div>
      {tab === "people" ? (
        !people ? (
          <Loading />
        ) : people.length === 0 && enabled === false ? (
          <Empty icon="people" title="El reconocimiento de caras está desactivado">
            <p>Actívalo en Ajustes para que Acervo busque caras en tus fotos y videos. Todo se procesa en este equipo.</p>
            <button className="btn btn-primary" onClick={onSettings}>
              <Icon name="settings" size={16} /> Ir a Ajustes
            </button>
          </Empty>
        ) : people.length === 0 ? (
          <Empty icon="people" title="Aún no nombraste a nadie">
            <p>En "Sin nombre" verás las caras agrupadas por parecido; ponle nombre a cada grupo.</p>
            <button className="btn" onClick={() => setTab("clusters")}>
              Ver caras sin nombre
            </button>
          </Empty>
        ) : (
          <div className="person-grid">
            {people.map((p) => (
              <button key={p.id} className="person-card" onClick={() => setOpen(p)}>
                <span className="avatar">
                  {p.coverFaceId !== null ? <img src={media.face(p.coverFaceId)} alt="" /> : <Icon name="user" size={36} />}
                </span>
                <strong className="ellipsis" style={{ maxWidth: "100%" }}>
                  {p.name}
                </strong>
                <span className="muted">{plural(p.faceCount, "cara", "caras")}</span>
              </button>
            ))}
          </div>
        )
      ) : (
        <Clusters people={people ?? []} onChanged={changed} revision={revision} />
      )}
    </div>
  );
}

function Clusters({ people, onChanged, revision }: { people: Person[]; onChanged: () => void; revision: number }) {
  const { backend } = useApp();
  const call = useCall();
  const [page, setPage] = useState(0);
  const [data, setData] = useState<{ total: number; clusters: Cluster[] } | null>(null);
  const load = useCallback(async () => {
    const d = await call(() => backend.faceClusters(page * PAGE, PAGE));
    setData(d ?? { total: 0, clusters: [] });
  }, [backend, call, page]);
  useEffect(() => {
    void load();
  }, [load, revision]);

  if (!data) return <Loading />;
  if (data.total === 0) {
    return (
      <Empty icon="check" title="No quedan caras sin nombre">
        <p>Cuando se analicen fotos nuevas, sus caras aparecerán aquí.</p>
      </Empty>
    );
  }
  const pages = Math.ceil(data.total / PAGE);
  return (
    <div className="stack">
      {data.total > 0 && (
        <p className="faint" style={{ margin: 0 }}>
          {plural(data.total, "grupo sin nombre", "grupos sin nombre")}
        </p>
      )}
      <p className="muted">
        Cada grupo reúne caras parecidas. Escribe el nombre de la persona (o elige una existente). Si el grupo no te
        interesa (desconocidos, carteles), descártalo.
      </p>
      <datalist id="people-names">
        {people.map((p) => (
          <option key={p.id} value={p.name} />
        ))}
      </datalist>
      {data.clusters.map((c) => (
        <ClusterCard
          key={c.id}
          cluster={c}
          people={people}
          onDone={() => {
            void load();
            onChanged();
          }}
        />
      ))}
      <div className="row">
        <Pager page={page} pages={pages} onPage={setPage} />
      </div>
    </div>
  );
}

function ClusterCard({ cluster, people, onDone }: { cluster: Cluster; people: Person[]; onDone: () => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [viewing, setViewing] = useState<FaceRef | null>(null);
  const assign = async () => {
    const n = name.trim();
    if (!n) return;
    const existing = people.find((p) => fold(p.name) === fold(n));
    setBusy(true);
    const r = await call(
      () => backend.clusterAssign(cluster.id, existing ? existing.id : null, existing ? null : n),
      existing ? `Agregadas a ${existing.name}.` : `Se creó ${n}.`,
    );
    setBusy(false);
    if (r !== undefined) onDone();
  };
  return (
    <div className="cluster">
      <div className="faces-row">
        {cluster.faces.map((f) => (
          <button key={f.id} className="face-thumb" onClick={() => setViewing(f)} title="Ver la foto completa" aria-label="Ver la foto completa">
            <img src={media.face(f.id)} alt="" loading="lazy" />
            <VideoBadge frameMs={f.frameMs} />
          </button>
        ))}
      </div>
      {viewing && <FaceViewer face={viewing} onClose={() => setViewing(null)} />}
      <div className="row wrap">
        <span className="muted">{plural(cluster.size, "cara", "caras")}</span>
        <span className="spacer" />
        <input
          className="field"
          list="people-names"
          placeholder="¿Quién es?"
          aria-label="Nombre de la persona"
          value={name}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && void assign()}
          style={{ width: 220 }}
        />
        <button className="btn btn-primary btn-sm" disabled={busy || !name.trim()} onClick={() => void assign()}>
          Nombrar
        </button>
        <button
          className="btn btn-sm"
          disabled={busy}
          onClick={async () => {
            if (await call(() => backend.clusterDismiss(cluster.id).then(() => true))) onDone();
          }}
        >
          Descartar
        </button>
      </div>
    </div>
  );
}

function PersonDetail({ person, people, onBack, onChanged }: { person: Person; people: Person[]; onBack: () => void; onChanged: () => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [name, setName] = useState(person.name);
  const [faces, setFaces] = useState<{ total: number; faces: FaceRef[] } | null>(null);
  const [suggestions, setSuggestions] = useState<FaceRef[]>([]);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [pickedSug, setPickedSug] = useState<Set<number>>(new Set());
  const [page, setPage] = useState(0);
  const [dialog, setDialog] = useState<null | "merge" | "delete">(null);
  const [mergeInto, setMergeInto] = useState<number | null>(null);
  const [viewing, setViewing] = useState<FaceRef | null>(null);

  const load = useCallback(async () => {
    const [f, s] = await Promise.all([
      call(() => backend.personFaces(person.id, page * 120, 120)),
      call(() => backend.personSuggestions(person.id, 48)),
    ]);
    setFaces(f ?? { total: 0, faces: [] });
    setSuggestions(s ?? []);
    setSelected(new Set());
    setPickedSug(new Set());
  }, [backend, call, person.id, page]);

  useEffect(() => {
    void load();
  }, [load]);

  const toggle = (set: Set<number>, id: number) => {
    const n = new Set(set);
    if (n.has(id)) n.delete(id);
    else n.add(id);
    return n;
  };

  const rename = async () => {
    const n = name.trim();
    if (!n || n === person.name) return;
    if (await call(() => backend.personRename(person.id, n).then(() => true), "Nombre actualizado.")) onChanged();
  };

  const after = async (p: Promise<unknown>, ok: string) => {
    if (await call(() => p.then(() => true), ok)) {
      await load();
      onChanged();
    }
  };

  const pages = faces ? Math.ceil(faces.total / 120) : 0;
  const others = people.filter((p) => p.id !== person.id);

  return (
    <div className="page">
      <div className="page-head">
        <button className="btn btn-ghost btn-icon" onClick={onBack} aria-label="Volver a Personas">
          <Icon name="chevron-left" />
        </button>
        <input className="field" value={name} onChange={(e) => setName(e.target.value)} onBlur={() => void rename()} onKeyDown={(e) => e.key === "Enter" && void rename()} aria-label="Nombre" style={{ fontSize: 18, fontWeight: 600, width: 280 }} />
        <span className="muted">{faces ? plural(faces.total, "cara", "caras") : ""}</span>
        <span className="spacer" />
        <button className="btn btn-sm" disabled={others.length === 0} onClick={() => setDialog("merge")}>
          <Icon name="merge" size={14} /> Fusionar con…
        </button>
        <button className="btn btn-sm btn-danger" onClick={() => setDialog("delete")}>
          Quitar persona
        </button>
      </div>

      {suggestions.length > 0 && (
        <div className="card stack" style={{ marginBottom: 18 }}>
          <div className="row">
            <h3>¿Es {person.name}?</h3>
            <span className="muted">Caras parecidas sin nombre. Marca las que sí son.</span>
            <span className="spacer" />
            <button className="btn btn-sm btn-primary" disabled={pickedSug.size === 0} onClick={() => void after(backend.facesAssign([...pickedSug], person.id), "Caras agregadas.")}>
              <Icon name="check" size={14} /> Sí, son {pickedSug.size || ""}
            </button>
            <button
              className="btn btn-sm"
              onClick={() => {
                const rest = suggestions.filter((s) => !pickedSug.has(s.id)).map((s) => s.id);
                if (rest.length) void after(backend.facesReject(rest, person.id), "No se volverán a sugerir.");
              }}
            >
              Las demás no son
            </button>
          </div>
          <div className="face-grid">
            {suggestions.map((f) => (
              <button
                key={f.id}
                className="face"
                aria-pressed={pickedSug.has(f.id)}
                onClick={() => setPickedSug((s) => toggle(s, f.id))}
                onDoubleClick={() => setViewing(f)}
                title="Clic para marcar; doble clic para ver la foto"
                aria-label={`Cara sugerida para ${person.name}`}
              >
                <img src={media.face(f.id)} alt="" loading="lazy" />
                <VideoBadge frameMs={f.frameMs} />
              </button>
            ))}
          </div>
        </div>
      )}

      {selected.size > 0 && (
        <div className="selection-bar" style={{ borderRadius: 8, marginBottom: 12 }}>
          <strong>{plural(selected.size, "cara seleccionada", "caras seleccionadas")}</strong>
          <span className="spacer" />
          <button className="btn btn-sm" onClick={() => void after(backend.facesReject([...selected], person.id), `Quitadas de ${person.name}.`)}>
            No es {person.name}
          </button>
          <button className="btn btn-sm btn-ghost" onClick={() => setSelected(new Set())}>
            Quitar selección
          </button>
        </div>
      )}

      {!faces ? (
        <Loading />
      ) : (
        <>
          <div className="face-grid">
            {faces.faces.map((f) => (
              <button
                key={f.id}
                className="face"
                aria-pressed={selected.has(f.id)}
                onClick={() => setSelected((s) => toggle(s, f.id))}
                onDoubleClick={() => setViewing(f)}
                title="Clic para seleccionar; doble clic para ver la foto"
                aria-label={`Cara de ${person.name}`}
              >
                <img src={media.face(f.id)} alt="" loading="lazy" />
                <VideoBadge frameMs={f.frameMs} />
              </button>
            ))}
          </div>
          <div className="row" style={{ marginTop: 12 }}>
            <Pager page={page} pages={pages} onPage={setPage} />
            {selected.size === 0 && <span className="faint">Doble clic en una cara para ver la foto.</span>}
          </div>
        </>
      )}

      {viewing && <FaceViewer face={viewing} onClose={() => setViewing(null)} />}
      {dialog === "merge" && (
        <Dialog
          title={`Fusionar a ${person.name}`}
          icon="merge"
          onClose={() => setDialog(null)}
          footer={
            <>
              <button className="btn" onClick={() => setDialog(null)}>
                Cancelar
              </button>
              <button
                className="btn btn-primary"
                disabled={mergeInto === null}
                onClick={async () => {
                  if (mergeInto === null) return;
                  if (await call(() => backend.personMerge(person.id, mergeInto).then(() => true), "Personas fusionadas.")) {
                    onChanged();
                    onBack();
                  }
                }}
              >
                Fusionar
              </button>
            </>
          }
        >
          <p className="muted" style={{ marginBottom: 10 }}>
            Todas las caras de {person.name} pasan a la persona que elijas, y {person.name} desaparece de la lista.
          </p>
          <select className="field" style={{ width: "100%" }} value={mergeInto ?? ""} onChange={(e) => setMergeInto(e.target.value ? Number(e.target.value) : null)} aria-label="Persona destino">
            <option value="">Elegir persona…</option>
            {others.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
        </Dialog>
      )}
      {dialog === "delete" && (
        <Dialog
          title={`Quitar a ${person.name}`}
          icon="alert"
          onClose={() => setDialog(null)}
          footer={
            <>
              <button className="btn" onClick={() => setDialog(null)}>
                Cancelar
              </button>
              <button
                className="btn btn-danger"
                onClick={async () => {
                  if (await call(() => backend.personDelete(person.id).then(() => true), "Persona quitada.")) {
                    onChanged();
                    onBack();
                  }
                }}
              >
                Quitar persona
              </button>
            </>
          }
        >
          <p>Sus caras vuelven a "Sin nombre". Las fotos no se tocan.</p>
        </Dialog>
      )}
    </div>
  );
}

/** Marca de una cara que salió de un fotograma de video. */
function VideoBadge({ frameMs }: { frameMs: number | null }) {
  if (frameMs === null) return null;
  const text = `De un video, en ${formatDuration(frameMs)}`;
  return (
    <span className="face-video" title={text}>
      <Icon name="video" size={12} label={text} />
    </span>
  );
}

/** Visor de la foto o el video de donde salió una cara. */
function FaceViewer({ face, onClose }: { face: FaceRef; onClose: () => void }) {
  const { backend } = useApp();
  const call = useCall();
  const [item, setItem] = useState<ItemSummary | null>(null);
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    let alive = true;
    void call(() => backend.itemDetail(face.itemId)).then((d) => {
      if (!alive) return;
      if (d) setItem(d);
      else close.current();
    });
    return () => {
      alive = false;
    };
  }, [backend, call, face.itemId]);
  if (!item) return null;
  return (
    <Viewer
      index={0}
      total={1}
      itemAt={(i) => (i === 0 ? item : undefined)}
      ensure={() => undefined}
      onIndex={() => undefined}
      onClose={onClose}
      onChanged={() => undefined}
      version={0}
    />
  );
}
