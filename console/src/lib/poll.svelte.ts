// Polling that stops while the tab is hidden, backs off on errors and keeps the last good
// data (marked stale) when a refresh fails.

import { ApiError, request } from "./api";

export interface Poll<T> {
  readonly data: T | null;
  readonly error: ApiError | null;
  readonly loading: boolean;
  readonly updatedAt: number | null;
  refresh(): Promise<void>;
  stop(): void;
}

export function poll<T>(path: () => string, intervalMs: number): Poll<T> {
  const s = $state({
    data: null as T | null,
    error: null as ApiError | null,
    loading: true,
    updatedAt: null as number | null,
  });
  let etag: string | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let failures = 0;
  let stopped = false;
  let inflight: AbortController | null = null;
  let lastPath = "";

  async function refresh(): Promise<void> {
    clearTimeout(timer);
    const p = path();
    if (p !== lastPath) {
      etag = undefined;
      lastPath = p;
    }
    inflight?.abort();
    const ctl = new AbortController();
    inflight = ctl;
    try {
      const r = await request<T>("GET", p, { etag, signal: ctl.signal });
      if (ctl.signal.aborted) return;
      if (!r.notModified) s.data = r.data;
      etag = r.etag ?? undefined;
      s.error = null;
      s.updatedAt = Date.now();
      failures = 0;
    } catch (e) {
      if (ctl.signal.aborted && inflight !== ctl) return;
      s.error = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
      failures++;
    } finally {
      if (inflight === ctl) inflight = null;
      s.loading = false;
      schedule();
    }
  }

  function schedule(): void {
    if (stopped || document.hidden) return;
    const backoff = failures ? Math.min(intervalMs * 2 ** failures, 60000) : intervalMs;
    timer = setTimeout(refresh, backoff);
  }

  const onVisible = () => {
    if (!document.hidden && !stopped) void refresh();
    else clearTimeout(timer);
  };
  document.addEventListener("visibilitychange", onVisible);
  void refresh();

  return {
    get data() {
      return s.data;
    },
    get error() {
      return s.error;
    },
    get loading() {
      return s.loading;
    },
    get updatedAt() {
      return s.updatedAt;
    },
    refresh,
    stop() {
      stopped = true;
      clearTimeout(timer);
      inflight?.abort();
      document.removeEventListener("visibilitychange", onVisible);
    },
  };
}
