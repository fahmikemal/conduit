<script lang="ts">
  // Where a site's requests go: backends of its own (scheme, host and port, as Nginx Proxy
  // Manager asks), a shared pool from Upstreams, or nowhere (a site that only serves files).
  // The value is the form's text for an upstream field: a pool name, a URL, or a pool object
  // as JSON. The settings people change most for their own backends are here; the rest stay
  // as written and are edited on the pool's own page.
  import ForwardRows from "./ForwardRows.svelte";
  import Seg from "./Seg.svelte";
  import Select from "../Select.svelte";
  import Icon from "../Icon.svelte";
  import { href } from "../../lib/router.svelte";
  import { isObj, type Obj } from "../../lib/struct";

  type Mode = "pool" | "own" | "none";
  let {
    value,
    onchange,
    id,
    pools,
    siteId,
    fresh = false,
    onmode = undefined,
    invalid = false,
    describedby = undefined,
  }: { value: string; onchange: (v: string) => void; id: string; pools: string[]; siteId: string; fresh?: boolean; onmode?: (m: Mode) => void; invalid?: boolean; describedby?: string } = $props();

  function read(t: string): { mode: Mode; pool: string; backends: string; rest: Obj } {
    const s = t.trim();
    // A new site forwards somewhere unless told otherwise.
    if (!s) return { mode: fresh ? "own" : "none", pool: "", backends: "", rest: {} };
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
    onmode?.(mode);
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
    onmode?.(mode);
    emit();
  }
  const allPools = $derived(pool && !pools.includes(pool) ? [pool, ...pools] : pools);

  // Settings of the site's own backends. Each control writes its key of `rest`; an empty one
  // removes it, so the pool's default applies.
  const backendCount = $derived(own.split("\n").filter((x) => x.trim()).length);
  const anyTls = $derived(/(^|\n)\s*https:\/\//.test(own));
  function put(key: string, v: unknown): void {
    const next: Obj = { ...rest };
    if (v === undefined || v === "") delete next[key];
    else next[key] = v;
    rest = next;
    emit();
  }
  const str = (k: string) => (typeof rest[k] === "string" || typeof rest[k] === "number" ? String(rest[k]) : "");
  const hc = $derived(isObj(rest.health_check) ? rest.health_check : null);
  const hcType = $derived(rest.health_check == null ? "off" : hc && hc.type === "tcp" ? "tcp" : "http");
  function setHealth(t: string): void {
    const cur: Obj = hc ? { ...hc } : {};
    if (t === "off") return put("health_check", undefined);
    if (t === "tcp") {
      for (const k of ["path", "host", "expect"]) delete cur[k];
      return put("health_check", { ...cur, type: "tcp" });
    }
    delete cur.type;
    put("health_check", cur);
  }
  function setHealthPath(p: string): void {
    const cur: Obj = hc ? { ...hc } : {};
    if (p.trim()) cur.path = p.trim();
    else delete cur.path;
    put("health_check", cur);
  }
  let retriesText = $state("");
  $effect(() => {
    retriesText = str("retries");
  });
  const retriesBad = $derived(!!retriesText.trim() && !/^\d+$/.test(retriesText.trim()));
  function setRetries(t: string): void {
    retriesText = t;
    if (!t.trim()) put("retries", undefined);
    else if (/^\d+$/.test(t.trim())) put("retries", Number(t.trim()));
  }
  // Keys of the pool this form does not show: kept, and named so nobody wonders.
  const SHOWN = new Set(["balance", "hash_key", "health_check", "retries", "verify_tls", "http_version"]);
  const otherKeys = $derived(Object.keys(rest).filter((k) => !SHOWN.has(k)));
  const setCount = $derived([...SHOWN].filter((k) => rest[k] != null).length);
  const BALANCE = [
    { value: "", label: "Round robin (default)" },
    { value: "least_conn", label: "Least connections" },
    { value: "random", label: "Random" },
    { value: "hash", label: "Hash (sticky)" },
  ];
  const HTTP = [
    { value: "", label: "HTTP/1.1 (default)" },
    { value: "2", label: "HTTP/2 (required)" },
    { value: "auto", label: "Auto (negotiated over TLS)" },
  ];
</script>

<div class="upf">
  <Seg
    label="Upstream"
    value={mode}
    options={[
      { value: "own", label: "Backends here" },
      { value: "pool", label: "Shared pool" },
      { value: "none", label: "None (files only)" },
    ]}
    onchange={setMode}
  />
  {#if mode === "pool"}
    {#if allPools.length}
      <Select full mono {id} value={pool} placeholder="Choose a pool" {invalid} {describedby} options={allPools.map((p) => ({ value: p, label: p }))} onchange={(v) => { pool = v; emit(); }} />
      <span class="xs muted">Balancing, health checks and TLS of a shared pool are set on its <a href={href("upstreams", pool ? { p: pool } : {})}>Upstreams</a> page, once for every site that uses it.</span>
    {:else}
      <span class="small muted">No shared pools yet. <a href={href("configuration/form", { section: "upstream" })}>Add a pool</a>, or put backends here.</span>
    {/if}
  {:else if mode === "own"}
    <ForwardRows {id} value={own} {invalid} {describedby} onchange={(b) => { own = b; emit(); }} />
    <details class="up-more" open={setCount > 0}>
      <summary><Icon name="down" cls="ico up-i" /><span class="strong small">Load balancing, health check and TLS</span>{#if setCount}<span class="xs muted">{setCount} set</span>{/if}</summary>
      <div class="fields">
        {#if backendCount > 1 || rest.balance != null}
          <div class="field">
            <label for="{id}-balance">Balance</label>
            <Select full id="{id}-balance" value={str("balance")} options={BALANCE} onchange={(v) => put("balance", v)} />
          </div>
          {#if str("balance") === "hash"}
            <div class="field">
              <label for="{id}-hash">Hash key</label>
              <input class="in id" id="{id}-hash" value={str("hash_key")} placeholder="client_ip" autocomplete="off" spellcheck="false" oninput={(e) => put("hash_key", e.currentTarget.value.trim())} />
              <span class="hint">client_ip, uri, path, header:&lt;name&gt; or cookie:&lt;name&gt;</span>
            </div>
          {/if}
        {/if}
        <div class="field">
          <span class="lab" id="{id}-hc-l">Health check</span>
          <Seg label="Health check" value={hcType} options={[{ value: "off", label: "Off" }, { value: "http", label: "HTTP" }, { value: "tcp", label: "TCP" }]} onchange={setHealth} />
          <span class="hint">Probes every backend and stops sending to one that fails</span>
        </div>
        {#if hcType === "http"}
          <div class="field">
            <label for="{id}-hc-path">Health check path</label>
            <input class="in id" id="{id}-hc-path" value={typeof hc?.path === "string" ? hc.path : ""} placeholder="/" autocomplete="off" spellcheck="false" oninput={(e) => setHealthPath(e.currentTarget.value)} />
          </div>
        {/if}
        <div class="field">
          <label for="{id}-retries">Retries</label>
          <input class="in id num-in" id="{id}-retries" inputmode="numeric" value={retriesText} placeholder="1" aria-invalid={retriesBad} oninput={(e) => setRetries(e.currentTarget.value)} />
          {#if retriesBad}<span class="err">Retries is a whole number</span>{:else}<span class="hint">Further backends tried when connecting fails</span>{/if}
        </div>
        <div class="field">
          <label for="{id}-http">Protocol to the backend</label>
          <Select full id="{id}-http" value={str("http_version")} options={HTTP} onchange={(v) => put("http_version", v)} />
        </div>
        {#if anyTls || rest.verify_tls != null}
          <div class="field">
            <span class="lab">Verify the backend's certificate</span>
            <Seg label="Verify the backend's certificate" value={rest.verify_tls === false ? "false" : rest.verify_tls === true ? "true" : ""} options={[{ value: "", label: "Default (on)" }, { value: "true", label: "On" }, { value: "false", label: "Off" }]} onchange={(v) => put("verify_tls", v === "" ? undefined : v === "true")} />
            <span class="hint">Off only for a backend with a self-signed certificate</span>
          </div>
        {/if}
      </div>
      {#if siteId}
        <span class="xs muted">
          {#if otherKeys.length}Also set: <span class="id">{otherKeys.join(", ")}</span> · {/if}<a href={href("configuration/form", { section: "upstream", id: `site:${siteId}` })}>All settings of these backends</a> (passive ejection, probe timing, SNI, private CA)
        </span>
      {:else if otherKeys.length}
        <span class="xs muted">Also set: <span class="id">{otherKeys.join(", ")}</span></span>
      {/if}
    </details>
  {/if}
</div>

<style>
  .up-more {
    border: 1px solid var(--line);
    border-radius: 10px;
    padding: 0 12px;
  }
  .up-more[open] {
    padding-bottom: 12px;
  }
  .up-more > summary {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 40px;
    cursor: pointer;
    list-style: none;
  }
  .up-more > summary::-webkit-details-marker {
    display: none;
  }
  .up-more > summary :global(.up-i) {
    width: 16px;
    height: 16px;
    color: var(--muted);
    transform: rotate(-90deg);
    transition: transform 120ms ease-out;
  }
  .up-more[open] > summary :global(.up-i) {
    transform: none;
  }
  .up-more > .fields {
    margin: 4px 0 10px;
  }
  @media (prefers-reduced-motion: reduce) {
    .up-more > summary :global(.up-i) {
      transition: none;
    }
  }
</style>
