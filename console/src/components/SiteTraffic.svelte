<script lang="ts">
  // Traffic per site over the summary's window (up to an hour), busiest first: requests with
  // a per-minute trend, the newest minute, 5xx, p99 latency and the health of the site's
  // backends. A click anywhere on a row opens the site. Requests no site matched (`-`:
  // scanners, stale DNS, domains someone else points here) are not a site: one line under
  // the table.
  import { count, decimal } from "../lib/format";
  import { backendState } from "../lib/health";
  import { href } from "../lib/router.svelte";
  import { rowPick } from "../lib/rowpick";
  import type { Pool, SiteTraffic, Status } from "../lib/types";

  let { traffic, status }: { traffic: SiteTraffic[]; status: Status | null } = $props();

  const LIMIT = 10;
  let all = $state(false);
  const sites = $derived(new Map((status?.sites ?? []).map((x) => [x.id, x])));
  const pools = $derived(new Map((status?.upstreams ?? []).map((p) => [p.name, p])));
  const unknown = $derived(traffic.find((t) => t.site === "-") ?? null);
  const rows = $derived(traffic.filter((t) => t.site !== "-").map((t) => {
    const site = sites.get(t.site) ?? null;
    const pool: Pool | null = site?.upstream ? (pools.get(site.upstream) ?? null) : null;
    return { t, site, pool, errPct: t.requests ? (t.errors_5xx / t.requests) * 100 : 0 };
  }));
  const shown = $derived(all ? rows : rows.slice(0, LIMIT));

  function ms(v: number): string {
    return v >= 1000 ? `${decimal(v / 1000)} s` : `${count(Math.round(v))} ms`;
  }
  // A small area of requests per minute, scaled to the site's own peak.
  const W = 88;
  const H = 22;
  function spark(xs: number[]): { line: string; area: string } | null {
    if (xs.length < 2) return null;
    const max = Math.max(1, ...xs);
    const pts = xs.map((v, i) => [(i / (xs.length - 1)) * W, H - 1 - (v / max) * (H - 2)] as const);
    const line = pts.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`).join("");
    return { line, area: `${line}L${W},${H}L0,${H}Z` };
  }
</script>

<table class="tbl straffic">
  <!-- The site takes what is left; the figures keep fixed widths, together on the right. -->
  <colgroup><col /><col class="w-req" /><col class="w-spark" /><col class="w-now" /><col class="w-err" /><col class="w-p99" /><col class="w-be" /></colgroup>
  <thead>
    <tr>
      <th scope="col">Site</th>
      <th scope="col" class="mid">Requests</th>
      <th scope="col" class="mid hide-s"><span class="vh">Trend</span></th>
      <th scope="col" class="mid">Now</th>
      <th scope="col" class="mid">5xx</th>
      <th scope="col" class="mid">p99</th>
      <th scope="col" class="mid">Backends</th>
    </tr>
  </thead>
  <tbody use:rowPick>
    {#each shown as r (r.t.site)}
      {@const sp = spark(r.t.trend)}
      {@const hosts = r.site?.hosts ?? []}
      <tr>
        <td>
          <div class="who">
            <a class="rowlink id strong" href={href("sites", { s: r.t.site })}>{r.t.site}</a>
            <!-- The first host name only when it says more than the id (ids are often it). -->
            {#if hosts.length && (hosts[0] !== r.t.site || hosts.length > 1)}
              <span class="sub id" title={hosts.join(", ")}>{#if hosts[0] !== r.t.site}{hosts[0]}{" "}{/if}{#if hosts.length > 1}<span class="more">{hosts[0] === r.t.site ? `+${hosts.length - 1} more host names` : `+${hosts.length - 1}`}</span>{/if}</span>
            {/if}
          </div>
        </td>
        <td class="mid tnum" data-l="Requests"><span class:muted={!r.t.requests}>{count(r.t.requests)}</span></td>
        <td class="mid hide-s spark-c">
          {#if sp}
            <svg class="spark" viewBox="0 0 {W} {H}" width={W} height={H} aria-hidden="true"><path class="a" d={sp.area} /><path class="l" d={sp.line} /></svg>
          {/if}
        </td>
        <td class="mid tnum" data-l="Now"><span class:muted={!r.t.per_min}>{count(r.t.per_min)}<span class="xs muted"> /min</span></span></td>
        <td class="mid tnum" data-l="5xx">
          {#if r.t.errors_5xx}
            <span class:c-bad={r.errPct >= 1} title="{count(r.t.errors_5xx)} of {count(r.t.requests)}">{r.errPct < 0.1 ? "< 0.1" : decimal(r.errPct)} %</span>
          {:else}<span class="muted">0</span>{/if}
        </td>
        <td class="mid tnum" data-l="p99">{#if r.t.p99_ms != null}{r.t.p99_over ? "> " : ""}{ms(r.t.p99_ms)}{:else}<span class="muted">–</span>{/if}</td>
        <td class="mid" data-l="Backends">
          {#if r.pool?.backends.length}
            <span class="hs">
              {#each r.pool.backends as b (b.address)}
                {@const st = backendState(b)}
                <span class="g g-{st.tone}" title="{b.address} · {st.word}"><span class="vh">{b.address} {st.word}</span></span>
              {/each}
            </span>
          {:else if r.site?.files}<span class="small muted">files</span>
          {:else}<span class="small muted">–</span>{/if}
        </td>
      </tr>
    {/each}
  </tbody>
</table>
{#if rows.length > LIMIT || unknown?.requests}
  <div class="box-f foot">
    {#if rows.length > LIMIT}
      <button type="button" class="btn sm quiet more-btn" onclick={() => (all = !all)}>{all ? `Show the busiest ${LIMIT}` : `Show all ${rows.length} sites`}</button>
    {/if}
    {#if unknown?.requests}
      <span class="small muted unk" title="Requests whose host name no site lists: scanners, stale DNS, domains someone else points at this address. None of them reach a backend.">
        Unknown host names: <span class="tnum">{count(unknown.requests)}</span> requests, not one of your sites
      </span>
    {/if}
  </div>
{/if}

<style>
  .who {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    min-width: 0;
  }
  .who .sub {
    color: var(--muted);
    font-size: 13px;
  }
  .more {
    font-family: var(--sans);
  }
  :global(.cd) .straffic a {
    color: var(--ink);
    text-decoration-color: var(--line-2);
  }
  :global(.cd) .straffic a:hover {
    text-decoration-color: var(--ember-text);
  }
  .tnum {
    font-variant-numeric: tabular-nums;
    white-space: nowrap;
  }
  .w-req {
    width: 104px;
  }
  .w-spark {
    width: 120px;
  }
  .w-now {
    width: 104px;
  }
  .w-err {
    width: 80px;
  }
  .w-p99 {
    width: 96px;
  }
  .w-be {
    width: 132px;
  }

  .more-btn {
    margin-left: -10px;
  }
  .foot {
    justify-content: space-between;
  }
  .unk {
    margin-left: auto;
  }
  .spark {
    display: block;
    margin: 0 auto;
  }
  .spark .a {
    fill: var(--ember-soft);
  }
  .spark .l {
    fill: none;
    stroke: var(--ember-text);
    stroke-width: 1.25;
    vector-effect: non-scaling-stroke;
  }
  /* Every column but the site sits centred under its heading; stacked on a phone, at the left. */
  .straffic .mid {
    text-align: center;
  }
  @container box (max-width: 640px) {
    .straffic .mid {
      text-align: left;
    }
  }
  .hs {
    display: inline-flex;
    justify-content: center;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .hs .g {
    width: 10px;
    height: 10px;
  }
</style>
