<script lang="ts">
  // The details of one row of a full-width list, as a modal sheet from the right edge (the
  // whole screen on a phone). The native dialog keeps focus inside and closes on Escape or a
  // click outside; it starts on the heading and gives focus back to the row it belongs to
  // (the row's control carries data-name={name}).
  import type { Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  let {
    name,
    headingId,
    onclose,
    head,
    children,
    foot,
  }: { name: string | null; headingId: string; onclose: () => void; head: Snippet; children: Snippet; foot?: Snippet } = $props();

  let dlg = $state<HTMLDialogElement>();
  let shown: string | null = null;

  $effect(() => {
    if (!dlg) return;
    if (name && !dlg.open) {
      shown = name;
      dlg.showModal();
      dlg.querySelector<HTMLElement>("#" + CSS.escape(headingId))?.focus();
    } else if (!name && dlg.open) dlg.close();
  });

  function closed(): void {
    onclose();
    const key = shown;
    if (key) queueMicrotask(() => document.querySelector<HTMLElement>(`[data-name="${CSS.escape(key)}"]`)?.focus());
  }
</script>

<dialog bind:this={dlg} class="sheet" aria-labelledby={headingId} onclose={closed} onclick={(e) => e.target === dlg && dlg?.close()}>
  {#if name}
    <div class="sheet-in">
      <div class="box-h sheet-h">
        <div class="sheet-t">{@render head()}</div>
        <button type="button" class="ib" aria-label="Close" onclick={() => dlg?.close()}><Icon name="close" /></button>
      </div>
      <div class="box-b sheet-b">{@render children()}</div>
      {#if foot}<div class="box-f sheet-f">{@render foot()}</div>{/if}
    </div>
  {/if}
</dialog>

<style>
  .sheet {
    position: fixed;
    inset: 0 0 0 auto;
    width: min(520px, 100vw);
    max-width: 100vw;
    height: 100dvh;
    max-height: 100dvh;
    margin: 0;
    padding: 0;
    border: 0;
    border-left: 1px solid var(--line);
    background: var(--surface);
    color: var(--ink);
    box-shadow: -12px 0 32px rgba(0, 0, 0, 0.12);
  }
  .sheet::backdrop {
    background: rgba(20, 14, 10, 0.32);
  }
  .sheet[open] {
    animation: sheet-in 0.18s ease-out;
  }
  @keyframes sheet-in {
    from {
      transform: translateX(24px);
      opacity: 0;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .sheet[open] {
      animation: none;
    }
  }
  .sheet-in {
    display: flex;
    flex-direction: column;
    min-height: 100%;
  }
  .sheet-h {
    position: sticky;
    top: 0;
    z-index: 1;
    gap: 8px;
    padding-right: 8px;
    background: var(--surface);
    border-bottom: 1px solid var(--line);
  }
  .sheet-t {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px 12px;
  }
  .sheet-t :global(h2) {
    overflow-wrap: anywhere;
  }
  .sheet-t :global(h2:focus) {
    outline: none;
  }
  /* Its own container, so a table inside stacks into rows the way it does in a narrow box. */
  .sheet-b {
    flex: 1 1 auto;
    container: box / inline-size;
  }
  /* A footer whose actions the viewer may not take stays out. */
  .sheet-f:not(:has(*)) {
    display: none;
  }
  .sheet-f {
    position: sticky;
    bottom: 0;
    background: var(--surface);
  }
</style>
