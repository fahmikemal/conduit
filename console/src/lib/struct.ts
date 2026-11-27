// Helpers for the structured editors (plugins, files, match conditions): values are plain
// JSON as the configuration reader takes them. Editors change the keys they know and keep
// every other key of the stored value, so nothing the form does not show is lost.

export type Obj = Record<string, unknown>;

export const isObj = (v: unknown): v is Obj => !!v && typeof v === "object" && !Array.isArray(v);

/** A copy of `v` when it is a map, otherwise an empty map. */
export const obj = (v: unknown): Obj => (isObj(v) ? { ...v } : {});

export const strs = (v: unknown): string[] => (Array.isArray(v) ? v.map(String) : []);

export const str = (v: unknown): string => (v === undefined || v === null ? "" : String(v));

/** Nothing set: undefined, "", [], {} (a map whose keys are all empty too). */
export function empty(v: unknown): boolean {
  if (v === undefined || v === null || v === "") return true;
  if (Array.isArray(v)) return v.length === 0;
  if (isObj(v)) return Object.values(v).every(empty);
  return false;
}

/** `o` with `key` set to `v`, or without `key` when `v` is empty. */
export function put(o: Obj, key: string, v: unknown): Obj {
  const out = { ...o };
  if (empty(v)) delete out[key];
  else out[key] = v;
  return out;
}

/** A number typed into a field: the number, or undefined when blank or not a number. */
export function num(text: string): number | undefined {
  const t = text.trim();
  if (!/^\d+$/.test(t)) return undefined;
  return Number(t);
}

// A string condition (`path`, `uri`, `query`): `{ exact }`, `{ prefix }` or `{ regex }`.
export type StrKind = "" | "exact" | "prefix" | "regex";
export function strMatch(v: unknown): { kind: StrKind; value: string } {
  if (isObj(v)) for (const k of ["exact", "prefix", "regex"] as const) if (typeof v[k] === "string") return { kind: k, value: v[k] as string };
  return { kind: "", value: "" };
}
export const toStrMatch = (kind: StrKind, value: string): Obj | undefined => (kind && value ? { [kind]: value } : undefined);

// A header condition: `{ present: true|false }`, `{ equals }` or `{ regex }`.
export type HeaderKind = "present" | "absent" | "equals" | "regex";
export function headerMatch(v: unknown): { kind: HeaderKind; value: string } {
  if (isObj(v)) {
    if (typeof v.equals === "string") return { kind: "equals", value: v.equals };
    if (typeof v.regex === "string") return { kind: "regex", value: v.regex };
    if (v.present === false) return { kind: "absent", value: "" };
  }
  return { kind: "present", value: "" };
}
export function toHeaderMatch(kind: HeaderKind, value: string): Obj {
  if (kind === "equals") return { equals: value };
  if (kind === "regex") return { regex: value };
  return { present: kind === "present" };
}

/** One line about a match condition, for a collapsed card. */
export function describeMatch(v: unknown): string {
  if (!isObj(v)) return "";
  const parts: string[] = [];
  const m = strs(v.method);
  if (m.length) parts.push(m.join("/"));
  for (const k of ["path", "uri", "query"] as const) {
    const s = strMatch(v[k]);
    if (s.kind) parts.push(`${k} ${s.kind === "exact" ? "=" : s.kind === "prefix" ? "starts" : "~"} ${s.value}`);
  }
  if (typeof v.scheme === "string") parts.push(v.scheme);
  const h = isObj(v.headers) ? Object.keys(v.headers) : [];
  if (h.length) parts.push(`header ${h.join(", ")}`);
  return parts.join(" · ");
}

