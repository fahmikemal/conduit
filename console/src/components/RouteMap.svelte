<script lang="ts">
  // The console's signature: sites (with their host names) → upstream → backend, one row per
  // backend, joined by short lanes. It draws only what /status reports.
  import { backendState, balanceLabel, protocolLabel } from "../lib/health";
  import { plural } from "../lib/format";
  import { href } from "../lib/router.svelte";
  import type { Pool, Status } from "../lib/types";

  let { status }: { status: Status } = $props();

  interface Group {
    key: string;
    pool: Pool | null;
    files: string | null;
    sites: { id: string; hosts: string[] }[];
  }

  const grouped = $derived.by(() => {
    const pools = new Map(status.upstreams.map((p) => [p.name, p]));
    const byKey = new Map<string, Group>();
    for (const site of status.sites) {
      const key = site.upstream ? `u:${site.upstream}` : site.files ? `f:${site.files}` : `n:${site.id}`;
      let g = byKey.get(key);
      if (!g) {
        g = { key, pool: site.upstream ? (pools.get(site.upstream) ?? null) : null, files: site.upstream ? null : site.files, sites: [] };
        byKey.set(key, g);
      }
      g.sites.push({ id: site.id, hosts: site.hosts });
    }
    return [...byKey.values()];
  });

  // One row per backend: each shows the sites and upstream it serves. Static files, no
  // target and an upstream without backends are one row each.
  const rows = $derived(
    grouped.flatMap((g) =>
      g.pool?.backends.length ? g.pool.backends.map((b) => ({ ...g, key: `${g.key}|${b.address}`, pool: { ...(g.pool as Pool), backends: [b] } })) : [g],
    ),
  );

  function target(g: Group): string {
    const b = g.pool?.backends[0];
    return g.pool ? `upstream ${g.pool.name}${b ? `, backend ${b.address}` : ""}` : g.files ? "static files" : "no target";
  }
</script>

