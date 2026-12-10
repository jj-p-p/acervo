// Library: search, filters, virtual grid, timeline, selection and actions.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Facets, ItemSummary, MonthBucket } from "../../api/types.ts";
import { useApp, useCall } from "../../context.tsx";
import { Icon } from "../../components/Icon.tsx";
import { Empty, Stars } from "../../components/ui.tsx";
import { EMPTY_FILTERS, activeCount, groupsByMonth, toQuery, type Filters, type SortOrder } from "../../lib/filters.ts";
import { pagesFor, monthTop, sectionTop, undatedCount } from "../../lib/grid.ts";
import { isTyping } from "../../components/Shortcuts.tsx";
import {
  EMPTY_SELECTION,
  applyClick,
  isEmpty,
  resolveIds,
  selectAll,
  selectedCount,
  type Selection,
} from "../../lib/selection.ts";
import { MONTHS_SHORT, formatCount } from "../../lib/format.ts";
import { Grid, type GridHandle } from "./Grid.tsx";
import { FiltersPanel } from "./Filters.tsx";
import { Viewer } from "../viewer/Viewer.tsx";
import { AdjustDateDialog } from "../AdjustDateDialog.tsx";
import { TagDialog } from "../TagDialog.tsx";
import { EnhanceDialog } from "../EnhanceDialog.tsx";

const PAGE = 240;
const ZOOMS = [110, 160, 230];

