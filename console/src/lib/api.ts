// The management API client. Every request is same-origin; the CSRF token lives only in
// memory (the backend hands it out again after a reload).

export class ApiError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
    public detail?: Record<string, unknown>,
    public retryAfter?: number,
  ) {
    super(message);
  }
}

let csrf: string | null = null;
let onUnauthorized: (() => void) | null = null;

export function setCsrf(token: string | null): void {
  csrf = token;
}

export function onSessionLost(cb: () => void): void {
  onUnauthorized = cb;
}

export interface Options {
  body?: unknown;
  idempotencyKey?: string;
  etag?: string;
  timeoutMs?: number;
  signal?: AbortSignal;
}

export interface Result<T> {
  data: T | null;
  etag: string | null;
  notModified: boolean;
}

export async function request<T>(method: string, path: string, o: Options = {}): Promise<Result<T>> {
  const ctl = new AbortController();
  const timer = setTimeout(() => ctl.abort(), o.timeoutMs ?? 15000);
  o.signal?.addEventListener("abort", () => ctl.abort(), { once: true });
  const headers: Record<string, string> = { Accept: "application/json" };
  if (o.body !== undefined) headers["Content-Type"] = "application/json";
  if (method !== "GET" && csrf) headers["X-CSRF-Token"] = csrf;
  if (o.idempotencyKey) headers["Idempotency-Key"] = o.idempotencyKey;
  if (o.etag) headers["If-None-Match"] = o.etag;
  let res: Response;
  try {
    res = await fetch(path, {
      method,
      headers,
      body: o.body === undefined ? undefined : JSON.stringify(o.body),
      credentials: "same-origin",
      cache: "no-store",
      signal: ctl.signal,
    });
  } catch (e) {
    throw new ApiError(0, ctl.signal.aborted ? "timeout" : "network", ctl.signal.aborted ? "timeout" : "network");
  } finally {
    clearTimeout(timer);
  }
  const etag = res.headers.get("ETag");
  if (res.status === 304) return { data: null, etag, notModified: true };
  let json: unknown = null;
  const text = await res.text();
  if (text) {
    try {
      json = JSON.parse(text);
    } catch {
      json = null;
    }
  }
  if (!res.ok) {
    const err = (json as { error?: { code?: string; message?: string; detail?: Record<string, unknown> } })?.error;
    if (res.status === 401 && onUnauthorized && !path.endsWith("/auth/login")) onUnauthorized();
    const retry = Number(res.headers.get("Retry-After")) || undefined;
    throw new ApiError(res.status, err?.code ?? "http_" + res.status, err?.message ?? res.statusText, err?.detail, retry);
  }
  return { data: json as T, etag, notModified: false };
}

export async function get<T>(path: string, o?: Options): Promise<T> {
  return (await request<T>("GET", path, o)).data as T;
}

export async function send<T>(method: string, path: string, body: unknown, o: Options = {}): Promise<T> {
  return (await request<T>(method, path, { ...o, body })).data as T;
}

/// A retry-safe key for one user action (kept across retries of that action).
export function newKey(): string {
  return crypto.randomUUID();
}
