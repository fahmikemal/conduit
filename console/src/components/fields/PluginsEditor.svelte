<script lang="ts">
  // A site's plugins, in the order they run: one card each, folded to a one-line summary,
  // opened to edit; moved up or down, removed, or added from the list of kinds. Each card
  // edits the keys it knows and keeps the rest of the plugin's settings.
  import Icon from "../Icon.svelte";
  import KeyValue from "./KeyValue.svelte";
  import List from "./List.svelte";
  import MatchEditor from "./MatchEditor.svelte";
  import Seg from "./Seg.svelte";
  import Select from "../Select.svelte";
  import { href } from "../../lib/router.svelte";
  import {
    actionOf,
    BARE_PLUGINS,
    BOT_KINDS,
    botPolicy,
    describeMatch,
    describePlugin,
    EXPLOIT_CATEGORIES,
    isObj,
    num,
    obj,
    startOf,
    PLUGINS,
    pluginOf,
    put,
    RATE_PRESETS,
    str,
    strs,
    type ActionKind,
    type Obj,
  } from "../../lib/struct";

  let {
    value,
    onchange,
    id,
    pools,
    siteId,
    initialOpen = [],
  }: { value: unknown; onchange: (v: unknown[] | undefined) => void; id: string; pools: string[]; siteId: string; initialOpen?: number[] } = $props();

  const list = $derived(Array.isArray(value) ? value : []);
  // svelte-ignore state_referenced_locally
  let open = $state<number[]>([...initialOpen]);
  const label = (pid: string) => PLUGINS.find((p) => p.id === pid)?.label ?? pid;

  function emit(next: unknown[]): void {
    onchange(next.length ? next : undefined);
  }
  /** Replace plugin `i`'s settings; CrowdSec, Block exploits and Bots with nothing set read as `- name:`. */
  function setCfg(i: number, pid: string, cfg: unknown): void {
    const next = [...list];
    const nothing = isObj(cfg) && !Object.keys(cfg).length;
    next[i] = { [pid]: nothing && BARE_PLUGINS.includes(pid) ? null : cfg };
    emit(next);
  }
  function move(i: number, d: -1 | 1): void {
    const j = i + d;
    if (j < 0 || j >= list.length) return;
    const next = [...list];
    [next[i], next[j]] = [next[j], next[i]];
    open = open.map((x) => (x === i ? j : x === j ? i : x));
    emit(next);
  }
  function remove(i: number): void {
    open = open.filter((x) => x !== i).map((x) => (x > i ? x - 1 : x));
    emit(list.filter((_, k) => k !== i));
  }
  function add(pid: string): void {
    if (!pid) return;
    open = [...open, list.length];
    emit([...list, { [pid]: startOf(pid) }]);
  }
  /** Settings with `k` written only when it differs from the default `d`. */
  const unlessDefault = (c: Obj, k: string, v: string, d: string) => put(c, k, v === d ? undefined : v);
  const presetOn = (c: Obj, set: Record<string, unknown>) => Object.entries(set).every(([k, v]) => str(c[k]) === str(v));
  const toggle = (i: number) => (open = open.includes(i) ? open.filter((x) => x !== i) : [...open, i]);

  // A limit's key: client_ip, host, or header:<name>.
  const keyKind = (k: unknown) => (str(k).startsWith("header:") ? "header" : str(k) || "client_ip");
  const keyHeader = (k: unknown) => (str(k).startsWith("header:") ? str(k).slice(7) : "");

  // Rules.
  const RULE_START: Record<ActionKind, unknown> = { deny: 403, redirect: { status: 301, to: "https://{host}{request_uri}" }, respond: { status: 200, body: "" }, file: { path: "", content_type: "text/html" }, proxy: {} };
  function setRule(i: number, rules: unknown[], r: number, rule: Obj): void {
    const next = [...rules];
    next[r] = rule;
    setCfg(i, "rules", next);
  }
</script>

