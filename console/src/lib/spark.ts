// Sparkline geometry for the figure tiles: a trend glyph under a number that already states
// the value, so each line has its own scale.
//
// The scale is centred on the series: a steady series is a level line through the middle of
// its box in every tile, whatever its size (2,655 requests a minute, 2 ms, 0 %), and a change
// shows as a rise or fall from there. The span never drops below a fifth of the series' size,
// so the noise of a busy series stays a ripple instead of filling the box.

/** Polyline point lists for `values` in a `w` × `h` box; `null` values are gaps. */
export function sparkSegments(values: (number | null)[], w: number, h: number, pad = 3): string[] {
  const nums = values.filter((v): v is number => v !== null);
  if (nums.length < 2) return [];
  const max = Math.max(...nums);
  const min = Math.min(...nums);
  const mid = (max + min) / 2;
  const half = Math.max((max - min) / 2, Math.abs(mid) * 0.1, 1e-9);
  const step = w / Math.max(1, values.length - 1);
  const out: string[] = [];
  let cur: string[] = [];
  values.forEach((v, i) => {
    if (v === null) {
      if (cur.length > 1) out.push(cur.join(" "));
      cur = [];
      return;
    }
    const y = h / 2 - ((v - mid) / half) * (h / 2 - pad);
    cur.push(`${(i * step).toFixed(1)},${y.toFixed(1)}`);
  });
  if (cur.length > 1) out.push(cur.join(" "));
  return out;
}
