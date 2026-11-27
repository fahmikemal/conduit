<script lang="ts">
  import Pager from "../components/Pager.svelte";
  import { paged, pageSize } from "../lib/paging.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import Search from "../components/Search.svelte";
  import Segbar from "../components/Segbar.svelte";
  import Sheet from "../components/Sheet.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { count, plural, setting, span } from "../lib/format";
  import { backendState, balanceLabel, checkLabel, healthCount, poolHealth, poolSummary, protocolLabel } from "../lib/health";
  import { status } from "../lib/live.svelte";
  import { href, route, setQuery } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import type { Pool } from "../lib/types";
  import { rowPick } from "../lib/rowpick";

  const s = status();
  const pools = $derived(s.data?.upstreams ?? []);
  const total = $derived(poolSummary(pools));

  // Pools that need a look first, then by name.
  const rank = { bad: 0, warn: 1, off: 2, ok: 3 } as const;
  const sorted = $derived([...pools].sort((a, b) => rank[poolHealth(a).tone] - rank[poolHealth(b).tone] || a.name.localeCompare(b.name)));

  const filter = $derived((route.query.get("q") ?? "").trim().toLowerCase());
  const shown = $derived(
    filter
      ? sorted.filter((p) => p.name.toLowerCase().includes(filter) || p.backends.some((b) => b.address.toLowerCase().includes(filter)))
      : sorted,
  );

  // A page of the list; a new search starts again on the first page.
  let page = $state(1);
  const pg = $derived(paged(shown, page, pageSize.n));
  $effect(() => {
    void filter;
    page = 1;
  });
  // Links from older pages and the route map used #<pool>; they open the same sheet.
  $effect(() => {
    if (!location.hash || route.query.get("p")) return;
    const name = decodeURIComponent(location.hash.slice(1));
    history.replaceState(null, "", location.pathname + location.search);
    setQuery("p", name);
  });
  const selectedName = $derived(route.query.get("p"));
  const sel = $derived(pools.find((p) => p.name === selectedName) ?? null);

  // `site:<id>` and `site:<id>:ruleI.J` are generated for a site's own pool; the prefix is
  // shown quieter than the part that names it.
  function parts(name: string): [string, string] {
    return name.startsWith("site:") ? ["site:", name.slice(5)] : ["", name];
  }
  const inFlight = (p: Pool) => p.backends.reduce((n, b) => n + b.in_flight, 0);
  const failures = (p: Pool) => p.backends.reduce((n, b) => n + b.failures, 0);
  const requests = (p: Pool) => p.backends.reduce((n, b) => n + b.requests, 0);

  function segLabel(p: Pool): string {
    const t = poolSummary([p]);
    if (t.bad) return `${t.bad} of ${t.total} backends down`;
    if (t.warn) return `${t.warn} of ${t.total} backends ejected`;
    if (t.off) return `${t.off} of ${t.total} ${t.total === 1 ? "backend" : "backends"} not checked: the pool has no health check`;
    return `${t.ok} of ${t.total} ${t.total === 1 ? "backend" : "backends"} healthy`;
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Upstreams</h1>
    {#if s.data}
      <div class="chips"><span class="chip"><b>{pools.length}</b> pools</span><span class="chip">{healthCount(total)}</span></div>
    {/if}
  </div>
  <div class="acts">
    <Search label="Search upstreams" placeholder="Search pools or backends" />
    {#if isAdmin()}<a class="btn pri" href={href("configuration/form", { section: "upstream" })}><Icon name="plus" />Add pool</a>{/if}
  </div>
</div>

<section class="box" aria-label="All upstream pools">
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={shown.length === 0} emptyText={filter ? `No pool or backend matches “${filter}”` : "No upstream pools configured"}>
    {#snippet children()}
      <table class="tbl list">
        <thead>
          <tr><th scope="col">Pool</th><th scope="col">Backends</th><th scope="col">Health</th><th scope="col">Check</th><th scope="col" class="num">In flight</th><th scope="col" class="num">Failures</th></tr>
        </thead>
        <tbody use:rowPick>
          {#each pg.rows as p (p.name)}
            {@const [pre, rest] = parts(p.name)}
            {@const h = poolHealth(p)}
            {@const check = checkLabel(p)}
            <tr class:sel={p.name === selectedName}>
              <td>
                <button type="button" class="rowbtn" data-name={p.name} aria-haspopup="dialog" onclick={() => setQuery("p", p.name)}>{#if pre}<span class="pre">{pre}</span>{/if}{rest}</button>
              </td>
              <td class="c1">
                {#if p.backends.length}
                  <span class="id">{p.backends[0]?.address}</span>{#if p.backends.length > 1}{" "}<span class="xs muted">+{p.backends.length - 1}</span>{/if}
                {:else}<span class="muted small">none resolved</span>{/if}
              </td>
              <td class="st"><StateWord tone={h.tone} word={h.word} /></td>
              <td class="c2 small" class:muted={!check}>{check ?? "none"}</td>
              <td class="num hide-s">{inFlight(p)}</td>
              <td class="num hide-s small" class:muted={!failures(p)} class:c-bad={failures(p) > 0}>{count(failures(p))}<span class="xs muted">{" / "}{count(requests(p))}</span></td>
            </tr>
          {/each}
        </tbody>
      </table>
      <Pager bind:page total={shown.length} noun="upstreams" />
    {/snippet}
  </Loadable>
</section>

<Sheet name={sel?.name ?? null} headingId="h-pool" onclose={() => setQuery("p", "")}>
  {#snippet head()}
    {#if sel}
      {@const h = poolHealth(sel)}
      <h2 id="h-pool" class="id" tabindex="-1">{sel.name}</h2>
      <StateWord tone={h.tone} word={h.word} color />
    {/if}
  {/snippet}
  {#snippet children()}
    {#if sel}
      {@const check = checkLabel(sel)}
      {@const peak = Math.max(1, ...sel.backends.map((b) => b.in_flight))}
      <div class="chips">
        <Segbar backends={sel.backends} label={segLabel(sel)} />
        <span class="chip">{balanceLabel(sel)}</span>
        <span class="chip">{check ?? "no health check"}</span>
        {#if sel.passive}<span class="chip">eject {setting(sel.passive.eject_seconds)}</span>{/if}
        {#if sel.retries}<span class="chip">{sel.retries} {sel.retries === 1 ? "retry" : "retries"}</span>{/if}
      </div>
      {#if sel.backends.length}
        <table class="tbl backends">
          <thead>
            <tr><th scope="col">Backend</th><th scope="col">Health</th><th scope="col">In flight</th><th scope="col">Failures</th></tr>
          </thead>
          <tbody>
            {#each sel.backends as b (b.address)}
              {@const st = backendState(b)}
              <tr>
                <td class="id" class:strong={st.tone === "bad" || st.tone === "warn"}>{b.address}<span class="sub">{st.tone === "bad" ? "no connection" : protocolLabel(b)}{b.weight !== 1 ? ` · weight ${b.weight}` : ""}</span></td>
                <td class="st"><StateWord tone={st.tone} word={st.word} /></td>
                <td class="c1"><span class="cellbar"><span>{b.in_flight}</span><Meter value={b.in_flight} max={peak} /></span></td>
                {#if st.tone === "warn" && b.ejected_ms > 0}
                  <td class="small c2" data-l="Returns">in {span(b.ejected_ms / 1000)}</td>
                {:else}
                  <td class="small muted c2">{count(b.failures)} of {count(b.requests)}</td>
                {/if}
              </tr>
              {#if st.tone === "bad"}
                <tr class="flat">
                  <td class="note" colspan="4">
                    <span class="strong c-bad">Failing health checks</span>{#if sel.health_check}{` · ${check}, timeout ${setting(sel.health_check.timeout_seconds)}`}{/if}{#if b.failures}{` · ${plural(b.failures, "failed request")}`}{/if}
                  </td>
                </tr>
              {/if}
            {/each}
          </tbody>
        </table>
      {:else}
        <span class="small muted">No backends resolved</span>
      {/if}
    {/if}
  {/snippet}
  {#snippet foot()}
    {#if sel && isAdmin() && !sel.name.includes("/")}
      <a class="btn" href={href("configuration/form", { section: "upstream", id: sel.name })}>Edit</a>
    {/if}
  {/snippet}
</Sheet>

<style>
  .pre {
    color: var(--muted);
    font-weight: 400;
  }
  .sub {
    display: block;
    margin-top: 2px;
    font-family: var(--sans);
    font-size: 12px;
    font-weight: 400;
    color: var(--muted);
  }
  /* Wide: rows tall enough for a second line. Stacked (box 640px and under): the backend
     and the certificate or check each take a whole line, read as text, not as flex items. */
  @container box (min-width: 641px) {
    .list td {
      height: auto;
      padding-top: 10px;
      padding-bottom: 10px;
    }
  }
  @container box (max-width: 640px) {
    .list td.c1,
    .list td.c2 {
      grid-column: 1 / -1;
      display: block;
      text-align: left;
    }
    .list .sub {
      display: inline;
      margin: 0 0 0 6px;
    }
  }
  /* The backends sit in the sheet's body: no second box, the table runs to its edges. */
  .backends {
    margin: 0 calc(var(--pad) * -1);
    width: calc(100% + var(--pad) * 2);
  }
  /* The note under a failing backend reads as one sentence, not as flex columns. */
  @container box (max-width: 640px) {
    .backends td.note {
      display: block;
    }
  }
</style>
