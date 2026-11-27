<script lang="ts">
  // Security › Bots: each site's bots policy, the known bots seen since conduit started, and
  // the list of bots each kind covers. Read every 30 s while the tab is shown.
  import { untrack } from "svelte";
  import Icon from "../Icon.svelte";
  import Loadable from "../Loadable.svelte";
  import Pager from "../Pager.svelte";
  import Search from "../Search.svelte";
  import Select from "../Select.svelte";
  import { ApiError, get } from "../../lib/api";
  import { count, relative, when } from "../../lib/format";
  import { kindsWith, kindWord } from "../../lib/limits";
  import { status } from "../../lib/live.svelte";
  import { paged, pageSize } from "../../lib/paging.svelte";
  import { href, navigate, route } from "../../lib/router.svelte";
  import { isAdmin } from "../../lib/session.svelte";
  import { BOT_KINDS } from "../../lib/struct";
  import type { BotAgentRow, BotsResponse } from "../../lib/types";

  const s = status();
  let data = $state<BotsResponse | null>(null);
  let error = $state<ApiError | null>(null);
  let loading = $state(false);

  async function load(): Promise<void> {
    if (loading) return;
    loading = true;
    try {
      data = await get<BotsResponse>("/api/v1/security/bots");
      error = null;
    } catch (e) {
      error = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    // Untracked: load() reads `loading`, which would make every answer start the next load.
    untrack(() => void load());
    const tick = setInterval(() => {
      if (document.visibilityState === "visible") void load();
    }, 30_000);
    return () => clearInterval(tick);
  });

  const policies = $derived(data?.policies ?? []);
  const agents = $derived(data?.agents ?? []);
  const siteIds = $derived((s.data?.sites ?? []).map((x) => x.id).sort());
  const covered = $derived(new Set(policies.map((p) => p.site)));
  const uncovered = $derived(siteIds.filter((id) => !covered.has(id)));
  const total = $derived(agents.reduce((n, a) => n + a.requests, 0));
  const refused = $derived(agents.reduce((n, a) => n + a.blocked, 0));
  const fake = $derived(agents.reduce((n, a) => n + a.fake, 0));

  const filter = $derived((route.query.get("bq") ?? "").trim().toLowerCase());
  let kind = $state("all");
  const kindOptions = $derived([
    { value: "all", label: "All kinds", count: agents.length },
    ...BOT_KINDS.map((k) => ({ value: k.id, label: kindWord(k.id), count: agents.filter((a) => a.kind === k.id).length })),
  ]);
  const shown = $derived.by<BotAgentRow[]>(() =>
    agents.filter((a) => (kind === "all" || a.kind === kind) && (!filter || a.name.toLowerCase().includes(filter))),
  );
  let page = $state(1);
  const pg = $derived(paged(shown, page, pageSize.n));
  $effect(() => {
    void filter;
    void kind;
    page = 1;
  });

  const siteForm = (id: string, add?: string) => href("configuration/form", { section: "site", id, open: "Plugins", add });
</script>

<section class="box" aria-label="Bot summary">
  <div class="figs">
    <div class="fig">
      <span class="xs muted">Sites with a bot policy</span>
      <b>{data ? count(covered.size) : "—"} <small>of {siteIds.length}</small></b>
      <span class="xs muted">The bots plugin in the site's plugin list</span>
    </div>
    <div class="fig">
      <span class="xs muted">Requests from known bots</span>
      <b>{data ? count(total) : "—"}</b>
      <span class="xs muted">On those sites, since conduit started</span>
    </div>
    <div class="fig">
      <span class="xs muted">Refused</span>
      <b>{data ? count(refused) : "—"}</b>
      <span class="xs muted">{total ? `${Math.round((refused / total) * 100)} % of known-bot requests` : "Nothing refused yet"}</span>
    </div>
    <div class="fig">
      <span class="xs muted">Fake search engines</span>
      <b>{data ? count(fake) : "—"}</b>
      <span class="xs muted">Named a search engine from an address that is not its</span>
    </div>
  </div>
</section>

