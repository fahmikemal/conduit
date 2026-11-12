<script lang="ts">
  import Icon from "./Icon.svelte";
  import { dismiss, toasts } from "../lib/ui.svelte";
</script>

<div class="toasts" role="status" aria-live="polite">
  {#each toasts as t (t.id)}
    <div class="toast">
      <span class="g g-{t.tone}"></span>
      <div>
        <span class="strong small">{t.title}</span>
        {#if t.detail}<span class="xs muted">{t.detail}</span>{/if}
      </div>
      <button type="button" class="ib" aria-label="Dismiss" onclick={() => dismiss(t.id)}><Icon name="close" /></button>
    </div>
  {/each}
</div>
