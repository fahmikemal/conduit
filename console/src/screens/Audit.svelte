<script lang="ts">
  import Loadable from "../components/Loadable.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get } from "../lib/api";
  import { when } from "../lib/format";
  import { route, setQuery } from "../lib/router.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { AuditRecord } from "../lib/types";

  const PAGE = 50;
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
  let loadingMore = $state(false);
  let since = 0;

  function query(before?: number): string {
    const p = new URLSearchParams({ limit: String(PAGE) });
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
    // Re-run whenever a filter changes (or Retry is pressed).
    void [q, actor, action, range, failedOnly, reload];
    const span = ranges[range][1];
    since = span ? Math.floor(Date.now() / 1000) - span : 0;
    const gen = ++generation;
    loading = true;
    get<{ audit: AuditRecord[] }>(query())
      .then((r) => {
        if (gen !== generation) return;
        rows = r.audit;
        more = r.audit.length === PAGE;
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

  async function older(): Promise<void> {
    const last = rows.at(-1);
    if (!last || loadingMore) return;
    loadingMore = true;
    const gen = generation;
    try {
      const r = await get<{ audit: AuditRecord[] }>(query(last.id));
      if (gen !== generation) return;
      rows = [...rows, ...r.audit];
      more = r.audit.length === PAGE;
    } catch (e) {
      toast("bad", "Could not load older events", failure(e));
    } finally {
      loadingMore = false;
    }
  }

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
        <span class="chip"><b>{rows.length}{more ? "+" : ""}</b> events</span>
        {#if failedCount}<span class="chip"><b>{failedCount}</b> failed</span>{/if}
      </div>
    {/if}
  </div>
</div>

<div class="filters" role="search" aria-label="Filter events">
  <input class="in search" type="search" aria-label="Search events" placeholder="Search" value={typed} oninput={(e) => onSearch(e.currentTarget.value)} />
  <select class="in" aria-label="Actor" value={actor} onchange={(e) => setQuery("actor", e.currentTarget.value)}>
    <option value="">All actors</option>
    {#each actors as a (a)}<option value={a}>{a}</option>{/each}
    {#if actor && !actors.includes(actor)}<option value={actor}>{actor}</option>{/if}
  </select>
  <select class="in" aria-label="Action" value={action} onchange={(e) => setQuery("action", e.currentTarget.value)}>
    <option value="">All actions</option>
    {#each families as f (f)}<option value={f}>{f}</option>{/each}
  </select>
  <select class="in" aria-label="Time range" value={range} onchange={(e) => setQuery("range", e.currentTarget.value === "7d" ? "" : e.currentTarget.value)}>
    {#each Object.entries(ranges) as [k, [label]] (k)}<option value={k}>{label}</option>{/each}
  </select>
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
      {#if more}
        <div class="box-f">
          <button class="btn sm" type="button" onclick={older} disabled={loadingMore} aria-busy={loadingMore}>{#if loadingMore}<span class="spin" aria-hidden="true"></span>{/if}Load older</button>
        </div>
      {/if}
    {/snippet}
  </Loadable>
</section>
