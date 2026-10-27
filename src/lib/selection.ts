// Selección múltiple de la cuadrícula: clic, Ctrl, Mayús y "todo" (Ctrl+A).
// "Todo" no enumera ids (pueden ser decenas de miles): guarda las excepciones y las
// acciones resuelven los ids con una consulta.

export interface Selection {
  ids: ReadonlySet<number>;
  /** Todo lo que coincide con la consulta, menos `excluded`. */
  all: boolean;
  excluded: ReadonlySet<number>;
  /** Índice desde el que se extiende la selección con Mayús. */
  anchor: number | null;
}

export const EMPTY_SELECTION: Selection = { ids: new Set(), all: false, excluded: new Set(), anchor: null };

export interface ClickEvent {
  index: number;
  id: number;
  ctrl: boolean;
  shift: boolean;
}

/** Aplica un clic. `idAt` da el id en un índice si está cargado. */
export function applyClick(sel: Selection, ev: ClickEvent, idAt: (index: number) => number | undefined): Selection {
  if (ev.shift && sel.anchor !== null) {
    const lo = Math.min(sel.anchor, ev.index);
    const hi = Math.max(sel.anchor, ev.index);
    const ids = new Set<number>(ev.ctrl && !sel.all ? sel.ids : []);
    for (let i = lo; i <= hi; i++) {
      const id = i === ev.index ? ev.id : idAt(i);
      if (id !== undefined) ids.add(id);
    }
    return { ids, all: false, excluded: new Set(), anchor: sel.anchor };
  }
  if (ev.ctrl) {
    if (sel.all) {
      const excluded = new Set(sel.excluded);
      if (excluded.has(ev.id)) excluded.delete(ev.id);
      else excluded.add(ev.id);
      return { ...sel, excluded, anchor: ev.index };
    }
    const ids = new Set(sel.ids);
    if (ids.has(ev.id)) ids.delete(ev.id);
    else ids.add(ev.id);
    return { ids, all: false, excluded: new Set(), anchor: ev.index };
  }
  return { ids: new Set([ev.id]), all: false, excluded: new Set(), anchor: ev.index };
}

export function selectAll(): Selection {
  return { ids: new Set(), all: true, excluded: new Set(), anchor: null };
}

export function isSelected(sel: Selection, id: number): boolean {
  return sel.all ? !sel.excluded.has(id) : sel.ids.has(id);
}

export function selectedCount(sel: Selection, total: number): number {
  return sel.all ? Math.max(0, total - sel.excluded.size) : sel.ids.size;
}

export function isEmpty(sel: Selection, total: number): boolean {
  return selectedCount(sel, total) === 0;
}

/** Ids concretos de la selección, dada la lista completa de ids de la consulta (modo "todo"). */
export function resolveIds(sel: Selection, allIds: () => number[]): number[] {
  if (!sel.all) return [...sel.ids];
  return allIds().filter((id) => !sel.excluded.has(id));
}
