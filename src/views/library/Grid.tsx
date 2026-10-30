// Cuadrícula virtual: solo existen en el DOM las celdas visibles (más un margen). La
// geometría sale de `lib/grid.ts`.

import { forwardRef, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import type { ItemSummary } from "../../api/types.ts";
import { media } from "../../api/media.ts";
import { Icon } from "../../components/Icon.tsx";
import { buildLayout, columnsFor, rowTopOf, sectionAt, visible, type Layout } from "../../lib/grid.ts";
import { formatCapture, formatCount, formatDuration } from "../../lib/format.ts";
import type { MonthBucket } from "../../api/types.ts";
import { isSelected, type Selection } from "../../lib/selection.ts";

const GAP = 4;
const HEADER = 44;
const OVERSCAN = 600;

export interface GridHandle {
  scrollToY(y: number): void;
  scrollToIndex(index: number): void;
  layout(): Layout | null;
}

interface Props {
  buckets: MonthBucket[];
  total: number;
  grouped: boolean;
  /** Lado mínimo de celda (zoom de la cuadrícula). */
  minCell: number;
  itemAt(index: number): ItemSummary | undefined;
  onRange(first: number, last: number): void;
  selection: Selection;
  cursor: number | null;
  onCursor(index: number): void;
  onClickItem(index: number, item: ItemSummary, ev: { ctrl: boolean; shift: boolean }): void;
  onOpen(index: number): void;
  onToggle(index: number, item: ItemSummary): void;
  onSelectAll(): void;
  onScrollSection(key: string | null): void;
  /** Botón "Asignar fechas…" en el encabezado de la sección "Sin fecha". */
  onDateUndated?(): void;
  /** Cambia cuando los ítems cargados cambian, para volver a pintar. */
  version: number;
}

export const Grid = forwardRef<GridHandle, Props>(function Grid(props, ref) {
  const { buckets, total, grouped, minCell, itemAt, onRange, selection, cursor, onCursor, onScrollSection } = props;
  const scroller = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [scrollTop, setScrollTop] = useState(0);
  const frame = useRef(0);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: el.clientWidth - 32, h: el.clientHeight }));
    ro.observe(el);
    setSize({ w: el.clientWidth - 32, h: el.clientHeight });
    return () => ro.disconnect();
  }, []);

  const { cols, cell } = columnsFor(size.w, minCell, GAP);
  const layout = buildLayout({ buckets, total, cols, cell, gap: GAP, header: grouped ? HEADER : 0, grouped });
  const view = visible(layout, scrollTop, size.h, OVERSCAN);

  useEffect(() => {
    if (view.first !== null && view.last !== null) onRange(view.first, view.last);
  }, [view.first, view.last, onRange]);

  const sectionKey = sectionAt(layout, scrollTop + 8)?.key ?? null;
  useEffect(() => onScrollSection(sectionKey), [sectionKey, onScrollSection]);

  const scrollToIndex = useCallback(
    (index: number) => {
      const el = scroller.current;
      const y = rowTopOf(layout, index);
      if (!el || y === null) return;
      if (y < el.scrollTop + (grouped ? HEADER : 0)) el.scrollTop = Math.max(0, y - (grouped ? HEADER : 8));
      else if (y + cell > el.scrollTop + el.clientHeight) el.scrollTop = y + cell - el.clientHeight + 8;
    },
    [layout, cell, grouped],
  );

  useImperativeHandle(
    ref,
    () => ({
      scrollToY: (y) => {
        if (scroller.current) scroller.current.scrollTop = y;
      },
      scrollToIndex,
      layout: () => layout,
    }),
    [layout, scrollToIndex],
  );

  const onKey = (e: KeyboardEvent) => {
    if (total === 0) return;
    const cur = cursor ?? 0;
    let next: number | null = null;
    if (e.key === "ArrowRight") next = cur + 1;
    else if (e.key === "ArrowLeft") next = cur - 1;
    else if (e.key === "ArrowDown") next = cur + cols;
    else if (e.key === "ArrowUp") next = cur - cols;
    else if (e.key === "Home") next = 0;
    else if (e.key === "End") next = total - 1;
    else if (e.key === "Enter" && cursor !== null) {
      e.preventDefault();
      props.onOpen(cursor);
      return;
    } else if (e.key === " " && cursor !== null) {
      e.preventDefault();
      const it = itemAt(cursor);
      if (it) props.onToggle(cursor, it);
      return;
    } else if ((e.key === "a" || e.key === "A") && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      props.onSelectAll();
      return;
    }
    if (next !== null) {
      e.preventDefault();
      const clamped = Math.max(0, Math.min(total - 1, next));
      onCursor(clamped);
      scrollToIndex(clamped);
    }
  };

  return (
    <div
      ref={scroller}
      className="grid-scroll"
      tabIndex={0}
      role="grid"
      aria-label="Fotos y videos"
      aria-rowcount={layout.sections.reduce((n, s) => n + s.rows, 0)}
      onKeyDown={onKey}
      onScroll={(e) => {
        const top = e.currentTarget.scrollTop;
        cancelAnimationFrame(frame.current);
        frame.current = requestAnimationFrame(() => setScrollTop(top));
      }}
    >
      <div className="grid-canvas" style={{ height: layout.height + 16, marginTop: 8 }}>
        {view.headers.map((s) => (
          <div key={s.key} className="grid-header" style={{ top: s.top, height: HEADER }}>
            {s.title}
            <span className="count">{formatCount(s.count)}</span>
            {s.key === "undated" && props.onDateUndated && (
              <button className="btn btn-sm" style={{ marginLeft: 12 }} onClick={props.onDateUndated}>
                <Icon name="clock" size={14} /> Asignar fechas…
              </button>
            )}
          </div>
        ))}
        {view.cells.map((c) => {
          const it = itemAt(c.index);
          const style = { left: c.x, top: c.y, width: cell, height: cell };
          if (!it) return <div key={c.index} className="tile placeholder" style={style} aria-hidden />;
          const sel = isSelected(selection, it.id);
          return (
            <button
              key={c.index}
              className="tile"
              style={{ ...style, outline: cursor === c.index ? "2px solid var(--focus)" : undefined, outlineOffset: 2 }}
              aria-selected={sel}
              tabIndex={-1}
              title={`${it.name}\n${formatCapture(it.capture)}`}
              aria-label={`${it.name}, ${formatCapture(it.capture)}${it.kind === "video" ? ", video" : ""}${sel ? ", seleccionada" : ""}`}
              onClick={(e) => {
                onCursor(c.index);
                props.onClickItem(c.index, it, { ctrl: e.ctrlKey || e.metaKey, shift: e.shiftKey });
              }}
              onDoubleClick={() => props.onOpen(c.index)}
            >
              <img src={media.thumb(it.hash)} alt="" loading="lazy" decoding="async" draggable={false} />
              {sel && (
                <span className="tile-check">
                  <Icon name="check" size={14} />
                </span>
              )}
              {it.favorite && (
                <span className="tile-fav">
                  <Icon name="heart-filled" size={16} />
                </span>
              )}
              {(it.kind !== "image" || it.rating > 0 || it.versionCount > 1) && (
                <span className="tile-badges">
                  {it.kind === "video" && (
                    <span className="tile-badge">
                      <Icon name="play" size={10} />
                      {it.durationMs !== null ? formatDuration(it.durationMs) : "Video"}
                    </span>
                  )}
                  {it.kind === "raw" && <span className="tile-badge">RAW</span>}
                  {it.versionCount > 1 && (
                    <span className="tile-badge" title="Versiones de la misma toma">
                      <Icon name="stack" size={10} />
                      {it.versionCount} versiones
                    </span>
                  )}
                  {it.rating > 0 && (
                    <span className="tile-badge">
                      <Icon name="star-filled" size={10} />
                      {it.rating}
                    </span>
                  )}
                </span>
              )}
            </button>
          );
        })}
      </div>
    </div>
  );
});
