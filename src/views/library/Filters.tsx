// Panel de filtros con facetas (cámaras, personas, etiquetas, lugares).

import type { Facets, MediaKind } from "../../api/types.ts";
import { Icon } from "../../components/Icon.tsx";
import { Stars } from "../../components/ui.tsx";
import { EMPTY_FILTERS, toggleIn, type Filters } from "../../lib/filters.ts";
import { formatCount } from "../../lib/format.ts";

const KINDS: { value: MediaKind; label: string }[] = [
  { value: "image", label: "Fotos" },
  { value: "raw", label: "RAW" },
  { value: "video", label: "Videos" },
];

function Chips({
  items,
  selected,
  onToggle,
  max = 14,
}: {
  items: { value: string; label: string; count: number }[];
  selected: (value: string) => boolean;
  onToggle: (value: string) => void;
  max?: number;
}) {
  if (items.length === 0) return <span className="faint">Nada todavía</span>;
  return (
    <div className="chips">
      {items.slice(0, max).map((f) => (
        <button key={f.value} className="chip" aria-pressed={selected(f.value)} onClick={() => onToggle(f.value)}>
          {f.label} <span className="count">{formatCount(f.count)}</span>
        </button>
      ))}
    </div>
  );
}

export function FiltersPanel({ filters, facets, onChange }: { filters: Filters; facets: Facets | null; onChange: (f: Filters) => void }) {
  const set = (patch: Partial<Filters>) => onChange({ ...filters, ...patch });
  return (
    <div className="filters" role="region" aria-label="Filtros">
      <div className="filter-group">
        <span className="label">Tipo</span>
        <div className="chips">
          {KINDS.map((k) => (
            <button key={k.value} className="chip" aria-pressed={filters.kinds.includes(k.value)} onClick={() => set({ kinds: toggleIn(filters.kinds, k.value) })}>
              {k.label}
            </button>
          ))}
          <button className="chip" aria-pressed={filters.categories.includes("screenshot")} onClick={() => set({ categories: toggleIn(filters.categories, "screenshot") })}>
            Capturas
          </button>
          <button className="chip" aria-pressed={filters.categories.includes("undated")} onClick={() => set({ categories: toggleIn(filters.categories, "undated") })}>
            Sin fecha
          </button>
        </div>
      </div>

      <div className="filter-group">
        <span className="label">Fechas</span>
        <div className="row">
          <input className="field" type="date" aria-label="Desde" value={filters.dateFrom} onChange={(e) => set({ dateFrom: e.target.value })} />
          <span className="muted">a</span>
          <input className="field" type="date" aria-label="Hasta" value={filters.dateTo} onChange={(e) => set({ dateTo: e.target.value })} />
        </div>
      </div>

      <div className="filter-group">
        <span className="label">Calificación mínima</span>
        <div className="row">
          <Stars value={filters.minRating} onChange={(n) => set({ minRating: filters.minRating === n ? 0 : n })} />
          <label className="check">
            <input type="checkbox" checked={filters.favoriteOnly} onChange={(e) => set({ favoriteOnly: e.target.checked })} />
            Favoritas
          </label>
          <label className="check">
            <input type="checkbox" checked={filters.gpsOnly} onChange={(e) => set({ gpsOnly: e.target.checked })} />
            Con ubicación
          </label>
        </div>
      </div>

      <div className="filter-group">
        <span className="label">Personas</span>
        <Chips
          items={facets?.people ?? []}
          selected={(v) => filters.personIds.includes(Number(v))}
          onToggle={(v) => set({ personIds: toggleIn(filters.personIds, Number(v)) })}
        />
      </div>

      <div className="filter-group">
        <span className="label">Etiquetas</span>
        <Chips
          items={facets?.tags ?? []}
          selected={(v) => filters.tagIds.includes(Number(v))}
          onToggle={(v) => set({ tagIds: toggleIn(filters.tagIds, Number(v)) })}
        />
      </div>

      <div className="filter-group">
        <span className="label">Cámara</span>
        <Chips
          items={facets?.cameras ?? []}
          selected={(v) => filters.cameras.includes(v)}
          onToggle={(v) => set({ cameras: toggleIn(filters.cameras, v) })}
        />
      </div>

      <div className="filter-group">
        <span className="label">Lugar</span>
        <div className="row">
          <select className="field" aria-label="País" value={filters.country} onChange={(e) => set({ country: e.target.value, city: "" })}>
            <option value="">Cualquier país</option>
            {(facets?.countries ?? []).map((c) => (
              <option key={c.value} value={c.value}>
                {c.label} ({formatCount(c.count)})
              </option>
            ))}
          </select>
          <select className="field" aria-label="Ciudad" value={filters.city} onChange={(e) => set({ city: e.target.value })}>
            <option value="">Cualquier ciudad</option>
            {(facets?.cities ?? []).map((c) => (
              <option key={c.value} value={c.value}>
                {c.label} ({formatCount(c.count)})
              </option>
            ))}
          </select>
        </div>
      </div>

      <div className="filter-group" style={{ justifyContent: "flex-end" }}>
        <button className="btn btn-sm" onClick={() => onChange({ ...EMPTY_FILTERS, sort: filters.sort, text: filters.text })}>
          <Icon name="x" size={14} /> Limpiar filtros
        </button>
      </div>
    </div>
  );
}
