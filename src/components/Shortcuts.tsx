// Atajos de teclado: lista que se abre con "?" y utilidad para no robar teclas mientras se escribe.

import { Dialog } from "./ui.tsx";

/** `true` si el foco está en un campo de texto (los atajos de una tecla no deben actuar). */
export function isTyping(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el || typeof el.tagName !== "string") return false;
  const tag = el.tagName.toLowerCase();
  if (tag === "textarea" || tag === "select" || el.isContentEditable) return true;
  if (tag !== "input") return false;
  const type = ((el as HTMLInputElement).type || "text").toLowerCase();
  return !["checkbox", "radio", "button", "submit", "range", "color", "file"].includes(type);
}

const GROUPS: { title: string; keys: [string[], string][] }[] = [
  {
    title: "En toda la app",
    keys: [[["?"], "Mostrar esta lista"]],
  },
  {
    title: "Biblioteca",
    keys: [
      [["Ctrl", "F"], "Ir a la búsqueda"],
      [["Flechas"], "Moverse por las fotos"],
      [["Intro"], "Abrir la foto en el visor"],
      [["Espacio"], "Marcar o desmarcar la foto"],
      [["Ctrl", "A"], "Seleccionar todo"],
      [["Esc"], "Quitar la selección"],
    ],
  },
  {
    title: "Visor",
    keys: [
      [["←", "→"], "Anterior y siguiente"],
      [["I"], "Mostrar u ocultar la información"],
      [["1-5"], "Calificar con estrellas (0 quita la calificación)"],
      [["F"], "Marcar como favorita"],
      [["+", "-"], "Acercar y alejar"],
      [["Esc"], "Cerrar el visor"],
    ],
  },
  {
    title: "Revisión antes de liberar espacio",
    keys: [[["Re Pág", "Av Pág"], "Página anterior y siguiente"]],
  },
];

export function ShortcutsDialog({ onClose }: { onClose: () => void }) {
  return (
    <Dialog
      title="Atajos de teclado"
      icon="info"
      onClose={onClose}
      footer={
        <button className="btn btn-primary" onClick={onClose}>
          Cerrar
        </button>
      }
    >
      <div className="stack" style={{ gap: 16 }}>
        {GROUPS.map((g) => (
          <section key={g.title} className="stack" style={{ gap: 6 }}>
            <h3>{g.title}</h3>
            <table className="rows">
              <tbody>
                {g.keys.map(([keys, what]) => (
                  <tr key={what}>
                    <td style={{ whiteSpace: "nowrap", width: 160 }}>
                      {keys.map((k, i) => (
                        <span key={k}>
                          {i > 0 && " "}
                          <kbd>{k}</kbd>
                        </span>
                      ))}
                    </td>
                    <td>{what}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>
        ))}
      </div>
    </Dialog>
  );
}
