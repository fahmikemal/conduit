<script lang="ts">
  // A sparkline of the last hour; `null` values are gaps (no requests to measure).
  import { sparkSegments } from "../lib/spark";
  let { values, hot = false, label }: { values: (number | null)[]; hot?: boolean; label: string } = $props();

  const W = 120;
  const H = 32;
  const segments = $derived(sparkSegments(values, W, H));
</script>

{#if segments.length}
  <svg class="spark" viewBox="0 0 {W} {H}" preserveAspectRatio="none" role="img" aria-label={label}>
    {#each segments as points, i (i)}<polyline class:hot {points}></polyline>{/each}
  </svg>
{:else}
  <span class="xs muted">Collecting · first points in a minute</span>
{/if}
