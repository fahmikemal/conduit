<script lang="ts">
  import Pager from "../components/Pager.svelte";
  import { paged, pageSize } from "../lib/paging.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Select from "../components/Select.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import { purge } from "../lib/actions";
  import { bytes, bytesParts, count, decimal, plural, setting } from "../lib/format";
  import { status } from "../lib/live.svelte";
  import { href, navigate } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import { rowPick } from "../lib/rowpick";

  const s = status();
  const c = $derived(s.data?.cache ?? null);
  const cached = $derived((s.data?.sites ?? []).filter((x) => x.cache));
  const uncached = $derived((s.data?.sites ?? []).filter((x) => !x.cache));
  let page = $state(1);
  const pg = $derived(paged(cached, page, pageSize.n));
  // A site's cache is edited in the site's form, at its Cache group.
  const siteCache = (id: string, enable = false) => href("configuration/form", { section: "site", id, open: "Cache", enable: enable ? "cache" : undefined });
  const used = $derived(c ? bytesParts(c.bytes) : null);
  const share = $derived(c?.max_size ? c.bytes / c.max_size : null);
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Cache</h1>
    {#if s.data}
      <div class="chips">
        <span class="chip"><b>{cached.length}</b> sites</span>
        {#if c?.max_object_size}<span class="chip">max object <b>{bytes(c.max_object_size)}</b></span>{/if}
      </div>
    {/if}
  </div>
  {#if isAdmin()}
    <a class="btn" href={href("configuration/form", { section: "cache" })}><Icon name="edit" />Settings</a>
  {/if}
</div>

<section class="box" aria-label="Cache summary">
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} rows={2}>
    {#snippet children()}
      {#if c && used}
        <div class="figs">
          <div class="fig">
            <span class="xs muted">Size</span>
            <b>{used[0]} <small>{used[1]}{c.max_size ? ` / ${bytes(c.max_size)}` : ""}</small></b>
            {#if share !== null}<Meter value={share} label="{decimal(share * 100)} percent of the cache is in use" />{/if}
          </div>
          <div class="fig"><span class="xs muted">Objects</span><b>{count(c.objects)}</b></div>
          <div class="fig"><span class="xs muted">Evicted</span><b>{count(c.evicted)}</b><span class="xs muted">since start</span></div>
          <div class="fig"><span class="xs muted">Lock timeout</span><b>{setting(c.lock_timeout_seconds).split(" ")[0]} <small>{setting(c.lock_timeout_seconds).split(" ")[1]}</small></b></div>
        </div>
      {/if}
    {/snippet}
  </Loadable>
</section>

<section class="box" aria-labelledby="h-sites">
  <div class="box-h">
    <h2 id="h-sites">Cached sites</h2>
    {#if isAdmin() && uncached.length}
      <Select action placeholder="Cache a site" ariaLabel="Cache a site" options={uncached.map((x) => ({ value: x.id, label: x.id, hint: x.hosts.join(", ") }))} onchange={(v) => navigate(siteCache(v, true))} />
    {/if}
  </div>
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={cached.length === 0} emptyText="No site has cache: on">
    {#snippet children()}
      <table class="tbl">
        <thead>
          <tr><th scope="col">Site</th><th scope="col" class="num">Size</th><th scope="col">Default TTL</th><th scope="col">Stale on error</th><th scope="col">Hosts</th>{#if isAdmin()}<th scope="col" class="num"><span class="vh">Actions</span></th>{/if}</tr>
        </thead>
        <tbody use:rowPick>
          {#each pg.rows as x (x.id)}
            {@const cs = x.cache_settings}
            {@const u = x.cache_usage}
            <tr>
              <td><a class="id strong rowlink" href={href("sites", { s: x.id })}>{x.id}</a></td>
              <td data-l="Size" class="num size">
                {#if u}
                  <span class:muted={!u.bytes}>{bytes(u.bytes)}</span>
                  <span class="xs muted">{plural(u.objects, "object")}</span>
                {:else}<span class="muted">–</span>{/if}
              </td>
              <td data-l="TTL">{cs?.default_ttl_seconds == null ? "from upstream" : setting(cs.default_ttl_seconds)}</td>
              <td data-l="Stale" class:muted={!cs?.stale_if_error_seconds}>{cs?.stale_if_error_seconds ? setting(cs.stale_if_error_seconds) : "off"}</td>
              <td class="id hide-s">{x.hosts.join(", ")}</td>
              {#if isAdmin()}
                <td class="st num">
                  <span class="row-acts">
                    <a class="btn sm" href={siteCache(x.id)} aria-label="Edit cache of {x.id}"><Icon name="edit" />Edit</a>
                    <Confirm sm label="Purge" confirm="Purge {x.id}" run={() => purge(x.id)} />
                  </span>
                </td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
      <Pager bind:page total={cached.length} noun="sites" />
    {/snippet}
  </Loadable>
</section>

<style>
  .size {
    white-space: nowrap;
  }
  .size .xs {
    display: block;
  }
</style>
