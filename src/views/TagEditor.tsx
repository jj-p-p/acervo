// Campo de etiquetas con autocompletado de las existentes.

import { useEffect, useState } from "react";
import { useApp } from "../context.tsx";
import { Icon } from "../components/Icon.tsx";
import { fold, splitTags, suggest } from "../lib/view.ts";

interface Props {
  tags: { id: number; name: string }[];
  onAdd(names: string[]): void;
  onRemove?(id: number): void;
  placeholder?: string;
}

export function TagEditor({ tags, onAdd, onRemove, placeholder = "Agregar etiqueta" }: Props) {
  const { backend } = useApp();
  const [all, setAll] = useState<{ id: number; name: string }[]>([]);
  const [text, setText] = useState("");
  const [active, setActive] = useState(0);
  useEffect(() => {
    void backend.tagsList().then(setAll, () => setAll([]));
  }, [backend]);

  const have = new Set(tags.map((t) => fold(t.name)));
  const options = suggest(all, text, have);

  const commit = (value: string) => {
    const names = splitTags(value).filter((n) => !have.has(fold(n)));
    if (names.length) onAdd(names);
    setText("");
    setActive(0);
  };

  return (
    <div className="stack" style={{ gap: 8 }}>
      {tags.length > 0 && (
        <div className="tags">
          {tags.map((t) => (
            <span key={t.id} className="tag">
              {t.name}
              {onRemove && (
                <button aria-label={`Quitar etiqueta ${t.name}`} onClick={() => onRemove(t.id)}>
                  <Icon name="x" size={12} />
                </button>
              )}
            </span>
          ))}
        </div>
      )}
      <div style={{ position: "relative" }}>
        <input
          className="field"
          style={{ width: "100%" }}
          value={text}
          placeholder={placeholder}
          aria-label={placeholder}
          aria-autocomplete="list"
          onChange={(e) => {
            setText(e.target.value);
            setActive(0);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown" && options.length) {
              e.preventDefault();
              setActive((a) => (a + 1) % options.length);
            } else if (e.key === "ArrowUp" && options.length) {
              e.preventDefault();
              setActive((a) => (a - 1 + options.length) % options.length);
            } else if (e.key === "Enter") {
              e.preventDefault();
              e.stopPropagation();
              commit(options[active] && text.trim() && !text.includes(",") ? options[active].name : text);
            } else if (e.key === "Escape" && text) {
              e.stopPropagation();
              setText("");
            }
          }}
        />
        {options.length > 0 && (
          <div className="suggest" role="listbox">
            {options.map((o, i) => (
              <button
                key={o.id}
                role="option"
                aria-selected={i === active}
                onMouseDown={(e) => {
                  e.preventDefault();
                  commit(o.name);
                }}
              >
                {o.name}
              </button>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
