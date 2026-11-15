<script lang="ts">
  // One segment per backend: a pool's health at a glance.
  import { backendState } from "../lib/health";
  import type { Backend } from "../lib/types";
  let { backends, label }: { backends: Backend[]; label: string } = $props();
</script>

{#if backends.length}
  <span class="segbar" role="img" aria-label={label}
    >{#each backends as b, i (i)}{@const t = backendState(b).tone}<span class:bad={t === "bad"} class:warn={t === "warn"} class:off={t === "off"}></span>{/each}</span
  >
{/if}
