<script lang="ts">
  import CodeLines from "../components/CodeLines.svelte";
  import Icon from "../components/Icon.svelte";
  import Loadable from "../components/Loadable.svelte";
  import StateWord from "../components/StateWord.svelte";
  import { failure } from "../lib/actions";
  import { ApiError, get, newKey, send } from "../lib/api";
  import { parse } from "../lib/diff";
  import { clearDraft, dirty, draft, startDraft } from "../lib/draft.svelte";
  import { plural } from "../lib/format";
  import { changedLines, markerLines, merge3 } from "../lib/linediff";
  import type { Marks, YamlEditor } from "../lib/yaml-editor";
  import { config } from "../lib/live.svelte";
  import { href, navigate, route } from "../lib/router.svelte";
  import { isAdmin, session } from "../lib/session.svelte";
  import { toast } from "../lib/ui.svelte";
  import type { ChangeResult, ConfigState, Validation } from "../lib/types";

  const c = config();

  // Start a draft from the latest revision the first time the configuration arrives.
  $effect(() => {
    if (draft.base === null && c.data?.revision != null) startDraft(session.name, c.data.revision, c.data.document);
  });

  const latest = $derived(c.data?.revision ?? null);
  const behind = $derived(draft.base !== null && latest !== null && latest !== draft.base);
  const fileName = $derived((c.data?.file.path ?? "conduit.yaml").split("/").pop() ?? "conduit.yaml");

  // Line marks: changed against the draft's base, conflict markers, the line that failed.
  const baseLines = $derived(draft.original.split("\n"));
  const lines = $derived(draft.text.split("\n"));
  const changed = $derived(changedLines(baseLines, lines));
  const marks = $derived.by(() => {
    const m: Marks = new Map();
    for (const i of changed) m.set(i + 1, "chg");
    for (const i of markerLines(lines)) m.set(i + 1, "conflict");
    // A conflict's first marker line is where the cursor goes, not a failed line.
    if (errorAt && m.get(errorAt.line) !== "conflict") m.set(errorAt.line, "err");
    return m;
  });

  // The editor (CodeMirror) is its own chunk, loaded with this screen.
  let host = $state<HTMLDivElement>();
  let ed = $state.raw<YamlEditor | null>(null);
  let loadFailed = $state(false);
  $effect(() => {
    if (!host) return;
    const parent = host;
    let gone = false;
    let made: YamlEditor | null = null;
    import("../lib/yaml-editor").then(
      ({ createEditor }) => {
        if (gone) return;
        made = createEditor(parent, {
          text: draft.text,
          label: "Configuration document",
          describedBy: "ed-hint",
          onChange: (t) => (draft.text = t),
          onSubmit: () => void validate(),
        });
        ed = made;
      },
      () => {
        if (!gone) loadFailed = true;
      },
    );
    return () => {
      gone = true;
      made?.destroy();
      ed = null;
    };
  });
  // Changes made outside the editor (Discard, a merge) reach it; its own come back as no-ops.
  $effect(() => ed?.setText(draft.text));
  $effect(() => ed?.setMarks(marks));

  // `?find=` (from a site's Edit button) puts the cursor on the first matching line.
  let found = false;
  $effect(() => {
    const q = route.query.get("find");
    if (found || !q || !ed || draft.base === null) return;
    found = true;
    const i = draft.text.search(new RegExp(`^[\\s-]*${q.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`, "m"));
    if (i < 0) return;
    const rest = draft.text.slice(i);
    ed.select(i + (rest.length - rest.trimStart().length), "start");
  });

  /** Put the cursor on line `n` (1-based) at `column` and bring it into view. */
  function goToLine(n: number, column = 1): void {
    if (!ed) return;
    const all = draft.text.split("\n");
    const line = Math.max(1, Math.min(n, all.length));
    let at = 0;
    for (let i = 0; i < line - 1; i++) at += (all[i] ?? "").length + 1;
    at += Math.max(0, Math.min(column - 1, (all[line - 1] ?? "").length));
    ed.setText(draft.text);
    ed.select(at);
  }

  const errorAt = $derived.by(() => {
    if (problem?.line) return { line: problem.line, column: 1 };
    const m = /line (\d+)(?:, column (\d+))?/.exec(problem?.detail ?? "");
    return m ? { line: Number(m[1]), column: Number(m[2] ?? 1) } : null;
  });

  // Validate → review → apply.
  const validation = $derived(draft.validation && draft.validatedText === draft.text ? draft.validation : null);
  let validating = $state(false);
  let applying = $state(false);
  interface Problem {
    title: string;
    detail?: string;
    /** A newer revision the draft must be based on. */
    conflict?: number;
    /** The line to bring the cursor to (1-based). */
    line?: number;
  }
  let problem = $state<Problem | null>(null);
  // The idempotency key of an apply whose answer never came: applying again sends the same
  // request, which conduit recognises, so it is allowed even though the configuration now
  // shows a newer revision (most likely the one that apply made).
  let lostKey = $state("");
  const lost = $derived(lostKey !== "" && lostKey === draft.applyKey && draft.applyText === draft.text);

  const step = $derived(applying ? 4 : validation ? 3 : validating ? 2 : 1);
  const review = $derived(parse(validation?.diff, draft.text));

  async function validate(): Promise<void> {
    if (draft.base === null || validating) return;
    const marks = markerLines(draft.text.split("\n"));
    if (marks.length) {
      draft.validation = null;
      problem = {
        title: `Conflict markers left in the draft (${plural(marks.length, "line")})`,
        detail: "Keep your side, the revision's or a combination, delete the marker lines, then validate",
        line: (marks[0] ?? 0) + 1,
      };
      return;
    }
    validating = true;
    problem = null;
    const text = draft.text;
    try {
      const v = await send<Validation>("POST", "/api/v1/config/validate", { base_revision: draft.base, document: text }, { timeoutMs: 60000 });
      draft.validation = v;
      draft.validatedText = text;
    } catch (e) {
      draft.validation = null;
      problem = explain(e);
    } finally {
      validating = false;
    }
  }

  function explain(e: unknown): Problem {
    if (e instanceof ApiError) {
      if (e.code === "conflict") return { title: `Revision ${String(e.detail?.latest_revision)} landed since revision ${draft.base}`, detail: "Review it, then validate your draft against it", conflict: Number(e.detail?.latest_revision) };
      if (e.code === "file_changed") return { title: "The file changed outside management", detail: e.message };
      if (e.code === "invalid_configuration") return { title: "Not a valid configuration", detail: e.message };
      if (e.code === "invalid_placeholder") return { title: "A secret placeholder is out of place", detail: e.message };
      if (e.status === 413) return { title: "The document is too large", detail: "At most 1 MiB" };
    }
    return { title: "Could not check the draft", detail: failure(e) };
  }

  async function apply(): Promise<void> {
    if (!validation || draft.base === null || applying) return;
    if (draft.applyText !== draft.text || !draft.applyKey) {
      draft.applyKey = newKey();
      draft.applyText = draft.text;
    }
    applying = true;
    problem = null;
    try {
      const r = await send<ChangeResult>("POST", "/api/v1/config/apply", { base_revision: draft.base, document: draft.text }, { idempotencyKey: draft.applyKey, timeoutMs: 60000 });
      const op = r.operation;
      lostKey = "";
      if (op.state === "active" && op.result_revision != null) {
        const pending = op.pending_restart.length ? ` · ${op.pending_restart.join(", ")} after a restart` : "";
        toast("ok", `Applied as revision ${op.result_revision}`, `Operation ${op.id} is active${pending}`);
        clearDraft();
        void c.refresh();
        navigate(href("configuration", { rev: String(op.result_revision) }));
        return;
      }
      problem = { title: `The change did not apply (${op.state})`, detail: `${op.error ?? "unknown error"} · operation ${op.id}` };
    } catch (e) {
      if (e instanceof ApiError && e.status === 0) {
        lostKey = draft.applyKey;
        problem = { title: "conduit did not answer", detail: "It may or may not have applied the change. Apply again to find out: the same request is recognised and never applied twice" };
      } else {
        lostKey = "";
        draft.applyKey = "";
        problem = explain(e);
      }
    } finally {
      applying = false;
      void c.refresh();
    }
  }

  /** Carry the draft's changes over to the newest revision (a three-way merge). */
  let rebasing = $state(false);
  async function rebase(): Promise<void> {
    if (rebasing) return;
    // The polled state may be older than the revision a refusal named: read it now.
    rebasing = true;
    let now: ConfigState;
    try {
      now = await get<ConfigState>("/api/v1/config");
    } catch (e) {
      problem = { title: "Could not read the latest revision", detail: failure(e) };
      return;
    } finally {
      rebasing = false;
    }
    void c.refresh();
    if (now.revision == null) return;
    const to = now.revision;
    if (to === draft.base) {
      problem = null;
      void validate();
      return;
    }
    const m = merge3(draft.original.split("\n"), draft.text.split("\n"), now.document.split("\n"), `revision ${to}`);
    draft.base = to;
    draft.original = now.document;
    draft.text = m.lines.join("\n");
    draft.validation = null;
    problem = null;
    if (m.conflicts.length) {
      const n = m.conflicts.length;
      problem = {
        title: `Your draft and revision ${to} change the same lines (${n === 1 ? "1 place" : `${n} places`})`,
        detail: "Both versions are kept between <<<<<<< and >>>>>>> markers: keep one side or combine them, delete the marker lines, then validate",
        line: (m.conflicts[0] ?? 0) + 1,
      };
      queueMicrotask(() => goToLine(problem?.line ?? 1));
      return;
    }
    void validate();
  }

  function discard(): void {
    if (c.data?.revision != null) startDraft(session.name, c.data.revision, c.data.document);
    problem = null;
  }

  const steps = ["Edit", "Validate", "Review", "Apply"];
