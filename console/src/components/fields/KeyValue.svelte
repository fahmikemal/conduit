<script lang="ts">
  // A map of names to values (headers, users) as rows of two inputs.
  import Icon from "../Icon.svelte";

  let {
    value,
    onchange,
    label,
    keyLabel = "Name",
    valueLabel = "Value",
    keyPlaceholder = "",
    valuePlaceholder = "",
    add = "Add",
  }: {
    value: Record<string, unknown>;
    onchange: (v: Record<string, string>) => void;
    label: string;
    keyLabel?: string;
    valueLabel?: string;
    keyPlaceholder?: string;
    valuePlaceholder?: string;
    add?: string;
  } = $props();

  let rows = $state<[string, string][]>([]);
  const toMap = (rs: [string, string][]) => Object.fromEntries(rs.filter(([k]) => k.trim()).map(([k, v]) => [k.trim(), v]));
  $effect(() => {
    const incoming = Object.entries(value ?? {}).map(([k, v]) => [k, String(v ?? "")] as [string, string]);
    if (!rows.length || JSON.stringify(toMap(rows)) !== JSON.stringify(Object.fromEntries(incoming))) rows = incoming.length ? incoming : [["", ""]];
  });
  function set(i: number, j: 0 | 1, v: string): void {
    const r = rows[i];
    if (!r) return;
    r[j] = v;
    onchange(toMap(rows));
  }
  function remove(i: number): void {
    rows.splice(i, 1);
    if (!rows.length) rows.push(["", ""]);
    onchange(toMap(rows));
  }
</script>

<div class="rows" role="group" aria-label={label}>
  {#each rows as r, i (i)}
    <div class="row two">
      <input class="in id" value={r[0]} placeholder={keyPlaceholder} aria-label="{label} {i + 1}: {keyLabel}" autocomplete="off" spellcheck="false" autocapitalize="none" oninput={(e) => set(i, 0, e.currentTarget.value)} />
      <input class="in id" value={r[1]} placeholder={valuePlaceholder} aria-label="{label} {i + 1}: {valueLabel}" autocomplete="off" spellcheck="false" autocapitalize="none" oninput={(e) => set(i, 1, e.currentTarget.value)} />
      <button type="button" class="ib row-x" aria-label="Remove {label} {i + 1}" onclick={() => remove(i)} disabled={rows.length === 1 && !r[0] && !r[1]}><Icon name="close" /></button>
    </div>
  {/each}
  <button type="button" class="btn sm quiet row-add" onclick={() => rows.push(["", ""])}><Icon name="plus" />{add}</button>
</div>
