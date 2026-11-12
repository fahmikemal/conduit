// Structured editing: a schema section's fields as form inputs, and the edits that turn the
// stored values into what the form holds. Only changed fields become edits, so a form based
// on an older revision carries over to a newer one without undoing other people's changes.

export interface Field {
  key: string;
  label: string;
  type: "text" | "list" | "bool" | "duration" | "size" | "int" | "enum" | "upstream" | "cert" | "path" | "backends";
  help: string;
  default: string | null;
  choices: string[];
  required: boolean;
  example: string;
}

export interface Section {
  id: "site" | "upstream" | "certificate";
  title: string;
  /** Items live in a list (`sites`) or a map (`upstreams`). */
  list?: string;
  map?: string;
  /** The path of one item, `{id}` standing for its id. */
  item: string;
  fields: Field[];
  /** What the form leaves to the document editor. */
  elsewhere: string[];
}

export interface Schema {
  sections: Section[];
  notes: string;
}

export type Op = { op: "set"; path: string; value: unknown } | { op: "remove"; path: string } | { op: "append"; path: string; value: unknown };

export function itemPath(s: Section, id: string): string {
  return s.item.replace("{id}", id);
}

/** `a.b` of a nested value. */
export function getIn(v: unknown, key: string): unknown {
  return key.split(".").reduce<unknown>((o, k) => (o && typeof o === "object" ? (o as Record<string, unknown>)[k] : undefined), v);
}

/** A stored value as the text of its input ("" when absent). */
export function toInput(f: Field, v: unknown): string {
  if (v === undefined || v === null) return "";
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
  switch (f.type) {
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

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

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
export function plan(s: Section, original: unknown, inputs: Record<string, string>, name = ""): Plan {
  const errors: Record<string, string> = {};
  const values: Record<string, unknown> = {};
  for (const f of s.fields) {
    const r = fromInput(f, inputs[f.key] ?? "");
    if (r.error) errors[f.key] = r.error;
    else if ("value" in r) values[f.key] = r.value;
  }
  if (Object.keys(errors).length) return { ops: [], errors };
  if (original === null) {
    const obj: Record<string, unknown> = {};
    for (const f of s.fields) if (f.key in values) setIn(obj, f.key, values[f.key]);
    if (s.map) {
      if (!/^[A-Za-z0-9_.-]{1,64}$/.test(name)) return { ops: [], errors: { name: "Name: letters, digits, '.', '_' and '-'" } };
      return { ops: [{ op: "set", path: `${s.map}.${name}`, value: obj }], errors };
    }
    return { ops: [{ op: "append", path: s.list ?? "", value: obj }], errors };
  }
  const id = s.map ? name : String(getIn(original, s.id === "certificate" ? "name" : "id") ?? "");
  const base = itemPath(s, id);
  const ops: Op[] = [];
  for (const f of s.fields) {
    const before = getIn(original, f.key);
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
  return { ops, errors };
}