export function LibraryView({ revision, onChanged, onImport }: { revision: number; onChanged: () => void; onImport: () => void }) {
  const { backend, toast } = useApp();
  const call = useCall();
  const [filters, setFilters] = useState<Filters>(EMPTY_FILTERS);
  const [textDraft, setTextDraft] = useState("");
  const [showFilters, setShowFilters] = useState(false);
  const [facets, setFacets] = useState<Facets | null>(null);
  const [total, setTotal] = useState<number | null>(null);
  const [buckets, setBuckets] = useState<MonthBucket[]>([]);
  const [version, setVersion] = useState(0);
  const [selection, setSelection] = useState<Selection>(EMPTY_SELECTION);
  const [cursor, setCursor] = useState<number | null>(null);
  const [viewer, setViewer] = useState<number | null>(null);
  const [dialog, setDialog] = useState<null | "adjust" | "tag" | "enhance">(null);
  const [dialogIds, setDialogIds] = useState<number[]>([]);
  // The dates dialog was opened from the "Sin fecha" section (it proposes the date from the name).
  const [dialogUndated, setDialogUndated] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  const [zoom, setZoom] = useState(1);
  const [section, setSection] = useState<string | null>(null);
  const pages = useRef(new Map<number, ItemSummary[]>());
  const loading = useRef(new Set<number>());
  const generation = useRef(0);
  const grid = useRef<GridHandle>(null);

  // Text with a delay so as not to query on every keystroke.
  useEffect(() => {
    const t = window.setTimeout(() => setFilters((f) => (f.text === textDraft ? f : { ...f, text: textDraft })), 250);
    return () => window.clearTimeout(t);
  }, [textDraft]);

  const queryKey = JSON.stringify(toQuery(filters, 0, 0));

  const reload = useCallback(async () => {
    const gen = ++generation.current;
    pages.current = new Map();
    loading.current = new Set();
    setVersion((v) => v + 1);
    try {
      const [first, timeline] = await Promise.all([
        backend.mediaQuery(toQuery(filters, 0, PAGE)),
        groupsByMonth(filters.sort) ? backend.mediaTimeline(toQuery(filters, 0, 0)) : Promise.resolve([]),
      ]);
      if (gen !== generation.current) return;
      pages.current.set(0, first.items);
      setTotal(first.total);
      setBuckets(timeline);
      setVersion((v) => v + 1);
    } catch (e) {
      if (gen === generation.current) {
        setTotal(0);
        await call(() => Promise.reject(e));
      }
    }
  }, [backend, queryKey, call]);

  useEffect(() => {
    void reload();
    setSelection(EMPTY_SELECTION);
    setCursor(null);
  }, [reload, revision]);

  useEffect(() => {
    void backend.mediaFacets().then(setFacets, () => setFacets(null));
  }, [backend, revision]);

  const itemAt = useCallback((index: number): ItemSummary | undefined => {
    const page = pages.current.get(Math.floor(index / PAGE));
    return page?.[index % PAGE];
  }, [version]);

  const onRange = useCallback(
    (first: number, last: number) => {
      const gen = generation.current;
      for (const p of pagesFor(first, last, PAGE)) {
        if (pages.current.has(p) || loading.current.has(p)) continue;
        loading.current.add(p);
        backend.mediaQuery(toQuery(filters, p * PAGE, PAGE)).then(
          (r) => {
            if (gen !== generation.current) return;
            pages.current.set(p, r.items);
            loading.current.delete(p);
            setVersion((v) => v + 1);
          },
          () => loading.current.delete(p),
        );
      }
    },
    [backend, queryKey],
  );

  const count = total ?? 0;
  const selCount = selectedCount(selection, count);

  /** Concrete ids of the selection (in "all" mode, it queries all of them). */
  const selectedIds = async (): Promise<number[]> => {
    if (!selection.all) return resolveIds(selection, () => []);
    const all = await backend.mediaQuery(toQuery(filters, 0, count));
    return resolveIds(selection, () => all.items.map((i) => i.id));
  };

  const bulk = async (fn: (ids: number[]) => Promise<void>, ok: string) => {
    const ids = await call(selectedIds);
    if (!ids || ids.length === 0) return;
    const r = await call(() => fn(ids).then(() => true), ok);
    if (r) {
      void reload();
      void backend.mediaFacets().then(setFacets, () => undefined);
    }
  };

  const openDialog = async (kind: "adjust" | "tag" | "enhance") => {
    let ids = await call(selectedIds);
    // Improve quality: videos only (those that are not loaded are discarded by the backend).
    if (ids && kind === "enhance") ids = ids.filter((id) => (findById(pages.current, id)?.kind ?? "video") === "video");
    if (ids && kind === "enhance" && ids.length === 0) {
      toast("error", "La selección no tiene videos.");
      return;
    }
    if (ids && ids.length) {
      setDialogIds(ids);
      setDialogUndated(false);
      setDialog(kind);
    }
  };

  /** "Asignar fechas…" of the "Sin fecha" section: selects that section and opens the adjustment. */
  const dateUndated = async () => {
    const undated = undatedCount(buckets, count);
    if (undated === 0) return;
    const q = { ...filters, categories: ["undated" as const] };
    const r = await call(() => backend.mediaQuery(toQuery(q, 0, undated)));
    if (!r || r.items.length === 0) return;
    const ids = r.items.map((i) => i.id);
    setSelection({ ...EMPTY_SELECTION, ids: new Set(ids) });
    setDialogIds(ids);
    setDialogUndated(true);
    setDialog("adjust");
  };

  // Ctrl+F goes to the search; Esc clears the selection (if no viewer or dialog is open).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.key === "f" || e.key === "F") && (e.ctrlKey || e.metaKey) && !e.altKey) {
        e.preventDefault();
        search.current?.focus();
        search.current?.select();
      } else if (e.key === "Escape" && viewer === null && dialog === null && !isTyping(e.target)) {
        setSelection(EMPTY_SELECTION);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [viewer, dialog]);

  const years = useMemo(() => {
    const m = new Map<number, MonthBucket[]>();
    for (const b of buckets) m.set(b.year, [...(m.get(b.year) ?? []), b]);
    return [...m.entries()];
  }, [buckets]);

  const jump = (year: number, month: number | null) => {
    const layout = grid.current?.layout();
    if (!layout) return;
    const y = monthTop(layout, year, month);
    if (y !== null) grid.current?.scrollToY(y);
  };

  const nFilters = activeCount({ ...filters, text: "" });

  return (
    <div className="library">
      <div className="toolbar">
        <div className="field-icon search">
          <Icon name="search" size={16} />
          <input
            ref={search}
            className="field"
            type="search"
            placeholder="Buscar por nombre, lugar, persona, etiqueta…"
            aria-label="Buscar"
            value={textDraft}
            onChange={(e) => setTextDraft(e.target.value)}
          />
        </div>
        <button className="btn" aria-expanded={showFilters} onClick={() => setShowFilters((s) => !s)}>
          <Icon name="filter" size={16} /> Filtros
          {nFilters > 0 && <span className="badge badge-accent">{nFilters}</span>}
        </button>
        <select
          className="field"
          aria-label="Orden"
          value={filters.sort}
          onChange={(e) => setFilters({ ...filters, sort: e.target.value as SortOrder })}
        >
          <option value="date_desc">Más recientes primero</option>
          <option value="date_asc">Más antiguas primero</option>
          <option value="added_desc">Agregadas recientemente</option>
        </select>
        <label className="check" title="Mostrar una sola tarjeta por toma cuando conservas varias versiones (RAW, JPG, exportaciones)">
          <input type="checkbox" checked={filters.groupVersions} onChange={(e) => setFilters({ ...filters, groupVersions: e.target.checked })} />
          Agrupar versiones
        </label>
        <span className="spacer" />
        <span className="muted">{total === null ? "Cargando…" : `${formatCount(count)} elementos`}</span>
        <div className="seg" aria-label="Tamaño de las miniaturas">
          <button aria-pressed={false} onClick={() => setZoom((z) => Math.max(0, z - 1))} disabled={zoom === 0} aria-label="Miniaturas más chicas">
            <Icon name="zoom-out" size={16} />
          </button>
          <button aria-pressed={false} onClick={() => setZoom((z) => Math.min(ZOOMS.length - 1, z + 1))} disabled={zoom === ZOOMS.length - 1} aria-label="Miniaturas más grandes">
            <Icon name="zoom-in" size={16} />
          </button>
        </div>
      </div>

      {showFilters && <FiltersPanel filters={filters} facets={facets} onChange={setFilters} />}

      {!isEmpty(selection, count) && (
        <div className="selection-bar" role="toolbar" aria-label="Acciones sobre la selección">
          <strong>{formatCount(selCount)} seleccionados</strong>
          <button className="btn btn-sm btn-ghost" onClick={() => setSelection(EMPTY_SELECTION)}>
            <Icon name="x" size={14} /> Quitar selección
          </button>
          <span className="spacer" />
          <span className="muted">Calificar</span>
          <Stars value={0} onChange={(n) => void bulk((ids) => backend.itemsUpdate(ids, { rating: n }), "Calificación aplicada.")} />
          <button className="btn btn-sm" onClick={() => void bulk((ids) => backend.itemsUpdate(ids, { rating: 0 }), "Calificación quitada.")}>
            Sin estrellas
          </button>
          <button className="btn btn-sm" onClick={() => void bulk((ids) => backend.itemsUpdate(ids, { favorite: true }), "Marcadas como favoritas.")}>
            <Icon name="heart" size={14} /> Favorita
          </button>
          <button className="btn btn-sm" onClick={() => void bulk((ids) => backend.itemsUpdate(ids, { favorite: false }), "Quitadas de favoritas.")}>
            Quitar favorita
          </button>
          <button className="btn btn-sm" onClick={() => void openDialog("tag")}>
            <Icon name="tag" size={14} /> Etiquetar
          </button>
          <button className="btn btn-sm" onClick={() => void openDialog("adjust")}>
            <Icon name="clock" size={14} /> Ajustar fecha
          </button>
          <button className="btn btn-sm" onClick={() => void openDialog("enhance")}>
            <Icon name="sparkle" size={14} /> Mejorar calidad
          </button>
        </div>
      )}

      <div className="library-body">
        {total === 0 ? (
          <div className="center-fill">
            {nFilters > 0 || filters.text ? (
              <Empty icon="search" title="Nada coincide con la búsqueda">
                <button className="btn" onClick={() => { setFilters(EMPTY_FILTERS); setTextDraft(""); }}>
                  Limpiar búsqueda y filtros
                </button>
              </Empty>
            ) : (
              <Empty icon="image" title="Tu biblioteca está lista. Empieza trayendo tus fotos.">
                <ol className="first-steps">
                  <li>Elige las carpetas o discos donde tienes fotos y videos.</li>
                  <li>Acervo los analiza sin modificar nada y te muestra un plan.</li>
                  <li>Revisas el plan y confirmas: cada archivo se verifica al llegar.</li>
                </ol>
                <button className="btn btn-primary btn-lg" onClick={onImport}>
                  <Icon name="import" size={18} /> Importar fotos y videos
                </button>
              </Empty>
            )}
          </div>
        ) : (
          <Grid
            ref={grid}
            buckets={buckets}
            total={count}
            grouped={groupsByMonth(filters.sort)}
            minCell={ZOOMS[zoom]}
            itemAt={itemAt}
            onRange={onRange}
            selection={selection}
            cursor={cursor}
            onCursor={setCursor}
            onClickItem={(index, it, ev) => setSelection((s) => applyClick(s, { index, id: it.id, ...ev }, (i) => itemAt(i)?.id))}
            onToggle={(index, it) => setSelection((s) => applyClick(s, { index, id: it.id, ctrl: true, shift: false }, (i) => itemAt(i)?.id))}
            onOpen={setViewer}
            onSelectAll={() => setSelection(selectAll())}
            onScrollSection={setSection}
            onDateUndated={() => void dateUndated()}
            version={version}
          />
        )}
        {groupsByMonth(filters.sort) && years.length > 0 && (
          <nav className="timeline" aria-label="Línea de tiempo">
            {years.map(([year, months]) => (
              <div key={year}>
                <button className="year" aria-current={section?.startsWith(`${year}-`) || undefined} onClick={() => jump(year, null)}>
                  {year}
                </button>
                {months.map((b) => (
                  <button
                    key={b.month}
                    aria-current={section === `${b.year}-${b.month}` || undefined}
                    onClick={() => jump(b.year, b.month)}
                    title={`${formatCount(b.count)} elementos`}
                  >
                    {MONTHS_SHORT[b.month - 1]}
                  </button>
                ))}
              </div>
            ))}
            {undatedCount(buckets, count) > 0 && (
              <button
                className="year"
                aria-current={section === "undated" || undefined}
                onClick={() => {
                  const y = grid.current ? sectionTop(grid.current.layout()!, "undated") : null;
                  if (y !== null) grid.current?.scrollToY(y);
                }}
                title="Fotos y videos sin fecha"
              >
                Sin fecha ({formatCount(undatedCount(buckets, count))})
              </button>
            )}
          </nav>
        )}
      </div>

      {viewer !== null && (
        <Viewer
          index={viewer}
          total={count}
          itemAt={itemAt}
          ensure={(i) => onRange(i, i)}
          onIndex={(i) => {
            setViewer(i);
            setCursor(i);
            grid.current?.scrollToIndex(i);
          }}
          onClose={() => setViewer(null)}
          onChanged={() => {
            void reload();
            onChanged();
          }}
          version={version}
        />
      )}
      {dialog === "adjust" && (
        <AdjustDateDialog
          ids={dialogIds}
          sample={selection.all ? [] : dialogIds.map((id) => findById(pages.current, id)).filter((x): x is ItemSummary => !!x)}
          onlyUndated={dialogUndated || (filters.categories.length === 1 && filters.categories[0] === "undated")}
          onClose={() => setDialog(null)}
          onDone={() => {
            setDialog(null);
            void reload();
            onChanged();
          }}
        />
      )}
      {dialog === "enhance" && (
        <EnhanceDialog
          ids={dialogIds}
          onClose={() => setDialog(null)}
          onDone={() => {
            setDialog(null);
            void reload();
            onChanged();
          }}
        />
      )}
      {dialog === "tag" && (
        <TagDialog
          ids={dialogIds}
          onClose={() => setDialog(null)}
          onDone={() => {
            setDialog(null);
            void reload();
            void backend.mediaFacets().then(setFacets, () => undefined);
          }}
        />
      )}
    </div>
  );
}

function findById(pages: Map<number, ItemSummary[]>, id: number): ItemSummary | undefined {
  for (const list of pages.values()) {
    const it = list.find((x) => x.id === id);
    if (it) return it;
  }
  return undefined;
}
