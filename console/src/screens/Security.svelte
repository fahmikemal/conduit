<script lang="ts">
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import Spark from "../components/Spark.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { count, relative, setting, span } from "../lib/format";
  import { status, summary } from "../lib/live.svelte";

  const s = status();
  const m = summary();
  const cs = $derived(s.data?.crowdsec ?? null);
  const failing = $derived(!!cs && (cs.failures_in_a_row > 0 || !!cs.last_error));
  const blocked = $derived((m.data?.blocked ?? []).filter((b) => b.count > 0).sort((a, b) => b.count - a.count));
  const blockedTotal = $derived((m.data?.blocked ?? []).reduce((n, b) => n + b.count, 0));
  const peak = $derived(Math.max(1, ...blocked.map((b) => b.count)));
  const covered = $derived(m.data?.covered_seconds ?? 0);
  const pulledAgo = $derived(cs?.last_pull ? (Date.now() - Date.parse(cs.last_pull)) / 1000 : null);
  const pluginsInUse = $derived(new Set((s.data?.sites ?? []).flatMap((x) => x.plugins)));
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Security</h1>
    {#if s.data}
      <div class="chips">
        {#if cs}
          <span class="chip"><span class="g {failing ? 'g-bad' : 'g-ok'}"></span>CrowdSec <b>{failing ? "failing" : "connected"}</b></span>
          <span class="chip">AppSec <b>{cs.appsec ? "on" : "off"}</b></span>
        {:else}
          <span class="chip">CrowdSec <b>off</b></span>
        {/if}
      </div>
    {/if}
  </div>
</div>

<section class="box" aria-label="Security summary">
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} rows={2}>
    {#snippet children()}
      <div class="figs">
        <div class="fig">
          <span class="xs muted">Active decisions</span>
          <b>{cs ? count(cs.decisions) : "—"}</b>
          <span class="xs muted">{cs ? "from CrowdSec" : "CrowdSec not configured"}</span>
        </div>
        <div class="fig">
          <span class="xs muted">Last pull</span>
          <b>{pulledAgo === null ? "—" : span(pulledAgo)}</b>
          {#if cs}<StateWord tone={failing ? "bad" : "ok"} word={failing ? `Failed × ${cs.failures_in_a_row}` : "OK"} color />{/if}
        </div>
        <div class="fig">
          <span class="xs muted">Blocked</span>
          <b>{m.data ? count(blockedTotal) : "—"} <small>/{span(covered || 60)}</small></b>
          <Spark values={(m.data?.points ?? []).map((p) => p.blocked)} hot label="Blocked requests per minute over the last hour" />
        </div>
        <div class="fig">
          <span class="xs muted">AppSec</span>
          <b>{cs?.appsec ? "On" : "Off"}</b>
          {#if cs?.appsec_settings}<span class="xs muted">fails {cs.appsec_settings.fails_open ? "open" : "closed"} · {cs.appsec_settings.timeout_ms} ms</span>{/if}
        </div>
      </div>
    {/snippet}
  </Loadable>
</section>

<div class="cols">
  <section class="box" aria-labelledby="h-by">
    <div class="box-h">
      <h2 id="h-by">Blocked by</h2>
      <span class="xs muted">last {span(covered || 60)}</span>
    </div>
    <Loadable data={m.data} error={m.error} loading={m.loading} retry={m.refresh} empty={blocked.length === 0} emptyText="Nothing blocked in this window">
      {#snippet children()}
        <div class="bars">
          {#each blocked as b (b.by)}
            <span class="id">{b.by}</span><Meter value={b.count} max={peak} tone="plain" /><span class="num">{count(b.count)}</span>
          {/each}
        </div>
      {/snippet}
    </Loadable>
  </section>

  <section class="box" aria-labelledby="h-cs">
    <div class="box-h">
      <h2 id="h-cs">CrowdSec</h2>
      {#if cs}<StateWord tone={failing ? "bad" : "ok"} word={failing ? "failing" : "connected"} color />{/if}
    </div>
    {#if cs}
      <div class="box-b">
        <dl class="kv">
          <dt>LAPI</dt><dd class="id">{cs.lapi_url}</dd>
          <dt>Pull</dt><dd>every {setting(cs.update_interval_seconds)}</dd>
          <dt>Failures</dt><dd>{cs.failures_in_a_row} in a row</dd>
          {#if cs.last_pull}<dt>Last success</dt><dd>{relative(cs.last_pull)}</dd>{/if}
          {#if cs.appsec_settings}
            <dt>AppSec</dt><dd class="id">{cs.appsec_settings.url}</dd>
            <dt>On timeout</dt><dd>{cs.appsec_settings.fails_open ? "allow" : "block"}</dd>
          {/if}
        </dl>
        {#if cs.last_error}
          <div class="notice n-bad" role="status"><div><span class="strong c-bad">Last pull failed</span><span class="id small wrap-any">{cs.last_error}</span></div></div>
        {/if}
      </div>
    {:else if s.data}
      <div class="box-b">
        <span class="small muted">Not configured. Sites with <span class="id">crowdsec</span> in their plugins need a top-level <span class="id">crowdsec:</span> section.</span>
        {#if pluginsInUse.size}
          <div class="chips">{#each [...pluginsInUse].sort() as p (p)}<span class="chip id">{p}</span>{/each}</div>
        {/if}
      </div>
    {/if}
  </section>
</div>
