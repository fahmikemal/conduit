<script lang="ts">
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import Select, { type SelectOption } from "../components/Select.svelte";
  import Spark from "../components/Spark.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, send } from "../lib/api";
  import { count, relative, setting, span } from "../lib/format";
  import { status, summary } from "../lib/live.svelte";
  import { session } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { CrowdSecDecision, WhitelistStatus, ThreatResponse, ThreatEvent } from "../lib/types";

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

  // Sub-tabs navigation & view toggle
  let activeTab = $state<"access" | "threats" | "limits" | "bots">("access");
  let accessView = $state<"banned" | "whitelist">("banned");

  // Threat Monitor state
  let threatsData = $state<ThreatResponse | null>(null);
  let threatsLoading = $state(false);
  let threatsError = $state<ApiError | null>(null);
  let threatSearch = $state("");
  let threatCategoryFilter = $state<string>("all");

  const CATEGORY_META: Record<string, { label: string; tone: "bad" | "warn" | "ember" | "mute" }> = {
    sqli: { label: "SQL Injection", tone: "bad" },
    rce: { label: "Remote Code Exec", tone: "bad" },
    traversal: { label: "Path Traversal", tone: "warn" },
    xss: { label: "Cross-Site Scripting", tone: "warn" },
    php: { label: "PHP Exploits", tone: "ember" },
    ssrf: { label: "SSRF Probe", tone: "ember" },
    dotfiles: { label: "Dotfiles Probing", tone: "mute" },
    scanners: { label: "Security Scanners", tone: "mute" },
    spam: { label: "Spam Bot", tone: "mute" },
  };

  const categoryOptions = $derived.by<SelectOption[]>(() => {
    const stats = threatsData?.stats?.categories ?? [];
    const totalEvents = threatsData?.events?.length ?? 0;
    return [
      { value: "all", label: "All Categories", count: totalEvents },
      ...Object.entries(CATEGORY_META).map(([key, meta]) => {
        const catStat = stats.find((c) => c.category === key);
        return {
          value: key,
          label: meta.label,
          tone: meta.tone,
          count: catStat?.total,
        };
      }),
    ];
  });

  async function loadThreats(): Promise<void> {
    threatsLoading = true;
    try {
      threatsData = await get<ThreatResponse>("/api/v1/security/threats");
      threatsError = null;
    } catch (e) {
      threatsError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      threatsLoading = false;
    }
  }

  $effect(() => {
    if (activeTab === "threats" && !threatsData && !threatsLoading) {
      loadThreats();
    }
  });

  const protectedSites = $derived((s.data?.sites ?? []).filter((site) => site.plugins.includes("block_exploits")));

  const filteredThreatEvents = $derived.by<ThreatEvent[]>(() => {
    const events = threatsData?.events ?? [];
    const q = threatSearch.trim().toLowerCase();
    return events.filter((e) => {
      if (threatCategoryFilter !== "all" && e.category !== threatCategoryFilter) {
        return false;
      }
      if (!q) return true;
      return (
        e.client_ip.toLowerCase().includes(q) ||
        e.site.toLowerCase().includes(q) ||
        e.rule.toLowerCase().includes(q) ||
        e.uri.toLowerCase().includes(q) ||
        e.category.toLowerCase().includes(q)
      );
    });
  });

  const topCategory = $derived.by(() => {
    const cats = threatsData?.stats?.categories ?? [];
    if (!cats.length || !cats[0]) return null;
    let top = cats[0];
    for (const c of cats) {
      if (c && c.total > top.total) top = c;
    }
    return top.total > 0 ? top : null;
  });

  const catPeak = $derived(
    Math.max(1, ...(threatsData?.stats?.categories ?? []).map((c) => c.total))
  );

  async function banThreatIp(targetIp: string, cat: string, rule: string): Promise<void> {
    try {
      await send("POST", "/api/v1/security/ban", {
        value: targetIp,
        duration: "24h",
        reason: `Auto-ban from Threat Monitor: ${cat} (${rule})`,
      });
      toast("ok", `Banned ${targetIp}`, "Duration 24h");
      loadDecisions();
    } catch (e) {
      toast("bad", `Failed to ban ${targetIp}`, failure(e));
    }
  }

  async function whitelistThreatIp(targetIp: string): Promise<void> {
    try {
      await send("POST", "/api/v1/security/whitelist", {
        kind: "ip",
        value: targetIp,
      });
      toast("ok", `Added to whitelist`, `IP ${targetIp}`);
      loadWhitelist();
    } catch (e) {
      toast("bad", `Failed to whitelist ${targetIp}`, failure(e));
    }
  }

  // Decisions state
  let decisions = $state<CrowdSecDecision[] | null>(null);
  let decLoading = $state(false);
  let decError = $state<ApiError | null>(null);
  let searchFilter = $state("");

  async function loadDecisions(): Promise<void> {
    if (!cs) return;
    decLoading = true;
    try {
      // Filter strictly to local decisions (crowdsec and cscli),
      // omitting the 15,000+ global CAPI community blocklist.
      const res = await get<{ decisions: CrowdSecDecision[] }>("/api/v1/security/decisions?origins=crowdsec,cscli");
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
  let wlSearch = $state("");
  let wlTypeFilter = $state<"all" | "ip" | "cidr">("all");

  interface WhitelistItem {
    kind: "ip" | "cidr";
    value: string;
    category: string;
  }

  function categorizeWhitelistEntry(val: string, kind: "ip" | "cidr"): string {
    if (val === "127.0.0.1" || val === "::1") return "Localhost";
    if (val.startsWith("10.122.") || val.startsWith("192.168.") || val.startsWith("172.16.")) return "Internal Network";
    if (val.startsWith("100.64.")) return "Carrier-Grade NAT";
    if (
      val.startsWith("173.245.") ||
      val.startsWith("103.21.") ||
      val.startsWith("103.22.") ||
      val.startsWith("103.31.") ||
      val.startsWith("141.101.") ||
      val.startsWith("108.162.") ||
      val.startsWith("190.93.") ||
      val.startsWith("188.114.") ||
      val.startsWith("197.234.") ||
      val.startsWith("198.41.") ||
      val.startsWith("162.158.") ||
      val.startsWith("104.16.") ||
      val.startsWith("104.24.") ||
      val.startsWith("172.64.") ||
      val.startsWith("131.0.") ||
      val.startsWith("2400:cb00") ||
      val.startsWith("2606:4700") ||
      val.startsWith("2803:f800") ||
      val.startsWith("2405:b500") ||
      val.startsWith("2405:8100") ||
      val.startsWith("2a06:98c0") ||
      val.startsWith("2c0f:f248")
    ) {
      return "Cloudflare Proxy";
    }
    return kind === "ip" ? "Trusted Address" : "Custom Subnet";
  }

  const allWhitelistEntries = $derived.by<WhitelistItem[]>(() => {
    if (!whitelist) return [];
    const ips: WhitelistItem[] = (whitelist.ip ?? []).map((v) => ({
      kind: "ip",
      value: v,
      category: categorizeWhitelistEntry(v, "ip"),
    }));
    const cidrs: WhitelistItem[] = (whitelist.cidr ?? []).map((v) => ({
      kind: "cidr",
      value: v,
      category: categorizeWhitelistEntry(v, "cidr"),
    }));
    return [...ips, ...cidrs];
  });

  const visibleWhitelist = $derived.by<WhitelistItem[]>(() => {
    let list = allWhitelistEntries;
    if (wlTypeFilter === "ip") list = list.filter((i) => i.kind === "ip");
    else if (wlTypeFilter === "cidr") list = list.filter((i) => i.kind === "cidr");

    const term = wlSearch.trim().toLowerCase();
    if (term) {
      list = list.filter(
        (i) =>
          i.value.toLowerCase().includes(term) ||
          i.category.toLowerCase().includes(term)
      );
    }
    return list;
  });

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

<!-- SUB-TABS NAVIGATION -->
<div class="seg" role="tablist" aria-label="Security sections" style="align-self: flex-start; margin-bottom: 0.25rem;">
  <button
    type="button"
    class="seg-btn"
    class:on={activeTab === "access"}
    role="tab"
    aria-selected={activeTab === "access"}
    onclick={() => (activeTab = "access")}>
    <Icon name="security" />Access Control
  </button>
  <button
    type="button"
    class="seg-btn"
    class:on={activeTab === "threats"}
    role="tab"
    aria-selected={activeTab === "threats"}
    onclick={() => (activeTab = "threats")}>
    <Icon name="overview" />Threat Monitor
  </button>
  <button
    type="button"
    class="seg-btn"
    class:on={activeTab === "limits"}
    role="tab"
    aria-selected={activeTab === "limits"}
    onclick={() => (activeTab = "limits")}>
    <Icon name="configuration" />Rate Limiting
  </button>
  <button
    type="button"
    class="seg-btn"
    class:on={activeTab === "bots"}
    role="tab"
    aria-selected={activeTab === "bots"}
    onclick={() => (activeTab = "bots")}>
    <Icon name="audit" />Bot & Policy
  </button>
</div>

{#if activeTab === "access"}
  <!-- METRICS SUMMARY BOX -->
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

  <!-- TWO-COLUMN WORKSPACE: ACCESS MANAGEMENT (LEFT) & STATUS SIDEBAR (RIGHT) -->
  <div class="cols wide">
    <!-- PRIMARY: ACCESS MANAGEMENT (TABLE, FILTERS, SWITCHER) -->
    <section class="box" aria-labelledby="h-access">
      <div class="box-h">
        <div style="display: flex; align-items: center; gap: 14px; flex-wrap: wrap;">
          <h2 id="h-access">Access Management</h2>
          <div class="seg" role="radiogroup" aria-label="Access view selector">
            <button
              type="button"
              class="seg-btn"
              class:on={accessView === "banned"}
              onclick={() => { accessView = "banned"; }}>
              Banned IPs ({decisions?.length ?? 0})
            </button>
            <button
              type="button"
              class="seg-btn"
              class:on={accessView === "whitelist"}
              onclick={() => { accessView = "whitelist"; }}>
              Whitelist ({allWhitelistEntries.length})
            </button>
          </div>
        </div>

        <div class="acts">
          {#if accessView === "banned"}
            {#if session.role === "admin"}
              <button class="btn sm pri" type="button" aria-expanded={banning} onclick={() => { banning = !banning; banError = ""; }}>
                <Icon name={banning ? "close" : "plus"} />{banning ? "Cancel" : "Ban IP / Range"}
              </button>
            {/if}
            <button class="btn sm quiet" type="button" onclick={loadDecisions} disabled={decLoading} title="Refresh decisions">
              <Icon name="refresh" />
            </button>
          {:else}
            {#if session.role === "admin"}
              <button class="btn sm pri" type="button" aria-expanded={addingWl} onclick={() => { addingWl = !addingWl; wlAddError = ""; }}>
                <Icon name={addingWl ? "close" : "plus"} />{addingWl ? "Cancel" : "Add to Whitelist"}
              </button>
            {/if}
            <button class="btn sm quiet" type="button" onclick={loadWhitelist} disabled={wlLoading} title="Refresh whitelist">
              <Icon name="refresh" />
            </button>
          {/if}
        </div>
      </div>

    <!-- INLINE FORM: BAN IP -->
    {#if accessView === "banned" && banning}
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

    <!-- INLINE FORM: WHITELIST ENTRY -->
    {#if accessView === "whitelist" && addingWl}
      <form class="inline-form" onsubmit={addWhitelistEntry} novalidate>
        <div class="field narrow">
          <label for="wl-kind">Type</label>
          <select class="in" id="wl-kind" bind:value={wlKind}>
            <option value="ip">Single IP</option>
            <option value="cidr">CIDR Subnet</option>
          </select>
        </div>
        <div class="field" style="flex: 1;">
          <label for="wl-val">{wlKind === "ip" ? "IP Address" : "CIDR Subnet"}</label>
          <input class="in" id="wl-val" bind:value={wlValue} placeholder={wlKind === "ip" ? "e.g. 182.10.131.205" : "e.g. 10.122.95.0/24"} autocomplete="off" spellcheck="false" />
        </div>
        <div class="acts">
          <button class="btn pri" type="submit" disabled={wlBusy} aria-busy={wlBusy}>
            {#if wlBusy}<span class="spin" aria-hidden="true"></span>{/if}Add entry
          </button>
        </div>
        {#if wlAddError}<span class="xs c-bad" role="alert">{wlAddError}</span>{/if}
      </form>
    {/if}

    <!-- VIEW 1: BANNED IPS TABLE -->
    {#if accessView === "banned"}
      <div class="box-b" style="padding-bottom: 0.5rem; display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 0.75rem;">
        <input
          type="search"
          class="in"
          bind:value={searchFilter}
          placeholder="Search banned IP, scenario, or reason..."
          style="width: 100%; max-width: 380px;" />
        <span class="xs muted">
          {visibleDecisions.length} active {visibleDecisions.length === 1 ? "ban" : "bans"} from local rules
        </span>
      </div>

      <Loadable data={decisions} error={decError} loading={decLoading} retry={loadDecisions} empty={visibleDecisions.length === 0} emptyText="No active local bans">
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
                      <span class="tag t-mute">{d.origin ?? "local"}</span>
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

    <!-- VIEW 2: WHITELIST TABLE -->
    {:else}
      <div class="box-b" style="padding-bottom: 0.5rem; display: flex; flex-wrap: wrap; justify-content: space-between; gap: 0.75rem; align-items: center;">
        <input
          type="search"
          class="in"
          bind:value={wlSearch}
          placeholder="Search whitelisted IP or subnet..."
          style="width: 100%; max-width: 360px;" />

        <div class="seg" role="radiogroup" aria-label="Whitelist type filter">
          <button
            type="button"
            class="seg-btn"
            class:on={wlTypeFilter === "all"}
            onclick={() => { wlTypeFilter = "all"; }}>All ({allWhitelistEntries.length})</button>
          <button
            type="button"
            class="seg-btn"
            class:on={wlTypeFilter === "ip"}
            onclick={() => { wlTypeFilter = "ip"; }}>IPs ({whitelist?.ip.length ?? 0})</button>
          <button
            type="button"
            class="seg-btn"
            class:on={wlTypeFilter === "cidr"}
            onclick={() => { wlTypeFilter = "cidr"; }}>Subnets ({whitelist?.cidr.length ?? 0})</button>
        </div>
      </div>

      <Loadable data={whitelist} error={wlError} loading={wlLoading} retry={loadWhitelist} empty={visibleWhitelist.length === 0} emptyText={wlSearch ? "No whitelist entries matching search" : "No whitelist entries configured"}>
        {#snippet children()}
          <table class="tbl">
            <thead>
              <tr>
                <th scope="col">Entry / Target</th>
                <th scope="col">Type</th>
                <th scope="col">Category</th>
                <th scope="col" style="text-align: right;">Action</th>
              </tr>
            </thead>
            <tbody>
              {#each visibleWhitelist as item (item.kind + ':' + item.value)}
                <tr>
                  <td><span class="id strong">{item.value}</span></td>
                  <td>
                    {#if item.kind === "ip"}
                      <span class="tag t-ember">IP</span>
                    {:else}
                      <span class="tag t-mute">CIDR</span>
                    {/if}
                  </td>
                  <td class="small muted">{item.category}</td>
                  <td style="text-align: right;">
                    {#if session.role === "admin"}
                      <Confirm sm label="Remove" confirm="Remove {item.value}" run={() => removeWhitelistEntry(item.kind, item.value)} />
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
    {/if}
  </section>

  <!-- SECONDARY: TELEMETRY & PROVIDER STATUS -->
  <div class="stack">
    <!-- CROWDSEC STATUS -->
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

    <!-- BLOCKED BY -->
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
  </div>
</div>

{:else if activeTab === "threats"}
  <!-- THREAT MONITOR SUMMARY FIGURES -->
  <section class="box" aria-label="Threat summary">
    <div class="figs">
      <div class="fig">
        <span class="xs muted">Attacks Blocked</span>
        <b>{threatsData ? count(threatsData.stats.total_blocked) : "—"}</b>
        <span class="xs muted">{threatsData ? `${count(threatsData.stats.total_logged)} logged (alert only)` : "In-memory telemetry"}</span>
      </div>
      <div class="fig">
        <span class="xs muted">Detection Engine</span>
        <b>Aho-Corasick</b>
        <div><StateWord tone="ok" word="Enforcing" color /></div>
      </div>
      <div class="fig">
        <span class="xs muted">Top Attack Vector</span>
        <b>{topCategory ? (CATEGORY_META[topCategory.category]?.label ?? topCategory.category) : "None"}</b>
        <span class="xs muted">{topCategory ? `${count(topCategory.total)} detections` : "Clean traffic"}</span>
      </div>
      <div class="fig">
        <span class="xs muted">Protected Sites</span>
        <b>{protectedSites.length} <small>of {s.data?.sites?.length ?? 0}</small></b>
        <span class="xs muted">block_exploits enabled</span>
      </div>
    </div>
  </section>

  <!-- TWO-COLUMN WORKSPACE: THREAT EVENT LOG (LEFT) & THREAT BREAKDOWN (RIGHT) -->
  <div class="cols threats-cols">
    <!-- PRIMARY: LIVE THREAT EVENTS -->
    <section class="box" aria-labelledby="h-threats">
      <div class="box-h">
        <div style="display: flex; align-items: center; gap: 12px; flex-wrap: wrap;">
          <h2 id="h-threats">Threat Activity Feed</h2>
          <span class="tag t-ok">Real-time DFA</span>
        </div>
        <div class="acts">
          <button class="btn sm quiet" type="button" onclick={loadThreats} disabled={threatsLoading} title="Refresh threat events">
            <Icon name="refresh" />
          </button>
        </div>
      </div>

      <!-- FEED TOOLBAR: SEARCH & CUSTOM CATEGORY FILTER -->
      <div class="feed-toolbar">
        <div class="feed-filters">
          <div class="feed-search-wrap">
            <svg class="feed-search-ico" viewBox="0 0 24 24" aria-hidden="true">
              <circle cx="11" cy="11" r="7" stroke="currentColor" stroke-width="1.75" fill="none"></circle>
              <path d="M16 16l4.5 4.5" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"></path>
            </svg>
            <input
              type="search"
              class="feed-search-in"
              bind:value={threatSearch}
              placeholder="Search IP, URI, rule, or site..."
              aria-label="Search threat events" />
            {#if threatSearch}
              <button
                type="button"
                class="feed-search-clear"
                onclick={() => (threatSearch = "")}
                aria-label="Clear search">
                <Icon name="close" cls="ico" />
              </button>
            {/if}
          </div>

          <Select
            bind:value={threatCategoryFilter}
            options={categoryOptions}
            placeholder="All Categories"
            ariaLabel="Filter threats by category"
            minWidth="175px" />

          {#if threatSearch || threatCategoryFilter !== "all"}
            <button
              type="button"
              class="btn quiet sm"
              onclick={() => {
                threatSearch = "";
                threatCategoryFilter = "all";
              }}
              title="Reset search and category filter">
              Clear
            </button>
          {/if}
        </div>

        <div class="feed-counter">
          <span class="xs muted nowrap">
            <b class="feed-count-num">{filteredThreatEvents.length}</b> {filteredThreatEvents.length === 1 ? "event" : "events"} recorded
          </span>
        </div>
      </div>

      <Loadable data={threatsData} error={threatsError} loading={threatsLoading} retry={loadThreats} empty={filteredThreatEvents.length === 0} emptyText="No threat events recorded in buffer">
        {#snippet children()}
          <div class="feed-table-wrap">
            <table class="tbl feed-tbl">
              <thead>
                <tr>
                  <th class="col-time" scope="col">Time</th>
                  <th class="col-ip" scope="col">Attacker IP</th>
                  <th class="col-target" scope="col">Target & URI</th>
                  <th class="col-threat" scope="col">Threat & Rule</th>
                  <th class="col-action" scope="col">Action</th>
                  <th class="col-mitigation" scope="col">Mitigation</th>
                </tr>
              </thead>
              <tbody>
                {#each filteredThreatEvents as evt (evt.id)}
                  {@const meta = CATEGORY_META[evt.category] ?? { label: evt.category, tone: "mute" }}
                  <tr>
                    <td class="col-time small muted nowrap" title={evt.timestamp}>
                      {relative(evt.timestamp)}
                    </td>
                    <td class="col-ip" data-l="Attacker">
                      <span class="id strong nowrap" style="font-size: 12px;">{evt.client_ip}</span>
                    </td>
                    <td class="col-target" data-l="Target">
                      <div class="feed-target-cell">
                        <span class="chip id xs cut" style="align-self: flex-start; max-width: 100%;" title={evt.site}>{evt.site}</span>
                        <span class="cut small feed-uri" title="{evt.method} {evt.uri}">
                          <b class="feed-method">{evt.method}</b> {evt.uri}
                        </span>
                      </div>
                    </td>
                    <td class="col-threat" data-l="Threat">
                      <div class="feed-threat-cell">
                        <span class="tag t-{meta.tone} cut" style="align-self: flex-start; max-width: 100%;">{meta.label}</span>
                        <span class="xs muted id cut" title="{evt.rule} ({evt.place})">{evt.rule} ({evt.place})</span>
                      </div>
                    </td>
                    <td class="col-action st" data-l="Action">
                      {#if evt.action === "block"}
                        <span class="tag t-bad">Blocked</span>
                      {:else}
                        <span class="tag t-mute">Logged</span>
                      {/if}
                    </td>
                    <td class="col-mitigation" data-l="Mitigation">
                      <div class="acts feed-mitigation-acts">
                        {#if session.role === "admin" && evt.client_ip !== "-"}
                          <Confirm sm label="Ban" confirm="Ban {evt.client_ip} for 24h?" run={() => banThreatIp(evt.client_ip, evt.category, evt.rule)} />
                          <Confirm sm label="Whitelist" confirm="Whitelist {evt.client_ip}?" run={() => whitelistThreatIp(evt.client_ip)} />
                        {:else}
                          <span class="xs muted">—</span>
                        {/if}
                      </div>
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/snippet}
      </Loadable>
    </section>

    <!-- SECONDARY: THREAT CATEGORIES & ENGINE STATUS (RIGHT SIDEBAR) -->
    <div class="stack">
      <!-- ATTACK CATEGORIES DISTRIBUTION -->
      <section class="box" aria-labelledby="h-cats">
        <div class="box-h">
          <h2 id="h-cats">Attack Categories</h2>
          <span class="xs muted">In-Memory DFA</span>
        </div>
        <div class="box-b" style="padding: 0;">
          <div class="threat-bars">
            {#each (threatsData?.stats?.categories ?? []) as cat (cat.category)}
              {@const meta = CATEGORY_META[cat.category] ?? { label: cat.category, tone: "plain" }}
              <span class="id small" title={meta.label}>{meta.label}</span>
              <Meter value={cat.total} max={catPeak} tone={cat.blocked > 0 ? "bad" : "plain"} />
              <span class="num small">{count(cat.total)}</span>
            {/each}
          </div>
        </div>
      </section>

      <!-- ENGINE SPECS -->
      <section class="box" aria-labelledby="h-specs">
        <div class="box-h">
          <h2 id="h-specs">WAF Specifications</h2>
          <span class="tag t-ok">Zero Regex Backtrack</span>
        </div>
        <div class="box-b">
          <dl class="kv">
            <dt>Algorithm</dt><dd>Aho-Corasick Automaton</dd>
            <dt>Execution</dt><dd>Deterministic Finite (DFA)</dd>
            <dt>Time Cost</dt><dd class="id">O(N) linear to request length</dd>
            <dt>Inspected</dt><dd>URI Path, Query, User-Agent, Headers</dd>
            <dt>Protection</dt><dd>{protectedSites.length} sites active</dd>
          </dl>
        </div>
      </section>
    </div>
  </div>

{:else if activeTab === "limits"}
  <!-- FASE 3: RATE LIMITING TAB -->
  <section class="box">
    <div class="box-h">
      <div>
        <h2>Rate Limiting & Traffic Protection</h2>
        <span class="xs muted">Fase 3 Roadmap · Integrated with limits.rs</span>
      </div>
      <div class="chips">
        <span class="chip">Under Attack Mode <b>Standby</b></span>
      </div>
    </div>
    <div class="box-b">
      <p class="small muted">
        Proteksi DDoS dan pembatasan frekuensi request per-client menggunakan Count-Min Sketch memory-safe (64 KiB per plugin).
      </p>
    </div>
  </section>

{:else if activeTab === "bots"}
  <!-- FASE 4: BOT & POLICIES TAB -->
  <section class="box">
    <div class="box-h">
      <div>
        <h2>Bot & Crawler Policies</h2>
        <span class="xs muted">Fase 4 & 5 Roadmap</span>
      </div>
    </div>
    <div class="box-b">
      <p class="small muted">
        Manajemen pemblokiran crawler AI agresif (Bytespider, ClaudeBot, GPTBot) dan kebijakan Geo-IP per negara.
      </p>
    </div>
  </section>
{/if}

<style>
  @container cd (min-width: 1000px) {
    .threats-cols {
      display: grid;
      grid-template-columns: minmax(0, 1fr) minmax(350px, 390px);
      gap: 20px;
      align-items: start;
    }
  }
  .threat-bars {
    display: grid;
    grid-template-columns: minmax(130px, auto) minmax(60px, 1fr) 28px;
    align-items: center;
    gap: 12px;
    padding: var(--pad);
  }
  .threat-bars .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
    font-family: var(--mono);
  }
  .threats-cols .kv {
    grid-template-columns: 100px minmax(0, 1fr);
    gap: 10px 14px;
  }
  .feed-toolbar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 12px var(--pad);
    border-bottom: 1px solid var(--line);
    background: var(--surface);
    flex-wrap: wrap;
  }
  .feed-filters {
    display: flex;
    align-items: center;
    gap: 10px;
    flex: 1 1 300px;
    flex-wrap: wrap;
  }
  .feed-search-wrap {
    position: relative;
    display: flex;
    align-items: center;
    flex: 1 1 200px;
    max-width: 320px;
  }
  .feed-search-ico {
    position: absolute;
    left: 10px;
    width: 15px;
    height: 15px;
    color: var(--muted);
    pointer-events: none;
  }
  .feed-search-in {
    width: 100%;
    height: 38px;
    padding: 0 30px 0 34px;
    border: 1px solid var(--line-2);
    border-radius: 8px;
    background: var(--surface);
    color: var(--ink);
    font: inherit;
    font-size: 13.5px;
    transition: border-color 0.15s, box-shadow 0.15s;
  }
  .feed-search-in::placeholder {
    color: var(--muted);
  }
  .feed-search-in:focus {
    outline: none;
    border-color: var(--ember);
    box-shadow: 0 0 0 2px var(--ember-soft);
  }
  .feed-search-clear {
    position: absolute;
    right: 8px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 20px;
    height: 20px;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--muted);
    cursor: pointer;
    border-radius: 4px;
  }
  .feed-search-clear:hover {
    color: var(--ink);
  }
  .feed-search-clear :global(.ico) {
    width: 14px;
    height: 14px;
  }
  .feed-counter {
    display: flex;
    align-items: center;
  }
  .feed-count-num {
    color: var(--ink);
    font-weight: 600;
  }
  .feed-table-wrap {
    overflow-x: auto;
    width: 100%;
  }
  .feed-tbl {
    width: 100%;
    table-layout: fixed;
  }
  .feed-tbl th {
    padding: 10px 6px;
    background: var(--sunk);
    border-bottom: 1px solid var(--line);
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    text-align: left;
  }
  .feed-tbl td {
    padding: 10px 6px;
    height: auto;
    min-height: var(--row);
  }
  .feed-tbl .col-time {
    width: 72px;
    padding-left: var(--pad) !important;
  }
  .feed-tbl .col-ip {
    width: 148px;
    padding-left: 8px;
    padding-right: 8px;
  }
  .feed-tbl .col-ip .id {
    display: block;
  }
  .feed-tbl .col-target {
    width: auto;
    min-width: 220px;
  }
  .feed-tbl .col-threat {
    width: 200px;
  }
  .feed-tbl .col-action {
    width: 92px;
    text-align: center;
    padding-left: 8px;
    padding-right: 8px;
  }
  .feed-tbl .col-mitigation {
    min-width: 180px;
    width: 180px;
    text-align: right;
    padding-right: var(--pad) !important;
    white-space: normal;
  }
  .feed-mitigation-acts {
    justify-content: flex-end;
    gap: 6px;
    flex-wrap: wrap;
  }
  /* Mobile/tablet: follow the global stacked-table pattern so the feed never
     forces horizontal scrolling. Wide table only on larger boxes. Label comes
     from data-l, same as the other console tables. */
  @container box (max-width: 760px) {
    .feed-tbl .col-mitigation {
      width: auto;
      min-width: 0;
      text-align: left;
      padding-right: 0 !important;
    }
    .feed-mitigation-acts {
      justify-content: flex-start;
      width: 100%;
    }
  }
  .feed-mitigation-acts :global(.confirm) {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .feed-mitigation-acts :global(.btn.sm) {
    white-space: nowrap;
  }
  .feed-threat-cell .tag {
    max-width: 100%;
  }
  .feed-target-cell {
    overflow-wrap: anywhere;
  }
  .feed-target-cell,
  .feed-threat-cell {
    display: flex;
    flex-direction: column;
    gap: 3px;
    min-width: 0;
  }
  .feed-uri {
    font-family: var(--mono);
    color: var(--ink);
    font-size: 13px;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .feed-method {
    color: var(--muted);
    font-weight: 600;
  }
</style>
