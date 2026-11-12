// History routing under /console/, with filters and selection kept in the URL.

export const BASE = "/console/";

export interface Route {
  /** Path segments after /console/, e.g. ["revisions", "12"]. */
  segments: string[];
  query: URLSearchParams;
}

function read(): Route {
  const path = location.pathname.startsWith(BASE) ? location.pathname.slice(BASE.length) : "";
  return {
    segments: path.split("/").filter(Boolean).map(decodeURIComponent),
    query: new URLSearchParams(location.search),
  };
}

export const route = $state(read());

function sync(): void {
  const r = read();
  route.segments = r.segments;
  route.query = r.query;
}

export function href(path: string, query?: Record<string, string | undefined>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) if (v) q.set(k, v);
  const s = q.toString();
  return BASE + path.replace(/^\//, "") + (s ? "?" + s : "");
}

export function navigate(to: string, opts: { replace?: boolean } = {}): void {
  if (opts.replace) history.replaceState(null, "", to);
  else history.pushState(null, "", to);
  sync();
  // Move focus to the new screen's heading for keyboard and screen-reader users.
  queueMicrotask(() => document.querySelector<HTMLElement>("main h1")?.focus());
}

/** Update one query parameter in place (a filter typed into a box). */
export function setQuery(key: string, value: string): void {
  const q = new URLSearchParams(location.search);
  if (value) q.set(key, value);
  else q.delete(key);
  const s = q.toString();
  history.replaceState(null, "", location.pathname + (s ? "?" + s : ""));
  sync();
}

/** Intercept plain clicks on same-origin console links. */
export function links(node: HTMLElement): { destroy(): void } {
  const onClick = (e: MouseEvent) => {
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    const a = (e.target as Element).closest("a");
    if (!a || a.target || a.hasAttribute("download")) return;
    const url = new URL(a.href, location.href);
    if (url.origin !== location.origin || !url.pathname.startsWith(BASE)) return;
    e.preventDefault();
    navigate(url.pathname + url.search);
  };
  node.addEventListener("click", onClick);
  return { destroy: () => node.removeEventListener("click", onClick) };
}

addEventListener("popstate", sync);
