<script lang="ts">
  import CodeLines from "../components/CodeLines.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, newKey, send } from "../lib/api";
  import { parse } from "../lib/diff";
  import { short, when } from "../lib/format";
  import { config } from "../lib/live.svelte";
  import { actorName, revisionHow, revisionWho } from "../lib/revisions";
  import { href, route, setQuery } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { ChangeResult, Revision, RevisionDetail } from "../lib/types";
  import type { Schema, Section } from "../lib/form";

  const PAGE = 20;
  const c = config();

  // The sections that exist once (cache, defaults, listeners, TLS, ...), each edited in a form.
  let settings = $state<Section[]>([]);
  get<Schema>("/api/v1/config/schema")
    .then((x) => (settings = x.settings ?? []))
    .catch(() => (settings = []));

  // The revision list: the first page follows the latest revision; older pages on demand.
  let list = $state<Revision[]>([]);
  let listError = $state<ApiError | null>(null);
  let listLoading = $state(true);
  let more = $state(true);
  let loadingMore = $state(false);

  async function loadFirst(): Promise<void> {
    try {
      const r = await get<{ revisions: Revision[] }>(`/api/v1/revisions?limit=${PAGE}`);
      // Keep older pages already loaded, without duplicates.
      const ids = new Set(r.revisions.map((x) => x.id));
      const oldest = r.revisions.at(-1)?.id ?? Infinity;
      list = [...r.revisions, ...list.filter((x) => !ids.has(x.id) && x.id < oldest)];
      if (list.length === r.revisions.length) more = r.revisions.length === PAGE;
      listError = null;
    } catch (e) {
      listError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      listLoading = false;
    }
  }

  async function loadOlder(): Promise<void> {
    const last = list.at(-1);
    if (!last || loadingMore) return;
    loadingMore = true;
    try {
      const r = await get<{ revisions: Revision[] }>(`/api/v1/revisions?limit=${PAGE}&before=${last.id}`);
      list = [...list, ...r.revisions];
      more = r.revisions.length === PAGE;
    } catch (e) {
      toast("bad", "Could not load older revisions", failure(e));
    } finally {
      loadingMore = false;
    }
  }

  const latestId = $derived(c.data?.latest?.id ?? null);
  $effect(() => {
    void latestId;
    void loadFirst();
  });

  // The selected revision and its diff.
  const selectedId = $derived(Number(route.query.get("rev")) || list[0]?.id || null);
  let detail = $state<RevisionDetail | null>(null);
  let detailError = $state<ApiError | null>(null);
  let detailLoading = $state(false);
  let view = $state<"changes" | "document">("changes");

  $effect(() => {
    const id = selectedId;
    if (!id) return;
    let stale = false;
    detailLoading = true;
    get<RevisionDetail>(`/api/v1/revisions/${id}`)
      .then((d) => {
        if (stale) return;
        detail = d;
        detailError = null;
      })
      .catch((e) => {
        if (stale) return;
        detail = null;
        detailError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
      })
      .finally(() => {
        if (!stale) detailLoading = false;
      });
    return () => {
      stale = true;
    };
  });

  const diff = $derived(parse(detail?.diff_from_previous, detail?.document));
  const docLines = $derived(
    (detail?.document ?? "")
      .replace(/\n$/, "")
      .split("\n")
      .map((text, i) => ({ kind: "ctx" as const, n: i + 1, text })),
  );
  const previous = $derived(detail ? (list.find((x) => x.id < detail!.revision.id)?.id ?? null) : null);

  // Roll back: one idempotency key per attempt, kept with the attempt's base revision while
  // retrying it (after a lost answer the latest revision may be the rollback's own result).
  let rollbackKey = "";
  let rollbackTarget = 0;
  let rollbackBase = 0;
  async function rollback(target: number): Promise<void> {
    if (rollbackTarget !== target) {
      const latest = c.data?.revision;
      if (latest == null) return;
      rollbackTarget = target;
      rollbackKey = newKey();
      rollbackBase = latest;
    }
    const base = rollbackBase;
    try {
      const r = await send<ChangeResult>("POST", `/api/v1/revisions/${target}/rollback`, { base_revision: base }, { idempotencyKey: rollbackKey, timeoutMs: 60000 });
      const op = r.operation;
      rollbackTarget = 0;
      if (op.state === "active") {
        const pending = op.pending_restart.length ? ` · ${op.pending_restart.join(", ")} after a restart` : "";
        toast("ok", `Rolled back to ${target}`, `Revision ${op.result_revision} is active · operation ${op.id}${pending}`);
        if (op.result_revision) setQuery("rev", String(op.result_revision));
      } else {
        toast("bad", `Rollback to ${target} did not apply`, `${op.state}: ${op.error ?? "unknown error"} · operation ${op.id}`);
      }
    } catch (e) {
      if (e instanceof ApiError && e.code === "conflict") {
        rollbackTarget = 0;
        toast("warn", "Another change landed first", `Revision ${String(e.detail?.latest_revision)} is the latest; nothing was changed`);
      } else if (e instanceof ApiError && e.status === 0) {
        toast("warn", "conduit did not answer", "Press again: the same request is recognised and not applied twice");
      } else {
        rollbackTarget = 0;
        toast("bad", `Rollback to ${target} failed`, failure(e));
      }
    } finally {
      void c.refresh();
    }
  }
