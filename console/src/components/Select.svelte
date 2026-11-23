<script lang="ts">
  import Icon from "./Icon.svelte";

  export interface SelectOption {
    value: string;
    label: string;
    tone?: "bad" | "warn" | "ember" | "mute" | "ok";
    count?: number;
  }

  let {
    value = $bindable(""),
    options = [],
    placeholder = "Select...",
    ariaLabel = "Select option",
    disabled = false,
    minWidth = "170px",
    onchange,
  }: {
    value?: string;
    options: SelectOption[];
    placeholder?: string;
    ariaLabel?: string;
    disabled?: boolean;
    minWidth?: string;
    onchange?: (val: string) => void;
  } = $props();

  let open = $state(false);
  let rootEl = $state<HTMLDivElement>();
  let triggerBtn = $state<HTMLButtonElement>();
  let menuEl = $state<HTMLDivElement>();
  let focusedIndex = $state(-1);

  const selected = $derived(options.find((o) => o.value === value));
  // The accessible name starts with what the button shows (WCAG 2.5.3, label in name), so
  // a voice user can say "All Categories" and land on it; the purpose follows.
  const accessibleName = $derived(`${selected?.label ?? placeholder}, ${ariaLabel}`);

  function toggle(): void {
    if (disabled) return;
    open = !open;
    if (open) {
      focusedIndex = options.findIndex((o) => o.value === value);
      if (focusedIndex < 0) focusedIndex = 0;
    }
  }

  function choose(val: string): void {
    value = val;
    open = false;
    onchange?.(val);
    triggerBtn?.focus();
  }

  function onKeyDown(e: KeyboardEvent): void {
    if (disabled) return;
    if (e.key === "Escape") {
      if (open) {
        e.stopPropagation();
        open = false;
        triggerBtn?.focus();
      }
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      if (!open) {
        open = true;
        focusedIndex = options.findIndex((o) => o.value === value);
        if (focusedIndex < 0) focusedIndex = 0;
      } else {
        focusedIndex = (focusedIndex + 1) % options.length;
        scrollFocusedIntoView();
      }
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (!open) {
        open = true;
        focusedIndex = options.findIndex((o) => o.value === value);
        if (focusedIndex < 0) focusedIndex = options.length - 1;
      } else {
        focusedIndex = (focusedIndex - 1 + options.length) % options.length;
        scrollFocusedIntoView();
      }
    } else if (e.key === "Enter" || e.key === " ") {
      if (open && focusedIndex >= 0 && focusedIndex < options.length) {
        const opt = options[focusedIndex];
        if (opt) {
          e.preventDefault();
          choose(opt.value);
        }
      }
    }
  }

  function scrollFocusedIntoView(): void {
    if (!menuEl) return;
    const items = menuEl.querySelectorAll<HTMLButtonElement>("[role='option']");
    const target = items[focusedIndex];
    if (target) {
      target.scrollIntoView({ block: "nearest" });
    }
  }

  function onWindowClick(e: MouseEvent): void {
    if (open && rootEl && !rootEl.contains(e.target as Node)) {
      open = false;
    }
  }
</script>

<svelte:window onclick={onWindowClick} />

<div bind:this={rootEl} class="sel-root" class:open class:disabled style="min-width: {minWidth};">
  <button
    bind:this={triggerBtn}
    type="button"
    class="sel-btn"
    class:open
    aria-haspopup="listbox"
    aria-expanded={open}
    aria-label={accessibleName}
    disabled={disabled}
    onclick={toggle}
    onkeydown={onKeyDown}>
    <span class="sel-text">
      {#if selected}
        {#if selected.tone}
          <span class="tag t-{selected.tone} xs">{selected.label}</span>
        {:else}
          <span class="sel-label">{selected.label}</span>
        {/if}
      {:else}
        <span class="sel-ph">{placeholder}</span>
      {/if}
    </span>
    <span class="sel-arrow" class:open>
      <Icon name="chevron" cls="ico" />
    </span>
  </button>

  {#if open}
    <div bind:this={menuEl} class="sel-menu" role="listbox" tabindex="-1" onkeydown={onKeyDown}>
      {#each options as opt, i (opt.value)}
        <button
          type="button"
          role="option"
          class="sel-item"
          class:active={opt.value === value}
          class:focused={i === focusedIndex}
          aria-selected={opt.value === value}
          onclick={() => choose(opt.value)}
          onmouseenter={() => (focusedIndex = i)}>
          <div class="sel-item-content">
            {#if opt.tone}
              <span class="tag t-{opt.tone} xs">{opt.label}</span>
            {:else}
              <span class="sel-item-txt">{opt.label}</span>
            {/if}
          </div>
          {#if opt.count !== undefined}
            <span class="xs muted num">{opt.count}</span>
          {/if}
        </button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .sel-root {
    position: relative;
    display: inline-block;
  }
  .sel-btn {
    display: inline-flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    height: 38px;
    width: 100%;
    padding: 0 12px;
    border: 1px solid var(--line-2);
    border-radius: 8px;
    background: var(--surface);
    color: var(--ink);
    font: inherit;
    font-size: 13.5px;
    cursor: pointer;
    transition: border-color 0.15s, background-color 0.15s, box-shadow 0.15s;
    user-select: none;
  }
  .sel-btn:hover:not(:disabled) {
    background: var(--sunk);
    border-color: var(--edge);
  }
  .sel-btn.open,
  .sel-btn:focus-visible {
    border-color: var(--ember);
    outline: none;
    box-shadow: 0 0 0 2px var(--ember-soft);
  }
  .sel-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  .sel-text {
    display: flex;
    align-items: center;
    gap: 6px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    min-width: 0;
  }
  .sel-label {
    font-weight: 500;
  }
  .sel-ph {
    color: var(--muted);
  }
  .sel-arrow {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    color: var(--muted);
    transform: rotate(90deg);
    transition: transform 0.2s cubic-bezier(0.16, 1, 0.3, 1);
    flex-shrink: 0;
  }
  .sel-arrow.open {
    transform: rotate(-90deg);
    color: var(--ember-text);
  }
  .sel-arrow :global(.ico) {
    width: 14px;
    height: 14px;
  }
  .sel-menu {
    position: absolute;
    top: calc(100% + 5px);
    left: 0;
    min-width: 100%;
    width: max-content;
    max-width: 280px;
    max-height: 280px;
    overflow-y: auto;
    background: var(--surface);
    border: 1px solid var(--line-2);
    border-radius: 8px;
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.14), 0 2px 8px rgba(0, 0, 0, 0.08);
    z-index: 100;
    padding: 4px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  :global(.cd.dark) .sel-menu {
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.6), 0 2px 8px rgba(0, 0, 0, 0.35);
    border-color: var(--line-2);
  }
  .sel-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    width: 100%;
    padding: 7px 10px;
    border: none;
    border-radius: 6px;
    background: transparent;
    color: var(--ink);
    font: inherit;
    font-size: 13.5px;
    text-align: left;
    cursor: pointer;
    transition: background-color 0.1s;
  }
  .sel-item:hover,
  .sel-item.focused {
    background: var(--sunk);
  }
  .sel-item.active {
    background: var(--ember-soft);
    font-weight: 600;
  }
  .sel-item.active:hover,
  .sel-item.active.focused {
    background: var(--ember-soft);
    filter: brightness(0.97);
  }
  .sel-item-content {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .sel-item-txt {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
</style>
