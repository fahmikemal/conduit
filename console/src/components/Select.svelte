<script lang="ts" module>
  export interface SelectOption {
    value: string;
    label: string;
    /** A second, quieter line under the label. */
    hint?: string;
    tone?: "bad" | "warn" | "ember" | "mute" | "ok";
    count?: number;
    disabled?: boolean;
  }
  let seq = 0;
</script>

<script lang="ts">
  // The console's dropdown: a button that opens a listbox (the WAI-ARIA collapsible listbox
  // pattern). Focus moves into the list while it is open, the active option is announced
  // through aria-activedescendant, and it closes back onto the button. `action` makes it a
  // menu of things to add: the button always says the placeholder and the value never sticks.
  import { tick } from "svelte";
  import Icon from "./Icon.svelte";

  let {
    value = $bindable(""),
    options = [],
    placeholder = "Select...",
    ariaLabel = "",
    id = undefined,
    invalid = false,
    describedby = undefined,
    disabled = false,
    minWidth = "",
    full = false,
    action = false,
    mono = false,
    onchange,
  }: {
    value?: string;
    options: SelectOption[];
    placeholder?: string;
    /** The purpose, when no <label for={id}> names the button. */
    ariaLabel?: string;
    id?: string;
    invalid?: boolean;
    describedby?: string;
    disabled?: boolean;
    minWidth?: string;
    /** As wide as its box, like a text input. */
    full?: boolean;
    action?: boolean;
    mono?: boolean;
    onchange?: (val: string) => void;
  } = $props();

  const uid = `sel${++seq}`;
  let open = $state(false);
  let up = $state(false);
  let dx = $state(0);
  let maxH = $state(300);
  let rootEl = $state<HTMLDivElement>();
  let triggerBtn = $state<HTMLButtonElement>();
  let menuEl = $state<HTMLDivElement>();
  let focusedIndex = $state(-1);
  let typed = "";
  let typedAt = 0;

  const selected = $derived(action ? undefined : options.find((o) => o.value === value));
  // With a visible label the label names it; otherwise the name starts with what the button
  // shows (WCAG 2.5.3, label in name), then the purpose.
  const accessibleName = $derived(
    !ariaLabel ? undefined : action ? (ariaLabel.toLowerCase().includes(placeholder.toLowerCase()) ? ariaLabel : `${placeholder}: ${ariaLabel}`) : `${selected?.label ?? placeholder}, ${ariaLabel}`,
  );
  const enabled = (i: number) => !!options[i] && !options[i].disabled;

  function step(from: number, by: 1 | -1): number {
    for (let k = 1; k <= options.length; k++) {
      const i = (from + by * k + options.length * 2) % options.length;
      if (enabled(i)) return i;
    }
    return from;
  }

  async function show(at?: "first" | "last"): Promise<void> {
    if (disabled || !options.length) return;
    const sel = options.findIndex((o) => o.value === value);
    focusedIndex = at === "last" ? step(0, -1) : !action && sel >= 0 && at !== "first" ? sel : step(-1, 1);
    // Room below the button, else above: whichever fits, the larger if neither does.
    const r = triggerBtn!.getBoundingClientRect();
    const below = innerHeight - r.bottom - 12;
    const above = r.top - 12;
    up = below < 220 && above > below;
    maxH = Math.max(140, Math.min(320, up ? above : below));
    dx = 0;
    open = true;
    await tick();
    if (!menuEl) return;
    // Kept on screen with the page's 16px gutter.
    const m = menuEl.getBoundingClientRect();
    const vw = document.documentElement.clientWidth;
    if (m.right > vw - 16) dx = vw - 16 - m.right;
    if (m.left + dx < 16) dx = 16 - m.left;
    menuEl.focus({ preventScroll: true });
    scrollFocusedIntoView();
  }

  function hide(refocus = true): void {
    open = false;
    if (refocus) triggerBtn?.focus();
  }

  function choose(i: number): void {
    const opt = options[i];
    if (!opt || opt.disabled) return;
    if (!action) value = opt.value;
    hide();
    onchange?.(opt.value);
  }

  function onTriggerKey(e: KeyboardEvent): void {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      void show(e.key === "ArrowUp" && action ? "last" : undefined);
    }
  }

  function onMenuKey(e: KeyboardEvent): void {
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        focusedIndex = step(focusedIndex, 1);
        break;
      case "ArrowUp":
        e.preventDefault();
        focusedIndex = step(focusedIndex, -1);
        break;
      case "Home":
        e.preventDefault();
        focusedIndex = step(-1, 1);
        break;
      case "End":
        e.preventDefault();
        focusedIndex = step(0, -1);
        break;
      case "Enter":
      case " ":
        e.preventDefault();
        choose(focusedIndex);
        return;
      case "Escape":
        e.preventDefault();
        e.stopPropagation();
        hide();
        return;
      case "Tab":
        // Back on the button first, so Tab carries on from there.
        hide();
        return;
      default:
        if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
          const now = Date.now();
          typed = now - typedAt > 600 ? e.key.toLowerCase() : typed + e.key.toLowerCase();
          typedAt = now;
          const order = [...options.keys()].map((k) => (focusedIndex + (typed.length === 1 ? 1 : 0) + k) % options.length);
          const hit = order.find((i) => enabled(i) && options[i]!.label.toLowerCase().startsWith(typed));
          if (hit !== undefined) focusedIndex = hit;
        }
        return;
    }
    scrollFocusedIntoView();
  }

  function scrollFocusedIntoView(): void {
    menuEl?.querySelector<HTMLElement>(`#${uid}-${focusedIndex}`)?.scrollIntoView({ block: "nearest" });
  }

  function onFocusOut(e: FocusEvent): void {
    if (open && !rootEl?.contains(e.relatedTarget as Node | null)) open = false;
  }
  function onWindowPointer(e: PointerEvent): void {
    if (open && rootEl && !rootEl.contains(e.target as Node)) open = false;
  }
