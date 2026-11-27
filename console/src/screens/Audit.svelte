<script lang="ts">
  import { untrack } from "svelte";
  import Loadable from "../components/Loadable.svelte";
  import Pager from "../components/Pager.svelte";
  import Select from "../components/Select.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { ApiError, get } from "../lib/api";
  import { when } from "../lib/format";
  import { route, setQuery } from "../lib/router.svelte";
  import { PAGE_SIZES, pageSize } from "../lib/paging.svelte";
  import type { AuditRecord } from "../lib/types";

  const ranges = { "1d": ["Last 24 hours", 86_400], "7d": ["Last 7 days", 7 * 86_400], "30d": ["Last 30 days", 30 * 86_400], all: ["All time", 0] } as const;
  type Range = keyof typeof ranges;
  const families = ["auth", "config", "cache", "user", "token"];

  const q = $derived(route.query.get("q") ?? "");
  const actor = $derived(route.query.get("actor") ?? "");
  const action = $derived(route.query.get("action") ?? "");
  const range = $derived((route.query.get("range") ?? "7d") in ranges ? ((route.query.get("range") ?? "7d") as Range) : "7d");
  const failedOnly = $derived(route.query.get("failed") === "1");

  // The search box updates the URL after a pause, not on every key.
  let typed = $state(route.query.get("q") ?? "");
  let typing: ReturnType<typeof setTimeout> | undefined;
  function onSearch(v: string): void {
    typed = v;
    clearTimeout(typing);
    typing = setTimeout(() => setQuery("q", v.trim()), 300);
  }

  let actors = $state<string[]>([]);
  get<{ actors: string[] }>("/api/v1/audit/actors")
    .then((r) => (actors = r.actors))
    .catch(() => {});

  let rows = $state<AuditRecord[]>([]);
  let error = $state<ApiError | null>(null);
  let loading = $state(true);
  let more = $state(false);
  let since = 0;

  // The log is read a page at a time, newest first. The server pages by "before this id", so
  // each page remembers where the next one starts: Newer goes back along that list and Older
  // extends it.
  let page = $state(1);
  let starts: number[] = [0];
  let filters = $state(0);

  function query(before?: number): string {
    const p = new URLSearchParams({ limit: String(pageSize.n) });
    if (q) p.set("q", q);
    if (actor) p.set("actor", actor);
    if (action) p.set("action", action);
    if (failedOnly) p.set("outcome", "not_ok");
    if (since) p.set("since", String(since));
    if (before) p.set("before", String(before));
    return `/api/v1/audit?${p}`;
  }

  let generation = 0;
  let reload = $state(0);
  $effect(() => {
    // A filter change (or a new page size) starts again from the newest event.
    void [q, actor, action, range, failedOnly, pageSize.n];
    const span = ranges[range][1];
    since = span ? Math.floor(Date.now() / 1000) - span : 0;
    starts = [0];
    page = 1;
    filters = untrack(() => filters) + 1;
  });
  $effect(() => {
    void [filters, reload];
    const p = page;
    const before = starts[p - 1];
    if (before === undefined) return void (page = 1);
    const gen = ++generation;
    loading = true;
    get<{ audit: AuditRecord[] }>(query(before || undefined))
      .then((r) => {
        if (gen !== generation) return;
        rows = r.audit;
        more = r.audit.length === pageSize.n;
        const last = r.audit.at(-1);
        if (last) starts[p] = last.id;
        error = null;
      })
      .catch((e) => {
        if (gen !== generation) return;
        error = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
      })
      .finally(() => {
        if (gen === generation) loading = false;
      });
  });

  const failedCount = $derived(rows.filter((r) => r.outcome !== "ok").length);
  const filtered = $derived(!!(q || actor || action || failedOnly || range !== "7d"));

  /** `user:root` → `root`, `revision:14` → `rev 14`, `token:3` → its name. */
  function target(r: AuditRecord): string {
    const t = r.target;
    const d = r.detail ?? {};
    const [kind, rest] = t.includes(":") ? [t.slice(0, t.indexOf(":")), t.slice(t.indexOf(":") + 1)] : ["", t];
    if (kind === "revision") return `rev ${rest}`;
    if (kind === "operation") return `op ${rest}`;
    if (kind === "session") return `session ${rest}`;
    if (kind === "token") return typeof d["name"] === "string" ? d["name"] : `token ${rest}`;
    if (kind === "user" || kind === "site") return rest;
    if (r.action === "cache.purge") return t.replace(/^site=/, "").replace(/&prefix=/, " ");
    return t;
  }

  function note(r: AuditRecord): string {
    const d = r.detail ?? {};
    const v = d["reason"] ?? d["error"] ?? (typeof d["role"] === "string" ? `role ${d["role"]}` : undefined);
    if (typeof v === "string") return v.length > 80 ? v.slice(0, 79) + "…" : v;
    return "";
  }

  function outcome(r: AuditRecord) {
    return r.outcome === "ok" ? { tone: "ok" as const, word: "OK" } : { tone: "bad" as const, word: r.outcome === "denied" ? "Denied" : "Failed" };
  }

  function reset(): void {
    typed = "";
    for (const k of ["q", "actor", "action", "range", "failed"]) setQuery(k, "");
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Audit</h1>
    {#if !loading || rows.length}
      <div class="chips">
        {#if failedCount}<span class="chip"><b>{failedCount}</b> failed on this page</span>{/if}
      </div>
    {/if}
  </div>
</div>

<div class="filters" role="search" aria-label="Filter events">
  <input class="in search" type="search" aria-label="Search events" placeholder="Search" value={typed} oninput={(e) => onSearch(e.currentTarget.value)} />
  <Select ariaLabel="Actor" value={actor} minWidth="150px" onchange={(v) => setQuery("actor", v)} options={[{ value: "", label: "All actors" }, ...actors.map((a) => ({ value: a, label: a })), ...(actor && !actors.includes(actor) ? [{ value: actor, label: actor }] : [])]} />
  <Select ariaLabel="Action" value={action} minWidth="150px" onchange={(v) => setQuery("action", v)} options={[{ value: "", label: "All actions" }, ...families.map((f) => ({ value: f, label: f }))]} />
  <Select ariaLabel="Time range" value={range} minWidth="150px" onchange={(v) => setQuery("range", v === "7d" ? "" : v)} options={Object.entries(ranges).map(([k, [label]]) => ({ value: k, label }))} />
  <button type="button" class="btn" class:on={failedOnly} aria-pressed={failedOnly} onclick={() => setQuery("failed", failedOnly ? "" : "1")}><span class="g g-bad"></span>Failed only</button>
  {#if filtered}<button type="button" class="btn quiet" onclick={reset}>Clear</button>{/if}
</div>

<section class="box" aria-label="Events, newest first">
  <Loadable data={loading && !rows.length ? null : rows} {error} loading={loading} retry={() => reload++} empty={rows.length === 0} emptyText={filtered ? "No event matches these filters" : "No events recorded yet"}>
    {#snippet children()}
      <table class="tbl" class:stale={loading}>
        <thead>
          <tr><th scope="col">Event</th><th scope="col">Actor</th><th scope="col">Source</th><th scope="col">Time</th><th scope="col">Outcome</th></tr>
        </thead>
        <tbody>
          {#each rows as r (r.id)}
            {@const o = outcome(r)}
            {@const n = note(r)}
            <tr>
              <td><span class="ev"><span class="id strong">{r.action}</span>{#if target(r)}{" "}<span class="id muted">{target(r)}</span>{/if}{#if n}{" "}<span class="xs muted">{n}</span>{/if}</span></td>
              <td class="c1 nowrap" class:muted={r.actor_kind === "system"}>{r.actor_name}{#if r.actor_kind === "token"}{" "}<span class="tag t-mute">token</span>{/if}</td>
              <td class="id muted hide-s">{r.client_ip || "local"}</td>
              <td class="small muted c2 when">{when(r.at)}</td>
              <td class="st"><StateWord tone={o.tone} word={o.word} color={o.tone === "bad"} /></td>
            </tr>
          {/each}
        </tbody>
      </table>
      <!-- Kept while it can change anything: more pages, or a page longer than the shortest size
           (so a page of 100 can go back to 25). -->
      {#if more || page > 1 || rows.length > PAGE_SIZES[0]}<Pager bind:page total={null} shown={rows.length} hasNext={more} busy={loading} noun="events" />{/if}
    {/snippet}
  </Loadable>
</section>
