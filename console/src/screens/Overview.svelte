<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import SiteTraffic from "../components/SiteTraffic.svelte";
  import Segbar from "../components/Segbar.svelte";
  import Trend from "../components/Trend.svelte";
  import { clock, count, decimal, plural, span } from "../lib/format";
  import { attention, healthCount, poolSummary, seenSince } from "../lib/health";
  import { config, status, summary } from "../lib/live.svelte";
  import { href } from "../lib/router.svelte";

  const s = status();
  const c = config();
  const m = summary();

  const items = $derived(attention(s.data, c.data));
  const since = $derived(seenSince(items));
  const health = $derived(poolSummary(s.data?.upstreams ?? []));
  const allBackends = $derived((s.data?.upstreams ?? []).flatMap((p) => p.backends));

  const points = $derived(m.data?.points ?? []);
  const cur = $derived(m.data?.current ?? null);
  const errPct = $derived(cur && cur.requests > 0 ? (cur.errors_5xx / cur.requests) * 100 : cur ? 0 : null);
  const errSeries = $derived(points.map((p) => (p.requests > 0 ? (p.errors_5xx / p.requests) * 100 : 0)));
  const errHot = $derived(errSeries.some((v) => v >= 1));
  const times = $derived(points.map((p) => p.at));

  // Context from the same window as the charts: average and peak, and for errors the count
  // behind the rate.
  const reqSeries = $derived(points.map((p) => p.requests));
  const p99Series = $derived(points.map((p) => p.p99_ms));
  const flightSeries = $derived(points.map((p) => p.in_flight));
  const mean = (xs: (number | null)[]) => {
    const n = xs.filter((x): x is number => x !== null);
    return n.length ? n.reduce((a, b) => a + b, 0) / n.length : null;
  };
  const peak = (xs: (number | null)[]) => {
    const n = xs.filter((x): x is number => x !== null);
    return n.length ? Math.max(...n) : null;
  };
  const reqTotal = $derived(points.reduce((a, p) => a + p.requests, 0));
  const errTotal = $derived(points.reduce((a, p) => a + p.errors_5xx, 0));
  const windowMin = $derived(Math.max(1, Math.round(((m.data?.covered_seconds ?? 0) || points.length * 60) / 60)));

  function ms(v: number): string {
    return v >= 1000 ? `${decimal(v / 1000)} s` : `${count(Math.round(v))} ms`;
  }

  const LEGEND = [
    { tone: "ok", word: "Healthy" },
    { tone: "bad", word: "Down" },
    { tone: "warn", word: "Ejected" },
    { tone: "off", word: "Not checked" },
  ] as const;

  function healthLabel(h: typeof health): string {
    const parts = [`${h.ok} healthy`];
    if (h.warn) parts.push(`${h.warn} ejected`);
    if (h.bad) parts.push(`${h.bad} down`);
    if (h.off) parts.push(`${h.off} not checked`);
    return `${h.total} backends: ${parts.join(", ")}`;
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Overview</h1>
    {#if s.data}
      <div class="chips">
        <span class="chip">v<b>{s.data.version}</b></span>
        <span class="chip">up <b>{span(s.data.uptime_seconds)}</b></span>
        {#if c.data?.revision != null}<span class="chip">rev <b>{c.data.revision}</b></span>{/if}
      </div>
    {/if}
  </div>
</div>

<section class="box" aria-label="Traffic, last {windowMin} minutes">
  <Loadable data={m.data} error={m.error} loading={m.loading} retry={m.refresh} rows={2}>
    {#snippet children()}
      <div class="figs kpi">
        <div class="fig">
          <span class="lbl">Requests</span>
          <b>{cur ? count(cur.requests) : "—"} <small>/ min</small></b>
          <span class="ctx">{#if reqSeries.length}avg {count(Math.round(mean(reqSeries) ?? 0))} · peak {count(peak(reqSeries) ?? 0)}{/if}</span>
          <Trend values={reqSeries} {times} format={(v) => `${count(v)} / min`} label="Requests per minute, last {windowMin} minutes" />
        </div>
        <div class="fig">
          <span class="lbl">5xx errors</span>
          <b>{errPct === null ? "—" : decimal(errPct)} <small>%</small></b>
          <span class="ctx" class:bad={errTotal > 0}>{#if points.length}{count(errTotal)} of {count(reqTotal)} requests{/if}</span>
          <Trend values={errSeries} {times} floor={1} bad={errHot} format={(v) => `${decimal(v)} %`} label="5xx error rate, last {windowMin} minutes" />
        </div>
        <div class="fig">
          <span class="lbl">p99 latency</span>
          {#if cur?.p99_over && cur.p99_ms != null}
            <!-- Above the histogram's last bound only "more than" is known. -->
            <b>&gt; {count(Math.round(cur.p99_ms / 1000))} <small>s</small></b>
          {:else}
            <b>{cur?.p99_ms == null ? "—" : count(Math.round(cur.p99_ms))} <small>ms</small></b>
          {/if}
          <span class="ctx">{#if peak(p99Series) !== null}avg {ms(mean(p99Series) ?? 0)} · peak {ms(peak(p99Series) ?? 0)}{/if}</span>
          <Trend values={p99Series} {times} format={ms} label="p99 latency, last {windowMin} minutes" />
        </div>
        <div class="fig">
          <span class="lbl">In flight</span>
          <b>{cur ? count(cur.in_flight) : "—"}</b>
          <span class="ctx"
            >{#if flightSeries.length}peak {count(peak(flightSeries) ?? 0)}{/if}{#if cur?.streams_open}<span title="WebSocket and Server-Sent Events, not counted in flight">
                · {plural(cur.streams_open, "open stream")}</span
              >{/if}</span
          >
          <Trend values={flightSeries} {times} format={(v) => `${count(v)} in flight`} label="Requests in flight, last {windowMin} minutes" />
        </div>
      </div>
    {/snippet}
  </Loadable>
</section>

<section class="box" aria-labelledby="h-attn">
  <div class="box-h">
    <h2 id="h-attn">Needs attention</h2>
    {#if items.length}<span class="tag t-bad">{items.length}</span>{:else if s.data}<span class="tag t-ok">All clear</span>{/if}
  </div>
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={items.length === 0} emptyText="Every backend, certificate and reload is fine" rows={2}>
    {#snippet children()}
      {#each items as a (a.key)}
        <a class="arow" href={href(a.to)}>
          <span class="g g-{a.tone}"></span>
          <span class="arow-t"><span class="id strong">{a.object}</span><span class="xs muted">{a.reason}</span></span>
          <span class="xs muted nowrap" title="First seen by this console">{clock(new Date(since.get(a.key) ?? Date.now()))}</span>
          <Icon name="chevron" />
        </a>
      {/each}
    {/snippet}
  </Loadable>
</section>

<section class="box" aria-labelledby="h-map">
  <div class="box-h">
    <div class="h-with"><h2 id="h-map">Traffic per site</h2><span class="xs muted">last {windowMin} min</span></div>
    {#if health.total}
      <div class="map-meta">
        <!-- Backend health in the table is a shape alone; this says what each shape means. -->
        <ul class="legend" aria-label="Health legend">
          {#each LEGEND as l (l.tone)}<li><span class="g g-{l.tone}" aria-hidden="true"></span>{l.word}</li>{/each}
        </ul>
        <div class="chips"><Segbar backends={allBackends} label={healthLabel(health)} mode="meter" /><span class="xs muted nowrap">{healthCount(health)}</span></div>
      </div>
    {/if}
  </div>
  <Loadable data={m.data} error={m.error} loading={m.loading} retry={m.refresh} empty={!m.data?.sites?.length} emptyText="No traffic measured yet">
    {#snippet children(sum)}<SiteTraffic traffic={sum.sites ?? []} status={s.data} />{/snippet}
  </Loadable>
</section>

<style>
  .h-with {
    display: flex;
    align-items: baseline;
    gap: 10px;
  }
  .map-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: 8px 20px;
  }
  .legend {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 16px;
    margin: 0;
    padding: 0;
    list-style: none;
    color: var(--muted);
    font-size: 13px;
  }
  .legend li {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    white-space: nowrap;
  }
  .legend .g {
    width: 11px;
    height: 11px;
  }
  /* A hairline between what the shapes mean and how many backends are in each state. */
  .legend + .chips {
    padding-left: 20px;
    border-left: 1px solid var(--line);
  }
  @container box (max-width: 640px) {
    .map-meta {
      justify-content: flex-start;
    }
    .legend + .chips {
      padding-left: 0;
      border-left: 0;
    }
  }
</style>
