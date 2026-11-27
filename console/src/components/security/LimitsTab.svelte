<script lang="ts">
  // Security › Rate limiting: every rate_limit and concurrency in the running configuration,
  // and the clients that went over one lately. Read every 15 s while the tab is shown.
  import { untrack } from "svelte";
  import Confirm from "../Confirm.svelte";
  import Icon from "../Icon.svelte";
  import Loadable from "../Loadable.svelte";
  import Pager from "../Pager.svelte";
  import Search from "../Search.svelte";
  import Select from "../Select.svelte";
  import { failure } from "../../lib/actions";
  import { ApiError, get, send } from "../../lib/api";
  import { count, relative, when } from "../../lib/format";
  import { hitState, limitDetail, limitWord } from "../../lib/limits";
  import { status } from "../../lib/live.svelte";
  import { paged, pageSize } from "../../lib/paging.svelte";
  import { href, navigate, route } from "../../lib/router.svelte";
  import { isAdmin } from "../../lib/session.svelte";
  import { toast } from "../../lib/ui.svelte";
  import type { LimitHit, LimitsResponse } from "../../lib/types";

  const s = status();
  let data = $state<LimitsResponse | null>(null);
  let error = $state<ApiError | null>(null);
  let loading = $state(false);
  let now = $state(Date.now() / 1000);

  async function load(): Promise<void> {
    if (loading) return;
    loading = true;
    try {
      data = await get<LimitsResponse>("/api/v1/security/limits");
      error = null;
    } catch (e) {
      error = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      loading = false;
      now = Date.now() / 1000;
    }
  }

  $effect(() => {
    // Untracked: load() reads `loading`, which would make every answer start the next load.
    untrack(() => void load());
    // A hidden tab does not poll; it catches up when shown again.
    const tick = setInterval(() => {
      if (document.visibilityState === "visible") void load();
    }, 15_000);
    const clock = setInterval(() => (now = Date.now() / 1000), 1000);
    return () => {
      clearInterval(tick);
      clearInterval(clock);
    };
  });

  const rules = $derived(data?.rules ?? []);
  const sitesWith = $derived(new Set(rules.map((r) => r.site)).size);
  const refused = $derived(rules.reduce((n, r) => n + r.refused, 0));
  const logged = $derived(rules.reduce((n, r) => n + r.logged, 0));
  const blockedNow = $derived((data?.recent ?? []).filter((h) => h.blocked_until && h.blocked_until > now).length);
  const testing = $derived(rules.filter((r) => r.mode === "log").length);

  const filter = $derived((route.query.get("lq") ?? "").trim().toLowerCase());
  const hits = $derived.by<LimitHit[]>(() => {
    const all = data?.recent ?? [];
    if (!filter) return all;
    return all.filter((h) => h.who.toLowerCase().includes(filter) || (h.client ?? "").toLowerCase().includes(filter) || h.site.toLowerCase().includes(filter));
  });
  let page = $state(1);
  const pg = $derived(paged(hits, page, pageSize.n));
  $effect(() => {
    void filter;
    page = 1;
  });

  const siteIds = $derived((s.data?.sites ?? []).map((x) => x.id).sort());
  const siteForm = (id: string, add?: string) => href("configuration/form", { section: "site", id, open: "Plugins", add });
  const canBan = $derived(isAdmin() && !!s.data?.crowdsec);

  async function ban(h: LimitHit): Promise<void> {
    if (!h.client) return;
    try {
      await send("POST", "/api/v1/security/ban", {
        value: h.client,
        duration: "24h",
        reason: `Over ${h.kind === "concurrency" ? "concurrency" : "rate"} limit #${h.rule} of ${h.site}`,
      });
      toast("ok", `Banned ${h.client}`, "For 24 hours, on every site that uses CrowdSec");
    } catch (e) {
      toast("bad", `Could not ban ${h.client}`, failure(e));
    }
  }
</script>

<section class="box" aria-label="Rate limiting summary">
  <div class="figs">
    <div class="fig">
      <span class="xs muted">Limits</span>
      <b>{data ? count(rules.length) : "—"}</b>
      <span class="xs muted">{data ? `on ${sitesWith} of ${siteIds.length} ${siteIds.length === 1 ? "site" : "sites"}` : "Reading the configuration"}</span>
    </div>
    <div class="fig">
      <span class="xs muted">Refused</span>
      <b>{data ? count(refused) : "—"}</b>
      <span class="xs muted">{logged ? `${count(logged)} more over a limit in log mode` : "Since each limit last changed"}</span>
    </div>
    <div class="fig">
      <span class="xs muted">Refused right now</span>
      <b>{data ? count(blockedNow) : "—"}</b>
      <span class="xs muted">Clients serving a “then refuse for” penalty</span>
    </div>
    <div class="fig">
      <span class="xs muted">Clients over a limit</span>
      <b>{data ? count(data.recent.length) : "—"}</b>
      <span class="xs muted">Most recent first, up to 500</span>
    </div>
  </div>
</section>