</script>

<svelte:window onpointerdown={onWindowPointer} />

<div bind:this={rootEl} class="sel-root" class:open class:full class:disabled style:min-width={minWidth || undefined} onfocusout={onFocusOut}>
  <button
    bind:this={triggerBtn}
    {id}
    type="button"
    class="sel-btn"
    class:open
    class:action
    class:mono
    aria-haspopup="listbox"
    aria-expanded={open}
    aria-controls={open ? `${uid}-list` : undefined}
    aria-label={accessibleName}
    class:bad={invalid}
    aria-describedby={describedby}
    {disabled}
    onclick={() => (open ? hide() : show())}
    onkeydown={onTriggerKey}>
    {#if action}<Icon name="plus" cls="ico sel-plus" />{/if}
    <span class="sel-text">
      {#if selected}
        {#if selected.tone}
          <span class="tag t-{selected.tone} xs">{selected.label}</span>
        {:else}
          <span class="sel-label">{selected.label}</span>
        {/if}
      {:else}
        <span class:sel-ph={!action}>{placeholder}</span>
      {/if}
    </span>
    <span class="sel-arrow" class:open aria-hidden="true">
      <Icon name="chevron" cls="ico" />
    </span>
  </button>

  {#if open}
    <div
      bind:this={menuEl}
      id="{uid}-list"
      class="sel-menu"
      class:up
      style:translate={dx ? `${dx}px 0` : undefined}
      class:hints={options.some((o) => o.hint)}
      style:max-height="{maxH}px"
      role="listbox"
      tabindex="-1"
      aria-label={ariaLabel || placeholder}
      aria-activedescendant={focusedIndex >= 0 ? `${uid}-${focusedIndex}` : undefined}
      onkeydown={onMenuKey}>
      {#each options as opt, i (opt.value)}
        <!-- Options are reached through the listbox's keys (aria-activedescendant); the pointer picks them directly. -->
        <!-- svelte-ignore a11y_click_events_have_key_events -->
        <div
          id="{uid}-{i}"
          role="option"
          tabindex="-1"
          class="sel-item"
          class:active={!action && opt.value === value}
          class:focused={i === focusedIndex}
          class:off={opt.disabled}
          aria-selected={!action && opt.value === value}
          aria-disabled={opt.disabled || undefined}
          onmousedown={(e) => e.preventDefault()}
          onclick={() => choose(i)}
          onpointermove={() => { if (!opt.disabled) focusedIndex = i; }}>
          <span class="sel-item-content">
            {#if opt.tone}
              <span class="tag t-{opt.tone} xs">{opt.label}</span>
            {:else}
              <span class="sel-item-txt" class:mono>{opt.label}</span>
            {/if}
            {#if opt.hint}<span class="sel-hint">{opt.hint}</span>{/if}
          </span>
          {#if opt.count !== undefined}
            <span class="xs muted num">{opt.count}</span>
          {:else if !action && opt.value === value}
            <Icon name="check" cls="ico sel-check" />
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .sel-root {
    position: relative;
    display: inline-block;
    max-width: 100%;
  }
  .sel-root.full {
    display: block;
    width: 100%;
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
    text-align: left;
    cursor: pointer;
    transition: border-color 0.15s, background-color 0.15s, box-shadow 0.15s;
    user-select: none;
  }
  /* In a form it is the same size and edge as a text input. */
  .full .sel-btn {
    height: auto;
    min-height: 40px;
    border-color: var(--edge);
    font-size: 15px;
  }
  .sel-btn.mono .sel-label,
  .sel-item-txt.mono {
    font-family: var(--mono);
    font-size: 14px;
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
  .sel-btn.bad {
    border-color: var(--bad);
  }
  .sel-btn:disabled {
    opacity: 0.5;
    cursor: not-allowed;
  }
  /* A menu of things to add: ember text, sized to its words. */
  .sel-btn.action {
    width: auto;
    height: 34px;
    min-height: 34px;
    gap: 6px;
    padding: 0 10px;
    border-color: var(--line-2);
    color: var(--ember-text);
    font-size: 14px;
    font-weight: 600;
  }
  .sel-btn.action :global(.sel-plus) {
    width: 16px;
    height: 16px;
    flex: none;
  }
  /* Sized to its words even in a column that stretches its children. */
  .sel-root:has(.action) {
    align-self: flex-start;
  }
  .sel-text {
    flex: 1 1 auto;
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
    overflow: hidden;
    text-overflow: ellipsis;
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
    max-width: min(320px, calc(100vw - 32px));
    overflow-y: auto;
    overscroll-behavior: contain;
    background: var(--surface);
    border: 1px solid var(--line-2);
    border-radius: 10px;
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.14), 0 2px 8px rgba(0, 0, 0, 0.08);
    z-index: 100;
    padding: 4px;
    display: flex;
    flex-direction: column;
    gap: 2px;
    outline: none;
  }
  .sel-menu.hints {
    max-width: min(440px, calc(100vw - 32px));
  }
  .full .sel-menu:not(.hints) {
    max-width: calc(100vw - 32px);
  }
  .sel-menu.up {
    top: auto;
    bottom: calc(100% + 5px);
  }
  :global(.cd.dark) .sel-menu {
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.6), 0 2px 8px rgba(0, 0, 0, 0.35);
  }
  .sel-item {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    width: 100%;
    min-height: 34px;
    padding: 7px 10px;
    border-radius: 6px;
    color: var(--ink);
    font-size: 14px;
    cursor: pointer;
    box-sizing: border-box;
  }
  .sel-item.focused {
    background: var(--sunk);
  }
  .sel-item.active {
    background: var(--ember-soft);
    font-weight: 600;
  }
  .sel-item.off {
    color: var(--muted);
    cursor: default;
  }
  .sel-item-content {
    display: flex;
    flex-direction: column;
    gap: 1px;
    min-width: 0;
  }
  .sel-item-txt {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hints .sel-item-txt {
    font-weight: 600;
  }
  .sel-hint {
    font-size: 12.5px;
    font-weight: 400;
    color: var(--muted);
    white-space: normal;
    line-height: 1.35;
  }
  .sel-item :global(.sel-check) {
    width: 16px;
    height: 16px;
    flex: none;
    color: var(--ember-text);
  }
  .sel-menu:focus-visible .sel-item.focused {
    box-shadow: inset 0 0 0 1px var(--edge);
  }
  @media (prefers-reduced-motion: reduce) {
    .sel-btn,
    .sel-arrow {
      transition: none;
    }
  }
</style>
