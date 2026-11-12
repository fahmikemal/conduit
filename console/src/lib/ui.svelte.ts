// Console-wide UI state: the theme (follows the system until the operator chooses) and the
// toasts that report results the backend confirmed.

const KEY = "conduit.theme";

function saved(): "light" | "dark" | null {
  try {
    const v = localStorage.getItem(KEY);
    return v === "light" || v === "dark" ? v : null;
  } catch {
    return null;
  }
}

const system = matchMedia("(prefers-color-scheme: dark)");

export const theme = $state({ dark: saved() ? saved() === "dark" : system.matches });

function paint(): void {
  document.documentElement.dataset.theme = theme.dark ? "dark" : "light";
}

system.addEventListener("change", (e) => {
  if (!saved()) {
    theme.dark = e.matches;
    paint();
  }
});

export function toggleTheme(): void {
  theme.dark = !theme.dark;
  paint();
  try {
    localStorage.setItem(KEY, theme.dark ? "dark" : "light");
  } catch {
    // Not remembered; the choice holds for this page.
  }
}

paint();

export type ToastTone = "ok" | "warn" | "bad";

export interface Toast {
  id: number;
  tone: ToastTone;
  title: string;
  detail?: string;
}

export const toasts = $state<Toast[]>([]);
let next = 1;

export function toast(tone: ToastTone, title: string, detail?: string, ms = tone === "ok" ? 6000 : 12000): void {
  const id = next++;
  toasts.push({ id, tone, title, detail });
  if (toasts.length > 4) toasts.shift();
  setTimeout(() => dismiss(id), ms);
}

export function dismiss(id: number): void {
  const i = toasts.findIndex((t) => t.id === id);
  if (i >= 0) toasts.splice(i, 1);
}
