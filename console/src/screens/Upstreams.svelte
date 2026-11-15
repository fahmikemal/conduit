<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import Segbar from "../components/Segbar.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { count, plural, setting, span } from "../lib/format";
  import { backendState, balanceLabel, checkLabel, healthCount, poolSummary, protocolLabel } from "../lib/health";
  import { status } from "../lib/live.svelte";
  import { href } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import type { Pool } from "../lib/types";

  const s = status();
  const pools = $derived(s.data?.upstreams ?? []);
  const total = $derived(poolSummary(pools));

  // Arriving from the route map: bring the pool into view once it is drawn.
  let scrolled = false;
  $effect(() => {
    if (scrolled || !pools.length || !location.hash) return;
    scrolled = true;
    const id = "p-" + decodeURIComponent(location.hash.slice(1));
    queueMicrotask(() => document.getElementById(id)?.closest("section")?.scrollIntoView({ block: "start" }));
  });

  function poolTag(p: Pool): { cls: string; text: string } | null {
    const t = poolSummary([p]);
    if (t.bad) return { cls: "t-bad", text: `${t.bad} down` };
    if (t.warn) return { cls: "t-warn", text: `${t.warn} ejected` };
    return null;
  }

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
  {#if isAdmin()}<a class="btn pri" href={href("configuration/form", { section: "upstream" })}><Icon name="plus" />Add pool</a>{/if}
</div>

<Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={pools.length === 0} emptyText="No upstream pools configured">
  {#snippet children()}
    <div class="stack">
      {#each pools as p (p.name)}
        {@const tag = poolTag(p)}
        {@const peak = Math.max(1, ...p.backends.map((b) => b.in_flight))}
        {@const check = checkLabel(p)}
        <section class="box" aria-labelledby="p-{p.name}">
          <div class="box-h">
            <div class="chips">
              <h2 id="p-{p.name}" class="id">{p.name}</h2>
              <Segbar backends={p.backends} label={segLabel(p)} />
              {#if tag}<span class="tag {tag.cls}">{tag.text}</span>{/if}
            </div>
            <div class="chips">
              <span class="chip">{balanceLabel(p)}</span>
              {#if check}<span class="chip">{check}</span>{:else if p.backends.length}<span class="chip">no health check</span>{/if}
              {#if p.passive}<span class="chip">eject {setting(p.passive.eject_seconds)}</span>{/if}
              {#if p.retries}<span class="chip">{p.retries} {p.retries === 1 ? "retry" : "retries"}</span>{/if}
              {#if isAdmin() && !p.name.includes("/")}<a class="btn sm" href={href("configuration/form", { section: "upstream", id: p.name })} aria-label="Edit {p.name}">Edit</a>{/if}
            </div>
          </div>
          {#if p.backends.length}
            <table class="tbl">
              <thead>
                <tr><th scope="col">Backend</th><th scope="col">Health</th><th scope="col">In flight</th><th scope="col" class="num">Weight</th><th scope="col">Protocol</th><th scope="col">Failures</th></tr>
              </thead>
              <tbody>
                {#each p.backends as b (b.address)}
                  {@const st = backendState(b)}
                  <tr>
                    <td class="id" class:strong={st.tone === "bad" || st.tone === "warn"}>{b.address}</td>
                    <td class="st"><StateWord tone={st.tone} word={st.word} /></td>
                    <td class="c1"><span class="cellbar"><span>{b.in_flight}</span><Meter value={b.in_flight} max={peak} /></span></td>
                    <td class="num hide-s">{b.weight}</td>
                    <td class="small c2" class:muted={st.tone === "bad"}>{st.tone === "bad" ? "none" : protocolLabel(b)}</td>
                    {#if st.tone === "warn" && b.ejected_ms > 0}
                      <td class="small" data-l="Returns">in {span(b.ejected_ms / 1000)}</td>
                    {:else}
                      <td class="small muted hide-s">{count(b.failures)} of {count(b.requests)}</td>
                    {/if}
                  </tr>
                  {#if st.tone === "bad"}
                    <tr class="flat">
                      <td class="note" colspan="6">
                        <span class="strong c-bad">Failing health checks</span>{#if p.health_check}{` · ${check}, timeout ${setting(p.health_check.timeout_seconds)}`}{/if}{#if b.failures}{` · ${plural(b.failures, "failed request")}`}{/if}
                      </td>
                    </tr>
                  {/if}
                {/each}
              </tbody>
            </table>
          {:else}
            <div class="state"><span class="small muted">No backends resolved</span></div>
          {/if}
        </section>
      {/each}
    </div>
  {/snippet}
</Loadable>
