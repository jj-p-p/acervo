// Editor de la política de conservación (ADR-0016): ajustes rápidos, personalizado con
// prioridad reordenable y reglas por tipo, y vista previa en vivo con la familia de ejemplo.

import { useState } from "react";
import type { KeepRule, RetentionPolicy, VersionKind } from "../api/types.ts";
import { Icon } from "./Icon.tsx";
import {
  EXAMPLE_FAMILY,
  KIND_LABELS,
  PRESETS,
  RULE_LABELS,
  evaluate,
  matchPreset,
  moveKind,
  placeKind,
  ruleOf,
  setMaxExtras,
  setRule,
} from "../lib/retention.ts";

interface Props {
  value: RetentionPolicy;
  onChange(p: RetentionPolicy): void;
  disabled?: boolean;
}

export function PolicyEditor({ value, onChange, disabled }: Props) {
  const matched = matchPreset(value);
  const [custom, setCustom] = useState(matched === null);
  const [drag, setDrag] = useState<VersionKind | null>(null);
  const showCustom = custom || matched === null;
  const preview = evaluate(value, EXAMPLE_FAMILY);

  return (
    <div className="stack" style={{ gap: 14 }}>
      <div className="stack" role="radiogroup" aria-label="Qué versiones conservar" style={{ gap: 6 }}>
        {PRESETS.map((p) => {
          const on = !showCustom && matched === p.id;
          return (
            <label key={p.id} className="check" style={{ alignItems: "flex-start" }}>
              <input
                type="radio"
                name="retention-preset"
                checked={on}
                disabled={disabled}
                onChange={() => {
                  setCustom(false);
                  onChange(p.policy);
                }}
                style={{ marginTop: 3 }}
              />
              <span className="stack" style={{ gap: 0 }}>
                <span>
                  <strong>{p.label}</strong>
                  {matched === p.id && showCustom && <span className="badge badge-accent" style={{ marginLeft: 6 }}>coincide</span>}
                </span>
                <span className="muted" style={{ fontSize: 13 }}>
                  {p.help}
                </span>
              </span>
            </label>
          );
        })}
        <label className="check" style={{ alignItems: "flex-start" }}>
          <input type="radio" name="retention-preset" checked={showCustom} disabled={disabled} onChange={() => setCustom(true)} style={{ marginTop: 3 }} />
          <span className="stack" style={{ gap: 0 }}>
            <strong>Personalizado</strong>
            <span className="muted" style={{ fontSize: 13 }}>
              Elige el orden de preferencia y qué hacer con cada tipo de versión.
            </span>
          </span>
        </label>
      </div>

      {showCustom && (
        <div className="card stack" style={{ gap: 10 }}>
          <div className="muted" style={{ fontSize: 13 }}>
            Orden de preferencia: el primer tipo presente en cada foto es el maestro. Arrastra o usa las flechas.
          </div>
          <ol className="stack" style={{ listStyle: "none", padding: 0, margin: 0, gap: 6 }} aria-label="Prioridad de tipos">
            {value.priority.map((k, i) => (
              <li
                key={k}
                className="row"
                draggable={!disabled}
                onDragStart={() => setDrag(k)}
                onDragOver={(e) => e.preventDefault()}
                onDrop={() => {
                  if (drag && drag !== k) onChange(placeKind(value, drag, i));
                  setDrag(null);
                }}
                onDragEnd={() => setDrag(null)}
                style={{
                  padding: "6px 8px",
                  border: "1px solid var(--border)",
                  borderRadius: 6,
                  background: drag === k ? "var(--accent-soft)" : "var(--bg)",
                  cursor: disabled ? "default" : "grab",
                }}
              >
                <span className="badge" style={{ minWidth: 22, justifyContent: "center" }}>
                  {i + 1}
                </span>
                <strong style={{ width: 130 }}>{KIND_LABELS[k]}</strong>
                <select
                  className="field"
                  value={ruleOf(value, k)}
                  disabled={disabled}
                  onChange={(e) => onChange(setRule(value, k, e.target.value as KeepRule))}
                  aria-label={`Qué hacer con ${KIND_LABELS[k]}`}
                >
                  {(["never", "as_extra", "always"] as KeepRule[]).map((r) => (
                    <option key={r} value={r}>
                      {RULE_LABELS[r]}
                    </option>
                  ))}
                </select>
                <span className="spacer" />
                <button className="btn btn-ghost btn-icon btn-sm" disabled={disabled || i === 0} onClick={() => onChange(moveKind(value, k, -1))} aria-label={`Subir ${KIND_LABELS[k]}`}>
                  <Icon name="chevron-up" size={15} />
                </button>
                <button
                  className="btn btn-ghost btn-icon btn-sm"
                  disabled={disabled || i === value.priority.length - 1}
                  onClick={() => onChange(moveKind(value, k, 1))}
                  aria-label={`Bajar ${KIND_LABELS[k]}`}
                >
                  <Icon name="chevron-down" size={15} />
                </button>
              </li>
            ))}
          </ol>
          <div className="row wrap">
            <span>Máximo de versiones extra además del maestro:</span>
            <input
              className="field"
              type="number"
              min={0}
              style={{ width: 80 }}
              disabled={disabled || value.maxExtras === null}
              value={value.maxExtras ?? ""}
              onChange={(e) => onChange(setMaxExtras(value, Number(e.target.value)))}
              aria-label="Máximo de versiones extra"
            />
            <label className="check">
              <input type="checkbox" checked={value.maxExtras === null} disabled={disabled} onChange={(e) => onChange(setMaxExtras(value, e.target.checked ? null : 1))} />
              Sin límite
            </label>
          </div>
          <p className="faint" style={{ fontSize: 12.5 }}>
            "Siempre" conserva todas las de ese tipo; "Como versión extra" las conserva por orden hasta el máximo (las de
            "Siempre" también cuentan); "Nunca" las deja como clon, salvo que sean el maestro. Toda foto conserva al menos
            una versión.
          </p>
        </div>
      )}

      {preview && (
        <div className="card stack" style={{ gap: 6 }} aria-live="polite">
          <div className="section-title">Vista previa con una toma de ejemplo</div>
          {EXAMPLE_FAMILY.map((m) => {
            const master = preview.master === m.index;
            const kept = preview.kept.includes(m.index);
            return (
              <div key={m.index} className="row">
                <span className={`badge ${master ? "badge-accent" : kept ? "badge-ok" : "badge-warn"}`} style={{ width: 110, justifyContent: "center" }}>
                  {master ? "Maestro" : kept ? "Se conserva" : "Clon"}
                </span>
                <span className={kept ? "" : "muted"}>{m.label}</span>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}
