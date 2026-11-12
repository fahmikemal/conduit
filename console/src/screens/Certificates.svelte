<script lang="ts">
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { clock, date, relative, when } from "../lib/format";
  import { certLabel, EXPIRING_DAYS, type Tone } from "../lib/health";
  import { status } from "../lib/live.svelte";
  import { href, route, setQuery } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import type { AcmeSite, Certificate } from "../lib/types";
  import { rowPick } from "../lib/rowpick";

  const s = status();

  interface Row {
    name: string;
    hosts: string[];
    source: "ACME" | "File";
    cert: Certificate | null;
    acme: AcmeSite | null;
    days: number | null;
    left: number;
    tone: Tone;
    word: string;
  }

  const rows = $derived.by((): Row[] => {
    if (!s.data) return [];
    const acme = new Map((s.data.acme?.sites ?? []).map((a) => [a.id, a]));
    const out: Row[] = [];
    const seen = new Set<string>();
    const now = Date.now();
    for (const c of s.data.certificates) {
      const name = certLabel(c.name);
      const a = c.name.startsWith("acme:") ? (acme.get(name) ?? null) : null;
      if (a) seen.add(a.id);
      const start = Date.parse(c.not_before);
      const end = Date.parse(c.not_after);
      const left = end > start ? Math.max(0, Math.min(1, (end - now) / (end - start))) : 0;
      const [tone, word]: [Tone, string] = a?.last_error
        ? ["bad", "Failing"]
        : c.expires_in_days < 0
          ? ["bad", "Expired"]
          : c.expires_in_days <= EXPIRING_DAYS
            ? ["warn", "Expiring"]
            : ["ok", "Valid"];
      out.push({ name, hosts: c.names, source: a ? "ACME" : "File", cert: c, acme: a, days: c.expires_in_days, left, tone, word });
    }
    // ACME sites without a certificate yet (first order pending or failing).
    for (const a of acme.values())
      if (!seen.has(a.id))
        out.push({ name: a.id, hosts: a.hosts, source: "ACME", cert: null, acme: a, days: null, left: 0, tone: a.last_error ? "bad" : "off", word: a.last_error ? "Failing" : "Pending" });
    const rank = { bad: 0, warn: 1, off: 2, ok: 3 } as const;
    return out.sort((x, y) => rank[x.tone] - rank[y.tone] || (x.days ?? -1) - (y.days ?? -1) || x.name.localeCompare(y.name));
  });

  function hostOf(url: string): string {
    try {
      return new URL(url).host;
    } catch {
      return url;
    }
  }

  const expiring = $derived(rows.filter((r) => r.tone === "warn" || r.tone === "bad").length);
  const selectedName = $derived(route.query.get("c") ?? rows[0]?.name ?? null);
  const sel = $derived(rows.find((r) => r.name === selectedName) ?? null);
</script>

<div class="head">
  <div class="head-t">
    <h1 tabindex="-1">Certificates</h1>
    {#if s.data}
      <div class="chips">
        <span class="chip"><b>{rows.length}</b> total</span>
        {#if expiring}<span class="chip"><b>{expiring}</b> need attention</span>{/if}
      </div>
    {/if}
  </div>
</div>

<div class="cols wide">
  <section class="box" aria-label="All certificates">
    <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={rows.length === 0} emptyText="No certificates: every listener is plain HTTP">
      {#snippet children()}
        <table class="tbl">
          <thead>
            <tr><th scope="col">Name</th><th scope="col">Hosts</th><th scope="col">Source</th><th scope="col">Expires</th><th scope="col">State</th></tr>
          </thead>
          <tbody use:rowPick>
            {#each rows as r (r.name)}
              <tr class:sel={r.name === selectedName}>
                <td><button type="button" class="rowbtn" aria-pressed={r.name === selectedName} onclick={() => setQuery("c", r.name)}>{r.name}</button></td>
                <td class="id c1">{r.hosts[0] ?? ""}{#if r.hosts.length > 1}{" "}<span class="xs muted">+{r.hosts.length - 1}</span>{/if}</td>
                <td class="small hide-s">{r.source}</td>
                <td class="c2">
                  {#if r.days !== null}
                    <span class="cellbar"><span class="strong">{r.days} d</span><Meter value={r.left} tone={r.tone === "bad" ? "bad" : r.tone === "warn" ? "warn" : ""} /></span>
                  {:else}<span class="small muted">not issued</span>{/if}
                </td>
                <td class="st"><StateWord tone={r.tone} word={r.word} /></td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/snippet}
    </Loadable>
  </section>

  {#if sel}
    <section class="box" aria-labelledby="h-cert">
      <div class="box-h">
        <h2 id="h-cert" class="id">{sel.name}</h2>
        <StateWord tone={sel.tone} word={sel.acme?.last_error ? "Renewal failing" : sel.word} color />
      </div>
      <div class="box-b">
        <dl class="kv">
          <dt>Hosts</dt>
          <dd class="id">{#each sel.hosts as h, i (h)}{#if i}<br />{/if}{h}{/each}</dd>
          <dt>Source</dt>
          <dd>{sel.source}{#if sel.source === "ACME" && s.data?.acme} · <span class="id xs">{hostOf(s.data.acme.directory)}</span>{/if}</dd>
          {#if sel.cert?.issuer}<dt>Issuer</dt><dd>{sel.cert.issuer}</dd>{/if}
          {#if sel.cert}
            <dt>Expires</dt>
            <dd>{date(sel.cert.not_after)} · <span class="strong">{sel.cert.expires_in_days} d</span></dd>
          {/if}
          {#if sel.acme?.renew_at && !sel.acme.last_error}
            <dt>Renews</dt>
            <dd>{when(sel.acme.renew_at)} · {relative(sel.acme.renew_at)}</dd>
          {/if}
          {#if sel.acme?.retry_at}
            <dt>Next try</dt>
            <dd>{clock(sel.acme.retry_at)} · {relative(sel.acme.retry_at)}</dd>
          {/if}
          {#if sel.source === "File"}
            <dt>Renewal</dt>
            <dd class="muted">Replace the file; conduit reloads it</dd>
          {/if}
        </dl>
        {#if sel.acme?.last_error}
          <div class="notice n-bad" role="status">
            <div><span class="strong c-bad">Last order failed</span><span class="id small wrap-any">{sel.acme.last_error}</span></div>
          </div>
          <div class="vstack lg">
            <h3>Check</h3>
            <ul class="checks">
              <li><span class="g g-off"></span>DNS of {sel.hosts[0] ?? "the host"} points to this host</li>
              <li><span class="g g-off"></span>Port 80 reaches conduit</li>
              <li><span class="g g-off"></span>/.well-known/acme-challenge/ is not blocked</li>
            </ul>
          </div>
        {/if}
      </div>
      {#if isAdmin() && sel.source === "File"}
        <div class="box-f"><a class="btn" href={href("configuration/form", { section: "certificate", id: sel.name })}>Edit</a></div>
      {/if}
    </section>
  {/if}
</div>
