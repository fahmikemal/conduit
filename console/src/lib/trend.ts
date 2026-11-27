// Geometry for the small trend charts under a figure: a zero-based area, so the height of the
// line says how big the value is and a wobble stays a wobble. `floor` keeps a quiet series
// low in its box (an error rate of 0.02 % against a floor of 1 % hugs the baseline instead of
// filling the box); `null` values are gaps (a minute with nothing to measure).

export interface TrendGeometry {
  /** Polyline point lists, one per run of values without a gap. */
  lines: string[];
  /** Closed polygons under each line, down to the baseline. */
  areas: string[];
  /** The top of the scale. */
  max: number;
  /** Where value `i` sits, in the box's units, or null for a gap. */
  at: (i: number) => { x: number; y: number } | null;
}

export function trendGeometry(values: (number | null)[], w: number, h: number, floor = 0, top = 4): TrendGeometry | null {
  const nums = values.filter((v): v is number => v !== null && Number.isFinite(v));
  if (nums.length < 2) return null;
  const max = Math.max(...nums, floor) || 1;
  const step = w / Math.max(1, values.length - 1);
  const at = (i: number) => {
    const v = values[i];
    if (v === null || v === undefined || !Number.isFinite(v)) return null;
    return { x: i * step, y: h - (Math.max(0, v) / max) * (h - top) };
  };
  const lines: string[] = [];
  const areas: string[] = [];
  let run: { x: number; y: number }[] = [];
  const flush = () => {
    if (run.length > 1) {
      const pts = run.map((p) => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(" ");
      lines.push(pts);
      const first = run[0] as { x: number };
      const lastP = run[run.length - 1] as { x: number };
      areas.push(`${first.x.toFixed(1)},${h} ${pts} ${lastP.x.toFixed(1)},${h}`);
    }
    run = [];
  };
  values.forEach((_, i) => {
    const p = at(i);
    if (p) run.push(p);
    else flush();
  });
  flush();
  return { lines, areas, max, at };
}

/** The last index with a value, or -1. */
export function lastValue(values: (number | null)[]): number {
  for (let i = values.length - 1; i >= 0; i--) if (values[i] !== null && Number.isFinite(values[i] as number)) return i;
  return -1;
}
