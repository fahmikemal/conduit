// Structured editing: a schema section's fields as form inputs, and the edits that turn the
// stored values into what the form holds. Only changed fields become edits, so a form based
// on an older revision carries over to a newer one without undoing other people's changes.

export interface Field {
  key: string;
  label: string;
  type: "text" | "secret" | "list" | "bool" | "duration" | "size" | "int" | "enum" | "upstream" | "cert" | "path" | "backends" | "codes" | "switch" | Structured;
  help: string;
  default: string | null;
  choices: string[];
  required: boolean;
  example: string;
}

/** Fields whose whole value (a map or a list of maps) is edited by its own control; the input
 * holds the value as JSON. */
export type Structured = "plugins" | "files" | "mtls" | "real_ip" | "match";
export const STRUCTURED: readonly string[] = ["plugins", "files", "mtls", "real_ip", "match"];

export interface Section {
  /** `site`, `upstream`, `certificate`, or a section that exists once (`cache`, `tls`, ...). */
  id: string;
  title: string;
  about?: string;
  /** Items live in a list (`sites`) or a map (`upstreams`); a section that exists once has
   * its path here instead. */
  list?: string;
  map?: string;
  single?: string;
  /** The path of one item, `{id}` standing for its id. */
  item: string;
  fields: Field[];
  /** What the form leaves to the document editor. */
  elsewhere: string[];
}

export interface Schema {
  sections: Section[];
  /** The sections that exist once, edited as a whole page each. */
  settings?: Section[];
  notes: string;
}

export type Op = { op: "set"; path: string; value: unknown } | { op: "remove"; path: string } | { op: "append"; path: string; value: unknown };

export function itemPath(s: Section, id: string): string {
  if (s.map) return /^[A-Za-z0-9_-]+$/.test(id) ? `${s.map}.${id}` : `${s.map}[${JSON.stringify(id)}]`;
  return s.item.replace("{id}", id);
}

export interface UpstreamTarget {
  kind: "named" | "site" | "rule";
  path: string;
  value: unknown;
  site_id: string | null;
  removable: boolean;
}

/** URL shorthand represents a pool with one backend. Keep the raw value until edited. */
export function poolValue(value: unknown): unknown {
  return typeof value === "string" ? { backends: [value] } : value;
}

export function namedPoolNames(names: string[]): string[] {
  return names.filter((name) => /^[A-Za-z0-9_.-]+$/.test(name));
}

/** `a.b` of a nested value. */
export function getIn(v: unknown, key: string): unknown {
  return key.split(".").reduce<unknown>((o, k) => (o && typeof o === "object" ? (o as Record<string, unknown>)[k] : undefined), v);
}

/** A stored value as the text of its input ("" when absent). */
export function toInput(f: Field, v: unknown): string {
  if (v === undefined || v === null) return "";
  // A secret never comes back: the input stays empty and empty keeps it.
  if (f.type === "secret") return "";
  if (STRUCTURED.includes(f.type)) return JSON.stringify(v);
  // `cache: true` and `cache: { ... }` are both on.
  if (f.type === "switch") return v === false ? "false" : "true";
  if (f.type === "codes" && Array.isArray(v)) return v.map(String).join(", ");
  if (f.type === "list" && Array.isArray(v)) return v.map(String).join("\n");
  if (f.type === "backends" && Array.isArray(v)) {
    return v
      .map((b) => {
        if (b && typeof b === "object") {
          const o = b as { url?: unknown; weight?: unknown };
          return o.weight != null && o.weight !== 1 ? `${String(o.url)} weight=${String(o.weight)}` : String(o.url);
        }
        return String(b);
      })
      .join("\n");
  }
  if (typeof v === "object") return JSON.stringify(v);
  return String(v);
}

const DURATION = /^\d+\s*(ms|s|m|h|d)?$/;
const SIZE = /^\d+\s*[kmgKMG]?$/;

