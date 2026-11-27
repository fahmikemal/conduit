<script lang="ts">
  // A choice among a few options as a segmented control (radio buttons underneath).
  let {
    value,
    options,
    onchange,
    label,
    id = undefined,
  }: { value: string; options: { value: string; label: string }[]; onchange: (v: string) => void; label: string; id?: string } = $props();
  const name = `seg-${Math.random().toString(36).slice(2)}`;
</script>

<div class="seg seg-f" role="radiogroup" aria-label={label} {id}>
  {#each options as o (o.value)}
    <label class="seg-btn" class:on={value === o.value}>
      <input type="radio" {name} value={o.value} checked={value === o.value} onchange={() => onchange(o.value)} />{o.label}
    </label>
  {/each}
</div>
