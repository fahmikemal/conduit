<script lang="ts">
  // A match condition (`match:`) as a list of conditions, all of which must hold: methods,
  // path, query, raw URI, scheme and headers. Only the conditions in use are shown; "Add
  // condition" brings another. Keys this editor does not know are kept.
  import Icon from "../Icon.svelte";
  import Select from "../Select.svelte";
  const HEADER_KINDS = [
    { value: "present", label: "is present" },
    { value: "absent", label: "is missing" },
    { value: "equals", label: "equals" },
    { value: "regex", label: "matches regex" },
  ];
  const STR_KINDS = [
    { value: "prefix", label: "starts with" },
    { value: "exact", label: "is exactly" },
    { value: "regex", label: "matches regex" },
  ];
  import { headerMatch, isObj, obj, put, strMatch, strs, toHeaderMatch, toStrMatch, type HeaderKind, type Obj, type StrKind } from "../../lib/struct";

  let { value, onchange, label, empty = "Every request" }: { value: unknown; onchange: (v: Obj | undefined) => void; label: string; empty?: string } = $props();

  const METHODS = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
  const KINDS: { id: string; label: string }[] = [
    { id: "method", label: "Method" },
    { id: "path", label: "Path" },
    { id: "query", label: "Query string" },
    { id: "uri", label: "Raw URI" },
    { id: "scheme", label: "Scheme" },
    { id: "headers", label: "Header" },
  ];
  const v = $derived(obj(value));
  // Conditions added but not filled in yet stay on screen.
  let added = $state<string[]>([]);
  const present = (k: string) => {
    if (k === "method") return strs(v.method).length > 0;
    if (k === "scheme") return typeof v.scheme === "string";
    if (k === "headers") return isObj(v.headers) && Object.keys(v.headers).length > 0;
    return strMatch(v[k]).kind !== "";
  };
  const shown = $derived(KINDS.filter((k) => present(k.id) || added.includes(k.id)).map((k) => k.id));

  function emit(next: Obj): void {
    onchange(Object.keys(next).length ? next : undefined);
  }
  function removeKind(k: string): void {
    added = added.filter((x) => x !== k);
    const next = { ...v };
    delete next[k];
    emit(next);
  }
  function addKind(k: string): void {
    if (!k) return;
    if (!added.includes(k)) added = [...added, k];
    if (k === "headers") hdrs = [...hdrs, { name: "", kind: "present", value: "" }];
    if (k === "scheme") emit(put(v, "scheme", "https"));
  }

  // Path, query, URI: a kind and a value; the kind sticks while the value is empty.
  let kinds = $state<Record<string, StrKind>>({});
  const kindOf = (k: string): StrKind => strMatch(v[k]).kind || kinds[k] || "prefix";
  function setStr(k: string, kind: StrKind, text: string): void {
    kinds[k] = kind;
    emit(put(v, k, toStrMatch(kind, text)));
  }

  // Headers: rows of name, condition, value.
  type H = { name: string; kind: HeaderKind; value: string };
  let hdrs = $state<H[]>([]);
  const hmap = (rs: H[]) => Object.fromEntries(rs.filter((r) => r.name.trim()).map((r) => [r.name.trim(), toHeaderMatch(r.kind, r.value)]));
  $effect(() => {
    const incoming = isObj(v.headers) ? Object.entries(v.headers).map(([name, m]) => ({ name, ...headerMatch(m) })) : [];
    if (JSON.stringify(hmap(hdrs)) !== JSON.stringify(hmap(incoming))) hdrs = incoming;
  });
  function setHeader(i: number, k: keyof H, val: string): void {
    const r = hdrs[i];
    if (!r) return;
    (r as Record<string, string>)[k] = val;
    emit(put(v, "headers", hmap(hdrs)));
  }
  function removeHeader(i: number): void {
    hdrs.splice(i, 1);
    if (!hdrs.length) removeKind("headers");
    else emit(put(v, "headers", hmap(hdrs)));
  }
</script>

<div class="match" role="group" aria-label={label}>
  {#if !shown.length}<span class="small muted">{empty}</span>{/if}
  {#each shown as k (k)}
    <div class="cond">
      <span class="cond-l">{KINDS.find((x) => x.id === k)?.label}</span>
      <div class="cond-v">
        {#if k === "method"}
          <div class="chips">
            {#each METHODS as m (m)}
              {@const on = strs(v.method).includes(m)}
              <label class="chk"><input type="checkbox" checked={on} onchange={(e) => emit(put(v, "method", e.currentTarget.checked ? [...strs(v.method), m] : strs(v.method).filter((x) => x !== m)))} />{m}</label>
            {/each}
          </div>
        {:else if k === "scheme"}
          <Select full mono ariaLabel="{label}: scheme" value={typeof v.scheme === "string" ? v.scheme : "https"} options={[{ value: "https", label: "https" }, { value: "http", label: "http" }]} onchange={(x) => emit(put(v, "scheme", x))} />
        {:else if k === "headers"}
          <div class="rows">
            {#each hdrs as h, i (i)}
              <div class="row hdr">
                <input class="in id" value={h.name} placeholder="X-Api-Key" aria-label="{label}: header {i + 1} name" autocomplete="off" spellcheck="false" oninput={(e) => setHeader(i, "name", e.currentTarget.value)} />
                <Select full value={h.kind} ariaLabel="{label}: header {i + 1} condition" options={HEADER_KINDS} onchange={(x) => setHeader(i, "kind", x)} />
                {#if h.kind === "equals" || h.kind === "regex"}
                  <input class="in id" value={h.value} aria-label="{label}: header {i + 1} value" autocomplete="off" spellcheck="false" oninput={(e) => setHeader(i, "value", e.currentTarget.value)} />
                {:else}<span></span>{/if}
                <button type="button" class="ib row-x" aria-label="Remove header condition {i + 1}" onclick={() => removeHeader(i)}><Icon name="close" /></button>
              </div>
            {/each}
            <button type="button" class="btn sm quiet row-add" onclick={() => (hdrs = [...hdrs, { name: "", kind: "present", value: "" }])}><Icon name="plus" />Header</button>
          </div>
        {:else}
          {@const s = strMatch(v[k])}
          <div class="row str">
            <Select full value={kindOf(k)} ariaLabel="{label}: {k} comparison" options={STR_KINDS} onchange={(x) => setStr(k, x as StrKind, s.value)} />
            <input class="in id" value={s.value} placeholder={k === "path" ? "/api" : k === "query" ? "debug=1" : "/api?x=1"} aria-label="{label}: {k}" autocomplete="off" spellcheck="false" oninput={(e) => setStr(k, kindOf(k), e.currentTarget.value)} />
          </div>
        {/if}
      </div>
      {#if k !== "headers"}<button type="button" class="ib row-x" aria-label="Remove the {k} condition" onclick={() => removeKind(k)}><Icon name="close" /></button>{:else}<span></span>{/if}
    </div>
  {/each}
  {#if KINDS.some((k) => !shown.includes(k.id))}
    <Select action placeholder="Add condition" ariaLabel={label} options={KINDS.filter((k) => !shown.includes(k.id)).map((k) => ({ value: k.id, label: k.label }))} onchange={addKind} />
  {/if}
</div>
