<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Loadable from "../components/Loadable.svelte";
  import { purge } from "../lib/actions";
  import { bytes, setting } from "../lib/format";
  import { certLabel } from "../lib/health";
  import { status } from "../lib/live.svelte";
  import { href, route, setQuery } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import type { SiteStatus } from "../lib/types";
  import { rowPick } from "../lib/rowpick";

  const s = status();
  const filter = $derived(route.query.get("q") ?? "");
  const sites = $derived.by(() => {
    const all = s.data?.sites ?? [];
    const q = filter.trim().toLowerCase();
    if (!q) return all;
    return all.filter((x) => x.id.toLowerCase().includes(q) || x.hosts.some((h) => h.includes(q)) || (x.upstream ?? "").toLowerCase().includes(q));
  });
  const hostCount = $derived((s.data?.sites ?? []).reduce((n, x) => n + x.hosts.length, 0));
  const selectedId = $derived(route.query.get("s") ?? sites[0]?.id ?? null);
  const selected = $derived(s.data?.sites.find((x) => x.id === selectedId) ?? null);
  const cert = $derived(selected?.certificate ? s.data?.certificates.find((c) => c.name === selected.certificate) : undefined);
  const certName = $derived(selected?.certificate ? certLabel(selected.certificate) : null);

  function options(x: SiteStatus): string[] {
    const o: string[] = [];
    if (x.cache) o.push("Cache");
    if (x.mtls) o.push("mTLS");
    if (x.files && !x.upstream) o.push("Files");
    return o;
  }

  function select(id: string): void {
    setQuery("s", id);
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Sites</h1>
    {#if s.data}
      <div class="chips"><span class="chip"><b>{s.data.sites.length}</b> sites</span><span class="chip"><b>{hostCount}</b> hosts</span></div>
    {/if}
  </div>
  <div class="acts">
    <input class="in search" type="search" aria-label="Filter sites" placeholder="Filter" value={filter} oninput={(e) => setQuery("q", e.currentTarget.value)} />
    {#if isAdmin()}<a class="btn pri" href={href("configuration/form", { section: "site" })}><Icon name="plus" />Add site</a>{/if}
  </div>
</div>

<div class="cols">
  <section class="box" aria-label="All sites">
    <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={sites.length === 0} emptyText={filter ? `No site matches “${filter}”` : "No sites configured"}>
      {#snippet children()}
        <table class="tbl">
          <thead>
            <tr><th scope="col">Site</th><th scope="col">Hosts</th><th scope="col">Target</th><th scope="col">Plugins</th><th scope="col">Options</th></tr>
          </thead>
          <tbody use:rowPick>
            {#each sites as x (x.id)}
              <tr class:sel={x.id === selectedId}>
                <td><button type="button" class="rowbtn" aria-pressed={x.id === selectedId} onclick={() => select(x.id)}>{x.id}</button></td>
                <td class="id c1">{#each x.hosts as h, i (h)}{#if i}<br />{/if}{h}{:else}<span class="muted">none</span>{/each}</td>
                <td class="c2"><span class="id clip" title={x.upstream ?? x.files ?? undefined}>{x.upstream ?? x.files ?? "none"}</span></td>
                <td class="hide-s" class:muted={x.plugins.length === 0}>{x.plugins.length}</td>
                <td class="st">{#each options(x) as o (o)}<span class="tag t-mute">{o}</span> {/each}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/snippet}
    </Loadable>
  </section>

  {#if selected}
    <section class="box" aria-labelledby="h-site">
      <div class="box-h">
        <h2 id="h-site" class="id">{selected.id}</h2>
        <span class="chip">{selected.upstream ? "pool" : selected.files ? "files" : "no target"}</span>
      </div>
      <div class="box-b">
        <dl class="kv">
          <dt>Hosts</dt>
          <dd class="id">{#each selected.hosts as h, i (h)}{#if i}<br />{/if}{h}{:else}<span class="muted">none</span>{/each}</dd>
          <dt>Target</dt>
          <dd>
            {#if selected.upstream}<a class="id" href={href("upstreams") + "#" + encodeURIComponent(selected.upstream)}>{selected.upstream}</a>
            {:else if selected.files}<span class="id wrap-any">{selected.files}</span>
            {:else}<span class="muted">none</span>{/if}
          </dd>
          <dt>Certificate</dt>
          <dd>
            {#if certName}<a class="id" href={href("certificates", { c: certName })}>{certName}</a>
              {#if cert}{" "}<span class="xs muted">{cert.expires_in_days} d</span>{/if}
            {:else}<span class="muted">none</span>{/if}
          </dd>
          <dt>HTTPS</dt>
          <dd>{selected.force_https ? "Forced" : "Optional"}{selected.hsts ? " · HSTS" : ""}{selected.mtls ? ` · client certificate ${selected.mtls}` : ""}</dd>
          <dt>Body limit</dt>
          <dd>{selected.max_body == null ? "none" : bytes(selected.max_body)}</dd>
          <dt>Timeout</dt>
          <dd>{setting(selected.read_timeout_seconds)} <span class="xs muted">· connect {setting(selected.connect_timeout_seconds)}</span></dd>
          {#if selected.cache_settings}
            <dt>Cache</dt>
            <dd>
              {selected.cache_settings.default_ttl_seconds == null ? "TTL from upstream" : `TTL ${setting(selected.cache_settings.default_ttl_seconds)}`}{selected.cache_settings.stale_if_error_seconds
                ? ` · stale ${setting(selected.cache_settings.stale_if_error_seconds)}`
                : ""}{selected.cache_settings.match ? " · some requests" : ""}
            </dd>
          {/if}
        </dl>
        <div class="vstack">
          <h3>Plugins, in order</h3>
          {#if selected.plugins.length}
            <div class="chips">
              {#each selected.plugins as p, i (i)}<span class="chip n"><i>{i + 1}</i>{p}</span>{/each}
            </div>
          {:else}
            <span class="small muted">None</span>
          {/if}
        </div>
      </div>
      {#if isAdmin()}
        <div class="box-f">
          <a class="btn" href={href("configuration/form", { section: "site", id: selected.id })}>Edit</a>
          <a class="btn quiet" href={href("configuration/edit", { find: `id: ${selected.id}` })}>Edit as YAML</a>
          {#if selected.cache}
            {@const id = selected.id}
            <Confirm label="Purge cache" confirm="Purge {id}" run={() => purge(id)} />
          {/if}
        </div>
      {/if}
    </section>
  {/if}
</div>
