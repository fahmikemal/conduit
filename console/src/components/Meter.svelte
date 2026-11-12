<script lang="ts">
  // A share of something, drawn in SVG so the width needs no inline style (CSP).
  let { value, max = 1, tone = "", label }: { value: number; max?: number; tone?: "" | "bad" | "warn" | "plain"; label?: string } = $props();
  const pct = $derived(max > 0 ? Math.max(0, Math.min(100, (value / max) * 100)) : 0);
</script>

<svg class="meter {tone}" viewBox="0 0 100 6" preserveAspectRatio="none" role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : "true"}>
  <rect class="track" width="100" height="6"></rect>
  {#if pct > 0}<rect class="fill" width={pct} height="6"></rect>{/if}
</svg>