<div class="map">
  <div class="mh">
    <span>Sites and host names</span>
    <span class="z2">Upstream</span>
    <span class="z3 brow"><span>Backend</span><span class="num">In flight</span><span class="proto">Protocol</span><span class="hc">Health</span></span>
  </div>
  <ul class="groups">
    {#each rows as g (g.key)}
      <li class="grp" aria-label="{plural(g.sites.length, 'site')} to {target(g)}">
        <ul class="z1 fan">
          {#each g.sites as s (s.id)}
            <li class="site">
              <span class="who">
                <a class="id strong" href={href("sites", { s: s.id })}>{s.id}</a>
                {#if s.hosts.length}
                  <span class="hosts">{#each s.hosts as h (h)}<span class="host">{h}</span>{/each}</span>
                {:else}<span class="hosts none">no host name</span>{/if}
              </span>
              <span class="lead" aria-hidden="true"></span>
            </li>
          {/each}
        </ul>

        <div class="z2 hub" class:empty={!g.pool && !g.files}>
          <span class="arrow" aria-hidden="true"></span>
          <span class="who">
            {#if g.pool}
              <a class="id strong" href={href("upstreams", { p: g.pool.name })}>{g.pool.name}</a>
              <span class="xs muted">{balanceLabel(g.pool)}</span>
            {:else if g.files}
              <span class="strong files">Static files</span>
              <span class="xs muted">served from disk</span>
            {:else}
              <span class="muted">No target</span>
            {/if}
          </span>
          {#if g.pool?.backends.length || g.files}<span class="lead" aria-hidden="true"></span>{/if}
        </div>

        <div class="z3">
          {#if g.pool}
            {#if g.pool.backends.length}
              <ul class="fan out">
                {#each g.pool.backends as b (b.address)}
                  {@const st = backendState(b)}
                  <li class="brow be" class:down={st.tone === "bad"}>
                    <span class="id addr">{b.address}</span>
                    <span class="num small" class:muted={!b.in_flight}><span class="vh">In flight </span>{b.in_flight}</span>
                    <span class="proto xs muted">{#if st.tone === "bad"}<span aria-label="protocol unknown">–</span>{:else}{protocolLabel(b)}{/if}</span>
                    <span class="health" title={st.word}><span class="g g-{st.tone}" aria-hidden="true"></span><span class="vh">{st.word}</span></span>
                  </li>
                {/each}
              </ul>
            {:else}
              <p class="note">No backends in this upstream</p>
            {/if}
          {:else if g.files}
            <ul class="fan out"><li class="be path"><span class="id">{g.files}</span></li></ul>
          {:else}
            <p class="note">This site has no upstream or files</p>
          {/if}
        </div>
      </li>
    {/each}
  </ul>
</div>

<style>
  /* Stacked by default: sites, then the upstream, then its backends, indented under it.
     From 940px of box width, one row per upstream in three aligned columns (subgrid). */
  .map {
    --lane: var(--line-2);
    --gut: 36px;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .mh {
    display: none;
  }
  .health {
    display: inline-flex;
    justify-content: center;
    align-items: center;
    width: 24px;
    height: 24px;
  }
  .health .g {
    width: 11px;
    height: 11px;
  }
  .hc {
    text-align: center;
  }
  /* Column names are bold. */
  .mh {
    color: var(--ink);
    font-weight: 600;
  }
  .grp {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 12px var(--pad);
    border-top: 1px solid var(--line);
  }
  .groups > .grp:first-child {
    border-top: 0;
  }
  .who {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .who > * {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .site {
    display: flex;
    align-items: center;
    min-height: 44px;
    padding: 4px 0;
  }
  .hosts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 12px;
    color: var(--muted);
    font-family: var(--mono);
    font-size: 13px;
    white-space: normal;
  }
  .hosts.none {
    font-family: inherit;
  }
  .host {
    white-space: nowrap;
  }
  .lead {
    display: none;
  }
  .files {
    font-size: 14px;
  }
  :global(.cd) .grp a {
    color: var(--ink);
    text-decoration-color: var(--line-2);
  }
  :global(.cd) .grp a:hover {
    text-decoration-color: var(--ember-text);
  }

  /* The upstream, under the sites it serves, with an elbow lane into it. */
  .hub {
    position: relative;
    display: flex;
    align-items: center;
    min-height: 40px;
    padding-left: var(--gut);
  }
  .hub::before {
    content: "";
    position: absolute;
    left: 6px;
    top: -4px;
    width: 14px;
    height: calc(50% + 2px);
    border-left: 1px solid var(--lane);
    border-bottom: 1px solid var(--lane);
    border-bottom-left-radius: 6px;
  }
  .arrow {
    position: absolute;
    left: 14px;
    top: calc(50% - 3.5px);
    width: 7px;
    height: 7px;
    border-top: 1.5px solid var(--muted);
    border-right: 1.5px solid var(--muted);
    transform: rotate(45deg);
  }

  /* Backends fan out from a bus on their left. Every horizontal lane is a 1px line centred
     the same way (top at 50% - 0.5px, like the flex-centred leads), so the segments of one
     row meet without a half-pixel step. */
  .z3 {
    padding-left: var(--gut);
  }
  .fan.out {
    position: relative;
  }
  .be {
    position: relative;
    min-height: 40px;
    padding-left: 22px;
  }
  .be::before {
    content: "";
    position: absolute;
    left: 0;
    top: calc(50% - 0.5px);
    width: 14px;
    border-top: 1px solid var(--lane);
  }
  .be::after {
    content: "";
    position: absolute;
    left: 0;
    top: 0;
    bottom: 0;
    border-left: 1px solid var(--lane);
  }
  .be:first-child::after {
    top: 50%;
  }
  .be:last-child::after {
    bottom: 50%;
  }
  .be:only-child::after {
    display: none;
  }
  .brow {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 24px;
    align-items: center;
    gap: 12px;
  }
  .brow > .num {
    display: none;
  }
  .be .addr {
    font-size: 13px;
  }
  .be .health {
    justify-self: center;
  }
  .addr {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .proto {
    display: none;
  }
  .path {
    display: flex;
    align-items: center;
  }
  .path .id {
    overflow-wrap: anywhere;
  }
  .note {
    display: flex;
    align-items: center;
    min-height: 40px;
    margin: 0;
    color: var(--muted);
    font-size: 13px;
  }

  @container box (min-width: 600px) {
    .brow {
      grid-template-columns: minmax(8.5rem, 1fr) 72px 88px 56px;
    }
    .brow > .num,
    .proto {
      display: block;
    }
    .be .addr {
      font-size: 14px;
    }
  }

  @container box (min-width: 940px) {
    .map {
      display: grid;
      grid-template-columns: fit-content(24rem) fit-content(17rem) minmax(25rem, 1fr);
    }
    .mh,
    .groups,
    .grp {
      display: grid;
      grid-column: 1 / -1;
      grid-template-columns: subgrid;
    }
    .mh {
      align-items: center;
      padding: 10px var(--pad);
      border-bottom: 1px solid var(--line);
      font-size: 13px;
    }
    .mh .z2 {
      padding-left: var(--gut);
    }
    .mh .z3 {
      padding-left: 22px;
    }
    .grp {
      align-items: center;
      gap: 0;
      padding: 8px var(--pad);
    }

    /* Sites: each one's lane runs to a bus on the column's right edge. */
    .z1 {
      position: relative;
    }
    .site {
      position: relative;
      gap: 12px;
      padding-right: 0;
    }
    .lead {
      display: block;
      flex: 1 1 24px;
      min-width: 24px;
      border-top: 1px solid var(--lane);
    }
    .site::after {
      content: "";
      position: absolute;
      right: 0;
      top: 0;
      bottom: 0;
      border-right: 1px solid var(--lane);
    }
    .site:first-child::after {
      top: 50%;
    }
    .site:last-child::after {
      bottom: 50%;
    }
    .site:only-child::after {
      display: none;
    }

    /* The upstream: a lane in from the bus, an arrow, its name, a lane out. */
    .hub {
      gap: 12px;
    }
    .hub::before {
      left: 0;
      top: calc(50% - 0.5px);
      width: calc(var(--gut) - 6px);
      height: 0;
      border-left: 0;
      border-radius: 0;
      border-top: 1px solid var(--lane);
      border-bottom: 0;
    }
    .arrow {
      left: calc(var(--gut) - 14px);
    }
    .hub .lead {
      align-self: center;
    }
    .hub.empty::before,
    .hub.empty .arrow {
      opacity: 0.5;
    }
    .z3 {
      padding-left: 0;
    }
    .note {
      padding-left: 22px;
    }
  }
</style>