<section class="box" aria-labelledby="h-limits">
  <div class="box-h">
    <div class="sec-h">
      <h2 id="h-limits">Limits</h2>
      {#if testing}<span class="tag t-mute">{testing} in log mode</span>{/if}
    </div>
    <div class="acts">
      {#if isAdmin() && siteIds.length}
        <Select action placeholder="Add a rate limit to…" ariaLabel="Site" options={siteIds.map((id) => ({ value: id, label: id }))} onchange={(id) => id && navigate(siteForm(id, "rate_limit"))} />
      {/if}
      <button class="btn sm quiet" type="button" onclick={load} disabled={loading} aria-label="Refresh limits"><Icon name="refresh" /></button>
    </div>
  </div>
  <Loadable {data} {error} {loading} retry={load} rows={2}>
    {#snippet children()}
      {#if rules.length}
        <table class="tbl">
          <thead>
            <tr>
              <th scope="col">Site</th>
              <th scope="col">Limit</th>
              <th scope="col">Mode</th>
              <th scope="col" class="num">Refused</th>
              {#if isAdmin()}<th scope="col"><span class="sr">Edit</span></th>{/if}
            </tr>
          </thead>
          <tbody>
            {#each rules as r (`${r.site}#${r.rule}`)}
              <tr>
                <td><span class="who"><a class="id strong" href={href("sites", { s: r.site })}>{r.site}</a><span class="xs muted">Plugin #{r.rule}</span></span></td>
                <td data-l="Limit">
                  <div class="lim">
                    <span class="lim-t"><span class="strong">{limitWord(r)}</span><span class="xs muted">{r.kind === "concurrency" ? "Concurrency" : "Rate limit"}</span></span>
                    <span class="xs muted lim-d">{limitDetail(r)}</span>
                  </div>
                </td>
                <td class="st"><span class="tag {r.mode === 'log' ? 't-mute' : 't-ok'}">{r.mode === "log" ? "Log only" : "Enforced"}</span></td>
                <td class="num" data-l="Refused">{count(r.refused)}{#if r.logged}<span class="xs muted">{" · "}{count(r.logged)} logged</span>{/if}</td>
                {#if isAdmin()}<td class="edit"><a class="btn sm quiet" href={siteForm(r.site)} aria-label="Edit limits of {r.site}">Edit</a></td>{/if}
              </tr>
            {/each}
          </tbody>
        </table>
      {:else}
        <div class="box-b">
          <p class="small">No site has a rate limit or a concurrency limit.</p>
          <p class="small muted">A limit keeps one client from using a site up: start with sign-in forms and APIs. Try a new limit in log mode first, then enforce it once the list below shows only the clients you expect.</p>
        </div>
      {/if}
    {/snippet}
  </Loadable>
</section>

<section class="box" aria-labelledby="h-hits">
  <div class="box-h">
    <h2 id="h-hits">Clients over a limit</h2>
    <div class="acts"><Search key="lq" label="Search clients over a limit" placeholder="Search client or site" /></div>
  </div>
  <Loadable {data} {error} {loading} retry={load} empty={hits.length === 0} emptyText={filter ? `No client matches “${filter}”` : "No client went over a limit since conduit started"}>
    {#snippet children()}
      <table class="tbl hits">
        <thead>
          <tr>
            <th scope="col">Client</th>
            <th scope="col">Limit</th>
            <th scope="col" class="num">Requests over</th>
            <th scope="col">Last seen</th>
            <th scope="col">State</th>
            {#if canBan}<th scope="col"><span class="sr">Ban</span></th>{/if}
          </tr>
        </thead>
        <tbody>
          {#each pg.rows as h (`${h.site}#${h.rule}|${h.who}`)}
            {@const st = hitState(h, now)}
            <tr>
              <td>
                <span class="who"><span class="id strong wrap-any">{h.who}</span>{#if h.client && !h.who.startsWith(h.client)}<span class="xs muted id">from {h.client}</span>{/if}</span>
              </td>
              <td data-l="Limit"><span class="who"><a class="id" href={href("sites", { s: h.site })}>{h.site}</a><span class="xs muted">Plugin #{h.rule} · {h.kind === "concurrency" ? "concurrency" : "rate limit"}</span></span></td>
              <td class="num" data-l="Over">{count(h.refused + h.logged)}{#if h.refused && h.logged}<span class="xs muted">{" · "}{count(h.logged)} logged</span>{/if}</td>
              <td data-l="Last seen"><span title={when(h.last_seen)}>{relative(h.last_seen, now * 1000)}</span></td>
              <td class="st"><span class="tag t-{st.tone}">{st.word}</span></td>
              {#if canBan}
                <td class="edit">
                  {#if h.client}<Confirm sm label="Ban" confirm="Ban {h.client} for 24 hours?" run={() => ban(h)} />{/if}
                </td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
      <Pager bind:page total={hits.length} noun="clients" />
    {/snippet}
  </Loadable>
</section>

<style>
  .sec-h {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .lim {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 8px 0;
  }
  .lim-t {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .lim-d {
    overflow-wrap: anywhere;
  }
  .who {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .edit {
    width: 1%;
    text-align: right;
    white-space: nowrap;
  }
  @container box (max-width: 640px) {
    .lim {
      padding: 0;
    }
    .edit {
      width: auto;
      justify-content: flex-start;
    }
  }
</style>