export const PLUGINS = [
  { id: "crowdsec", label: "CrowdSec", about: "Refuse clients with a CrowdSec decision" },
  { id: "block_exploits", label: "Block exploits", about: "Refuse requests with common exploit payloads" },
  { id: "ip_filter", label: "IP filter", about: "Allow or deny clients by address" },
  { id: "rate_limit", label: "Rate limit", about: "Requests per time window, per client" },
  { id: "concurrency", label: "Concurrency", about: "Requests in flight at once, per client" },
  { id: "bots", label: "Bots", about: "Allow, log or refuse AI crawlers, SEO tools and scripts" },
  { id: "basic_auth", label: "Basic auth", about: "Username and password" },
  { id: "forward_auth", label: "Forward auth", about: "Ask an auth service about each request" },
  { id: "headers", label: "Headers", about: "Set or remove request and response headers" },
  { id: "rules", label: "Rules", about: "Redirect, answer, serve a file or proxy elsewhere when a request matches" },
  { id: "body_replace", label: "Body replace", about: "Replace strings in response bodies" },
] as const;
export type PluginId = (typeof PLUGINS)[number]["id"];

/** A new plugin's settings: what the add list puts in. `null` writes `- name:` (all defaults). */
const PLUGIN_START: Record<string, unknown> = {
  crowdsec: null,
  block_exploits: null,
  bots: null,
  ip_filter: {},
  rate_limit: { requests: 10, per: "1s" },
  concurrency: { max: 10 },
  basic_auth: {},
  forward_auth: {},
  headers: {},
  rules: [],
  body_replace: {},
};

/** Plugins that read as `- name:` when nothing is set. */
export const BARE_PLUGINS: readonly string[] = ["crowdsec", "block_exploits", "bots"];

/** Starting points for a rate limit; they set the numbers and leave `match` as it is. */
export const RATE_PRESETS = [
  { id: "login", label: "Sign-in form", about: "5 a minute, then refused for 15 minutes", set: { requests: 5, per: "1m", block_for: "15m" } },
  { id: "api", label: "API", about: "60 a minute per client", set: { requests: 60, per: "1m", block_for: undefined } },
  { id: "site", label: "Whole site", about: "20 a second per client, bursts included", set: { requests: 20, per: "1s", block_for: undefined } },
] as const;

/** Append a plugin, as `?add=<plugin>` does in a site's form; unknown names are ignored. */
export function withPlugin(list: unknown, pid: string): unknown[] | null {
  if (!PLUGINS.some((p) => p.id === pid)) return null;
  const cur = Array.isArray(list) ? list : [];
  return [...cur, { [pid]: startOf(pid) }];
}

/** A new plugin's settings; `null` (all defaults) is kept, not taken for missing. */
export function startOf(pid: string): unknown {
  return Object.hasOwn(PLUGIN_START, pid) ? PLUGIN_START[pid] : {};
}

export const EXPLOIT_CATEGORIES = ["traversal", "dotfiles", "sqli", "xss", "php", "rce", "ssrf", "scanners", "spam"] as const;

/** The kinds of bot `bots` tells apart, with the default action of each. */
export const BOT_KINDS = [
  { id: "ai_training", label: "AI training crawlers", about: "Collect pages to train AI models: GPTBot, ClaudeBot, CCBot, Bytespider", def: "block" },
  { id: "ai_assistants", label: "AI assistants and AI search", about: "Fetch a page for a person or an AI answer: ChatGPT-User, Claude-User, PerplexityBot", def: "allow" },
  { id: "search_engines", label: "Search engines", about: "Googlebot, Bingbot, Applebot, YandexBot, Baiduspider", def: "allow" },
  { id: "seo", label: "SEO crawlers", about: "AhrefsBot, SemrushBot, MJ12bot, DotBot", def: "allow" },
  { id: "scripts", label: "Scripts and HTTP libraries", about: "curl, Wget, python-requests, Go-http-client, okhttp. Mobile apps and integrations often use these", def: "allow" },
  { id: "no_user_agent", label: "No User-Agent", about: "Requests that send no User-Agent at all", def: "allow" },
] as const;
export type BotKind = (typeof BOT_KINDS)[number]["id"];
export type BotAction = "allow" | "log" | "block";

/** What a `bots` setting does with each kind, defaults filled in. */
export function botPolicy(c: unknown): Record<BotKind, BotAction> {
  const o = obj(c);
  const out = {} as Record<BotKind, BotAction>;
  for (const k of BOT_KINDS) {
    const v = o[k.id];
    out[k.id] = v === "allow" || v === "log" || v === "block" ? v : k.def;
  }
  return out;
}

