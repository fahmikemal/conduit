<script lang="ts">
  // The console's signature: host names → site → upstream → backends, joined by lanes.
  // It draws only what /status reports.
  import StateWord from "./StateWord.svelte";
  import { backendState, balanceLabel, protocolLabel } from "../lib/health";
  import { href } from "../lib/router.svelte";
  import type { Pool, Status } from "../lib/types";

  let { status }: { status: Status } = $props();

  interface Group {
    key: string;
    pool: Pool | null;
    files: string | null;
    rows: { host: string | null; site: string }[];
  }

  const groups = $derived.by(() => {
    const pools = new Map(status.upstreams.map((p) => [p.name, p]));
    const byKey = new Map<string, Group>();
    for (const site of status.sites) {
      const key = site.upstream ? `u:${site.upstream}` : site.files ? `f:${site.files}` : `n:${site.id}`;
      let g = byKey.get(key);
      if (!g) {
        g = { key, pool: site.upstream ? (pools.get(site.upstream) ?? null) : null, files: site.upstream ? null : site.files, rows: [] };
        byKey.set(key, g);
      }
      if (site.hosts.length) for (const host of site.hosts) g.rows.push({ host, site: site.id });
      else g.rows.push({ host: null, site: site.id });
    }
    return [...byKey.values()];
  });
</script>

<div class="rm-head" aria-hidden="true">
  <div class="rm-2"><span>Host</span><span>Site</span></div>
  <span class="pl">Upstream</span>
  <div class="rm-b pl"><span>Backend</span><span>Health</span><span class="num">In flight</span><span class="proto">Protocol</span></div>
</div>
{#each groups as g (g.key)}
  <div class="rm-g">
    <div class="rm-col">
      {#each g.rows as r, i (i)}
        <div class="rm-2">
          <div class="lane">{#if r.host}<span class="id">{r.host}</span>{:else}<span class="xs muted">no host name</span>{/if}</div>
          <div class="lane"><a class="id strong" href={href("sites", { s: r.site })}>{r.site}</a></div>
        </div>
      {/each}
    </div>
    <div class="rm-col rm-bus">
      <div class="lane">
        <span class="rm-pool">
          {#if g.pool}
            <a class="id strong" href={href("upstreams") + "#" + encodeURIComponent(g.pool.name)}>{g.pool.name}</a><span class="xs muted">{balanceLabel(g.pool)}</span>
          {:else if g.files}
            <span class="id strong" title={g.files}>{g.files}</span><span class="xs muted">files</span>
          {:else}
            <span class="xs muted">no target</span>
          {/if}
        </span>
      </div>
    </div>
    <div class="rm-col rm-bus">
      {#if g.pool}
        {#each g.pool.backends as b (b.address)}
          {@const st = backendState(b)}
          <div class="rm-b">
            <span class="id">{b.address}</span><StateWord tone={st.tone} word={st.word} /><span class="small muted num">{b.in_flight}</span><span class="xs muted proto">{st.tone === "bad" ? "none" : protocolLabel(b)}</span>
          </div>
        {:else}
          <div class="xs muted rm-note">No backends</div>
        {/each}
      {:else}
        <div class="xs muted rm-note">{g.files ? "Served from disk" : "Nothing to route to"}</div>
      {/if}
    </div>
  </div>
{/each}
