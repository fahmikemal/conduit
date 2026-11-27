// Words for the Security page's limits and bots: "5 per minute by client", "header X-Api-Key".
import { BOT_KINDS, shortDuration } from "./struct";
import type { LimitHit, LimitRule } from "./types";

/** A window length as a unit when it is one ("minute"), else as a duration ("10s"). */
export function perWord(seconds: number | undefined): string {
  const s = seconds ?? 1;
  const units: Record<number, string> = { 1: "second", 60: "minute", 3600: "hour", 86400: "day" };
  if (units[s]) return units[s] as string;
  if (s < 1) return `${Math.round(s * 1000)}ms`;
  return shortDuration(s);
}

/** What a limit's requests are counted by. */
export function keyWord(key: string): string {
  if (key.startsWith("header:")) return `header ${key.slice(7)}`;
  return key === "host" ? "host" : "client";
}

/** The limit itself: "5 per minute" or "8 at once". */
export function limitWord(r: LimitRule): string {
  return r.kind === "concurrency" ? `${r.max ?? "?"} at once` : `${r.requests ?? "?"} per ${perWord(r.per_seconds)}`;
}

/** The rest of a limit: who it counts, what it applies to, its penalty. */
export function limitDetail(r: LimitRule): string {
  const parts = [`by ${keyWord(r.key)}`];
  if (r.match) parts.push(`only ${r.match}`);
  if (r.block_for_seconds) parts.push(`then refused for ${shortDuration(r.block_for_seconds)}`);
  if (r.status !== 429) parts.push(`answers ${r.status}`);
  return parts.join(" · ");
}

export type HitState = { tone: "bad" | "warn" | "mute"; word: string };

/** Where a key stands: refused for a while yet, refused, or only logged. */
export function hitState(h: LimitHit, nowSecs: number): HitState {
  if (h.blocked_until && h.blocked_until > nowSecs) return { tone: "bad", word: `Refused · ${shortDuration(h.blocked_until - nowSecs)} left` };
  if (h.refused > 0) return { tone: "warn", word: "Refused" };
  return { tone: "mute", word: "Logged" };
}

/** A bot kind's short name, for tables. */
export function kindWord(kind: string): string {
  const short: Record<string, string> = {
    ai_training: "AI training",
    ai_assistants: "AI assistants",
    search_engines: "Search engines",
    seo: "SEO",
    scripts: "Scripts",
    no_user_agent: "No User-Agent",
  };
  return short[kind] ?? BOT_KINDS.find((k) => k.id === kind)?.label ?? kind;
}

/** The kinds a bots policy gives this action, in the usual order. */
export function kindsWith(policy: Record<string, string>, action: "log" | "block"): string[] {
  return BOT_KINDS.filter((k) => policy[k.id] === action).map((k) => k.id);
}
