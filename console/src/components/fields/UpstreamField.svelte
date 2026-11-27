<script lang="ts">
  // Where a site's requests go: a pool from Upstreams, backends of its own, or nowhere (a
  // site that only serves files). The value is the form's text for an upstream field: a pool
  // name, a URL, or a pool object as JSON. Settings of an own pool other than its backends
  // (retries, health check, TLS) are kept and edited on the pool's own page.
  import BackendRows from "./BackendRows.svelte";
  import Seg from "./Seg.svelte";
  import Select from "../Select.svelte";
  import { href } from "../../lib/router.svelte";
  import { isObj, type Obj } from "../../lib/struct";

  let { value, onchange, id, pools, siteId, invalid = false, describedby = undefined }: { value: string; onchange: (v: string) => void; id: string; pools: string[]; siteId: string; invalid?: boolean; describedby?: string } = $props();

  type Mode = "pool" | "own" | "none";
  function read(t: string): { mode: Mode; pool: string; backends: string; rest: Obj } {
    const s = t.trim();
    if (!s) return { mode: "none", pool: "", backends: "", rest: {} };
    if (s.startsWith("{")) {
      try {
        const o: unknown = JSON.parse(s);
        if (isObj(o)) {
          const { backends, ...rest } = o;
          const lines = (Array.isArray(backends) ? backends : []).map((b) => (isObj(b) ? (b.weight != null && b.weight !== 1 ? `${String(b.url)} weight=${String(b.weight)}` : String(b.url)) : String(b))).join("\n");
          return { mode: "own", pool: "", backends: lines, rest };
        }
      } catch {
        /* shown as own backends below */
      }
      return { mode: "own", pool: "", backends: "", rest: {} };
    }
    if (s.includes("://")) return { mode: "own", pool: "", backends: s, rest: {} };
    return { mode: "pool", pool: s, backends: "", rest: {} };
  }
  // The editor's own state; it follows `value` only when that changes from outside (a load).
  let mode = $state<Mode>("none");
  let pool = $state("");
  let own = $state("");
  let rest = $state<Obj>({});
  let emitted: string | null = null;
  $effect(() => {
    if (value === emitted) return;
    const r = read(value);
    mode = r.mode;
    pool = r.pool;
    own = r.backends;
    rest = r.rest;
  });

  function compose(): string {
    if (mode === "none") return "";
    if (mode === "pool") return pool;
    const lines = own.split("\n").map((x) => x.trim()).filter(Boolean);
    // One plain URL and nothing else stays the short form.
    if (lines.length === 1 && lines[0]?.includes("://") && !lines[0].includes(" ") && !Object.keys(rest).length) return lines[0];
    if (!lines.length && !Object.keys(rest).length) return "";
    const list = lines.map((l) => {
      const m = /^(\S+)\s+weight=(\d+)$/.exec(l);
      return m ? { url: m[1], weight: Number(m[2]) } : l;
    });
    return JSON.stringify({ ...rest, backends: list });
  }
  function emit(): void {
    emitted = compose();
    onchange(emitted);
  }
  function setMode(m: string): void {
    mode = m as Mode;
    if (mode === "pool" && !pool) pool = pools[0] ?? "";
    emit();
  }
  const restKeys = $derived(Object.keys(rest));
  const allPools = $derived(pool && !pools.includes(pool) ? [pool, ...pools] : pools);
</script>

<div class="upf">
  <Seg
    label="Upstream"
    value={mode}
    options={[
      { value: "pool", label: "Pool" },
      { value: "own", label: "Backends here" },
      { value: "none", label: "None (files only)" },
    ]}
    onchange={setMode}
  />
  {#if mode === "pool"}
    {#if allPools.length}
      <Select full mono {id} value={pool} placeholder="Choose a pool" {invalid} {describedby} options={allPools.map((p) => ({ value: p, label: p }))} onchange={(v) => { pool = v; emit(); }} />
    {:else}
      <span class="small muted">No named pools yet. <a href={href("configuration/form", { section: "upstream" })}>Add a pool</a>, or put backends here.</span>
    {/if}
  {:else if mode === "own"}
    <BackendRows {id} value={own} {invalid} {describedby} onchange={(b) => { own = b; emit(); }} />
    {#if restKeys.length && siteId}
      <span class="xs muted">Also set for these backends: <span class="id">{restKeys.join(", ")}</span> · <a href={href("configuration/form", { section: "upstream", id: `site:${siteId}` })}>edit pool settings</a></span>
    {:else if siteId}
      <span class="xs muted">Retries, health check and TLS of these backends: <a href={href("configuration/form", { section: "upstream", id: `site:${siteId}` })}>pool settings</a> after the site is saved</span>
    {/if}
  {/if}
</div>