/** What an input holds as a value: `{ value }`, `{ error }`, or `{}` when it is empty. */
export function fromInput(f: Field, text: string): { value?: unknown; error?: string } {
  const t = text.trim();
  if (!t) return f.required ? { error: `${f.label} is required` } : {};
  if (STRUCTURED.includes(f.type)) {
    let value: unknown;
    try {
      value = JSON.parse(t);
    } catch {
      return { error: `${f.label} could not be read` };
    }
    // Nothing set is the same as the key being absent.
    if (value === null || (Array.isArray(value) && !value.length) || (typeof value === "object" && !Array.isArray(value) && !Object.keys(value as object).length)) return {};
    return { value };
  }
  switch (f.type) {
    case "switch":
      return t === "true" ? { value: true } : {};
    case "codes": {
      const codes = t.split(/[\s,]+/).filter(Boolean);
      if (!codes.every((c) => /^[1-5]\d\d$/.test(c))) return { error: `${f.label} are HTTP statuses such as 200, 204` };
      return { value: codes.map(Number) };
    }
    case "list": {
      const items = t.split(/[\n,]/).map((x) => x.trim()).filter(Boolean);
      return items.length ? { value: items } : { error: `${f.label} needs at least one entry` };
    }
    case "backends": {
      const out: unknown[] = [];
      for (const line of t.split("\n").map((x) => x.trim()).filter(Boolean)) {
        const m = /^(\S+)(?:\s+weight=(\d+))?$/.exec(line);
        if (!m || !/^(https?|h2c):\/\/./.test(m[1] ?? "")) return { error: `"${line}" is not a backend (http://host:port, optionally weight=N)` };
        const w = Number(m[2] ?? 1);
        if (w < 1) return { error: `"${line}": the weight must be at least 1` };
        out.push(w === 1 ? m[1] : { url: m[1], weight: w });
      }
      return out.length ? { value: out } : { error: `${f.label} needs at least one backend` };
    }
    case "upstream":
      if (t.startsWith("{") || t.startsWith("[")) {
        try {
          const value: unknown = JSON.parse(t);
          return value && typeof value === "object" && !Array.isArray(value)
            ? { value }
            : { error: `${f.label} must be a pool object, a pool name or a backend URL` };
        } catch {
          return { error: `${f.label} contains invalid JSON; use a pool object, a pool name or a backend URL` };
        }
      }
      return { value: t };
    case "int":
      return /^\d+$/.test(t) ? { value: Number(t) } : { error: `${f.label} is a whole number` };
    case "bool":
      return t === "true" ? { value: true } : t === "false" ? { value: false } : { error: `${f.label} is on or off` };
    case "duration":
      return DURATION.test(t) ? { value: t.replace(/\s+/g, "") } : { error: `${f.label} is a duration such as 500ms, 30s, 5m or 1h` };
    case "size":
      return SIZE.test(t) ? { value: t.replace(/\s+/g, "").toLowerCase() } : { error: `${f.label} is a size such as 512k, 10m or 1g` };
    case "enum":
      return f.choices.includes(t) ? { value: t } : { error: `${f.label} is one of ${f.choices.join(", ")}` };
    default:
      return { value: t };
  }
}

