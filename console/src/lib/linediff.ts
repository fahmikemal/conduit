// Line diffs for the editor: which lines of a draft differ from its base (gutter marks), and
// a three-way merge that carries a draft over to a newer revision. Common prefix and suffix
// are trimmed, then Myers' O(ND) diff runs on the rest; past a budget of edits the whole
// middle counts as changed (still correct, only coarser).

const BUDGET = 2000;

/** Pairs [i, j] of equal lines a[i] === b[j] in a shortest edit script, in order. */
export function matches(a: string[], b: string[]): Array<[number, number]> {
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const out: Array<[number, number]> = [];
  for (let i = 0; i < start; i++) out.push([i, i]);
  const midA = a.slice(start, endA);
  const midB = b.slice(start, endB);
  if (midA.length && midB.length) {
    for (const [i, j] of myers(midA, midB) ?? []) out.push([start + i, start + j]);
  }
  for (let k = 0; k < a.length - endA; k++) out.push([endA + k, endB + k]);
  return out;
}

/** Indices (0-based) of `next` lines that are new or changed relative to `base`. */
export function changedLines(base: string[], next: string[]): Set<number> {
  const kept = new Set(matches(base, next).map(([, j]) => j));
  const out = new Set<number>();
  for (let j = 0; j < next.length; j++) if (!kept.has(j)) out.add(j);
  return out;
}

/** One change against the base: lines [start, end) of the base become `lines`. */
interface Hunk {
  start: number;
  end: number;
  lines: string[];
}

function hunks(base: string[], next: string[]): Hunk[] {
  const out: Hunk[] = [];
  let i = 0;
  let j = 0;
  for (const [mi, mj] of [...matches(base, next), [base.length, next.length] as [number, number]]) {
    if (mi > i || mj > j) out.push({ start: i, end: mi, lines: next.slice(j, mj) });
    i = mi + 1;
    j = mj + 1;
  }
  return out;
}

/** The base's lines [start, end) with the hunks (all inside that range) applied. */
function region(base: string[], start: number, end: number, hs: Hunk[]): string[] {
  const out: string[] = [];
  let at = start;
  for (const h of hs) {
    out.push(...base.slice(at, h.start), ...h.lines);
    at = h.end;
  }
  out.push(...base.slice(at, end));
  return out;
}

export interface Merge {
  lines: string[];
  /** 0-based index of each conflict's opening marker line. */
  conflicts: number[];
}

export const MARK_MINE = "<<<<<<< your draft";
export const MARK_SPLIT = "=======";
export const markTheirs = (label: string): string => `>>>>>>> ${label}`;

/**
 * Three-way merge of `mine` and `theirs`, both edited from `base`. Changes that touch
 * different lines are combined; changes to the same or adjacent lines are a conflict unless
 * both sides made the same change, and are written out between git-style markers so that
 * nothing is dropped without the operator seeing it.
 */
export function merge3(base: string[], mine: string[], theirs: string[], theirsLabel: string): Merge {
  const a = hunks(base, mine);
  const b = hunks(base, theirs);
  const out: string[] = [];
  const conflicts: number[] = [];
  let pos = 0;
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    const first = (a[i]?.start ?? Infinity) <= (b[j]?.start ?? Infinity) ? (a[i] as Hunk) : (b[j] as Hunk);
    let start = first.start;
    let end = first.end;
    const ga: Hunk[] = [];
    const gb: Hunk[] = [];
    // Grow the group while a hunk of either side touches it (adjacent counts).
    for (let grew = true; grew; ) {
      grew = false;
      while (i < a.length && (a[i] as Hunk).start <= end && (a[i] as Hunk).end >= start) {
        const h = a[i++] as Hunk;
        ga.push(h);
        start = Math.min(start, h.start);
        end = Math.max(end, h.end);
        grew = true;
      }
      while (j < b.length && (b[j] as Hunk).start <= end && (b[j] as Hunk).end >= start) {
        const h = b[j++] as Hunk;
        gb.push(h);
        start = Math.min(start, h.start);
        end = Math.max(end, h.end);
        grew = true;
      }
    }
    out.push(...base.slice(pos, start));
    const ours = region(base, start, end, ga);
    const other = region(base, start, end, gb);
    if (!gb.length) out.push(...ours);
    else if (!ga.length || ours.join("\n") === other.join("\n")) out.push(...other);
    else {
      conflicts.push(out.length);
      out.push(MARK_MINE, ...ours, MARK_SPLIT, ...other, markTheirs(theirsLabel));
    }
    pos = end;
  }
  out.push(...base.slice(pos));
  return { lines: out, conflicts };
}

/** 0-based indices of lines that are still conflict markers. */
export function markerLines(lines: string[]): number[] {
  const out: number[] = [];
  lines.forEach((l, i) => {
    if (/^(<{7}|={7}|>{7})( |$)/.test(l)) out.push(i);
  });
  return out;
}

/** Matched pairs of a shortest edit script of a → b, or null over the budget. */
function myers(a: string[], b: string[]): Array<[number, number]> | null {
  const n = a.length;
  const m = b.length;
  const max = Math.min(n + m, BUDGET);
  const off = max + 1;
  let v = new Int32Array(2 * max + 3);
  const trace: Int32Array[] = [];
  for (let d = 0; d <= max; d++) {
    trace.push(v.slice());
    const nv = v.slice();
    for (let k = -d; k <= d; k += 2) {
      let x: number;
      if (k === -d || (k !== d && (v[off + k - 1] ?? 0) < (v[off + k + 1] ?? 0))) x = v[off + k + 1] ?? 0;
      else x = (v[off + k - 1] ?? 0) + 1;
      let y = x - k;
      while (x < n && y < m && a[x] === b[y]) {
        x++;
        y++;
      }
      nv[off + k] = x;
      if (x >= n && y >= m) {
        trace.push(nv);
        return backtrack(trace, a.length, b.length, off);
      }
    }
    v = nv;
  }
  return null;
}

function backtrack(trace: Int32Array[], n: number, m: number, off: number): Array<[number, number]> {
  const kept: Array<[number, number]> = [];
  let x = n;
  let y = m;
  for (let d = trace.length - 2; d >= 0 && (x > 0 || y > 0); d--) {
    const v = trace[d] as Int32Array;
    const k = x - y;
    const down = k === -d || (k !== d && (v[off + k - 1] ?? 0) < (v[off + k + 1] ?? 0));
    const pk = down ? k + 1 : k - 1;
    const px = v[off + pk] ?? 0;
    const py = px - pk;
    while (x > px && y > py) {
      x--;
      y--;
      kept.push([x, y]);
    }
    if (d > 0) {
      x = px;
      y = py;
    }
  }
  while (x > 0 && y > 0) {
    x--;
    y--;
    kept.push([x, y]);
  }
  return kept.reverse();
}