</script>

<div class="head">
  <div class="head-t">
    <a class="ib back" href={href("configuration")} aria-label="Back to configuration"><Icon name="back" /></a>
    <h1 tabindex="-1">Edit</h1>
    {#if draft.base !== null}<div class="chips"><span class="chip">base rev <b>{draft.base}</b></span></div>{/if}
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
  <div class="notice n-mute" role="status"><div><span class="strong">Viewers can validate drafts but not apply them</span></div></div>
{/if}
{#if behind && !problem?.conflict && !lost}
  <div class="notice n-warn" role="status">
    <div><span class="hl c-warn"><span class="g g-warn"></span>Revision {latest} landed since you started</span><span class="small">Applying would be refused until the draft is based on it</span></div>
    <div class="acts"><button class="btn" type="button" onclick={rebase} disabled={rebasing}>Base on {latest}</button><button class="btn quiet" type="button" onclick={discard}>Start over</button></div>
  </div>
{/if}

<Loadable data={draft.base === null ? null : draft} error={c.error} loading={c.loading || draft.base === null} retry={c.refresh} rows={8}>
  {#snippet children()}
    <div class="cols wide">
      <section class="box" aria-labelledby="h-doc">
        <div class="box-h">
          <h2 id="h-doc" class="id">{fileName}</h2>
          {#if changed.size}<span class="tag t-ember">{plural(changed.size, "line")} changed</span>{:else}<span class="tag t-mute">No changes</span>{/if}
        </div>
        <div class="editor">
          <div bind:this={host}></div>
          {#if loadFailed}
            <div class="state" role="alert">
              <span class="hl c-bad"><span class="g g-bad"></span>The editor did not load · reload the page</span>
              <div class="acts"><button class="btn sm" type="button" onclick={() => location.reload()}>Reload</button></div>
            </div>
          {:else if !ed}
            <div class="skel" role="status" aria-busy="true" aria-label="Loading the editor">{#each { length: 8 } as _, i (i)}<span></span>{/each}</div>
          {/if}
        </div>
        <div class="box-f">
          <span class="xs muted grow" id="ed-hint"><span class="id xs">&lt;redacted:N&gt;</span> keeps the stored secret · Ctrl+Enter validates · Ctrl+F finds</span>
          <button class="btn sm quiet" type="button" onclick={discard} disabled={!dirty()}>Discard</button>
        </div>
      </section>

      <section class="box" aria-labelledby="h-review">
        <div class="box-h">
          <h2 id="h-review">Review</h2>
          <span class="xs muted">vs revision {draft.base}</span>
        </div>
        <div class="box-b">
          {#if problem}
            <div class="notice n-bad" role="alert">
              <div><span class="strong c-bad">{problem.title}</span>{#if problem.detail}<span class="small id wrap-any">{problem.detail}</span>{/if}</div>
              {#if errorAt}
                <div class="acts"><button class="btn" type="button" onclick={() => goToLine(errorAt.line, errorAt.column)}>Go to line {errorAt.line}</button></div>
              {/if}
              {#if problem.conflict}
                <div class="acts"><a class="btn" href={href("configuration", { rev: String(problem.conflict) })}>Review {problem.conflict}</a><button class="btn" type="button" onclick={rebase} disabled={rebasing}>Base on {problem.conflict}</button></div>
              {/if}
            </div>
          {/if}
          {#if validation}
            <div class="chips">
              <StateWord tone="ok" word="Valid" color />
              <span class="tag t-ok">+{review.added}</span><span class="tag t-mute">−{review.removed}</span>
              <span class="tag t-mute">{plural(validation.warnings.length, "warning")}</span>
              {#if validation.secrets_changed}<span class="tag t-warn">secret changed</span>{/if}
            </div>
            {#if !validation.changed}
              <span class="small muted">Same as revision {draft.base}: nothing to apply</span>
            {:else}
              <CodeLines lines={review.lines} framed label="Diff of the draft against revision {draft.base}" />
            {/if}
            {#each validation.warnings as w, i (i)}
              <div class="notice n-warn" role="status"><div><span class="hl c-warn"><span class="g g-warn"></span>Warning</span><span class="small wrap-any">{w}</span></div></div>
            {/each}
            {#if validation.pending_restart.length}
              <div class="notice n-warn" role="status">
                <div><span class="hl c-warn"><span class="g g-warn"></span>Restart only</span><span class="id small">{validation.pending_restart.join(", ")}</span></div>
              </div>
            {/if}
          {:else if !problem}
            <span class="small muted">{dirty() ? "Validate the draft to see what changes" : "Edit the document, then validate it"}</span>
          {/if}
        </div>
        <div class="box-f">
          {#if validation && validation.changed && isAdmin()}
            <button class="btn pri" type="button" onclick={apply} disabled={applying || (behind && !lost)} aria-busy={applying}>
              {#if applying}<span class="spin" aria-hidden="true"></span>Applying{:else if lost}Apply again{:else}Apply as revision {(latest ?? draft.base ?? 0) + 1}{/if}
            </button>
          {:else}
            <button class="btn pri" type="button" onclick={validate} disabled={validating || (!dirty() && !problem)} aria-busy={validating}>
              {#if validating}<span class="spin" aria-hidden="true"></span>Validating{:else}Validate{/if}
            </button>
          {/if}
        </div>
      </section>
    </div>
  {/snippet}
</Loadable>