/** JSON with the keys of every map sorted, so two equal values read the same. */
function canonical(v: unknown): string {
  return JSON.stringify(v ?? null, (_, x: unknown) =>
    x && typeof x === "object" && !Array.isArray(x) ? Object.fromEntries(Object.entries(x as Record<string, unknown>).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : x,
  );
}
export const same = (a: unknown, b: unknown): boolean => canonical(a) === canonical(b);

/** Put `value` at `a.b` of an object, creating the maps on the way. */
function setIn(o: Record<string, unknown>, key: string, value: unknown): void {
  const parts = key.split(".");
  let cur = o;
  for (const p of parts.slice(0, -1)) cur = (cur[p] ??= {}) as Record<string, unknown>;
  cur[parts[parts.length - 1] as string] = value;
}

export interface Plan {
  ops: Op[];
  errors: Record<string, string>;
}

/**
 * The edits from `original` (the stored item, or null for a new one) to the form's inputs.
 * A new item in a map section needs `name`, its key.
 */
export function plan(s: Section, original: unknown, inputs: Record<string, string>, name = "", targetPath = ""): Plan {
  const errors: Record<string, string> = {};
  const values: Record<string, unknown> = {};
  // A pool's health check switched off removes `health_check` as a whole: a pool without
  // one is not checked, an empty one would be checked with the defaults.
  const healthOff = (inputs["health_check.type"] ?? "") === "off";
  const skipped = (key: string) => healthOff && key.startsWith("health_check.");
  for (const f of s.fields) {
    if (skipped(f.key)) continue;
    const r = fromInput(f, inputs[f.key] ?? "");
    if (r.error) errors[f.key] = r.error;
    else if ("value" in r) values[f.key] = r.value;
  }
  if (Object.keys(errors).length) return { ops: [], errors };

  // Cache: its switch and its settings are one value (`true`, or the settings).
  const cacheSwitch = s.fields.some((f) => f.key === "cache" && f.type === "switch");
  const inCache = (key: string) => cacheSwitch && (key === "cache" || key.startsWith("cache."));
  const cacheValue = (before: unknown): unknown => {
    if (values["cache"] !== true) return undefined;
    const obj: Record<string, unknown> = before && typeof before === "object" ? { ...(before as Record<string, unknown>) } : {};
    for (const f of s.fields)
      if (f.key.startsWith("cache.")) {
        const k = f.key.slice(6);
        if (f.key in values) obj[k] = values[f.key];
        else delete obj[k];
      }
    return Object.keys(obj).length ? obj : true;
  };

  const whole = (): Record<string, unknown> => {
    const obj: Record<string, unknown> = {};
    for (const f of s.fields) if (f.key in values && !inCache(f.key)) setIn(obj, f.key, values[f.key]);
    if (cacheSwitch) {
      const c = cacheValue(undefined);
      if (c !== undefined) obj["cache"] = c;
    }
    return obj;
  };

  if (s.single) original ??= {};
  if (original === null) {
    const obj = whole();
    if (s.map) {
      if (!/^[A-Za-z0-9_.-]{1,64}$/.test(name)) return { ops: [], errors: { name: "Name: letters, digits, '.', '_' and '-'" } };
      return { ops: [{ op: "set", path: itemPath(s, name), value: obj }], errors };
    }
    return { ops: [{ op: "append", path: s.list ?? "", value: obj }], errors };
  }
  const scalarPool = s.id === "upstream" && typeof original === "string";
  if (scalarPool) original = poolValue(original);
  const id = s.map ? name : String(getIn(original, s.id === "certificate" ? "name" : "id") ?? "");
  const base = targetPath || s.single || itemPath(s, id);
  const ops: Op[] = [];
  for (const f of s.fields) {
    if (skipped(f.key) || inCache(f.key)) continue;
    const before = getIn(original, f.key);
    // An empty secret input keeps the stored secret.
    if (f.type === "secret" && !(inputs[f.key] ?? "").trim()) continue;
    const after = values[f.key];
    // A value equal to what the input showed is no change (e.g. a backend written as a map
    // with weight 1 reads back as plain text).
    if (same(before, after) || (after !== undefined && toInput(f, before) === (inputs[f.key] ?? "").trim())) continue;
    if (after === undefined) {
      if (before !== undefined && before !== null) ops.push({ op: "remove", path: `${base}.${f.key}` });
    } else {
      ops.push({ op: "set", path: `${base}.${f.key}`, value: after });
    }
  }
  if (healthOff && getIn(original, "health_check") != null) ops.push({ op: "remove", path: `${base}.health_check` });
  if (cacheSwitch) {
    const before = getIn(original, "cache");
    const after = cacheValue(before);
    if (!same(before, after)) ops.push(after === undefined ? { op: "remove", path: `${base}.cache` } : { op: "set", path: `${base}.cache`, value: after });
  }
  if (scalarPool && ops.length) return { ops: [{ op: "set", path: base, value: whole() }], errors };
  return { ops: tidy(ops, original, base, !!s.single), errors };
}

/**
 * Sets before removes, and a remove that would leave its map empty removes the map instead
 * (a map left empty would still turn its feature on; the file editor refuses to empty a
 * block map key by key). A section that exists once and is left with nothing is removed.
 */
function tidy(ops: Op[], original: unknown, base: string, single: boolean): Op[] {
  // A plain copy: the original may be a reactive proxy, which structuredClone refuses.
  const after = JSON.parse(JSON.stringify(original ?? {})) as Record<string, unknown>;
  const rel = (path: string) => path.slice(base.length + 1);
  for (const op of ops) {
    if (op.op === "set") setIn(after, rel(op.path), op.value);
    else if (op.op === "remove") delIn(after, rel(op.path));
  }
  const empty = (v: unknown) => !!v && typeof v === "object" && !Array.isArray(v) && !Object.keys(v).length;
  const sets = ops.filter((o) => o.op !== "remove");
  const removes = new Set<string>();
  for (const op of ops.filter((o) => o.op === "remove")) {
    let key = rel(op.path);
    while (key.includes(".") && empty(getIn(after, key.slice(0, key.lastIndexOf("."))))) key = key.slice(0, key.lastIndexOf("."));
    if (single && !Object.keys(after).length) {
      // Nothing left: the whole section goes.
      return [{ op: "remove", path: base }];
    }
    removes.add(key);
  }
  // A remove inside a map that is itself removed is part of that remove.
  const keys = [...removes].filter((k) => ![...removes].some((o) => o !== k && k.startsWith(o + ".")));
  return [...sets, ...keys.map((k) => ({ op: "remove" as const, path: `${base}.${k}` }))];
}

function delIn(o: Record<string, unknown>, key: string): void {
  const parts = key.split(".");
  let cur: unknown = o;
  for (const p of parts.slice(0, -1)) {
    if (!cur || typeof cur !== "object") return;
    cur = (cur as Record<string, unknown>)[p];
  }
  if (cur && typeof cur === "object") delete (cur as Record<string, unknown>)[parts[parts.length - 1] as string];
}
