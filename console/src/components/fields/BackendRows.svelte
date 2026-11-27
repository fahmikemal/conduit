<script lang="ts">
  // A pool's backends as rows: the URL and its weight. The value is the form's text for a
  // backends field ("http://a:1" or "http://a:1 weight=2", one per line).
  import Icon from "../Icon.svelte";

  let { value, onchange, id, invalid = false, describedby = undefined }: { value: string; onchange: (v: string) => void; id: string; invalid?: boolean; describedby?: string } = $props();

  type Row = { url: string; weight: string };
  let rows = $state<Row[]>([]);
  const parse = (t: string): Row[] =>
    t
      .split("\n")
      .map((x) => x.trim())
      .filter(Boolean)
      .map((line) => {
        const m = /^(\S+)(?:\s+weight=(\d+))?$/.exec(line);
        return { url: m?.[1] ?? line, weight: m?.[2] ?? "1" };
      });
  const text = (rs: Row[]) =>
    rs
      .filter((r) => r.url.trim())
      .map((r) => (r.weight.trim() && r.weight.trim() !== "1" ? `${r.url.trim()} weight=${r.weight.trim()}` : r.url.trim()))
      .join("\n");
  $effect(() => {
    if (!rows.length || text(rows) !== value.trim()) rows = value.trim() ? parse(value) : [{ url: "", weight: "1" }];
  });
  const bad = (u: string) => !!u.trim() && !/^(https?|h2c):\/\/[^\s/]+/.test(u.trim());

  function set(i: number, k: keyof Row, v: string): void {
    const r = rows[i];
    if (!r) return;
    r[k] = v;
    onchange(text(rows));
  }
  function remove(i: number): void {
    rows.splice(i, 1);
    if (!rows.length) rows.push({ url: "", weight: "1" });
    onchange(text(rows));
  }
  function append(): void {
    rows.push({ url: "", weight: "1" });
    queueMicrotask(() => document.getElementById(`${id}-${rows.length - 1}`)?.focus());
  }
</script>

<div class="rows" role="group" aria-label="Backends" aria-describedby={describedby}>
  <div class="row be head" aria-hidden="true"><span>URL</span><span>Weight</span><span></span></div>
  {#each rows as r, i (i)}
    <div class="row be">
      <input
        class="in id"
        id={i === 0 ? id : `${id}-${i}`}
        value={r.url}
        placeholder="http://10.0.0.1:3000"
        autocomplete="off"
        spellcheck="false"
        autocapitalize="none"
        aria-label="Backend {i + 1} URL"
        aria-invalid={invalid || bad(r.url)}
        oninput={(e) => set(i, "url", e.currentTarget.value)}
        onkeydown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            append();
          }
        }}
      />
      <input class="in num-in" type="number" min="1" step="1" value={r.weight} aria-label="Backend {i + 1} weight" oninput={(e) => set(i, "weight", e.currentTarget.value)} />
      <button type="button" class="ib row-x" aria-label="Remove backend {i + 1}" onclick={() => remove(i)} disabled={rows.length === 1 && !r.url}><Icon name="close" /></button>
    </div>
    {#if bad(r.url)}<span class="err">Starts with http://, https:// or h2c://, then the host and port</span>{/if}
  {/each}
  <button type="button" class="btn sm quiet row-add" onclick={append}><Icon name="plus" />Add backend</button>
</div>
