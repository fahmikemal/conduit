<script lang="ts">
  // One segment per backend when small, or a proportional multi-color meter bar when large or in meter mode.
  import { backendState } from "../lib/health";
  import type { Backend } from "../lib/types";

  let {
    backends,
    label,
    mode = "auto",
  }: {
    backends: Backend[];
    label: string;
    mode?: "auto" | "segments" | "meter";
  } = $props();

  const useMeter = $derived(mode === "meter" || (mode === "auto" && backends.length > 16));

  const stats = $derived.by(() => {
    let ok = 0;
    let warn = 0;
    let bad = 0;
    let off = 0;
    for (const b of backends) {
      const t = backendState(b).tone;
      if (t === "bad") bad++;
      else if (t === "warn") warn++;
      else if (t === "off") off++;
      else ok++;
    }
    const total = backends.length || 1;
    let okW = (ok / total) * 100;
    let warnW = (warn / total) * 100;
    let badW = (bad / total) * 100;
    let offW = (off / total) * 100;

    // Minimum visible width (3%) for bad/warn so critical issues stand out even with 1000s of backends
    if (bad > 0 && badW < 3) {
      badW = 3;
      if (okW >= 3) okW -= 3;
    }
    if (warn > 0 && warnW < 3) {
      warnW = 3;
      if (okW >= 3) okW -= 3;
    }

    return {
      okW,
      warnW,
      badW,
      offW,
      okX: 0,
      warnX: okW,
      badX: okW + warnW,
      offX: okW + warnW + badW,
    };
  });
</script>

{#if backends.length}
  {#if useMeter}
    <svg class="segbar-meter" viewBox="0 0 100 8" preserveAspectRatio="none" role="img" aria-label={label}>
      <rect class="track" width="100" height="8"></rect>
      {#if stats.okW > 0}<rect class="m-ok" x={stats.okX} width={stats.okW} height="8"></rect>{/if}
      {#if stats.warnW > 0}<rect class="m-warn" x={stats.warnX} width={stats.warnW} height="8"></rect>{/if}
      {#if stats.badW > 0}<rect class="m-bad" x={stats.badX} width={stats.badW} height="8"></rect>{/if}
      {#if stats.offW > 0}<rect class="m-off" x={stats.offX} width={stats.offW} height="8"></rect>{/if}
    </svg>
  {:else}
    <span class="segbar" role="img" aria-label={label}
      >{#each backends as b, i (i)}{@const t = backendState(b).tone}<span class:bad={t === "bad"} class:warn={t === "warn"} class:off={t === "off"}></span>{/each}</span
    >
  {/if}
{/if}
