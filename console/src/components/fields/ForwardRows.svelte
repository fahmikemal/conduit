<script lang="ts">
  // A site's own backends as Nginx Proxy Manager asks for them: scheme, host and port, one row
  // each, a weight once there is more than one. The value is the form's text for a backends
  // field ("http://a:1" or "http://a:1 weight=2", one per line).
  import Icon from "../Icon.svelte";
  import Select from "../Select.svelte";
  import { backendsText, forwardProblem, splitBackend, tidyHost, type Forward, type Scheme } from "../../lib/forward";

  let { value, onchange, id, invalid = false, describedby = undefined }: { value: string; onchange: (v: string) => void; id: string; invalid?: boolean; describedby?: string } = $props();

  const blank = (): Forward => ({ scheme: "http", host: "", port: "", rest: "", weight: "1" });
  let rows = $state<Forward[]>([]);
  /** Rows someone has left: only their problems show, so nothing moves while typing. */
  let left = $state<boolean[]>([]);
  $effect(() => {
    if (!rows.length || backendsText(rows) !== value.trim()) {
      const lines = value.split("\n").map((x) => x.trim()).filter(Boolean);
      rows = lines.length ? lines.map(splitBackend) : [blank()];
    }
  });
  const many = $derived(rows.length > 1);
  const SCHEMES = [
    { value: "http", label: "http" },
    { value: "https", label: "https" },
    { value: "h2c", label: "h2c" },
  ];

  function set(i: number, k: keyof Forward, v: string): void {
    const r = rows[i];
    if (!r) return;
    if (k === "scheme") r.scheme = v as Scheme;
    else r[k] = v;
    onchange(backendsText(rows));
  }
  // A URL or host:port in the host box is taken apart when it is pasted or the box is left,
  // never while it is being typed.
  function tidy(i: number, text: string): void {
    const r = rows[i];
    if (!r) return;
    rows[i] = tidyHost(r, text);
    onchange(backendsText(rows));
  }
  function paste(i: number, e: ClipboardEvent): void {
    const text = e.clipboardData?.getData("text") ?? "";
    if (!/^\s*((https?|h2c):\/\/|[^:\s/]+:\d+\s*$)/.test(text)) return;
    e.preventDefault();
    tidy(i, text);
  }
  function remove(i: number): void {
    rows.splice(i, 1);
    left.splice(i, 1);
    if (!rows.length) rows.push(blank());
    onchange(backendsText(rows));
  }
  function append(): void {
    const last = rows[rows.length - 1];
    rows.push({ ...blank(), scheme: last?.scheme ?? "http", port: last?.port ?? "" });
    queueMicrotask(() => document.getElementById(`${id}-${rows.length - 1}`)?.focus());
  }
</script>

<div class="rows" role="group" aria-label="Backends" aria-describedby={describedby}>
  <div class="row fw head" class:many aria-hidden="true"><span>Scheme</span><span>Host name or IP</span><span>Port</span>{#if many}<span>Weight</span>{/if}<span></span></div>
  {#each rows as r, i (i)}
    {@const problem = left[i] ? forwardProblem(r) : ""}
    <div class="row fw" class:many onfocusout={(e) => { if (!e.currentTarget.contains(e.relatedTarget as Node | null)) left[i] = true; }}>
      <Select mono value={r.scheme} ariaLabel="Backend {i + 1} scheme" options={SCHEMES} onchange={(v) => set(i, "scheme", v)} />
      <input
        class="in id"
        id={i === 0 ? id : `${id}-${i}`}
        value={r.host}
        placeholder="10.0.0.12"
        autocomplete="off"
        spellcheck="false"
        autocapitalize="none"
        aria-label="Backend {i + 1} host"
        aria-invalid={(invalid && i === 0) || !!problem}
        oninput={(e) => set(i, "host", e.currentTarget.value)}
        onpaste={(e) => paste(i, e)}
        onchange={(e) => tidy(i, e.currentTarget.value)}
        onkeydown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            append();
          }
        }}
      />
      <input class="in id num-in" inputmode="numeric" value={r.port} placeholder={r.scheme === "https" ? "443" : "80"} aria-label="Backend {i + 1} port" aria-invalid={!!problem && problem.includes("port")} oninput={(e) => set(i, "port", e.currentTarget.value)} />
      {#if many}<span class="w-lab" aria-hidden="true">Weight</span><input class="in num-in w-in" type="number" min="1" step="1" value={r.weight} aria-label="Backend {i + 1} weight" oninput={(e) => set(i, "weight", e.currentTarget.value)} />{/if}
      <button type="button" class="ib row-x" aria-label="Remove backend {i + 1}" onclick={() => remove(i)} disabled={rows.length === 1 && !r.host}><Icon name="close" /></button>
    </div>
    {#if r.rest}<span class="xs muted">Kept after the port: <span class="id">{r.rest}</span></span>{/if}
    {#if problem}<span class="err">{problem}</span>{/if}
  {/each}
  <button type="button" class="btn sm quiet row-add" onclick={append}><Icon name="plus" />Add backend</button>
</div>

<style>
  .row.fw {
    grid-template-columns: 96px minmax(0, 1fr) 84px 36px;
  }
  .row.fw.many {
    grid-template-columns: 96px minmax(0, 1fr) 84px 72px 36px;
  }
  .row.fw.head {
    font-size: 12px;
    color: var(--muted);
  }
  .w-lab {
    display: none;
  }
  /* Narrow: the weight goes under the port, named, and the remove button stays on line one. */
  @container box (max-width: 520px) {
    .row.fw,
    .row.fw.many {
      grid-template-columns: 84px minmax(0, 1fr) 72px 36px;
    }
    .row.fw.many > .w-lab {
      display: block;
      grid-column: 2;
      grid-row: 2;
      justify-self: end;
      font-size: 12px;
      color: var(--muted);
    }
    .row.fw.many > .w-in {
      grid-column: 3;
      grid-row: 2;
    }
    .row.fw.many > :global(.row-x) {
      grid-column: 4;
      grid-row: 1;
    }
    .row.fw.head.many > span:nth-child(4) {
      display: none;
    }
  }
</style>
