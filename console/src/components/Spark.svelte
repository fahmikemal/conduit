<script lang="ts">
  // A sparkline of the last hour; `null` values are gaps (no requests to measure).
  let { values, hot = false, label }: { values: (number | null)[]; hot?: boolean; label: string } = $props();

  const W = 120;
  const H = 32;
  const segments = $derived.by(() => {
    const nums = values.filter((v): v is number => v !== null);
    if (nums.length < 2) return [];
    const max = Math.max(...nums);
    const min = Math.min(...nums, 0);
    const range = max - min || 1;
    const step = W / Math.max(1, values.length - 1);
    const out: string[] = [];
    let cur: string[] = [];
    values.forEach((v, i) => {
      if (v === null) {
        if (cur.length > 1) out.push(cur.join(" "));
        cur = [];
        return;
      }
      const y = H - 3 - ((v - min) / range) * (H - 6);
      cur.push(`${(i * step).toFixed(1)},${y.toFixed(1)}`);
    });
    if (cur.length > 1) out.push(cur.join(" "));
    return out;
  });
</script>

{#if segments.length}
  <svg class="spark" viewBox="0 0 {W} {H}" preserveAspectRatio="none" role="img" aria-label={label}>
    {#each segments as points, i (i)}<polyline class:hot {points}></polyline>{/each}
  </svg>
{:else}
  <span class="xs muted">Collecting · first points in a minute</span>
{/if}
