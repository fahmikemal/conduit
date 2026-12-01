<script lang="ts">
  // Structured editing of one site, upstream pool or certificate: fields from the backend's
  // schema → edits → the backend's patched document, validated and diffed → apply. Keys the
  // form does not show, comments and secrets stay as written.
  import { tick } from "svelte";
  import CodeLines from "../components/CodeLines.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import Select from "../components/Select.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, newKey, send } from "../lib/api";
  import { parse } from "../lib/diff";
  import { siteIdFrom } from "../lib/forward";
  import { getIn, itemPath, namedPoolNames, plan, poolValue, STRUCTURED, toInput, type Field, type Op, type Schema, type Section, type UpstreamTarget } from "../lib/form";
  import { groups, shows } from "../lib/formLayout";
  import BackendRows from "../components/fields/BackendRows.svelte";
  import FilesEditor from "../components/fields/FilesEditor.svelte";
  import List from "../components/fields/List.svelte";
  import MatchEditor from "../components/fields/MatchEditor.svelte";
  import MtlsEditor from "../components/fields/MtlsEditor.svelte";
  import PluginsEditor from "../components/fields/PluginsEditor.svelte";
  import RealIpEditor from "../components/fields/RealIpEditor.svelte";
  import Seg from "../components/fields/Seg.svelte";
  import UpstreamField from "../components/fields/UpstreamField.svelte";
  import { plural } from "../lib/format";
  import { config, status } from "../lib/live.svelte";
  import { href, navigate, route } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import { withPlugin } from "../lib/struct";
  import { toast } from "../lib/ui.svelte";
  import type { ChangeResult, Validation } from "../lib/types";

  // Where a section's form goes back to: its list, or Settings for a section that exists once
  // (the cache's to the Cache page).
  const back: Record<string, string> = { site: "sites", upstream: "upstreams", certificate: "certificates", cache: "cache" };
  const backOf = (sid: string | null) => (sid ? (back[sid] ?? "configuration") : "configuration");
  const sectionId = route.query.get("section");
  const id = route.query.get("id") ?? "";
  const single = $state({ on: false });
  const creating = $derived(!id && !single.on);
  // A group to open and bring into view (`?open=Cache`), and the cache switched on with it.
  const openGroup = route.query.get("open");
  const st = status();
  const c = config();

  let section = $state<Section | null>(null);
  let original = $state<unknown>(null);
  let loadError = $state<ApiError | null>(null);
  let loading = $state(true);
  let inputs = $state<Record<string, string>>({});
  let name = $state(id);
  let target = $state<UpstreamTarget | null>(null);
  let loadedRevision = $state<number | null>(null);
  let reloadRequired = $state(false);
  /** The plugin `?add=` appended, opened in the editor. */
  let addedPlugin = $state<number | null>(null);

  async function load(): Promise<void> {
    loading = true;
    loadError = null;
    preview = null;
    problem = null;
    errors = {};
    reloadRequired = false;
    target = null;
    original = null;
    loadedRevision = null;
    applyKey = "";
    applyDoc = "";
    try {
      const schema = await get<Schema>("/api/v1/config/schema");
      const s = [...schema.sections, ...(schema.settings ?? [])].find((x) => x.id === sectionId);
      if (!s) throw new ApiError(404, "not_found", "No such kind of item");
      single.on = !!s.single;
      if (s.single) {
        // A section that exists once: absent is the same as all its defaults.
        const v = await get<{ revision: number; value: unknown }>(`/api/v1/config/value?path=${encodeURIComponent(s.single)}`);
        original = v.value ?? {};
        loadedRevision = v.revision;
      } else if (!creating) {
        if (s.id === "upstream") {
          const v = await get<{ revision: number; target: UpstreamTarget }>(`/api/v1/config/upstream?name=${encodeURIComponent(id)}`);
          target = v.target;
          original = target.value;
          loadedRevision = v.revision;
        } else {
          const v = await get<{ revision: number; value: unknown }>(`/api/v1/config/value?path=${encodeURIComponent(itemPath(s, id))}`);
          if (v.value === null) throw new ApiError(404, "not_found", `${s.title} ${id} is not in the configuration`);
          original = v.value;
          loadedRevision = v.revision;
        }
      }
      const value = s.id === "upstream" ? poolValue(original) : original;
      inputs = Object.fromEntries(s.fields.map((f) => [f.key, creating ? "" : toInput(f, getIn(value, f.key))]));
      // A pool without health_check is not checked: say Off rather than "Default (http)".
      if (s.fields.some((f) => f.key === "health_check.type") && getIn(value, "health_check") == null) inputs["health_check.type"] = "off";
      if (openGroup === "Cache" && route.query.get("enable") === "cache" && "cache" in inputs) inputs["cache"] = "true";
      // `?open=Plugins&add=rate_limit`: a new plugin of that kind at the end, opened to edit.
      const addPlugin = route.query.get("add");
      if (openGroup === "Plugins" && addPlugin && "plugins" in inputs) {
        const next = withPlugin(json("plugins"), addPlugin);
        if (next) {
          setJson("plugins", next);
          addedPlugin = next.length - 1;
        }
      }
      openGroups = Object.fromEntries(groups(s).map((g) => [g.group.title, g.group.title === openGroup || !g.group.folded || g.fields.some((f) => (inputs[f.key] ?? "") !== "")]));
      section = s;
      if (openGroup) {
        await tick();
        const el = [...document.querySelectorAll<HTMLElement>("details.fgroup")].find((d) => d.querySelector(".fg-t")?.textContent === openGroup);
        el?.scrollIntoView({ block: "start" });
        el?.querySelector<HTMLElement>("summary")?.focus({ preventScroll: true });
      }
    } catch (e) {
      loadError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      loading = false;
    }
    // Opened from a Delete button (?remove=1): go straight to the review of the removal.
    // Nothing changes until Apply.
    if (route.query.get("remove") === "1" && section && !creating && isAdmin()) await removeItem();
  }

  const title = $derived(section ? (section.single ? section.title : creating ? `New ${section.title.toLowerCase()}` : `${section.title} ${id}`) : "Edit");
  const pools = $derived(namedPoolNames((st.data?.upstreams ?? []).map((p) => p.name)));

  // A new site's id follows its first host name until someone types one of their own.
  let autoId = "";
  $effect(() => {
    if (!creating || section?.id !== "site") return;
    const hosts = inputs["hosts"] ?? "";
    const cur = inputs["id"] ?? "";
    if (cur !== "" && cur !== autoId) return;
    const next = siteIdFrom(hosts, (st.data?.sites ?? []).map((x) => x.id));
    autoId = next;
    if (next !== cur) inputs["id"] = next;
  });
  /** What the site's upstream control is set to: own backends need at least one. */
  let upMode = $state<"pool" | "own" | "none">("none");

  // The block_exploits plugin as a switch, beside the full plugin list.
  const isExploits = (p: unknown) => p === "block_exploits" || (!!p && typeof p === "object" && !Array.isArray(p) && "block_exploits" in p);
  const blocksExploits = $derived(Array.isArray(json("plugins")) && (json("plugins") as unknown[]).some(isExploits));
  function setExploits(on: boolean): void {
    const cur = Array.isArray(json("plugins")) ? (json("plugins") as unknown[]) : [];
    if (on && !cur.some(isExploits)) setJson("plugins", withPlugin(cur, "block_exploits") ?? cur);
    if (!on) setJson("plugins", cur.filter((p) => !isExploits(p)));
  }
  const strictTarget = $derived(target?.kind === "rule" || (!!target && typeof original === "string"));
  const certs = $derived((st.data?.certificates ?? []).map((x) => x.name));

  // Review and apply.
  let errors = $state<Record<string, string>>({});
  let preview = $state<{ base_revision: number; document: string; validation: Validation; ops: Op[] } | null>(null);
  let problem = $state<{ title: string; detail?: string } | null>(null);
  let busy = $state(false);
  let applyKey = "";
  let applyDoc = "";
  const review = $derived(parse(preview?.validation.diff, preview?.document));
  // The review shows under the form once there is one; bring it into view when it arrives.
  let reviewBox = $state<HTMLElement>();
  $effect(() => {
    if (!preview || !reviewBox) return;
    reviewBox.scrollIntoView({ block: "start", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
    reviewBox.querySelector<HTMLElement>("#h-review")?.focus({ preventScroll: true });
  });
  const step = $derived(busy && preview ? 3 : preview ? 2 : 1);

  // What the form held when it was reviewed. A `change` event also fires when a field merely
  // loses focus (pressing Enter to review leaves focus in it, and the review then takes it),
  // so only a real difference makes the review stale.
  let reviewed = "";
  const snapshot = () => JSON.stringify([inputs, name]);
  function edited(): void {
    if (preview && snapshot() === reviewed) return;
    preview = null;
    if (!reloadRequired) problem = null;
  }
  // Rows and structured editors change the form without an input event: a review whose
  // form no longer says the same is dropped all the same.
  $effect(() => {
    const now = snapshot();
    if (preview && now !== reviewed) {
      preview = null;
      if (!reloadRequired) problem = null;
    }
  });

  function requireReload(): void {
    reloadRequired = true;
    preview = null;
    problem = { title: "Configuration changed", detail: "Reload this upstream before editing again. Its owning site or rule may have changed; re-enter your changes after reloading." };
  }

  async function check(ops: Op[], retried = false): Promise<void> {
    try {
      const base = target && !retried ? loadedRevision : c.data?.revision ?? (await get<{ revision: number }>("/api/v1/config")).revision;
      const r = await send<{ base_revision: number; document: string; validation: Validation }>("POST", "/api/v1/config/patch", { base_revision: base, ops }, { timeoutMs: 60000 });
      preview = { ...r, ops };
    } catch (e) {
      // Rule indexes can move, and replacing URL shorthand overwrites the whole pool.
      // Both require a fresh target before editing a different revision.
      if (e instanceof ApiError && e.code === "conflict" && strictTarget) {
        requireReload();
        return;
      }
      if (e instanceof ApiError && e.code === "conflict" && !retried) {
        await c.refresh();
        return check(ops, true);
      }
      if (e instanceof ApiError && (e.code === "invalid_configuration" || e.code === "bad_edit")) problem = { title: "Not a valid configuration", detail: e.message };
      else problem = { title: "Could not check the change", detail: failure(e) };
    }
  }

  async function reviewChanges(e?: SubmitEvent): Promise<void> {
    e?.preventDefault();
    if (!section || busy || reloadRequired) return;
    problem = null;
    reviewed = snapshot();
    const p = plan(section, creating ? null : original, inputs, name.trim(), target?.path);
    errors = p.errors;
    if (section.id === "site" && upMode === "own" && !(inputs["upstream"] ?? "").trim()) {
      errors = { ...errors, upstream: "Enter the backend's host name or IP and port, choose a shared pool, or pick None for a site that only serves files" };
    }
    if (Object.keys(p.errors).length) {
      queueMicrotask(() => document.querySelector<HTMLElement>("[aria-invalid='true']")?.focus());
      return;
    }
    if (!p.ops.length) {
      problem = { title: "Nothing changed", detail: "Change a field, then review" };
      return;
    }
    busy = true;
    await check(p.ops);
    busy = false;
  }

  async function removeItem(): Promise<void> {
    if (!section || busy || reloadRequired || (target && !target.removable)) return;
    busy = true;
    problem = null;
    reviewed = snapshot();
    await check([{ op: "remove", path: target?.path ?? itemPath(section, id) }]);
    busy = false;
  }

  async function apply(): Promise<void> {
    if (!preview || busy) return;
    if (applyDoc !== preview.document || !applyKey) {
      applyKey = newKey();
      applyDoc = preview.document;
    }
    busy = true;
    problem = null;
    try {
      const r = await send<ChangeResult>("POST", "/api/v1/config/apply", { base_revision: preview.base_revision, document: preview.document }, { idempotencyKey: applyKey, timeoutMs: 60000 });
      const op = r.operation;
      if (op.state === "active" && op.result_revision != null) {
        toast("ok", `Applied as revision ${op.result_revision}`, `${title} · operation ${op.id}`);
        void c.refresh();
        void st.refresh();
        const removed = preview.ops.some((o) => o.op === "remove" && section && o.path === (target?.path ?? itemPath(section, id)));
        if (section!.single) navigate(href(backOf(section!.id)));
        else navigate(href(backOf(section!.id), { [section!.id === "certificate" ? "c" : section!.id === "site" ? "s" : "pool"]: removed ? undefined : name || id }));
        return;
      }
      problem = { title: `The change did not apply (${op.state})`, detail: `${op.error ?? "unknown error"} · operation ${op.id}` };
    } catch (e) {
      if (e instanceof ApiError && e.status === 0) {
        problem = { title: "conduit did not answer", detail: "Apply again: the same request is recognised and never applied twice" };
      } else if (e instanceof ApiError && e.code === "conflict") {
        applyKey = "";
        if (strictTarget) requireReload();
        else {
          problem = { title: "Another change landed first", detail: "Review again: your fields are carried over to the newest revision" };
          preview = null;
          await c.refresh();
        }
      } else {
        applyKey = "";
        problem = { title: "The change was refused", detail: failure(e) };
      }
    } finally {
      busy = false;
    }
  }

  void load();

  // Field controls.
  let openGroups = $state<Record<string, boolean>>({});
  const WIDE = new Set<string>(["list", "backends", "path", "upstream", "plugins", "files", "mtls", "real_ip", "match"]);
  function control(f: Field): "seg" | "other" {
    if (f.type === "bool" || f.type === "switch" || f.key === "health_check.type") return "seg";
    if (f.type === "enum" && f.choices.length <= 3) return "seg";
    return "other";
  }
  function segOptions(f: Field): { value: string; label: string }[] {
    if (f.key === "health_check.type") return [{ value: "off", label: "Off" }, ...f.choices.map((c) => ({ value: c, label: c.toUpperCase() }))];
    if (f.type === "switch") return [{ value: "", label: "Off" }, { value: "true", label: "On" }];
    if (f.type === "bool") return [{ value: "", label: f.default ? `Default (${f.default === "true" ? "on" : "off"})` : "Default" }, { value: "true", label: "On" }, { value: "false", label: "Off" }];
    return [{ value: "", label: f.default ? `Default (${f.default})` : "Default" }, ...f.choices.map((c) => ({ value: c, label: c }))];
  }
  // A health check written without a type is an HTTP one.
  const segValue = (f: Field) => (f.key === "health_check.type" ? inputs[f.key] || "http" : inputs[f.key] ?? "");
  const lines = (t: string | undefined) => (t ?? "").split("\n").map((x) => x.trim()).filter(Boolean);
  function json(key: string): unknown {
    const t = (inputs[key] ?? "").trim();
    if (!t) return undefined;
    try {
      return JSON.parse(t);
    } catch {
      return undefined;
    }
  }
  const setJson = (key: string, v: unknown) => (inputs[key] = v === undefined ? "" : JSON.stringify(v));
  const certChoices = (cur: string) => (cur && !certs.includes(cur) ? [cur, ...certs] : certs);

  const steps = ["Edit", "Review", "Apply"];
  const inputId = (k: string) => "f-" + k.replace(/\W/g, "-");
</script>

<div class="head">
  <div class="head-t">
    <a class="ib back" href={href(backOf(sectionId))} aria-label="Back"><Icon name="back" /></a>
    <h1 tabindex="-1">{title}</h1>
  </div>
  <ol class="stepper" aria-label="Progress">
    {#each steps as label, i (label)}
      <li class:done={i + 1 < step} class:now={i + 1 === step && !problem} class:bad={i + 1 === step && !!problem} aria-current={i + 1 === step ? "step" : undefined}>
        <span class="n">{i + 1}</span><span class="t">{label}</span>
      </li>
    {/each}
  </ol>
</div>

{#if !isAdmin()}
  <div class="notice n-mute" role="status"><div><span class="strong">Viewers can review changes but not apply them</span></div></div>
{/if}

{#snippet field(f: Field, quiet = false)}
  {@const fid = inputId(f.key)}
  {@const err = errors[f.key]}
  {@const kind = control(f)}
  {@const desc = `${fid}-h`}
  <div class="field" class:full={WIDE.has(f.type)}>
    {#if quiet}
      <!-- The group's heading already names it. -->
      {#if kind !== "seg" && !STRUCTURED.includes(f.type)}<label for={fid} class="sr">{f.label}</label>{/if}
    {:else if kind === "seg"}
      <span class="lab" id="{fid}-l">{f.label}{#if f.required}<span class="muted" aria-hidden="true"> *</span>{/if}</span>
    {:else if f.type === "mtls" || f.type === "real_ip"}
      <span class="lab">{f.label}</span>
    {:else if !STRUCTURED.includes(f.type)}
      <label for={fid}>{f.label}{#if f.required}<span class="muted" aria-hidden="true"> *</span>{/if}</label>
    {/if}
    {#if kind === "seg"}
      <Seg id={fid} label={f.label} value={segValue(f)} options={segOptions(f)} onchange={(v) => (inputs[f.key] = v)} />
    {:else if f.type === "enum"}
      <Select full id={fid} value={inputs[f.key] ?? ""} invalid={!!err} describedby={desc} onchange={(v) => (inputs[f.key] = v)} options={[{ value: "", label: `Default${f.default ? ` (${f.default})` : ""}` }, ...f.choices.map((ch) => ({ value: ch, label: ch }))]} />
    {:else if f.type === "cert"}
      <Select full id={fid} value={inputs[f.key] ?? ""} invalid={!!err} describedby={desc} onchange={(v) => (inputs[f.key] = v)} options={[{ value: "", label: "Automatic (by host name)" }, ...certChoices(inputs[f.key] ?? "").map((x) => ({ value: x, label: x }))]} />
    {:else if f.type === "upstream"}
      <UpstreamField id={fid} value={inputs[f.key] ?? ""} pools={pools} siteId={creating ? "" : id} fresh={creating} onmode={(m) => (upMode = m)} invalid={!!err} describedby={desc} onchange={(v) => (inputs[f.key] = v)} />
    {:else if f.type === "backends"}
      <BackendRows id={fid} value={inputs[f.key] ?? ""} invalid={!!err} describedby={desc} onchange={(v) => (inputs[f.key] = v)} />
    {:else if f.type === "list"}
      <List id={fid} label={f.label} items={lines(inputs[f.key])} placeholder={f.example.replace(/^\[|\]$/g, "").split(", ")[0] ?? ""} onchange={(v) => (inputs[f.key] = v.join("\n"))} />
    {:else if f.type === "plugins"}
      {#if section?.id === "site"}
        <div class="quick">
          <span class="lab">Block common exploits</span>
          <Seg label="Block common exploits" value={blocksExploits ? "true" : ""} options={[{ value: "", label: "Off" }, { value: "true", label: "On" }]} onchange={(v) => setExploits(v === "true")} />
          <span class="hint">Path traversal, dotfiles, SQL injection, XSS and other payloads; the block_exploits plugin below</span>
        </div>
      {/if}
      <PluginsEditor id={fid} value={json(f.key)} pools={pools} siteId={creating ? (inputs["id"] ?? "") : id} initialOpen={addedPlugin === null ? [] : [addedPlugin]} onchange={(v) => setJson(f.key, v)} />
    {:else if f.type === "files"}
      <FilesEditor id={fid} value={json(f.key)} onchange={(v) => setJson(f.key, v)} />
    {:else if f.type === "mtls"}
      <MtlsEditor id={fid} value={json(f.key)} onchange={(v) => setJson(f.key, v)} />
    {:else if f.type === "real_ip"}
      <RealIpEditor id={fid} value={json(f.key)} onchange={(v) => setJson(f.key, v)} />
    {:else if f.type === "match"}
      <span class="lab">{f.label}</span>
      <MatchEditor label={f.label} value={json(f.key)} empty="Every GET and HEAD" onchange={(v) => setJson(f.key, v)} />
    {:else}
      <input
        class="in"
        class:id={f.type !== "text" || f.key === "id"}
        id={fid}
        type={f.type === "secret" ? "password" : "text"}
        bind:value={inputs[f.key]}
        readonly={f.key === "id" && !creating}
        autocomplete={f.type === "secret" ? "new-password" : "off"}
        spellcheck="false"
        autocapitalize="none"
        inputmode={f.type === "int" ? "numeric" : undefined}
        placeholder={f.type === "secret" ? (getIn(original, f.key) != null ? "Set, hidden · type to replace" : "Not set") : (f.default ?? f.example.replace(/^\[|\]$/g, ""))}
        aria-invalid={!!err}
        aria-describedby={desc}
      />
    {/if}
    {#if err}<span class="err" id={desc}>{err}</span>{:else if f.help && !STRUCTURED.includes(f.type) && f.type !== "upstream"}<span class="hint" id={desc}>{f.help}</span>{/if}
  </div>
{/snippet}

<Loadable data={section} error={loadError} {loading} retry={load} rows={8}>
  {#snippet children(s)}
    <div class="stack">
      <section class="box" aria-labelledby="h-fields">
        <div class="box-h"><h2 id="h-fields">{s.single ? "Settings" : s.title}</h2>{#if s.about}<span class="xs muted">{s.about}</span>{/if}{#if s.elsewhere.length}<span class="xs muted">Also in the file: <a href={href("configuration/edit")}>edit as YAML</a></span>{/if}</div>
        {#if target && target.kind !== "named"}
          <div class="box-b small muted">This upstream belongs to site <span class="id">{target.site_id}</span>{target.kind === "rule" ? " in a proxy rule" : ""}. Changes update <span class="id wrap-any">{target.path}</span>. Remove the site or edit its rules to remove this upstream.</div>
        {/if}
        <form class="box-b form" onsubmit={reviewChanges} oninput={edited} onchange={edited} novalidate>
          {#if creating && s.map}
            <div class="fields">
              <div class="field">
                <label for="f-name">Name<span class="muted" aria-hidden="true"> *</span></label>
                <input class="in" id="f-name" bind:value={name} autocomplete="off" spellcheck="false" placeholder="api" aria-invalid={!!errors.name} aria-describedby="f-name-h" />
                {#if errors.name}<span class="err" id="f-name-h">{errors.name}</span>{:else}<span class="hint" id="f-name-h">Sites refer to the pool by this name</span>{/if}
              </div>
            </div>
          {/if}
          {#each groups(s) as g (g.group.title)}
            {@const isOpen = openGroups[g.group.title] ?? !g.group.folded}
            {@const setHere = g.fields.filter((f) => (inputs[f.key] ?? "").trim() !== "").length}
            <details class="fgroup" open={isOpen} ontoggle={(e) => (openGroups[g.group.title] = e.currentTarget.open)}>
              <summary><span class="fg-t">{g.group.title}</span>{#if g.group.about}<span class="fg-a">{g.group.about}</span>{/if}{#if !isOpen && setHere}<span class="tag t-mute">{setHere} set</span>{/if}<span class="fg-btn" aria-hidden="true"><Icon name="down" cls="ico fg-i" /></span></summary>
              <div class="fields">
                {#each g.fields.filter((f) => shows(f.key, inputs)) as f (f.key)}{@render field(f, f.label === g.group.title || f.type === "upstream")}{/each}
              </div>
            </details>
          {/each}
          <datalist id="dl-pools">{#each pools as p (p)}<option value={p}></option>{/each}</datalist>
          {#if s.elsewhere.length}
            <span class="xs muted">Kept as written: <span class="id">{s.elsewhere.join(", ")}</span></span>
          {/if}
          <div class="acts form-acts">
            <button class="btn pri" type="submit" disabled={busy || reloadRequired} aria-busy={busy && !preview}>{#if busy && !preview}<span class="spin" aria-hidden="true"></span>Checking{:else}Review changes{/if}</button>
            {#if !creating && !s.single && isAdmin() && (!target || target.removable)}
              <Confirm label="Remove" confirm="Review removing {id}" run={removeItem} />
            {/if}
          </div>
        </form>
      </section>

      {#if preview || problem || reloadRequired}
      <section class="box" aria-labelledby="h-review" bind:this={reviewBox}>
        <div class="box-h"><h2 id="h-review" tabindex="-1">Review</h2>{#if preview}<span class="xs muted">vs revision {preview.base_revision}</span>{/if}</div>
        <div class="box-b">
          {#if problem}
            <div class="notice n-bad" role="alert"><div><span class="strong c-bad">{problem.title}</span>{#if problem.detail}<span class="small id wrap-any">{problem.detail}</span>{/if}</div></div>
          {/if}
          {#if reloadRequired}
            <button class="btn" type="button" onclick={load} disabled={busy}>Reload upstream</button>
          {/if}
          {#if preview}
            <div class="chips">
              <StateWord tone="ok" word="Valid" color />
              <span class="tag t-ok">+{review.added}</span><span class="tag t-mute">−{review.removed}</span>
              <span class="tag t-mute">{plural(preview.validation.warnings.length, "warning")}</span>
            </div>
            <CodeLines lines={review.lines} framed label="Diff of the change against revision {preview.base_revision}" />
            {#each preview.validation.warnings as w, i (i)}
              <div class="notice n-warn" role="status"><div><span class="hl c-warn"><span class="g g-warn"></span>Warning</span><span class="small wrap-any">{w}</span></div></div>
            {/each}
            {#if preview.validation.pending_restart.length}
              <div class="notice n-warn" role="status"><div><span class="hl c-warn"><span class="g g-warn"></span>Restart only</span><span class="id small">{preview.validation.pending_restart.join(", ")}</span></div></div>
            {/if}
          {/if}
        </div>
        {#if preview && isAdmin()}
          <div class="box-f">
            <button class="btn pri" type="button" onclick={apply} disabled={busy} aria-busy={busy}>
              {#if busy}<span class="spin" aria-hidden="true"></span>Applying{:else}Apply as revision {preview.base_revision + 1}{/if}
            </button>
          </div>
        {/if}
      </section>
      {/if}
    </div>
  {/snippet}
</Loadable>

<style>
  /* The primary action first, the destructive one apart at the far end. */
  #h-review:focus {
    outline: none;
  }
  .form-acts {
    justify-content: space-between;
    padding-top: 6px;
    border-top: 1px solid var(--line);
  }
  .quick {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-bottom: 12px;
  }
</style>
