<script lang="ts">
  import Pager from "../components/Pager.svelte";
  import { paged, pageSize } from "../lib/paging.svelte";
  import Icon from "../components/Icon.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Search from "../components/Search.svelte";
  import Sheet from "../components/Sheet.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { purge } from "../lib/actions";
  import { bytes, setting } from "../lib/format";
  import { certLabel, EXPIRING_DAYS, poolHealth, type Tone } from "../lib/health";
  import { status } from "../lib/live.svelte";
  import { href, route, setQuery } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import type { Certificate, Pool, SiteStatus } from "../lib/types";
  import { rowPick } from "../lib/rowpick";

  const s = status();

  interface Row {
    site: SiteStatus;
    pool: Pool | null;
    /** A pool of its own (`site:<id>`), shown by its backends; a named pool by its name. */
    inline: boolean;
    health: { tone: Tone; word: string };
    cert: Certificate | null;
    certName: string | null;
    certTone: Tone;
  }

  const rows = $derived.by((): Row[] => {
    if (!s.data) return [];
    const pools = new Map(s.data.upstreams.map((p) => [p.name, p]));
    const certs = new Map(s.data.certificates.map((c) => [c.name, c]));
    return s.data.sites.map((site) => {
      const pool = site.upstream ? (pools.get(site.upstream) ?? null) : null;
      const cert = site.certificate ? (certs.get(site.certificate) ?? null) : null;
      const certTone: Tone = !cert ? "off" : cert.expires_in_days < 0 ? "bad" : cert.expires_in_days <= EXPIRING_DAYS ? "warn" : "ok";
      const health = pool ? poolHealth(pool) : site.files ? { tone: "ok" as Tone, word: "Files" } : { tone: "off" as Tone, word: "No target" };
      return { site, pool, inline: !!site.upstream?.startsWith("site:"), health, cert, certName: site.certificate ? certLabel(site.certificate) : null, certTone };
    });
  });

  const filter = $derived((route.query.get("q") ?? "").trim().toLowerCase());
  const shown = $derived(
    filter
      ? rows.filter(
          (r) =>
            r.site.id.toLowerCase().includes(filter) ||
            r.site.hosts.some((h) => h.toLowerCase().includes(filter)) ||
            (r.site.upstream ?? "").toLowerCase().includes(filter) ||
            (r.pool?.backends ?? []).some((b) => b.address.includes(filter)) ||
            (r.certName ?? "").toLowerCase().includes(filter) ||
            r.site.plugins.some((p) => p.toLowerCase().includes(filter)),
        )
      : rows,
  );
  // A page of the list; a new search starts again on the first page.
  let page = $state(1);
  const pg = $derived(paged(shown, page, pageSize.n));
  $effect(() => {
    void filter;
    page = 1;
  });
  const hostCount = $derived(rows.reduce((n, r) => n + r.site.hosts.length, 0));
  const problems = $derived(rows.filter((r) => r.health.tone === "bad" || r.health.tone === "warn" || r.certTone === "bad" || r.certTone === "warn").length);

  const selectedId = $derived(route.query.get("s"));
  const sel = $derived(rows.find((r) => r.site.id === selectedId) ?? null);

  function options(x: SiteStatus): string[] {
    const o: string[] = [];
    if (x.force_https) o.push("HTTPS");
    if (x.cache) o.push("Cache");
    if (x.mtls) o.push("mTLS");
    return o;
  }
  const extraHosts = (r: Row) => r.site.hosts.filter((h) => h !== r.site.id);
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Sites</h1>
    {#if s.data}
      <div class="chips">
        <span class="chip"><b>{rows.length}</b> sites</span><span class="chip"><b>{hostCount}</b> hosts</span>
        {#if problems}<span class="chip"><b>{problems}</b> need attention</span>{/if}
      </div>
    {/if}
  </div>
  <div class="acts">
    <Search label="Search sites" placeholder="Search sites" />
    {#if isAdmin()}<a class="btn pri" href={href("configuration/form", { section: "site" })}><Icon name="plus" />Add site</a>{/if}
  </div>
</div>

<section class="box" aria-label="All sites">
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={shown.length === 0} emptyText={filter ? `No site matches “${filter}”` : "No sites configured"}>
    {#snippet children()}
      <table class="tbl list">
        <thead>
          <tr><th scope="col">Site</th><th scope="col">Backend</th><th scope="col">Health</th><th scope="col">Certificate</th><th scope="col">Options</th></tr>
        </thead>
        <tbody use:rowPick>
          {#each pg.rows as r (r.site.id)}
            {@const more = extraHosts(r)}
            <tr class:sel={r.site.id === selectedId}>
              <td>
                <button type="button" class="rowbtn" data-name={r.site.id} aria-haspopup="dialog" onclick={() => setQuery("s", r.site.id)}>{r.site.id}</button>
                {#if more.length}<span class="sub id">{more[0]}{#if more.length > 1}{" "}+{more.length - 1}{/if}</span>{/if}
              </td>
              <td class="c1">
                {#if r.pool && r.pool.backends.length}
                  <span class="id">{r.pool.backends[0]?.address}</span>{#if r.pool.backends.length > 1}{" "}<span class="xs muted">+{r.pool.backends.length - 1}</span>{/if}
                  {#if !r.inline}<span class="sub">pool <span class="id">{r.pool.name}</span></span>{/if}
                {:else if r.site.files}<span class="id clip" title={r.site.files}>{r.site.files}</span>
                {:else}<span class="muted">none</span>{/if}
              </td>
              <td class="st"><StateWord tone={r.health.tone} word={r.health.word} /></td>
              <td class="c2">
                {#if r.certName}
                  <span class="id">{r.certName}</span>{#if r.cert}{" "}<span class="xs" class:muted={r.certTone === "ok"} class:c-warn={r.certTone === "warn"} class:c-bad={r.certTone === "bad"}>{r.cert.expires_in_days} d</span>{/if}
                {:else}<span class="muted small">HTTP only</span>{/if}
              </td>
              <td class="hide-s">{#each options(r.site) as o (o)}<span class="tag t-mute">{o}</span>{" "}{/each}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      <Pager bind:page total={shown.length} noun="sites" />
    {/snippet}
  </Loadable>
</section>

<Sheet name={sel?.site.id ?? null} headingId="h-site" onclose={() => setQuery("s", "")}>
  {#snippet head()}
    {#if sel}
      <h2 id="h-site" class="id" tabindex="-1">{sel.site.id}</h2>
      <StateWord tone={sel.health.tone} word={sel.health.word} color />
    {/if}
  {/snippet}
  {#snippet children()}
    {#if sel}
      {@const x = sel.site}
      <dl class="kv">
        <dt>Hosts</dt>
        <dd class="id">{#each x.hosts as h, i (h)}{#if i}<br />{/if}{h}{:else}<span class="muted">none</span>{/each}</dd>
        <dt>Target</dt>
        <dd>
          {#if sel.pool}
            <a class="id" href={href("upstreams", { p: sel.pool.name })}>{sel.pool.name}</a>
            {#each sel.pool.backends as b (b.address)}<br /><span class="id small">{b.address}</span>{/each}
          {:else if x.files}<span class="id wrap-any">{x.files}</span>
          {:else}<span class="muted">none</span>{/if}
        </dd>
        <dt>Certificate</dt>
        <dd>
          {#if sel.certName}<a class="id" href={href("certificates", { c: sel.certName })}>{sel.certName}</a>
            {#if sel.cert}{" "}<span class="xs muted">{sel.cert.expires_in_days} d</span>{/if}
          {:else}<span class="muted">none</span>{/if}
        </dd>
        <dt>HTTPS</dt>
        <dd>{x.force_https ? "Forced" : "Optional"}{x.hsts ? " · HSTS" : ""}{x.mtls ? ` · client certificate ${x.mtls}` : ""}</dd>
        <dt>Body limit</dt>
        <dd>{x.max_body == null ? "none" : bytes(x.max_body)}</dd>
        <dt>Timeout</dt>
        <dd>{setting(x.read_timeout_seconds)} <span class="xs muted">· connect {setting(x.connect_timeout_seconds)}</span></dd>
        {#if x.cache_settings}
          <dt>Cache</dt>
          <dd>
            {x.cache_settings.default_ttl_seconds == null ? "TTL from upstream" : `TTL ${setting(x.cache_settings.default_ttl_seconds)}`}{x.cache_settings.stale_if_error_seconds
              ? ` · stale ${setting(x.cache_settings.stale_if_error_seconds)}`
              : ""}{x.cache_settings.match ? " · some requests" : ""}
          </dd>
        {/if}
      </dl>
      <div class="vstack">
        <h3>Plugins, in order</h3>
        {#if x.plugins.length}
          <div class="chips">
            {#each x.plugins as p, i (i)}<span class="chip n"><i>{i + 1}</i>{p}</span>{/each}
          </div>
        {:else}
          <span class="small muted">None</span>
        {/if}
      </div>
    {/if}
  {/snippet}
  {#snippet foot()}
    {#if sel && isAdmin()}
      {@const id = sel.site.id}
      <a class="btn" href={href("configuration/form", { section: "site", id })}>Edit</a>
      <a class="btn quiet" href={href("configuration/edit", { find: `id: ${id}` })}>Edit as YAML</a>
      {#if sel.site.cache}<Confirm label="Purge cache" confirm="Purge {id}" run={() => purge(id)} />{/if}
    {/if}
  {/snippet}
</Sheet>

<style>
  /* A second line under a cell's value: other host names, a named pool. */
  .sub {
    display: block;
    margin-top: 2px;
    font-size: 12px;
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
</style>
