<script lang="ts">
  // A destructive action confirmed in place: the first press arms the button, which then
  // names its object ("Purge portal"); the second press runs it. Escape, Cancel or eight
  // seconds disarm it.
  let {
    label,
    confirm,
    run,
    sm = false,
    disabled = false,
  }: { label: string; confirm: string; run: () => Promise<unknown>; sm?: boolean; disabled?: boolean } = $props();

  let armed = $state(false);
  let busy = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let btn = $state<HTMLButtonElement>();

  function disarm(): void {
    armed = false;
    clearTimeout(timer);
  }

  async function press(): Promise<void> {
    if (busy) return;
    if (!armed) {
      armed = true;
      clearTimeout(timer);
      timer = setTimeout(disarm, 8000);
      return;
    }
    disarm();
    busy = true;
    try {
      await run();
    } finally {
      busy = false;
      btn?.focus();
    }
  }

  function key(e: KeyboardEvent): void {
    if (e.key === "Escape" && armed) {
      e.stopPropagation();
      disarm();
    }
  }

  $effect(() => () => clearTimeout(timer));
</script>

<span class="confirm">
  <button bind:this={btn} type="button" class="btn danger" class:sm class:armed aria-busy={busy} disabled={disabled || busy} onclick={press} onkeydown={key}>
    {#if busy}<span class="spin" aria-hidden="true"></span>{/if}{armed ? confirm : label}
  </button>
  {#if armed}<button type="button" class="btn quiet" class:sm onclick={disarm}>Cancel</button>{/if}
</span>