{#snippet text(pfx: string, c: Obj, key: string, labelText: string, set: (v: Obj) => void, ph = "", hint = "", required = false)}
  <div class="field">
    <label for="{id}-{pfx}-{key}">{labelText}{#if required}<span class="muted" aria-hidden="true"> *</span>{/if}</label>
    <input class="in id" id="{id}-{pfx}-{key}" value={str(c[key])} placeholder={ph} autocomplete="off" spellcheck="false" autocapitalize="none" aria-invalid={required && !str(c[key])} oninput={(e) => set(put(c, key, e.currentTarget.value))} />
    {#if hint}<span class="hint">{hint}</span>{/if}
  </div>
{/snippet}

{#snippet number(pfx: string, c: Obj, key: string, labelText: string, set: (v: Obj) => void, ph = "", hint = "", required = false)}
  <div class="field">
    <label for="{id}-{pfx}-{key}">{labelText}{#if required}<span class="muted" aria-hidden="true"> *</span>{/if}</label>
    <input class="in" type="number" min="0" id="{id}-{pfx}-{key}" value={str(c[key])} placeholder={ph} aria-invalid={required && c[key] === undefined} oninput={(e) => set(put(c, key, num(e.currentTarget.value)))} />
    {#if hint}<span class="hint">{hint}</span>{/if}
  </div>
{/snippet}

{#snippet when(c: Obj, set: (v: Obj) => void, emptyText = "Every request")}
  <div class="field full">
    <span class="lab">Only when</span>
    <MatchEditor label="Only when" value={c.match} empty={emptyText} onchange={(m) => set(put(c, "match", m))} />
  </div>
{/snippet}

{#snippet mode(c: Obj, set: (v: Obj) => void, hint: string)}
  <div class="field">
    <span class="lab">Mode</span>
    <Seg label="Mode" value={c.mode === "log" ? "log" : "block"} options={[{ value: "block", label: "Enforce" }, { value: "log", label: "Log only" }]} onchange={(m) => set(put(c, "mode", m === "log" ? "log" : undefined))} />
    <span class="hint">{hint}</span>
  </div>
{/snippet}

{#snippet limitKey(c: Obj, set: (v: Obj) => void)}
  <div class="field">
    <span class="lab">Counted per</span>
    <Seg
      label="Counted per"
      value={keyKind(c.key)}
      options={[
        { value: "client_ip", label: "Client" },
        { value: "host", label: "Host" },
        { value: "header", label: "Header" },
      ]}
      onchange={(k) => set(put(c, "key", k === "header" ? `header:${keyHeader(c.key) || "X-Api-Key"}` : k === "client_ip" ? undefined : k))}
    />
    {#if keyKind(c.key) === "header"}
      <input class="in id" value={keyHeader(c.key)} aria-label="Header counted by" placeholder="X-Api-Key" oninput={(e) => set(put(c, "key", `header:${e.currentTarget.value}`))} />
    {/if}
    <span class="hint">Client: by address (IPv6 by /64); requests without the header count by client</span>
  </div>
{/snippet}

<div class="plugins" {id}>
  {#if !list.length}<span class="small muted">No plugins: requests go straight to the upstream</span>{/if}
  {#each list as entry, i (i)}
    {@const p = pluginOf(entry)}
    {@const c = obj(p.config)}
    {@const set = (v: unknown) => setCfg(i, p.id, v)}
    {@const isOpen = open.includes(i)}
    <div class="plug" class:open={isOpen}>
      <div class="plug-h">
        <button type="button" class="plug-t" aria-expanded={isOpen} onclick={() => toggle(i)}>
          <span class="plug-n">{i + 1}</span>
          <span class="plug-name">{label(p.id)}</span>
          <span class="plug-sum">{describePlugin(p.id, p.config)}</span>
          <span class="plug-i"><Icon name="chevron" /></span>
        </button>
        <div class="plug-acts">
          <button type="button" class="ib" aria-label="Move {label(p.id)} up" disabled={i === 0} onclick={() => move(i, -1)}><Icon name="up" /></button>
          <button type="button" class="ib" aria-label="Move {label(p.id)} down" disabled={i === list.length - 1} onclick={() => move(i, 1)}><Icon name="down" /></button>
          <button type="button" class="ib danger" aria-label="Remove {label(p.id)}" onclick={() => remove(i)}><Icon name="close" /></button>
        </div>
      </div>
      {#if isOpen}
        <div class="plug-b">
          {#if p.id === "crowdsec"}
            <label class="chk"><input type="checkbox" checked={c.appsec === true} onchange={(e) => set(put(c, "appsec", e.currentTarget.checked || undefined))} />Also send each request to CrowdSec AppSec before proxying</label>
            <span class="hint">Clients with a CrowdSec decision are refused; the LAPI is set in the crowdsec section</span>
          {:else if p.id === "block_exploits"}
            {@const cats = Array.isArray(c.categories) ? strs(c.categories) : EXPLOIT_CATEGORIES.filter((x) => x !== "spam")}
            <div class="fields">
              <div class="field">
                <span class="lab">Mode</span>
                <Seg label="Mode" value={c.mode === "log" ? "log" : "block"} options={[{ value: "block", label: "Block" }, { value: "log", label: "Log only" }]} onchange={(m) => set(put(c, "mode", m === "log" ? "log" : undefined))} />
              </div>
              {@render number(`p${i}`, c, "status", "Status", set, "403", "Answer to a blocked request; 444 closes the connection")}
              <div class="field full">
                <span class="lab">Categories</span>
                <div class="chips">
                  {#each EXPLOIT_CATEGORIES as k (k)}
                    <label class="chk"><input type="checkbox" checked={cats.includes(k)} onchange={(e) => set(put(c, "categories", e.currentTarget.checked ? [...cats, k] : cats.filter((x) => x !== k)))} />{k}</label>
                  {/each}
                </div>
                <span class="hint">All but spam by default</span>
              </div>
              <div class="field">
                <span class="lab">Rules switched off</span>
                <List label="Rule id" items={strs(c.disable)} placeholder="sqli-union" onchange={(x) => set(put(c, "disable", x))} />
                <span class="hint">Ids from the log line of each detection</span>
              </div>
              <div class="field">
                <span class="lab">Query parameters not inspected</span>
                <List label="Parameter" items={strs(c.skip_params)} placeholder="q" onchange={(x) => set(put(c, "skip_params", x))} />
              </div>
              {@render when(c, set, "Every request is inspected")}
              <div class="field full">
                <span class="lab">Exceptions</span>
                {#each Array.isArray(c.except) ? c.except : [] as ex, k (k)}
                  {@const e = obj(ex)}
                  {@const exc = Array.isArray(c.except) ? c.except : []}
                  {@const setEx = (v: Obj) => set(put(c, "except", exc.map((x, j) => (j === k ? v : x))))}
                  <div class="nested">
                    <div class="nested-h"><span class="small strong">Exception {k + 1}</span><button type="button" class="ib row-x" aria-label="Remove exception {k + 1}" onclick={() => set(put(c, "except", exc.filter((_, j) => j !== k)))}><Icon name="close" /></button></div>
                    <MatchEditor label="Exception {k + 1} when" value={e.match} onchange={(m) => setEx(put(e, "match", m))} />
                    <div class="chips">
                      <span class="xs muted">Skips</span>
                      {#each EXPLOIT_CATEGORIES as cat (cat)}
                        <label class="chk"><input type="checkbox" checked={strs(e.categories).includes(cat)} onchange={(ev) => setEx(put(e, "categories", ev.currentTarget.checked ? [...strs(e.categories), cat] : strs(e.categories).filter((x) => x !== cat)))} />{cat}</label>
                      {/each}
                    </div>
                    <span class="hint">Matching requests skip the categories ticked, all when none is</span>
                  </div>
                {/each}
                <button type="button" class="btn sm quiet row-add" onclick={() => set(put(c, "except", [...(Array.isArray(c.except) ? c.except : []), { match: { path: { prefix: "/" } } }]))}><Icon name="plus" />Exception</button>
              </div>
            </div>
          {:else if p.id === "ip_filter"}
            <div class="fields">
              <div class="field">
                <span class="lab">Allow only</span>
                <List label="Allowed address" items={strs(c.allow)} placeholder="10.0.0.0/8" onchange={(x) => set(put(c, "allow", x))} />
                <span class="hint">When given, only these pass</span>
              </div>
              <div class="field">
                <span class="lab">Deny</span>
                <List label="Denied address" items={strs(c.deny)} placeholder="203.0.113.7" onchange={(x) => set(put(c, "deny", x))} />
                <span class="hint">Always refused, even when also allowed</span>
              </div>
              {@render number(`p${i}`, c, "status", "Status", set, "403")}
            </div>
          {:else if p.id === "rate_limit"}
            <div class="presets" role="group" aria-label="Start from">
              <span class="xs muted">Start from</span>
              {#each RATE_PRESETS as pr (pr.id)}
                <button type="button" class="btn sm" class:on={presetOn(c, pr.set)} aria-pressed={presetOn(c, pr.set)} title={pr.about} onclick={() => set(Object.entries(pr.set).reduce((o, [k, v]) => put(o, k, v), c))}>{pr.label}</button>
              {/each}
            </div>
            <div class="fields">
              {@render number(`p${i}`, c, "requests", "Requests", set, "100", "", true)}
              {@render text(`p${i}`, c, "per", "Per", set, "1s", "A duration: 1s, 1m, 1h. The window slides, so a burst within it is allowed")}
              {@render limitKey(c, set)}
              {@render mode(c, set, "Log only lets requests over the limit through and lists them, to try a limit first")}
              {#if c.mode !== "log"}
                {@render text(`p${i}`, c, "block_for", "Then refuse for", set, "only while over", "Once over the limit, refuse that client for this long: 10m, 1h (at most 24h)")}
              {/if}
              {@render number(`p${i}`, c, "status", "Status", set, "429")}
              {@render when(c, set, "Every request counts")}
            </div>
          {:else if p.id === "concurrency"}
            <div class="fields">
              {@render number(`p${i}`, c, "max", "At once", set, "10", "Requests in flight per key", true)}
              {@render limitKey(c, set)}
              {@render mode(c, set, "Log only lets requests over the limit through and lists them")}
              {@render number(`p${i}`, c, "status", "Status", set, "429")}
              {@render when(c, set, "Every request counts")}
            </div>
          {:else if p.id === "bots"}
            {@const pol = botPolicy(c)}
            <div class="bots" role="group" aria-label="What to do with each kind of bot">
              {#each BOT_KINDS as k (k.id)}
                <div class="bot">
                  <div class="bot-t">
                    <span class="small strong">{k.label}</span>
                    <span class="xs muted">{k.about}</span>
                  </div>
                  <Seg
                    label={k.label}
                    value={pol[k.id]}
                    options={[
                      { value: "allow", label: "Allow" },
                      { value: "log", label: "Log" },
                      { value: "block", label: "Block" },
                    ]}
                    onchange={(a) => set(unlessDefault(c, k.id, a, k.def))}
                  />
                </div>
              {/each}
            </div>
            <div class="fields">
              <div class="field full">
                <label class="chk"><input type="checkbox" checked={c.verify_search_engines !== false} onchange={(e) => set(put(c, "verify_search_engines", e.currentTarget.checked ? undefined : false))} />Refuse clients that pretend to be a search engine</label>
                <span class="hint">A client naming Googlebot, Bingbot, Applebot, YandexBot, Baiduspider or PetalBot is checked by reverse and forward DNS; when DNS cannot answer, the request passes</span>
              </div>
              {@render number(`p${i}`, c, "status", "Status", set, "403", "Answer to a refused bot; 444 closes the connection")}
              {@render when(c, set, "Every request is looked at")}
            </div>
            <span class="hint">Bots are recognised by their User-Agent, which a client can fake; for bots that lie, CrowdSec and rate limits are the tools</span>
          {:else if p.id === "basic_auth"}
            <div class="fields">
              <div class="field full">
                <span class="lab">Users</span>
                <KeyValue label="User" keyLabel="Username" valueLabel="bcrypt hash" keyPlaceholder="alice" valuePlaceholder="$2y$05$…" add="User" value={obj(c.users)} onchange={(m) => set(put(c, "users", m))} />
                <span class="hint">bcrypt hashes, e.g. from htpasswd -nbB alice password</span>
              </div>
              {@render text(`p${i}`, c, "htpasswd", "htpasswd file", set, "/etc/conduit/htpasswd", "user:hash lines, read again when it changes")}
              {@render text(`p${i}`, c, "realm", "Realm", set, "restricted")}
              {@render when(c, set, "Every request needs a password")}
            </div>
          {:else if p.id === "forward_auth"}
            <div class="fields">
              {@render text(`p${i}`, c, "url", "Verification URL", set, "http://authelia:9091/api/verify", "The auth service's endpoint; 2xx lets the request through", true)}
              {@render text(`p${i}`, c, "timeout", "Timeout", set, "5s")}
              <div class="field">
                <span class="lab">Headers copied upstream</span>
                <List label="Header" items={strs(c.copy_headers)} placeholder="Remote-User" onchange={(x) => set(put(c, "copy_headers", x))} />
                <span class="hint">From a 2xx answer; removed when absent, so clients cannot set them</span>
              </div>
              {@render text(`p${i}`, c, "ca_file", "CA file", set, "/etc/conduit/auth-ca.pem", "For an https:// URL; the system store by default")}
              {@render when(c, set, "Every request is checked")}
            </div>
          {:else if p.id === "headers"}
            {@const rq = obj(c.request)}
            {@const rs = obj(c.response)}
            <div class="fields">
              <div class="field">
                <span class="lab">Request: set</span>
                <KeyValue label="Request header" add="Header" keyPlaceholder="X-Forwarded-Proto" valuePlaceholder="https" value={obj(rq.set)} onchange={(m) => set(put(c, "request", put(rq, "set", m)))} />
              </div>
              <div class="field">
                <span class="lab">Request: remove</span>
                <List label="Request header removed" items={strs(rq.remove)} placeholder="X-Debug" add="Header" onchange={(x) => set(put(c, "request", put(rq, "remove", x)))} />
              </div>
              <div class="field">
                <span class="lab">Response: set</span>
                <KeyValue label="Response header" add="Header" keyPlaceholder="X-Frame-Options" valuePlaceholder="DENY" value={obj(rs.set)} onchange={(m) => set(put(c, "response", put(rs, "set", m)))} />
              </div>
              <div class="field">
                <span class="lab">Response: remove</span>
                <List label="Response header removed" items={strs(rs.remove)} placeholder="Server" add="Header" onchange={(x) => set(put(c, "response", put(rs, "remove", x)))} />
              </div>
              {@render when(c, set)}
            </div>
          {:else if p.id === "body_replace"}
            {@const pairs = Array.isArray(c.replace) ? c.replace.map(obj) : []}
            <div class="fields">
              <div class="field full">
                <span class="lab">Replace</span>
                <div class="rows">
                  {#each pairs as pr, k (k)}
                    <div class="row two">
                      <input class="in id" value={str(pr.from)} placeholder="from" aria-label="Replacement {k + 1}: from" oninput={(e) => set(put(c, "replace", pairs.map((x, j) => (j === k ? { ...x, from: e.currentTarget.value } : x))))} />
                      <input class="in id" value={str(pr.to)} placeholder="to" aria-label="Replacement {k + 1}: to" oninput={(e) => set(put(c, "replace", pairs.map((x, j) => (j === k ? { ...x, to: e.currentTarget.value } : x))))} />
                      <button type="button" class="ib row-x" aria-label="Remove replacement {k + 1}" onclick={() => set(put(c, "replace", pairs.filter((_, j) => j !== k)))}><Icon name="close" /></button>
                    </div>
                  {/each}
                  <button type="button" class="btn sm quiet row-add" onclick={() => set({ ...c, replace: [...pairs, { from: "", to: "" }] })}><Icon name="plus" />Replacement</button>
                </div>
                <span class="hint">Tried in order at each position; the first that matches is replaced</span>
              </div>
              <div class="field">
                <span class="lab">Content types</span>
                <List label="Content type" items={strs(c.types)} placeholder="text/html" onchange={(x) => set(put(c, "types", x))} />
                <span class="hint">text/html by default</span>
              </div>
              {@render when(c, set)}
            </div>
          {:else if p.id === "rules"}
            {@const rules = Array.isArray(p.config) ? p.config : []}
            {#each rules as raw, r (r)}
              {@const rule = obj(raw)}
              {@const act = actionOf(rule.action)}
              {@const ac = obj(act.config)}
              {@const setAct = (k: ActionKind, v: unknown) => setRule(i, rules, r, { ...rule, action: { [k]: v } })}
              <div class="nested">
                <div class="nested-h">
                  <input class="in rule-name" value={str(rule.name)} placeholder="Rule {r + 1}" aria-label="Rule {r + 1} name" oninput={(e) => setRule(i, rules, r, put(rule, "name", e.currentTarget.value))} />
                  <button type="button" class="ib" aria-label="Move rule {r + 1} up" disabled={r === 0} onclick={() => { const n = [...rules]; [n[r - 1], n[r]] = [n[r], n[r - 1]]; setCfg(i, "rules", n); }}><Icon name="up" /></button>
                  <button type="button" class="ib" aria-label="Move rule {r + 1} down" disabled={r === rules.length - 1} onclick={() => { const n = [...rules]; [n[r + 1], n[r]] = [n[r], n[r + 1]]; setCfg(i, "rules", n); }}><Icon name="down" /></button>
                  <button type="button" class="ib row-x" aria-label="Remove rule {r + 1}" onclick={() => setCfg(i, "rules", rules.filter((_, j) => j !== r))}><Icon name="close" /></button>
                </div>
                <span class="lab">When</span>
                <MatchEditor label="Rule {r + 1} when" value={rule.match} onchange={(m) => setRule(i, rules, r, put(rule, "match", m))} />
                <span class="lab">Then</span>
                <Seg
                  label="Rule {r + 1} action"
                  value={act.kind}
                  options={[
                    { value: "redirect", label: "Redirect" },
                    { value: "deny", label: "Deny" },
                    { value: "respond", label: "Respond" },
                    { value: "file", label: "File" },
                    { value: "proxy", label: "Proxy" },
                  ]}
                  onchange={(k) => setAct(k as ActionKind, RULE_START[k as ActionKind])}
                />
                <div class="fields">
                  {#if act.kind === "deny"}
                    <div class="field">
                      <label for="{id}-r{i}-{r}-deny">Status</label>
                      <input class="in" type="number" id="{id}-r{i}-{r}-deny" value={str(act.config)} placeholder="403" oninput={(e) => setAct("deny", num(e.currentTarget.value) ?? 403)} />
                    </div>
                  {:else if act.kind === "redirect"}
                    <div class="field">
                      <span class="lab">Status</span>
                      <Seg label="Redirect status" value={str(ac.status) || "302"} options={["301", "302", "307", "308"].map((x) => ({ value: x, label: x }))} onchange={(x) => setAct("redirect", { ...ac, status: Number(x) })} />
                    </div>
                    {@render text(`p${i}r${r}`, ac, "to", "To", (v) => setAct("redirect", v), "https://{host}{request_uri}", "{scheme}, {host}, {path} and {request_uri} are filled in", true)}
                  {:else if act.kind === "respond"}
                    {@render number(`p${i}r${r}`, ac, "status", "Status", (v) => setAct("respond", v), "200", "", true)}
                    <div class="field full">
                      <label for="{id}-r{i}-{r}-body">Body</label>
                      <textarea class="in area id" id="{id}-r{i}-{r}-body" rows="3" value={str(ac.body)} oninput={(e) => setAct("respond", put(ac, "body", e.currentTarget.value))}></textarea>
                    </div>
                    <div class="field full">
                      <span class="lab">Headers</span>
                      <KeyValue label="Response header" add="Header" keyPlaceholder="Content-Type" valuePlaceholder="text/plain" value={obj(ac.headers)} onchange={(m) => setAct("respond", put(ac, "headers", m))} />
                    </div>
                  {:else if act.kind === "file"}
                    {@render text(`p${i}r${r}`, ac, "path", "File", (v) => setAct("file", v), "/srv/maintenance.html", "", true)}
                    {@render text(`p${i}r${r}`, ac, "content_type", "Content type", (v) => setAct("file", v), "text/html", "", true)}
                    <div class="field full">
                      <span class="lab">Headers</span>
                      <KeyValue label="File header" add="Header" value={obj(ac.headers)} onchange={(m) => setAct("file", put(ac, "headers", m))} />
                    </div>
                  {:else}
                    <div class="field">
                      <label for="{id}-r{i}-{r}-up">Upstream</label>
                      {#if isObj(ac.upstream)}
                        <span class="small">Own backends · <a href={href("configuration/form", { section: "upstream", id: `site:${siteId}:rule${i + 1}.${r + 1}` })}>edit</a></span>
                      {:else}
                        <input class="in id" id="{id}-r{i}-{r}-up" list="{id}-pools" value={str(ac.upstream)} placeholder="the site's" autocomplete="off" spellcheck="false" oninput={(e) => setAct("proxy", put(ac, "upstream", e.currentTarget.value))} />
                        <span class="hint">A pool name or a URL; the site's upstream by default</span>
                      {/if}
                    </div>
                    {@render text(`p${i}r${r}`, ac, "strip_prefix", "Strip prefix", (v) => setAct("proxy", v), "/api")}
                    {@render text(`p${i}r${r}`, ac, "add_prefix", "Add prefix", (v) => setAct("proxy", v), "/v2")}
                    {@const rw = obj(ac.rewrite)}
                    <div class="field">
                      <span class="lab">Rewrite</span>
                      <div class="row two">
                        <input class="in id" value={str(rw.regex)} placeholder="^/old/(.*)" aria-label="Rewrite regex" oninput={(e) => setAct("proxy", put(ac, "rewrite", e.currentTarget.value || str(rw.to) ? { regex: e.currentTarget.value, to: str(rw.to) } : undefined))} />
                        <input class="in id" value={str(rw.to)} placeholder="/new/$1" aria-label="Rewrite to" oninput={(e) => setAct("proxy", put(ac, "rewrite", e.currentTarget.value || str(rw.regex) ? { regex: str(rw.regex), to: e.currentTarget.value } : undefined))} />
                      </div>
                      <span class="hint">The first match in the path is replaced ($1, {"${name}"})</span>
                    </div>
                  {/if}
                </div>
                {#if describeMatch(rule.match) === ""}<span class="hint">With no condition this rule takes every request</span>{/if}
              </div>
            {/each}
            <button type="button" class="btn sm quiet row-add" onclick={() => setCfg(i, "rules", [...rules, { match: { path: { prefix: "/" } }, action: { redirect: { status: 301, to: "https://{host}{request_uri}" } } }])}><Icon name="plus" />Rule</button>
          {:else}
            <span class="small muted">This plugin has no form; it is kept as written</span>
          {/if}
        </div>
      {/if}
    </div>
  {/each}
  <datalist id="{id}-pools">{#each pools as p (p)}<option value={p}></option>{/each}</datalist>
  <Select action placeholder="Add plugin" options={PLUGINS.map((p) => ({ value: p.id, label: p.label, hint: p.about }))} onchange={add} />
</div>
