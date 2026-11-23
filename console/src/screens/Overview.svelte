<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import RouteMap from "../components/RouteMap.svelte";
  import Segbar from "../components/Segbar.svelte";
  import Spark from "../components/Spark.svelte";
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

<section class="box" aria-label="Traffic, last 60 minutes">
  <Loadable data={m.data} error={m.error} loading={m.loading} retry={m.refresh} rows={2}>
    {#snippet children()}
      <div class="figs">
        <div class="fig">
          <span class="xs muted">Requests</span>
          <b>{cur ? count(cur.requests) : "—"} <small>/min</small></b>
          <Spark values={points.map((p) => p.requests)} label="Requests per minute over the last {points.length} minutes" />
        </div>
        <div class="fig">
          <span class="xs muted">Errors 5xx</span>
          <b>{errPct === null ? "—" : decimal(errPct)} <small>%</small></b>
          <Spark values={errSeries} hot={errHot} label="5xx error rate over the last {points.length} minutes" />
        </div>
        <div class="fig">
          <span class="xs muted">p99 latency</span>
          {#if cur?.p99_over && cur.p99_ms != null}
            <!-- Above the histogram's last bound only "more than" is known. -->
            <b>&gt; {count(Math.round(cur.p99_ms / 1000))} <small>s</small></b>
          {:else}
            <b>{cur?.p99_ms == null ? "—" : count(Math.round(cur.p99_ms))} <small>ms</small></b>
          {/if}
          <Spark values={points.map((p) => p.p99_ms)} label="p99 latency over the last {points.length} minutes" />
        </div>
        <div class="fig">
          <span class="xs muted">In flight</span>
          <b>{cur ? count(cur.in_flight) : "—"}</b>
          {#if cur?.streams_open}<span class="xs muted">plus {plural(cur.streams_open, "open stream")} (WebSocket, SSE)</span>{/if}
          <Spark values={points.map((p) => p.in_flight)} label="Requests in flight over the last {points.length} minutes" />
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
    <h2 id="h-map">Route map</h2>
    {#if health.total}
      <div class="chips"><Segbar backends={allBackends} label={healthLabel(health)} mode="meter" /><span class="xs muted nowrap">{healthCount(health)}</span></div>
    {/if}
  </div>
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={!s.data?.sites.length} emptyText="No sites configured">
    {#snippet children(st)}<RouteMap status={st} />{/snippet}
  </Loadable>
</section>
