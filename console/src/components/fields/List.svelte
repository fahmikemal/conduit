<script lang="ts">
  // A list of strings as rows: one input each, a remove button, and "Add" below. Empty rows
  // stay while typing and are left out of the value.
  import Icon from "../Icon.svelte";

  let {
    items,
    onchange,
    label,
    placeholder = "",
    add = "Add",
    mono = true,
    id = undefined,
  }: { items: string[]; onchange: (v: string[]) => void; label: string; placeholder?: string; add?: string; mono?: boolean; id?: string } = $props();

  let rows = $state<string[]>([]);
  const clean = (xs: string[]) => xs.map((x) => x.trim()).filter(Boolean);
  // Take the value from outside when it differs from what the rows say (a load, a reset).
  $effect(() => {
    if (!rows.length || JSON.stringify(clean(rows)) !== JSON.stringify(items)) rows = items.length ? [...items] : [""];
  });

  function set(i: number, v: string): void {
    rows[i] = v;
    onchange(clean(rows));
  }
  function remove(i: number): void {
    rows.splice(i, 1);
    if (!rows.length) rows.push("");
    onchange(clean(rows));
  }
  function append(): void {
    rows.push("");
    queueMicrotask(() => document.getElementById(`${id ?? label}-${rows.length - 1}`)?.focus());
  }
</script>

<div class="rows" role="group" aria-label={label}>
  {#each rows as r, i (i)}
    <div class="row">
      <input
        class="in"
        class:id={mono}
        id={i === 0 && id ? id : `${id ?? label}-${i}`}
        value={r}
        {placeholder}
        autocomplete="off"
        spellcheck="false"
        autocapitalize="none"
        aria-label="{label} {i + 1}"
        oninput={(e) => set(i, e.currentTarget.value)}
        onkeydown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            append();
          }
        }}
      />
      <button type="button" class="ib row-x" aria-label="Remove {label} {i + 1}" onclick={() => remove(i)} disabled={rows.length === 1 && !r}><Icon name="close" /></button>
    </div>
  {/each}
  <button type="button" class="btn sm quiet row-add" onclick={append}><Icon name="plus" />{add}</button>
</div>