<section class="box" aria-labelledby="h-policies">
  <div class="box-h">
    <h2 id="h-policies">Policies</h2>
    <div class="acts">
      {#if isAdmin() && uncovered.length}
        <Select action placeholder="Add a bot policy to…" ariaLabel="Site" options={uncovered.map((id) => ({ value: id, label: id }))} onchange={(id) => id && navigate(siteForm(id, "bots"))} />
      {/if}
      <button class="btn sm quiet" type="button" onclick={load} disabled={loading} aria-label="Refresh bots"><Icon name="refresh" /></button>
    </div>
  </div>
  <Loadable {data} {error} {loading} retry={load} rows={2}>
    {#snippet children()}
      {#if policies.length}
        <table class="tbl">
          <thead>
            <tr>
              <th scope="col">Site</th>
              <th scope="col">Refused</th>
              <th scope="col">Logged</th>
              <th scope="col">Search engines</th>
              {#if isAdmin()}<th scope="col"><span class="sr">Edit</span></th>{/if}
            </tr>
          </thead>
          <tbody>
            {#each policies as p (`${p.site}#${p.rule}`)}
              {@const blocks = kindsWith(p.policy, "block")}
              {@const logs = kindsWith(p.policy, "log")}
              <tr>
                <td>
                  <span class="who"><a class="id strong" href={href("sites", { s: p.site })}>{p.site}</a>{#if p.match}<span class="xs muted">only {p.match}</span>{/if}</span>
                </td>
                <td data-l="Refused">
                  <span class="kinds">{#each blocks as k (k)}<span class="tag t-bad">{kindWord(k)}</span>{:else}<span class="small muted">Nothing</span>{/each}</span>
                </td>
                <td data-l="Logged">
                  <span class="kinds">{#each logs as k (k)}<span class="tag t-mute">{kindWord(k)}</span>{:else}<span class="small muted">—</span>{/each}</span>
                </td>
                <td data-l="Search">
                  <span class="small">{p.verify_search_engines && p.policy.search_engines !== "block" ? "Checked by DNS" : "Not checked"}</span>
                </td>
                {#if isAdmin()}<td class="edit"><a class="btn sm quiet" href={siteForm(p.site)} aria-label="Edit the bot policy of {p.site}">Edit</a></td>{/if}
              </tr>
            {/each}
          </tbody>
        </table>
      {:else}
        <div class="box-b">
          <p class="small">No site has a bot policy.</p>
          <p class="small muted">Adding one with its defaults refuses AI training crawlers (GPTBot, ClaudeBot, CCBot, Bytespider and others), lets search engines, AI assistants and scripts through, and refuses clients that pretend to be Googlebot or Bingbot.</p>
        </div>
      {/if}
    {/snippet}
  </Loadable>
</section>

<div class="cols wide">
  <section class="box" aria-labelledby="h-agents">
    <div class="box-h">
      <h2 id="h-agents">Bots seen</h2>
      <div class="acts">
        <Search key="bq" label="Search bots" placeholder="Search bots" />
        <Select bind:value={kind} options={kindOptions} ariaLabel="Kind of bot" minWidth="160px" />
      </div>
    </div>
    <Loadable {data} {error} {loading} retry={load} empty={shown.length === 0} emptyText={filter || kind !== "all" ? "No bot matches" : covered.size ? "No known bot has visited yet" : "Add a bot policy to a site to see its bots here"}>
      {#snippet children()}
        <table class="tbl">
          <thead>
            <tr>
              <th scope="col">Bot</th>
              <th scope="col">Kind</th>
              <th scope="col" class="num">Requests</th>
              <th scope="col" class="num">Refused</th>
              <th scope="col">Last seen</th>
            </tr>
          </thead>
          <tbody>
            {#each pg.rows as a (a.name)}
              <tr>
                <td><span class="strong">{a.name}</span></td>
                <td data-l="Kind" class="small">{kindWord(a.kind)}</td>
                <td class="num" data-l="Requests">{count(a.requests)}{#if a.logged}<span class="xs muted">{" · "}{count(a.logged)} logged</span>{/if}</td>
                <td class="num" data-l="Refused">
                  {count(a.blocked)}{#if a.fake}<span class="xs c-bad">{" · "}{count(a.fake)} fake</span>{/if}
                </td>
                <td data-l="Last seen"><span title={when(a.last_seen)}>{relative(a.last_seen)}</span></td>
              </tr>
            {/each}
          </tbody>
        </table>
        <Pager bind:page total={shown.length} noun="bots" />
      {/snippet}
    </Loadable>
  </section>

  <section class="box" aria-labelledby="h-kinds">
    <div class="box-h">
      <h2 id="h-kinds">What each kind covers</h2>
    </div>
    <div class="kinds-ref">
      {#each BOT_KINDS as k (k.id)}
        {@const names = data?.catalogue[k.id] ?? []}
        <details class="kref">
          <summary>
            <span class="kref-t"><span class="small strong">{k.label}</span><span class="xs muted">Default: {k.def === "block" ? "refused" : "allowed"}{names.length ? ` · ${names.length} bots` : ""}</span></span>
            <Icon name="chevron" />
          </summary>
          <p class="xs muted">{k.about}</p>
          {#if names.length}<p class="small names">{names.join(", ")}</p>{/if}
        </details>
      {/each}
      <p class="xs muted kref-note">Bots are recognised by their User-Agent, which a client can fake. Those that lie are left to CrowdSec's behaviour scenarios and to rate limits; only search engines are checked by DNS.</p>
    </div>
  </section>
</div>

<style>
  .who {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .kinds {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    padding: 6px 0;
  }
  .edit {
    width: 1%;
    text-align: right;
    white-space: nowrap;
  }
  .kref {
    border-bottom: 1px solid var(--line);
  }
  .kref summary {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    min-height: 52px;
    padding: 8px var(--pad);
    cursor: pointer;
    list-style: none;
  }
  .kref summary::-webkit-details-marker {
    display: none;
  }
  .kref summary:focus-visible {
    outline: 2px solid var(--ember-text);
    outline-offset: -2px;
  }
  .kref summary :global(.ico) {
    flex: none;
    width: 16px;
    height: 16px;
    color: var(--muted);
    transition: transform 120ms ease-out;
  }
  .kref[open] summary :global(.ico) {
    transform: rotate(90deg);
  }
  .kref-t {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .kref p {
    margin: 0;
    padding: 0 var(--pad) 10px;
  }
  .names {
    overflow-wrap: anywhere;
  }
  .kref-note {
    margin: 0;
    padding: 12px var(--pad) 14px;
  }
  @container box (max-width: 640px) {
    .kinds {
      padding: 0;
    }
    .edit {
      width: auto;
    }
  }
  @media (prefers-reduced-motion: reduce) {
    .kref summary :global(.ico) {
      transition: none;
    }
  }
</style>
