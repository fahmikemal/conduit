<script lang="ts">
  // Structured editing of one site, upstream pool or certificate: fields from the backend's
  // schema → edits → the backend's patched document, validated and diffed → apply. Keys the
  // form does not show, comments and secrets stay as written.
  import CodeLines from "../components/CodeLines.svelte";
  import Confirm from "../components/Confirm.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, newKey, send } from "../lib/api";
  import { parse } from "../lib/diff";
  import { getIn, itemPath, namedPoolNames, plan, poolValue, toInput, type Op, type Schema, type Section, type UpstreamTarget } from "../lib/form";
  import { plural } from "../lib/format";
  import { config, status } from "../lib/live.svelte";
  import { href, navigate, route } from "../lib/router.svelte";
  import { isAdmin } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { ChangeResult, Validation } from "../lib/types";

  const back = { site: "sites", upstream: "upstreams", certificate: "certificates" } as const;
  const sectionId = route.query.get("section") as keyof typeof back | null;
  const id = route.query.get("id") ?? "";
  const creating = !id;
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
      const s = schema.sections.find((x) => x.id === sectionId);
      if (!s) throw new ApiError(404, "not_found", "No such kind of item");
      if (!creating) {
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
      section = s;
    } catch (e) {
      loadError = e instanceof ApiError ? e : new ApiError(0, "network", String(e));
    } finally {
      loading = false;
    }
  }

  const title = $derived(section ? (creating ? `New ${section.title.toLowerCase()}` : `${section.title} ${id}`) : "Edit");
  const pools = $derived(namedPoolNames((st.data?.upstreams ?? []).map((p) => p.name)));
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
  const step = $derived(busy && preview ? 3 : preview ? 2 : 1);

  function edited(): void {
    // Any change to the form makes the preview stale.
    preview = null;
    if (!reloadRequired) problem = null;
  }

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
    const p = plan(section, creating ? null : original, inputs, name.trim(), target?.path);
    errors = p.errors;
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
        navigate(href(back[section!.id], { [section!.id === "certificate" ? "cert" : section!.id === "site" ? "site" : "pool"]: removed ? undefined : name || id }));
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

  const steps = ["Edit", "Review", "Apply"];
  const inputId = (k: string) => "f-" + k.replace(/\W/g, "-");
</script>

<div class="head">
  <div class="head-t">
    <a class="ib back" href={href(sectionId ? back[sectionId] : "configuration")} aria-label="Back"><Icon name="back" /></a>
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

<Loadable data={section} error={loadError} {loading} retry={load} rows={8}>
  {#snippet children(s)}
    <div class="cols wide">
      <section class="box" aria-labelledby="h-fields">
        <div class="box-h"><h2 id="h-fields">{s.title}</h2>{#if !creating}<span class="chip id">{id}</span>{/if}</div>
        {#if target && target.kind !== "named"}
          <div class="box-b small muted">This upstream belongs to site <span class="id">{target.site_id}</span>{target.kind === "rule" ? " in a proxy rule" : ""}. Changes update <span class="id wrap-any">{target.path}</span>. Remove the site or edit its rules to remove this upstream.</div>
        {/if}
        <form class="box-b form" onsubmit={reviewChanges} oninput={edited} onchange={edited} novalidate>
          <div class="fields">
          {#if creating && s.map}
            <div class="field">
              <label for="f-name">Name</label>
              <input class="in" id="f-name" bind:value={name} autocomplete="off" spellcheck="false" placeholder="api" aria-invalid={!!errors.name} aria-describedby="f-name-h" />
              {#if errors.name}<span class="err" id="f-name-h">{errors.name}</span>{:else}<span class="hint" id="f-name-h">Sites refer to the pool by this name</span>{/if}
            </div>
          {/if}
          {#each s.fields as f (f.key)}
            {@const fid = inputId(f.key)}
            {@const err = errors[f.key]}
            <div class="field" class:full={f.type === "list" || f.type === "backends"}>
              <label for={fid}>{f.label}{#if f.required}<span class="muted" aria-hidden="true"> *</span>{/if}</label>
              {#if f.type === "bool"}
                <select class="in" id={fid} bind:value={inputs[f.key]} aria-invalid={!!err} aria-describedby="{fid}-h">
                  <option value="">Default{f.default ? ` (${f.default === "true" ? "on" : "off"})` : ""}</option>
                  <option value="true">On</option>
                  <option value="false">Off</option>
                </select>
              {:else if f.type === "enum"}
                <select class="in" id={fid} bind:value={inputs[f.key]} aria-invalid={!!err} aria-describedby="{fid}-h">
                  <option value="">Default{f.default ? ` (${f.default})` : ""}</option>
                  {#each f.choices as ch (ch)}<option value={ch}>{ch}</option>{/each}
                </select>
              {:else if f.type === "list" || f.type === "backends"}
                <textarea class="in area id" id={fid} rows="3" bind:value={inputs[f.key]} spellcheck="false" autocapitalize="none" placeholder={f.example.replace(/^\[|\]$/g, "").split(", ").join("\n")} aria-invalid={!!err} aria-describedby="{fid}-h"></textarea>
              {:else}
                <input
                  class="in"
                  class:id={f.type !== "text" || f.key === "id"}
                  id={fid}
                  bind:value={inputs[f.key]}
                  list={f.type === "upstream" ? "dl-pools" : f.type === "cert" ? "dl-certs" : undefined}
                  readonly={f.key === "id" && !creating}
                  autocomplete="off"
                  spellcheck="false"
                  autocapitalize="none"
                  placeholder={f.default ?? f.example}
                  aria-invalid={!!err}
                  aria-describedby="{fid}-h"
                />
              {/if}
              {#if err}<span class="err" id="{fid}-h">{err}</span>{:else}<span class="hint" id="{fid}-h">{f.help}{f.type === "list" || f.type === "backends" ? (f.help ? " · " : "") + "one per line" : ""}</span>{/if}
            </div>
          {/each}
          </div>
          <datalist id="dl-pools">{#each pools as p (p)}<option value={p}></option>{/each}</datalist>
          <datalist id="dl-certs">{#each certs as x (x)}<option value={x}></option>{/each}</datalist>
          {#if s.elsewhere.length}
            <span class="xs muted">Not in this form: <span class="id">{s.elsewhere.join(", ")}</span>. They stay as written; change them in the <a href={href("configuration/edit")}>document editor</a>.</span>
          {/if}
          <div class="acts">
            <button class="btn pri" type="submit" disabled={busy || reloadRequired} aria-busy={busy && !preview}>{#if busy && !preview}<span class="spin" aria-hidden="true"></span>Checking{:else}Review changes{/if}</button>
            {#if !creating && isAdmin() && (!target || target.removable)}
              <Confirm label="Remove" confirm="Review removing {id}" run={removeItem} />
            {/if}
          </div>
        </form>
      </section>

      <section class="box" aria-labelledby="h-review">
        <div class="box-h"><h2 id="h-review">Review</h2>{#if preview}<span class="xs muted">vs revision {preview.base_revision}</span>{/if}</div>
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
          {:else if !problem}
            <span class="small muted">Change fields, then review: the exact lines that change in the file show here before anything applies</span>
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
    </div>
  {/snippet}
</Loadable>
