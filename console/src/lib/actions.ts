// Actions shared by several screens. Each reports success only after the backend answered.

import { ApiError, send } from "./api";
import { count } from "./format";
import { toast } from "./ui.svelte";

export function failure(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 0) return e.code === "timeout" ? "conduit did not answer in time" : "conduit cannot be reached";
    // Only `forbidden` is about the role; other refusals (cross-origin, a proxy that
    // rewrote Host, CSRF) say what is wrong in their message.
    if (e.status === 403 && e.code === "forbidden") return "Your role cannot do this";
    return e.message;
  }
  return String(e);
}

/** Purge a site's cache (or the part under `prefix`). */
export async function purge(site: string, prefix?: string): Promise<void> {
  const q = new URLSearchParams({ site });
  if (prefix) q.set("prefix", prefix);
  try {
    const r = await send<{ site: string; purged: number }>("POST", `/cache/purge?${q}`, undefined);
    const n = r?.purged ?? 0;
    toast("ok", `Purged ${site}`, `${count(n)} cached ${n === 1 ? "response" : "responses"} dropped${prefix ? ` under ${prefix}` : ""}`);
  } catch (e) {
    toast("bad", `Purge of ${site} failed`, failure(e));
  }
}
