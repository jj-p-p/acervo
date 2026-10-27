// Aplica el tema elegido en <html data-theme>. "system" deja que mande prefers-color-scheme.

export type Theme = "system" | "light" | "dark";

export function applyTheme(theme: Theme): void {
  const root = document.documentElement;
  if (theme === "system") delete root.dataset.theme;
  else root.dataset.theme = theme;
}
