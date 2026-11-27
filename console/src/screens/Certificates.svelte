<script lang="ts">
  import Pager from "../components/Pager.svelte";
  import { paged, pageSize } from "../lib/paging.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Meter from "../components/Meter.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { clock, date, relative, when } from "../lib/format";
  import { certLabel, EXPIRING_DAYS, type Tone } from "../lib/health";
  import { status } from "../lib/live.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Search from "../components/Search.svelte";
  import Sheet from "../components/Sheet.svelte";
  import { href, navigate, route, setQuery } from "../lib/router.svelte";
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

  const filter = $derived((route.query.get("q") ?? "").trim().toLowerCase());
  const shown = $derived(filter ? rows.filter((r) => r.name.toLowerCase().includes(filter) || r.hosts.some((h) => h.toLowerCase().includes(filter))) : rows);
  // A page of the list; a new search starts again on the first page.
  let page = $state(1);
  const pg = $derived(paged(shown, page, pageSize.n));
  $effect(() => {
    void filter;
    page = 1;
  });
  const expiring = $derived(rows.filter((r) => r.tone === "warn" || r.tone === "bad").length);
  // Nothing is open until a row is picked; ?c= keeps the open certificate in the address.
  const selectedName = $derived(route.query.get("c"));
  const sel = $derived(rows.find((r) => r.name === selectedName) ?? null);
  // Sites whose hosts this certificate serves (SNI picks it for them). Deleting it leaves
  // them to another matching certificate or to none; a site that names it in `cert:` makes
  // the removal fail validation in the review.
  const serves = $derived(
    sel?.cert ? (s.data?.sites ?? []).filter((x) => x.certificate === sel.cert!.name || (x.certificate && certLabel(x.certificate) === sel.name)).map((x) => x.id) : [],
  );

  async function remove(name: string): Promise<void> {
    // The removal goes through the same review as any edit: the form opens on its diff and
    // validation, and nothing changes until Apply there.
    navigate(href("configuration/form", { section: "certificate", id: name, remove: "1" }));
  }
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
  <div class="acts"><Search label="Search certificates" placeholder="Search certificates" /></div>
</div>

<section class="box" aria-label="All certificates">
    <Loadable data={s.data} error={s.error} loading={s.loading} retry={s.refresh} empty={shown.length === 0} emptyText={filter ? `No certificate matches “${filter}”` : "No certificates: every listener is plain HTTP"}>
      {#snippet children()}
        <table class="tbl">
          <thead>
            <tr><th scope="col">Name</th><th scope="col">Hosts</th><th scope="col">Source</th><th scope="col">Expires</th><th scope="col">State</th></tr>
          </thead>
          <tbody use:rowPick>
            {#each pg.rows as r (r.name)}
              <tr class:sel={r.name === selectedName}>
                <td><button type="button" class="rowbtn" data-name={r.name} aria-haspopup="dialog" onclick={() => setQuery("c", r.name)}>{r.name}</button></td>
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
      <Pager bind:page total={shown.length} noun="certificates" />
      {/snippet}
    </Loadable>
</section>

<Sheet name={sel?.name ?? null} headingId="h-cert" onclose={() => setQuery("c", "")}>
  {#snippet head()}
    {#if sel}
      <h2 id="h-cert" class="id" tabindex="-1">{sel.name}</h2>
      <StateWord tone={sel.tone} word={sel.acme?.last_error ? "Renewal failing" : sel.word} color />
    {/if}
  {/snippet}
  {#snippet children()}
    {#if sel}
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
          {#if serves.length}
            <dt>Serves</dt>
            <dd>{#each serves as id, i (id)}{#if i}{", "}{/if}<a class="id" href={href("sites", { s: id })}>{id}</a>{/each}</dd>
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
    {/if}
  {/snippet}
  {#snippet foot()}
      {#if sel && isAdmin() && sel.source === "File"}
          <a class="btn" href={href("configuration/form", { section: "certificate", id: sel.name })}>Edit</a>
          <Confirm label="Delete" confirm="Review deleting {sel.name}" run={() => remove(sel.name)} />
          {#if serves.length}
            <span class="xs muted">HTTPS for {serves.length === 1 ? "this site" : `these ${serves.length} sites`} then needs another certificate.</span>
          {/if}
      {:else if sel && isAdmin() && sel.source === "ACME"}
          <span class="xs muted">Issued for site <a class="id" href={href("sites", { s: sel.name })}>{sel.name}</a>; it goes away with the site or when the site stops using ACME.</span>
      {/if}
  {/snippet}
</Sheet>