/** Seconds as a short duration: 90 → "1m 30s", 3600 → "1h". */
export function shortDuration(secs: number): string {
  if (!Number.isFinite(secs) || secs <= 0) return "0s";
  const parts: string[] = [];
  let left = Math.round(secs);
  for (const [unit, n] of [["d", 86400], ["h", 3600], ["m", 60], ["s", 1]] as const) {
    if (left >= n) {
      parts.push(`${Math.floor(left / n)}${unit}`);
      left %= n;
    }
  }
  return parts.slice(0, 2).join(" ");
}

/** A plugin list entry is a map with one key, the plugin's name. */
export function pluginOf(entry: unknown): { id: string; config: unknown } {
  if (isObj(entry)) {
    const [id] = Object.keys(entry);
    if (id) return { id, config: entry[id] };
  }
  return { id: "", config: null };
}

/** A one-line summary of a plugin, for its collapsed card. */
export function describePlugin(id: string, c: unknown): string {
  const o = obj(c);
  const when = describeMatch(o.match);
  const tail = when ? ` · when ${when}` : "";
  switch (id) {
    case "crowdsec":
      return o.appsec ? "with AppSec" : "decisions only";
    case "block_exploits": {
      const cats = strs(o.categories);
      return `${o.mode === "log" ? "log only" : "block"}${cats.length ? ` · ${cats.join(", ")}` : ""}${tail}`;
    }
    case "ip_filter":
      return [strs(o.allow).length ? `allow ${strs(o.allow).length}` : "", strs(o.deny).length ? `deny ${strs(o.deny).length}` : ""].filter(Boolean).join(" · ") || "no addresses";
    case "rate_limit": {
      const extra = `${o.mode === "log" ? " · log only" : ""}${o.block_for ? ` · block for ${str(o.block_for)}` : ""}`;
      return `${str(o.requests) || "?"} per ${str(o.per) || "1s"} by ${str(o.key) || "client_ip"}${extra}${tail}`;
    }
    case "concurrency":
      return `${str(o.max) || "?"} at once by ${str(o.key) || "client_ip"}${o.mode === "log" ? " · log only" : ""}${tail}`;
    case "bots": {
      const p = botPolicy(c);
      const by = (a: BotAction) => BOT_KINDS.filter((k) => p[k.id] === a).length;
      const parts = [by("block") ? `block ${by("block")}` : "", by("log") ? `log ${by("log")}` : ""].filter(Boolean);
      return `${parts.join(" · ") || "allow all"}${o.verify_search_engines === false ? "" : " · verify search engines"}${tail}`;
    }
    case "basic_auth": {
      const n = isObj(o.users) ? Object.keys(o.users).length : 0;
      return `${n} ${n === 1 ? "user" : "users"}${o.htpasswd ? ` + ${str(o.htpasswd)}` : ""}${tail}`;
    }
    case "forward_auth":
      return `${str(o.url) || "no URL"}${tail}`;
    case "headers": {
      const n = (k: "request" | "response") => {
        const x = obj(o[k]);
        return (isObj(x.set) ? Object.keys(x.set).length : 0) + strs(x.remove).length;
      };
      return `request ${n("request")} · response ${n("response")}${tail}`;
    }
    case "rules": {
      const n = Array.isArray(c) ? c.length : 0;
      return `${n} ${n === 1 ? "rule" : "rules"}`;
    }
    case "body_replace": {
      const n = Array.isArray(o.replace) ? o.replace.length : 0;
      return `${n} ${n === 1 ? "replacement" : "replacements"}${tail}`;
    }
    default:
      return "";
  }
}

/** A rule's action: `{ deny: 403 }`, `{ redirect: {...} }`, `{ respond }`, `{ file }`, `{ proxy }`. */
export type ActionKind = "deny" | "redirect" | "respond" | "file" | "proxy";
export function actionOf(v: unknown): { kind: ActionKind; config: unknown } {
  if (isObj(v)) for (const k of ["deny", "redirect", "respond", "file", "proxy"] as const) if (k in v) return { kind: k, config: v[k] };
  return { kind: "deny", config: 403 };
}