</script>

<div class="head">
  <div class="head-t"><h1 tabindex="-1">Configuration</h1></div>
  {#if isAdmin()}
    <a class="btn pri" href={href("configuration/edit")}><Icon name="edit" />Edit</a>
  {/if}
</div>

<section class="box" aria-label="Configuration state">
  <Loadable data={c.data} error={c.error} loading={c.loading} retry={c.refresh} rows={2}>
    {#snippet children(st)}
      <div class="figs">
        <div class="fig">
          <span class="xs muted">Latest revision</span>
          <b>{st.latest?.id ?? "—"}</b>
          {#if st.latest}<span class="xs muted">{revisionWho(st.latest)} · {when(st.latest.created_at)}</span>{/if}
        </div>
        <div class="fig">
          <span class="xs muted">Running</span>
          <b>{st.active.revision ?? "—"}</b>
          {#if st.last_reload.ok}<StateWord tone="ok" word="Active" color />{:else}<StateWord tone="bad" word="Reload failed" color />{/if}
        </div>
        <div class="fig">
          <span class="xs muted">File</span>
          {#if st.drift}<b class="c-warn">Drift</b>{:else if st.in_sync}<b class="c-ok">In sync</b>{:else}<b class="c-warn">Differs</b>{/if}
          <span class="id xs muted">{short(st.file.sha256)} · {st.ownership}</span>
        </div>
        <div class="fig">
          <span class="xs muted">Restart pending</span>
          <b class:c-warn={st.pending_restart.length > 0}>{st.pending_restart.length}</b>
          {#if st.pending_restart.length}<span class="id xs cut">{st.pending_restart.join(", ")}</span>{:else}<span class="xs muted">nothing waiting</span>{/if}
        </div>
      </div>
    {/snippet}
  </Loadable>
</section>

{#if c.data?.drift}
  <div class="notice n-warn" role="status">
    <div>
      <span class="hl c-warn"><span class="g g-warn"></span>{c.data.file.path} changed outside management</span>
      <span class="small id wrap-any">{c.data.drift.error}</span>
    </div>
  </div>
{:else if c.data && !c.data.last_reload.ok && c.data.last_reload.error}
  <div class="notice n-bad" role="status">
    <div><span class="strong c-bad">The last reload failed; the running configuration was kept</span><span class="small id wrap-any">{c.data.last_reload.error}</span></div>
  </div>
{/if}

{#if settings.length}
  <section class="box" aria-labelledby="h-settings">
    <div class="box-h"><h2 id="h-settings">Settings</h2><span class="xs muted">Everything outside sites, upstreams and certificates</span></div>
    <ul class="settings">
      {#each settings as x (x.id)}
        <li>
          <a class="set-row" href={href("configuration/form", { section: x.id })}>
            <span class="set-t">{x.title}</span>
            <span class="set-a">{x.about}</span>
            <Icon name="chevron" cls="ico set-i" />
          </a>
        </li>
      {/each}
    </ul>
  </section>
{/if}

<div class="cols rev">
  <section class="box" aria-labelledby="h-revs">
    <div class="box-h">
      <h2 id="h-revs">Revisions</h2>
      {#if latestId}<span class="xs muted">{list.length} of {latestId}</span>{/if}
    </div>
    <Loadable data={listLoading && !list.length ? null : list} error={listError} loading={listLoading} retry={loadFirst} empty={list.length === 0} emptyText="No revisions recorded yet">
      {#snippet children()}
        {#each list as r (r.id)}
          <button type="button" class="arow btnrow" class:sel={r.id === selectedId} aria-current={r.id === selectedId ? "true" : undefined} onclick={() => setQuery("rev", String(r.id))}>
            <span class="id strong">{r.id}</span>
            <span class="arow-t"><span class="small strong">{revisionWho(r)}</span><span class="xs muted">{revisionHow(r)} · {when(r.created_at)}</span></span>
            {#if r.id === latestId}<span class="tag t-ok">Latest</span>{:else if r.id === c.data?.active.revision}<span class="tag t-mute">Running</span>{:else}<span></span>{/if}
            <span></span>
          </button>
        {/each}
        {#if more}
          <div class="box-f flush">
            <button class="btn sm" type="button" onclick={loadOlder} disabled={loadingMore} aria-busy={loadingMore}>{#if loadingMore}<span class="spin" aria-hidden="true"></span>{/if}Load older</button>
          </div>
        {/if}
      {/snippet}
    </Loadable>
  </section>

  <section class="box" aria-labelledby="h-rev">
    {#if detail}
      {@const r = detail.revision}
      <div class="box-h">
        <h2 id="h-rev">Revision {r.id}</h2>
        <div class="chips">
          <span class="chip">{r.source}</span>
          {#if r.actor}<span class="chip">{actorName(r.actor)}</span>{/if}
          <span class="chip">{when(r.created_at)}</span>
          <span class="chip id" title={r.sha256}>{short(r.sha256)}</span>
        </div>
      </div>
      {#if !r.content_available}
        <div class="state"><span class="small muted">The document of this revision was cleared by retention; only its fingerprint remains.</span></div>
      {:else}
        <div class="box-h sub">
          <div class="chips" role="group" aria-label="Show">
            <button type="button" class="btn sm" class:on={view === "changes"} aria-pressed={view === "changes"} onclick={() => (view = "changes")}>Changes{previous ? ` from ${previous}` : ""}</button>
            <button type="button" class="btn sm" class:on={view === "document"} aria-pressed={view === "document"} onclick={() => (view = "document")}>Document</button>
          </div>
          {#if view === "changes" && detail.diff_from_previous != null}
            <div class="chips">
              <span class="tag t-ok">+{diff.added}</span><span class="tag t-mute">−{diff.removed}</span>
              {#if detail.secrets_changed}<span class="tag t-warn">secret changed</span>{/if}
            </div>
          {/if}
        </div>
        {#if view === "document"}
          <CodeLines lines={docLines} label="Configuration of revision {r.id}" />
        {:else if detail.diff_from_previous == null}
          <div class="state"><span class="small muted">{previous ? "The previous revision's document is no longer stored" : "The first revision: nothing to compare with"}</span></div>
        {:else if diff.lines.length === 0}
          <div class="state"><span class="small muted">Same document as the previous revision</span></div>
        {:else}
          <CodeLines lines={diff.lines} label="Diff from revision {previous} to revision {r.id}" />
        {/if}
        {#if isAdmin() && r.id !== latestId}
          <div class="box-f">
            <Confirm label="Roll back to {r.id}" confirm="Roll back to {r.id} now" run={() => rollback(r.id)} disabled={c.data?.revision == null} />
          </div>
        {/if}
      {/if}
    {:else if detailError}
      <div class="box-h"><h2 id="h-rev">Revision {selectedId}</h2></div>
      <div class="state" role="alert"><span class="hl c-bad"><span class="g g-bad"></span>{detailError.status === 410 ? "Its document is no longer stored" : failure(detailError)}</span></div>
    {:else}
      <div class="box-h"><h2 id="h-rev">Revision</h2></div>
      {#if detailLoading || listLoading}<div class="skel" role="status" aria-busy="true" aria-label="Loading"><span></span><span></span><span></span><span></span></div>{/if}
    {/if}
  </section>
</div>
