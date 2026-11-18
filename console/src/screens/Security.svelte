<script lang="ts">
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import Spark from "../components/Spark.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, send } from "../lib/api";
  import { count, relative, setting, span } from "../lib/format";
  import { status, summary } from "../lib/live.svelte";
  import { session } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { CrowdSecDecision, WhitelistStatus } from "../lib/types";

  const s = status();
  const m = summary();
  const cs = $derived(s.data?.crowdsec ?? null);
  const failing = $derived(!!cs && (cs.failures_in_a_row > 0 || !!cs.last_error));
  const blocked = $derived((m.data?.blocked ?? []).filter((b) => b.count > 0).sort((a, b) => b.count - a.count));
  const blockedTotal = $derived((m.data?.blocked ?? []).reduce((n, b) => n + b.count, 0));
  const peak = $derived(Math.max(1, ...blocked.map((b) => b.count)));
  const covered = $derived(m.data?.covered_seconds ?? 0);
  const pulledAgo = $derived(cs?.last_pull ? (Date.now() - Date.parse(cs.last_pull)) / 1000 : null);
  const pluginsInUse = $derived(new Set((s.data?.sites ?? []).flatMap((x) => x.plugins)));

  // Decisions state
  let decisions = $state<CrowdSecDecision[] | null>(null);
  let decLoading = $state(false);
  let decError = $state<ApiError | null>(null);
  let searchFilter = $state("");
  let originFilter = $state<"all" | "local" | "capi">("all");

  async function loadDecisions(): Promise<void> {
    if (!cs) return;
    decLoading = true;
    try {
      let q = "limit=300";
      if (originFilter === "local") q += "&origins=crowdsec,cscli";
      else if (originFilter === "capi") q += "&origins=CAPI";
      const res = await get<{ decisions: CrowdSecDecision[] }>(`/api/v1/security/decisions?${q}`);
      decisions = res.decisions ?? [];
      decError = null;
    } catch (e) {
      decError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      decLoading = false;
    }
  }

  // Whitelist state
  let whitelist = $state<WhitelistStatus | null>(null);
  let wlLoading = $state(false);
  let wlError = $state<ApiError | null>(null);

  async function loadWhitelist(): Promise<void> {
    if (!cs) return;
    wlLoading = true;
    try {
      const res = await get<WhitelistStatus>("/api/v1/security/whitelist");
      whitelist = res;
      wlError = null;
    } catch (e) {
      wlError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      wlLoading = false;
    }
  }

  $effect(() => {
    if (cs) {
      void loadDecisions();
      void loadWhitelist();
    }
  });

  // Filtered decisions
  const visibleDecisions = $derived.by(() => {
    if (!decisions) return [];
    let list = decisions;
    const term = searchFilter.trim().toLowerCase();
    if (term) {
      list = list.filter(
        (d) =>
          (d.value && d.value.toLowerCase().includes(term)) ||
          (d.scenario && d.scenario.toLowerCase().includes(term)) ||
          (d.origin && d.origin.toLowerCase().includes(term))
      );
    }
    return list;
  });

  // Unban action
  async function unban(val: string | null): Promise<void> {
    if (!val) return;
    try {
      await send("POST", "/api/v1/security/unban", { ip: val });
      toast("ok", `Unbanned ${val}`, "Decision deleted from CrowdSec LAPI");
      await loadDecisions();
    } catch (e) {
      toast("bad", `Failed to unban ${val}`, failure(e));
    }
  }

  // Manual Ban action
  let banning = $state(false);
  let banTarget = $state("");
  let banDuration = $state("4h");
  let banReason = $state("manual ban from conduit");
  let banBusy = $state(false);
  let banError = $state("");

  async function addBan(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const val = banTarget.trim();
    if (!val) {
      banError = "Target IP or CIDR is required";
      return;
    }
    banBusy = true;
    banError = "";
    try {
      await send("POST", "/api/v1/security/ban", {
        value: val,
        duration: banDuration.trim() || "4h",
        reason: banReason.trim() || "manual ban from conduit",
      });
      toast("ok", `Banned ${val}`, `Duration ${banDuration}`);
      banTarget = "";
      banning = false;
      await loadDecisions();
    } catch (err) {
      banError = failure(err);
    } finally {
      banBusy = false;
    }
  }

  // Whitelist add/remove
  let addingWl = $state(false);
  let wlKind = $state<"ip" | "cidr">("ip");
  let wlValue = $state("");
  let wlBusy = $state(false);
  let wlAddError = $state("");

  async function addWhitelistEntry(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    const val = wlValue.trim();
    if (!val) {
      wlAddError = "Enter an IP address or CIDR range";
      return;
    }
    wlBusy = true;
    wlAddError = "";
    try {
      whitelist = await send<WhitelistStatus>("POST", "/api/v1/security/whitelist", {
        action: "add",
        kind: wlKind,
        value: val,
      });
      toast("ok", `Added to whitelist`, `${wlKind.toUpperCase()} ${val}`);
      wlValue = "";
      addingWl = false;
    } catch (err) {
      wlAddError = failure(err);
    } finally {
      wlBusy = false;
    }
  }

  async function removeWhitelistEntry(kind: "ip" | "cidr", val: string): Promise<void> {
    try {
      whitelist = await send<WhitelistStatus>("POST", "/api/v1/security/whitelist", {
        action: "remove",
        kind,
        value: val,
      });
      toast("ok", `Removed from whitelist`, `${kind.toUpperCase()} ${val}`);
    } catch (e) {
      toast("bad", `Failed to remove ${val}`, failure(e));
    }
  }
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Security</h1>
    {#if s.data}
      <div class="chips">
        {#if cs}
          <span class="chip"><span class="g {failing ? 'g-bad' : 'g-ok'}"></span>CrowdSec <b>{failing ? "failing" : "connected"}</b></span>
          <span class="chip">AppSec <b>{cs.appsec ? "on" : "off"}</b></span>
        {:else}
          <span class="chip">CrowdSec <b>off</b></span>
        {/if}
      </div>
    {/if}
  </div>
</div>

<section class="box" aria-label="Security summary">
  <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} rows={2}>
    {#snippet children()}
      <div class="figs">
        <div class="fig">
          <span class="xs muted">Active decisions</span>
          <b>{cs ? count(cs.decisions) : "—"}</b>
          <span class="xs muted">{cs ? "from CrowdSec" : "CrowdSec not configured"}</span>
        </div>
        <div class="fig">
          <span class="xs muted">Last pull</span>
          <b>{pulledAgo === null ? "—" : span(pulledAgo)}</b>
          {#if cs}<StateWord tone={failing ? "bad" : "ok"} word={failing ? `Failed × ${cs.failures_in_a_row}` : "OK"} color />{/if}
        </div>
        <div class="fig">
          <span class="xs muted">Blocked</span>
          <b>{m.data ? count(blockedTotal) : "—"} <small>/{span(covered || 60)}</small></b>
          <Spark values={(m.data?.points ?? []).map((p) => p.blocked)} hot label="Blocked requests per minute over the last hour" />
        </div>
        <div class="fig">
          <span class="xs muted">AppSec</span>
          <b>{cs?.appsec ? "On" : "Off"}</b>
          {#if cs?.appsec_settings}<span class="xs muted">fails {cs.appsec_settings.fails_open ? "open" : "closed"} · {cs.appsec_settings.timeout_ms} ms</span>{/if}
        </div>
      </div>
    {/snippet}
  </Loadable>
</section>

<div class="cols">
  <section class="box" aria-labelledby="h-by">
    <div class="box-h">
      <h2 id="h-by">Blocked by</h2>
      <span class="xs muted">last {span(covered || 60)}</span>
    </div>
    <Loadable data={m.data} error={m.error} loading={m.loading} retry={m.refresh} empty={blocked.length === 0} emptyText="Nothing blocked in this window">
      {#snippet children()}
        <div class="bars">
          {#each blocked as b (b.by)}
            <span class="id">{b.by}</span><Meter value={b.count} max={peak} tone="plain" /><span class="num">{count(b.count)}</span>
          {/each}
        </div>
      {/snippet}
    </Loadable>
  </section>

  <section class="box" aria-labelledby="h-cs">
    <div class="box-h">
      <h2 id="h-cs">CrowdSec</h2>
      {#if cs}<StateWord tone={failing ? "bad" : "ok"} word={failing ? "failing" : "connected"} color />{/if}
    </div>
    {#if cs}
      <div class="box-b">
        <dl class="kv">
          <dt>LAPI</dt><dd class="id">{cs.lapi_url}</dd>
          <dt>Pull</dt><dd>every {setting(cs.update_interval_seconds)}</dd>
          <dt>Failures</dt><dd>{cs.failures_in_a_row} in a row</dd>
          {#if cs.last_pull}<dt>Last success</dt><dd>{relative(cs.last_pull)}</dd>{/if}
          {#if cs.appsec_settings}
            <dt>AppSec</dt><dd class="id">{cs.appsec_settings.url}</dd>
            <dt>On timeout</dt><dd>{cs.appsec_settings.fails_open ? "allow" : "block"}</dd>
          {/if}
        </dl>
        {#if cs.last_error}
          <div class="notice n-bad" role="status"><div><span class="strong c-bad">Last pull failed</span><span class="id small wrap-any">{cs.last_error}</span></div></div>
        {/if}
      </div>
    {:else if s.data}
      <div class="box-b">
        <span class="small muted">Not configured. Sites with <span class="id">crowdsec</span> in their plugins need a top-level <span class="id">crowdsec:</span> section.</span>
        {#if pluginsInUse.size}
          <div class="chips">{#each [...pluginsInUse].sort() as p (p)}<span class="chip id">{p}</span>{/each}</div>
        {/if}
      </div>
    {/if}
  </section>
</div>

<!-- SECTION: ACTIVE DECISIONS (BANNED IPS) -->
<section class="box" aria-labelledby="h-decisions">
  <div class="box-h">
    <div>
      <h2 id="h-decisions">Active Decisions</h2>
      {#if decisions}
        <span class="xs muted">{visibleDecisions.length} of {decisions.length} loaded</span>
      {/if}
    </div>
    <div class="acts">
      <div class="seg" role="radiogroup" aria-label="Origin filter">
        <button
          type="button"
          class="seg-btn"
          class:on={originFilter === "all"}
          onclick={() => { originFilter = "all"; void loadDecisions(); }}>All</button>
        <button
          type="button"
          class="seg-btn"
          class:on={originFilter === "local"}
          onclick={() => { originFilter = "local"; void loadDecisions(); }}>Local</button>
        <button
          type="button"
          class="seg-btn"
          class:on={originFilter === "capi"}
          onclick={() => { originFilter = "capi"; void loadDecisions(); }}>Community</button>
      </div>
      {#if session.role === "admin"}
        <button class="btn sm pri" type="button" aria-expanded={banning} onclick={() => { banning = !banning; banError = ""; }}>
          <Icon name={banning ? "close" : "plus"} />{banning ? "Cancel" : "Ban IP / Range"}
        </button>
      {/if}
      <button class="btn sm quiet" type="button" onclick={loadDecisions} disabled={decLoading} title="Refresh decisions">
        <Icon name="refresh" />
      </button>
    </div>
  </div>

  {#if banning}
    <form class="inline-form" onsubmit={addBan} novalidate>
      <div class="field">
        <label for="ban-target">Target IP / CIDR</label>
        <input class="in" id="ban-target" bind:value={banTarget} placeholder="e.g. 198.51.100.99 or 198.51.100.0/24" autocomplete="off" spellcheck="false" />
      </div>
      <div class="field narrow">
        <label for="ban-dur">Duration</label>
        <select class="in" id="ban-dur" bind:value={banDuration}>
          <option value="1h">1 hour</option>
          <option value="4h">4 hours</option>
          <option value="24h">24 hours</option>
          <option value="7d">7 days</option>
          <option value="30d">30 days</option>
        </select>
      </div>
      <div class="field">
        <label for="ban-rsn">Reason / Scenario</label>
        <input class="in" id="ban-rsn" bind:value={banReason} placeholder="e.g. manual ban from conduit" autocomplete="off" />
      </div>
      <div class="acts">
        <button class="btn danger" type="submit" disabled={banBusy} aria-busy={banBusy}>
          {#if banBusy}<span class="spin" aria-hidden="true"></span>{/if}Ban target
        </button>
      </div>
      {#if banError}<span class="xs c-bad" role="alert">{banError}</span>{/if}
    </form>
  {/if}

  <div class="box-b" style="padding-bottom: 0.5rem;">
    <input
      type="search"
      class="in"
      bind:value={searchFilter}
      placeholder="Search banned IP, scenario, or origin..."
      style="width: 100%; max-width: 400px;" />
  </div>

  <Loadable data={decisions} error={decError} loading={decLoading} retry={loadDecisions} empty={visibleDecisions.length === 0} emptyText="No decisions matching filter">
    {#snippet children()}
      <table class="tbl">
        <thead>
          <tr>
            <th scope="col">Target</th>
            <th scope="col">Scope</th>
            <th scope="col">Scenario / Reason</th>
            <th scope="col">Origin</th>
            <th scope="col">Duration</th>
            <th scope="col" style="text-align: right;">Action</th>
          </tr>
        </thead>
        <tbody>
          {#each visibleDecisions as d (d.id ?? d.value)}
            <tr>
              <td><span class="id strong">{d.value}</span></td>
              <td><span class="tag t-mute">{d.scope ?? "Ip"}</span></td>
              <td class="wrap-any small">{d.scenario ?? "—"}</td>
              <td>
                {#if d.origin === "cscli"}
                  <span class="tag t-ember">manual (cscli)</span>
                {:else if d.origin === "crowdsec"}
                  <span class="tag t-bad">crowdsec</span>
                {:else}
                  <span class="tag t-mute">{d.origin ?? "CAPI"}</span>
                {/if}
              </td>
              <td class="small muted">{d.duration ?? "—"}</td>
              <td style="text-align: right;">
                {#if session.role === "admin"}
                  <Confirm sm label="Unban" confirm="Unban {d.value}" run={() => unban(d.value)} />
                {:else}
                  <span class="xs muted">Admin only</span>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/snippet}
  </Loadable>
</section>

<!-- SECTION: WHITELIST MANAGEMENT -->
<section class="box" aria-labelledby="h-whitelist">
  <div class="box-h">
    <div>
      <h2 id="h-whitelist">Whitelist Management</h2>
      {#if whitelist}
        <span class="xs muted">
          {whitelist.ip.length} IPs, {whitelist.cidr.length} CIDRs
          {#if whitelist.file} · <span class="id">{whitelist.file}</span>{/if}
        </span>
      {/if}
    </div>
    <div class="acts">
      {#if session.role === "admin"}
        <button class="btn sm pri" type="button" aria-expanded={addingWl} onclick={() => { addingWl = !addingWl; wlAddError = ""; }}>
          <Icon name={addingWl ? "close" : "plus"} />{addingWl ? "Cancel" : "Add to Whitelist"}
        </button>
      {/if}
      <button class="btn sm quiet" type="button" onclick={loadWhitelist} disabled={wlLoading} title="Refresh whitelist">
        <Icon name="refresh" />
      </button>
    </div>
  </div>

  {#if addingWl}
    <form class="inline-form" onsubmit={addWhitelistEntry} novalidate>
      <div class="field narrow">
        <label for="wl-kind">Type</label>
        <select class="in" id="wl-kind" bind:value={wlKind}>
          <option value="ip">Single IP</option>
          <option value="cidr">CIDR Range</option>
        </select>
      </div>
      <div class="field" style="flex: 1;">
        <label for="wl-val">{wlKind === "ip" ? "IP Address" : "CIDR Range"}</label>
        <input class="in" id="wl-val" bind:value={wlValue} placeholder={wlKind === "ip" ? "e.g. 182.10.131.205" : "e.g. 10.122.95.0/24"} autocomplete="off" spellcheck="false" />
      </div>
      <div class="acts">
        <button class="btn pri" type="submit" disabled={wlBusy} aria-busy={wlBusy}>
          {#if wlBusy}<span class="spin" aria-hidden="true"></span>{/if}Add
        </button>
      </div>
      {#if wlAddError}<span class="xs c-bad" role="alert">{wlAddError}</span>{/if}
    </form>
  {/if}

  <Loadable data={whitelist} error={wlError} loading={wlLoading} retry={loadWhitelist}>
    {#snippet children(wl)}
      <div class="box-b" style="display: flex; flex-direction: column; gap: 1.25rem;">
        <div>
          <span class="small muted" style="display: block; margin-bottom: 0.5rem; font-weight: 500;">
            Whitelisted IP Addresses ({wl.ip.length})
          </span>
          {#if wl.ip.length === 0}
            <span class="xs muted">No specific IP addresses whitelisted.</span>
          {:else}
            <div style="display: flex; flex-wrap: wrap; gap: 0.5rem;">
              {#each wl.ip as ip (ip)}
                <span class="chip" style="display: inline-flex; align-items: center; gap: 0.5rem; padding: 0.3rem 0.6rem;">
                  <span class="id strong">{ip}</span>
                  {#if session.role === "admin"}
                    <Confirm sm label="×" confirm="Remove {ip}" run={() => removeWhitelistEntry("ip", ip)} />
                  {/if}
                </span>
              {/each}
            </div>
          {/if}
        </div>

        <div>
          <span class="small muted" style="display: block; margin-bottom: 0.5rem; font-weight: 500;">
            Whitelisted CIDR Subnets ({wl.cidr.length})
          </span>
          {#if wl.cidr.length === 0}
            <span class="xs muted">No CIDR ranges whitelisted.</span>
          {:else}
            <div style="display: flex; flex-wrap: wrap; gap: 0.5rem;">
              {#each wl.cidr as cidr (cidr)}
                <span class="chip" style="display: inline-flex; align-items: center; gap: 0.5rem; padding: 0.3rem 0.6rem;">
                  <span class="id">{cidr}</span>
                  {#if session.role === "admin"}
                    <Confirm sm label="×" confirm="Remove {cidr}" run={() => removeWhitelistEntry("cidr", cidr)} />
                  {/if}
                </span>
              {/each}
            </div>
          {/if}
        </div>
      </div>
    {/snippet}
  </Loadable>
</section>
