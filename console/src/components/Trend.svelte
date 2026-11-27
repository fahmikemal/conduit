<script lang="ts">
  // A figure's trend over the last hour: a zero-based area, the latest minute marked, and a
  // crosshair that reads out any minute on hover or with the arrow keys once focused.
  import { clock } from "../lib/format";
  import { lastValue, trendGeometry } from "../lib/trend";

  let {
    values,
    times,
    format,
    label,
    bad = false,
    floor = 0,
  }: {
    values: (number | null)[];
    /** Unix seconds of each value. */
    times: number[];
    format: (v: number) => string;
    label: string;
    bad?: boolean;
    floor?: number;
  } = $props();

  const W = 240;
  const H = 44;
  const g = $derived(trendGeometry(values, W, H, floor));
  const last = $derived(lastValue(values));
  let active = $state<number | null>(null);
  let box = $state<HTMLDivElement>();

  const pos = (i: number) => {
    const p = g?.at(i);
    return p ? { left: `${(p.x / W) * 100}%`, top: `${(p.y / H) * 100}%` } : null;
  };
  const end = $derived(last >= 0 ? pos(last) : null);
  const hover = $derived(active !== null ? pos(active) : null);
  const at = (i: number) => clock(times[i] ?? 0);
  // What a screen reader hears: the minute under the crosshair, or the latest one.
  const shown = $derived(active ?? last);
  const readout = $derived(shown >= 0 && values[shown] != null ? `${format(values[shown] as number)} at ${at(shown)}` : "");
  // The readout leans left or right near an edge so it stays inside the tile.
  const lean = $derived(active === null ? "" : active < values.length * 0.2 ? "l" : active > values.length * 0.8 ? "r" : "");

  function nearest(i: number): number {
    // Snap to the closest minute that has a value.
    for (let d = 0; d < values.length; d++) {
      if (values[i - d] != null) return i - d;
      if (values[i + d] != null) return i + d;
    }
    return i;
  }

  function move(e: PointerEvent): void {
    if (!box || values.length < 2) return;
    const r = box.getBoundingClientRect();
    const i = Math.round(((e.clientX - r.left) / r.width) * (values.length - 1));
    active = nearest(Math.min(values.length - 1, Math.max(0, i)));
  }

  function key(e: KeyboardEvent): void {
    const n = values.length;
    let i = active ?? last;
    if (e.key === "ArrowLeft") i = Math.max(0, i - 1);
    else if (e.key === "ArrowRight") i = Math.min(n - 1, i + 1);
    else if (e.key === "Home") i = 0;
    else if (e.key === "End") i = n - 1;
    else if (e.key === "Escape") return void (active = null);
    else return;
    e.preventDefault();
    active = nearest(i);
  }
</script>

{#if g}
  <div class="trend">
    <div
      bind:this={box}
      class="plot"
      class:bad
      role="slider"
      aria-label={label}
      aria-orientation="horizontal"
      aria-valuemin={0}
      aria-valuemax={values.length - 1}
      aria-valuenow={Math.max(0, shown)}
      aria-valuetext={readout}
      tabindex="0"
      onpointermove={move}
      onpointerleave={() => (active = null)}
      onfocus={() => (active = last)}
      onblur={() => (active = null)}
      onkeydown={key}
    >
      <svg viewBox="0 0 {W} {H}" preserveAspectRatio="none" aria-hidden="true">
        {#each g.areas as pts, i (i)}<polygon class="area" points={pts}></polygon>{/each}
        <line class="base" x1="0" y1={H - 0.5} x2={W} y2={H - 0.5}></line>
        {#each g.lines as pts, i (i)}<polyline class="line" points={pts}></polyline>{/each}
      </svg>
      {#if hover}
        <span class="hair" style:left={hover.left}></span>
        <span class="dot" style:left={hover.left} style:top={hover.top}></span>
        <span class="tip" class:l={lean === "l"} class:r={lean === "r"} style:left={hover.left}>
          <strong>{format(values[active as number] as number)}</strong><span>{at(active as number)}</span>
        </span>
      {:else if end}
        <span class="dot now" style:left={end.left} style:top={end.top}></span>
      {/if}
    </div>
    <div class="axis" aria-hidden="true"><span>{at(0)}</span><span>now</span></div>
  </div>
{:else}
  <span class="xs muted wait">Collecting · first points in a minute</span>
{/if}

<style>
  .trend {
    margin-top: auto;
    padding-top: 12px;
  }
  .plot {
    --stroke: var(--muted);
    position: relative;
    height: 44px;
    border-radius: 2px;
    cursor: crosshair;
    touch-action: pan-y;
  }
  .plot.bad {
    --stroke: var(--bad);
  }
  .plot:focus-visible {
    outline: 2px solid var(--ember);
    outline-offset: 4px;
  }
  svg {
    display: block;
    width: 100%;
    height: 100%;
    overflow: visible;
  }
  .area {
    fill: color-mix(in srgb, var(--stroke) 11%, transparent);
    stroke: none;
  }
  .line {
    fill: none;
    stroke: var(--stroke);
    stroke-width: 1.5;
    stroke-linejoin: round;
    stroke-linecap: round;
    vector-effect: non-scaling-stroke;
  }
  .base {
    stroke: var(--line);
    stroke-width: 1;
    vector-effect: non-scaling-stroke;
  }
  .dot {
    position: absolute;
    width: 8px;
    height: 8px;
    margin: -4px 0 0 -4px;
    border-radius: 50%;
    background: var(--ink);
    box-shadow: 0 0 0 2px var(--surface);
    pointer-events: none;
  }
  .plot.bad .dot {
    background: var(--bad);
  }
  .hair {
    position: absolute;
    top: -4px;
    bottom: 0;
    width: 0;
    border-left: 1px solid var(--line-2);
    pointer-events: none;
  }
  .tip {
    position: absolute;
    bottom: calc(100% + 8px);
    z-index: 2;
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 4px 8px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--surface);
    box-shadow: 0 4px 12px rgba(0, 0, 0, 0.08);
    font-size: 13px;
    white-space: nowrap;
    transform: translateX(-50%);
    pointer-events: none;
  }
  .tip.l {
    transform: translateX(-8px);
  }
  .tip.r {
    transform: translateX(calc(-100% + 8px));
  }
  .tip strong {
    font-weight: 600;
    font-variant-numeric: tabular-nums;
  }
  .tip span {
    color: var(--muted);
    font-size: 12px;
  }
  .axis {
    display: flex;
    justify-content: space-between;
    margin-top: 6px;
    color: var(--muted);
    font-size: 12px;
    font-variant-numeric: tabular-nums;
  }
  .wait {
    margin-top: auto;
    padding-top: 12px;
  }
</style>
