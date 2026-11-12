// Unified diffs from the API (already redacted on the server) as rows for `.code` views,
// with each hunk labelled by the YAML key path it changes ("upstreams.web.backends").

export type Kind = "hunk" | "add" | "del" | "ctx";

export interface Line {
  kind: Kind;
  /** Line number in the new document (old for removed lines); none for hunk rows. */
  n: number | null;
  text: string;
}

export interface Parsed {
  lines: Line[];
  added: number;
  removed: number;
}

const HUNK = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;

const KEY = /^(\s*)(?:-\s+)?("[^"]*"|'[^']*'|[^\s#'"{[][^:#]*?)\s*:(?:\s|$)/;

/** The dotted key path that line `index` (0-based) of `doc` sits under. */
export function yamlPath(doc: string[], index: number): string {
  const path: string[] = [];
  let limit = Infinity;
  for (let i = Math.min(index, doc.length - 1); i >= 0 && limit > 0; i--) {
    const line = doc[i] ?? "";
    if (!line.trim() || line.trimStart().startsWith("#")) continue;
    const m = KEY.exec(line);
    const indent = line.length - line.trimStart().length;
    if (m && indent < limit) {
      path.unshift((m[2] ?? "").replace(/^["']|["']$/g, ""));
      limit = indent;
    } else if (!m && indent < limit) {
      // A list item or scalar continuation: its parent key is further up and less indented.
      limit = Math.min(limit, indent + 1);
    }
  }
  return path.join(".");
}

/** Parse `diff`; `doc` (the new document) labels the hunks when given. */
export function parse(diff: string | null | undefined, doc?: string | null): Parsed {
  const out: Parsed = { lines: [], added: 0, removed: 0 };
  if (!diff) return out;
  const docLines = doc ? doc.split("\n") : null;
  let oldN = 0;
  let newN = 0;
  let pendingHunk: Line | null = null;
  for (const raw of diff.split("\n")) {
    if (raw.startsWith("--- ") || raw.startsWith("+++ ")) continue;
    const h = HUNK.exec(raw);
    if (h) {
      oldN = Number(h[1]);
      newN = Number(h[2]);
      pendingHunk = { kind: "hunk", n: null, text: `Line ${newN}` };
      out.lines.push(pendingHunk);
      continue;
    }
    if (raw === "" || raw.startsWith("\\")) continue;
    const mark = raw[0];
    const text = raw.slice(1);
    if (mark === "+") {
      out.lines.push({ kind: "add", n: newN, text });
      if (pendingHunk && docLines) pendingHunk.text = yamlPath(docLines, newN - 1) || pendingHunk.text;
      pendingHunk = null;
      newN++;
      out.added++;
    } else if (mark === "-") {
      out.lines.push({ kind: "del", n: oldN, text });
      if (pendingHunk && docLines) pendingHunk.text = yamlPath(docLines, Math.max(0, newN - 1)) || pendingHunk.text;
      pendingHunk = null;
      oldN++;
      out.removed++;
    } else {
      out.lines.push({ kind: "ctx", n: newN, text });
      oldN++;
      newN++;
    }
  }
  return out;
}
