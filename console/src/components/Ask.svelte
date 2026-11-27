<script lang="ts">
  // A question that needs an answer before the action runs, as a small centred modal. The
  // native dialog keeps focus inside and closes on Escape or a click outside; it opens on the
  // confirm button and gives focus back to whatever opened it.
  import type { Snippet } from "svelte";

  let {
    open = $bindable(false),
    title,
    confirm,
    run,
    danger = false,
    children,
  }: { open: boolean; title: string; confirm: string; run: () => Promise<unknown>; danger?: boolean; children?: Snippet } = $props();

  const id = `ask-${Math.random().toString(36).slice(2, 8)}`;
  let dlg = $state<HTMLDialogElement>();
  let ok = $state<HTMLButtonElement>();
  let busy = $state(false);
  let opener: HTMLElement | null = null;

  $effect(() => {
    if (!dlg) return;
    if (open && !dlg.open) {
      opener = document.activeElement as HTMLElement | null;
      dlg.showModal();
      ok?.focus();
    } else if (!open && dlg.open) dlg.close();
  });

  function closed(): void {
    open = false;
    busy = false;
    const back = opener;
    opener = null;
    if (back?.isConnected) queueMicrotask(() => back.focus());
  }

  async function yes(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      await run();
    } finally {
      if (dlg?.open) dlg.close();
    }
  }
</script>

<dialog bind:this={dlg} class="ask" aria-labelledby="{id}-t" aria-describedby={children ? `${id}-d` : undefined} onclose={closed} onclick={(e) => e.target === dlg && !busy && dlg?.close()}>
  {#if open}
    <h2 id="{id}-t">{title}</h2>
    {#if children}<div class="ask-d" id="{id}-d">{@render children()}</div>{/if}
    <div class="ask-f">
      <button type="button" class="btn" disabled={busy} onclick={() => dlg?.close()}>Cancel</button>
      <button bind:this={ok} type="button" class="btn ask-ok" class:pri={!danger} class:danger class:armed={danger} aria-busy={busy} disabled={busy} onclick={yes}>
        {#if busy}<span class="spin" aria-hidden="true"></span>{/if}{confirm}
      </button>
    </div>
  {/if}
</dialog>

<style>
  .ask {
    width: min(420px, calc(100vw - 32px));
    max-width: calc(100vw - 32px);
    margin: auto;
    padding: 24px;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--surface);
    color: var(--ink);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.18);
  }
  .ask::backdrop {
    background: rgba(20, 14, 10, 0.4);
  }
  :global(.cd.dark) .ask {
    border-color: var(--line-2);
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.5);
  }
  :global(.cd.dark) .ask::backdrop {
    background: rgba(0, 0, 0, 0.6);
  }
  .ask[open] {
    animation: ask-in 0.16s ease-out;
  }
  @keyframes ask-in {
    from {
      transform: translateY(8px) scale(0.98);
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .ask[open] {
      animation: none;
    }
  }
  h2 {
    margin: 0;
    font-size: 18px;
    font-weight: 600;
  }
  .ask-d {
    margin-top: 8px;
    color: var(--muted);
    font-size: 15px;
    line-height: 1.5;
  }
  .ask-d :global(p) {
    margin: 0;
  }
  .ask-f {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 24px;
  }
  @media (max-width: 420px) {
    .ask-f {
      flex-direction: column-reverse;
    }
    .ask-f .btn {
      width: 100%;
    }
  }
</style>
